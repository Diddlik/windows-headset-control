//! The device thread.
//!
//! Owns the one `ControlSession` and is the only thing that talks to the
//! headset. The UI thread sends `Command`s and receives `HeadsetState`
//! snapshots; it never blocks on HID I/O, which is what keeps the tray menu
//! responsive while an exchange is in flight.
//!
//! Reconnect is handled here too: if the session dies (the dongle re-enumerates
//! on replug, and its path changes when it does) the thread re-resolves rather
//! than exiting.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use headset_device::{
    resolve_control_device, ControlSession, DeviceError, HidBackend, WIRED_PRODUCT_ID,
};
use headset_protocol::{
    encode_eq_writes, encode_noise_write, encode_profile_writes, encode_read, encode_write,
    slot_is_active, EqTable, NoiseControl, Param, ResultCode, EQ_SLOT, EQ_TABLE, READ_SLOTS,
    TRAY_SLOT, WRITE_SLOTS,
};

use crate::state::HeadsetState;

/// Sidetone writes are preceded by `0x18 = 01`, reproducing what the vendor
/// software was observed doing before every level write.
const SIDETONE_ENABLE: u8 = 0x18;

/// How long to sit in `listen` between polls. Events arrive on their own, so
/// this is not a polling interval for values — it is how often the thread wakes
/// to notice commands and connection changes.
const LISTEN_SLICE: Duration = Duration::from_millis(500);

/// How often to re-read everything even without an event, as a backstop against
/// a missed push. Deliberately slow: the device pushes changes, so this exists
/// only to heal a missed one, not to drive the UI.
const FULL_REFRESH: Duration = Duration::from_secs(60);

/// Consecutive silent refreshes before the tray calls the dongle unresponsive.
/// One missed exchange is ordinary. Three in a row on `0x20`, which the dongle
/// answers out of its own state rather than proxying to the headset, is not.
const SILENCE_THRESHOLD: u32 = 3;

/// How soon to retry a refresh that failed without killing the session.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(2);

/// Retry interval once the dongle has been declared unresponsive. A wedged
/// dongle stays wedged until it is replugged and every attempt costs a full
/// exchange timeout, so asking constantly buys nothing and keeps a thread busy.
const SILENT_RETRY: Duration = Duration::from_secs(15);

/// How often to look for the headset on its cable while the dongle reports it
/// away. Plugging the cable into the PC is what drops the wireless link.
const WIRED_LOOK: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    SetSidetone(u8),
    SetGameChat(u8),
    /// Both bytes of parameter `0x12`. Never one: the device holds mode and
    /// level together, so the caller composes the whole state.
    SetNoise(NoiseControl),
    /// Which function the headset's wheel drives; a value of
    /// `state::WHEEL_FUNCTIONS`.
    SetWheel(u8),
    /// Make an EQ slot active with the bands it already holds.
    SelectEq(u8),
    /// Store these bands in their slot and make it active.
    SetEq(EqTable),
    /// A game profile's curve: written into `headset_protocol::TRAY_SLOT` the
    /// way the vendor UI writes its library presets, and made active.
    ApplyProfile {
        bands: [i8; 10],
        preset_id: u16,
    },
    Refresh,
    Shutdown,
}

/// Runs until a `Shutdown` command arrives or the command channel closes.
///
/// `notify` is called after every state change so the UI can repaint. It is
/// invoked from this thread, so implementations must be cheap and thread-safe —
/// posting a window message is the intended use.
pub fn run<B: HidBackend, F: Fn(HeadsetState)>(
    backend: &B,
    commands: Receiver<Command>,
    notify: F,
) {
    // Device-owned state only. `warn_vendor_software` and `mic_mute_os` belong
    // to the UI thread; setting them here would be a value this thread has no
    // business having an opinion about, and it used to be computed once at
    // startup and then quietly stamped over the user's choice.
    let mut state = HeadsetState::default();
    let mut session: Option<ControlSession> = None;
    let mut since_refresh = Duration::ZERO;
    // How long to wait before the next `refresh_all`, which varies with the
    // last outcome rather than being a single constant: a healthy device needs
    // only the slow backstop, a transiently failing one should be retried
    // sooner, and a silent one should be left mostly alone.
    let mut refresh_due = Duration::ZERO;
    let mut silent_reads: u32 = 0;
    let mut since_wired_look = Duration::ZERO;

    loop {
        // (Re)establish the session. A failure here is normal, not fatal: the
        // dongle may be unplugged, so back off and try again rather than exit.
        if session.is_none() {
            match ControlSession::open(backend) {
                Ok(s) => {
                    // Take the name from the descriptor the moment the device
                    // resolves, so the header is right before any read lands.
                    // Starts clean: values read through the dongle are not the
                    // cable's, nor the other way round.
                    state = HeadsetState {
                        device_name: s.info().product.clone(),
                        product_id: Some(s.info().product_id),
                        ..HeadsetState::default()
                    };
                    session = Some(s);
                    since_refresh = Duration::ZERO;
                    refresh_due = Duration::ZERO; // read immediately
                }
                Err(e) => {
                    tracing::debug!("control session unavailable: {e}");
                    state.connected = None;
                    // Absent is not silent. There is no dongle to advise
                    // replugging, and leaving the flag set would keep that
                    // advice on screen after the dongle was pulled.
                    state.dongle_silent = false;
                    silent_reads = 0;
                    notify(state.clone());
                    match commands.recv_timeout(Duration::from_secs(3)) {
                        Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                        _ => continue,
                    }
                }
            }
        }
        let Some(s) = session.as_mut() else { continue };

        if since_refresh >= refresh_due {
            since_refresh = Duration::ZERO;
            match refresh_all(s, &mut state) {
                Ok(()) => {
                    silent_reads = 0;
                    state.dongle_silent = false;
                    refresh_due = FULL_REFRESH;
                    notify(state.clone());
                }
                Err(e) if is_fatal(&e) => {
                    tracing::warn!("session lost, will re-resolve: {e}");
                    session = None;
                    continue;
                }
                Err(e) => {
                    // Silence is the wedged-dongle signature and is reported.
                    // Any other non-fatal error is still just logged: it means
                    // the device answered, so it is talking.
                    if matches!(e, DeviceError::NoResponse { .. }) {
                        silent_reads = silent_reads.saturating_add(1);
                        if silent_reads >= SILENCE_THRESHOLD && !state.dongle_silent {
                            tracing::warn!(
                                "dongle answered none of the last {silent_reads} reads; \
                                 reporting it as unresponsive"
                            );
                            state.dongle_silent = true;
                            notify(state.clone());
                        }
                    }
                    refresh_due = if state.dongle_silent {
                        SILENT_RETRY
                    } else {
                        RETRY_AFTER_FAILURE
                    };
                    tracing::debug!("refresh failed: {e}");
                }
            }
        }

        match commands.recv_timeout(LISTEN_SLICE) {
            Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(cmd) => {
                if let Err(e) = apply(s, cmd, &mut state) {
                    if is_fatal(&e) {
                        session = None;
                        continue;
                    }
                    tracing::warn!("command failed: {e}");
                }
                notify(state.clone());
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }

        // The dongle says the headset is away; it may be on its cable instead.
        if !s.is_wired() && state.connected == Some(false) {
            since_wired_look += LISTEN_SLICE;
            if since_wired_look >= WIRED_LOOK {
                since_wired_look = Duration::ZERO;
                if resolve_control_device(backend).is_ok_and(|i| i.product_id == WIRED_PRODUCT_ID) {
                    tracing::info!("headset found on its cable; switching to it");
                    session = None;
                    continue;
                }
            }
        }

        // No command pending: spend the slice listening for pushes.
        match s.listen(LISTEN_SLICE) {
            Ok(events) => {
                if !events.is_empty() {
                    for e in &events {
                        state.apply(e);
                    }
                    // A link transition invalidates everything; re-read rather
                    // than wait for individual pushes that may not come.
                    if events.iter().any(|e| e.param == Param::LinkState.id()) {
                        since_refresh = FULL_REFRESH;
                    }
                    notify(state.clone());
                }
            }
            Err(e) if is_fatal(&e) => {
                session = None;
                continue;
            }
            Err(e) => tracing::debug!("listen failed: {e}"),
        }
        since_refresh += LISTEN_SLICE;
    }
}

/// Errors that mean the handle is gone rather than the device being slow.
fn is_fatal(e: &DeviceError) -> bool {
    matches!(
        e,
        DeviceError::DisconnectedDuringOp
            | DeviceError::DongleNotFound
            | DeviceError::AccessDenied
            | DeviceError::Os(_)
    )
}

fn read_into(
    s: &mut ControlSession,
    param: Param,
    state: &mut HeadsetState,
) -> Result<(), DeviceError> {
    let req = encode_read(param.id(), None).expect("named parameters are allowlisted");
    let frame = s.exchange(&req, param.id(), false)?;
    state.apply(&frame);
    Ok(())
}

fn refresh_all(s: &mut ControlSession, state: &mut HeadsetState) -> Result<(), DeviceError> {
    // On its cable the headset is the device itself: there is no link to ask
    // about, and the vendor software was never seen asking.
    if s.is_wired() {
        state.connected = Some(true);
    } else {
        // Link first: if the headset is unreachable every other read returns
        // the refusal byte, and `apply` would have to discard them all anyway.
        read_into(s, Param::LinkState, state)?;
    }
    if state.connected == Some(false) {
        return Ok(());
    }
    for p in [
        Param::Battery,
        Param::Sidetone,
        Param::GameChatBalance,
        Param::MicMute,
        Param::NoiseCancellation,
        Param::Charging,
        Param::SliderFunction,
    ] {
        read_into(s, p, state)?;
    }
    // The EQ comes last and alone may fail: a missing answer here must not
    // take the battery and everything above off the screen with it.
    match read_eq(s, state, None) {
        Err(e) if is_fatal(&e) => Err(e),
        Err(e) => {
            tracing::debug!("eq read failed: {e}");
            state.eq = None;
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

/// The slot's `0x60` entry, as the EQ write must send it back.
fn read_eq_entry(s: &mut ControlSession, slot: u8) -> Result<Vec<u8>, DeviceError> {
    let req = encode_read(EQ_SLOT, Some(slot)).expect("allowlisted");
    Ok(s.exchange(&req, EQ_SLOT, false)?.payload)
}

fn read_eq_table(s: &mut ControlSession, slot: u8) -> Result<Option<EqTable>, DeviceError> {
    let req = encode_read(EQ_TABLE, Some(slot)).expect("allowlisted");
    let frame = s.exchange(&req, EQ_TABLE, false)?;
    Ok(EqTable::from_payload(&frame.payload).filter(|t| t.slot == slot))
}

/// Checks the slot just written first, then scans the other slots if needed.
fn read_eq(
    s: &mut ControlSession,
    state: &mut HeadsetState,
    preferred: Option<u8>,
) -> Result<(), DeviceError> {
    state.eq = None;
    for slot in preferred
        .into_iter()
        .chain(READ_SLOTS.filter(|&slot| Some(slot) != preferred))
    {
        let entry = read_eq_entry(s, slot)?;
        if entry.first() == Some(&slot) && slot_is_active(&entry) == Some(true) {
            state.eq = read_eq_table(s, slot)?;
            break;
        }
    }
    Ok(())
}

/// The five-write sequence of `headset_protocol::eq`, then a read-back.
fn write_eq(
    s: &mut ControlSession,
    table: EqTable,
    state: &mut HeadsetState,
) -> Result<(), DeviceError> {
    if !WRITE_SLOTS.contains(&table.slot) {
        return Ok(());
    }
    let entry = read_eq_entry(s, table.slot)?;
    let writes = encode_eq_writes(table, &entry)
        .map_err(|e| DeviceError::ProtocolMismatch(e.to_string()))?;
    for (param, req) in writes {
        let ack = s.exchange(&req, param, true)?;
        reject_unless_ok(&ack)?;
    }
    read_eq(s, state, Some(table.slot))
}

fn apply(
    s: &mut ControlSession,
    cmd: Command,
    state: &mut HeadsetState,
) -> Result<(), DeviceError> {
    match cmd {
        Command::Shutdown => Ok(()),
        Command::Refresh => refresh_all(s, state),
        Command::SetSidetone(v) => {
            let enable = encode_write(SIDETONE_ENABLE, 1).expect("allowlisted");
            let ack = s.exchange(&enable, SIDETONE_ENABLE, true)?;
            reject_unless_ok(&ack)?;
            let req = encode_write(Param::Sidetone.id(), v).expect("allowlisted");
            let ack = s.exchange(&req, Param::Sidetone.id(), true)?;
            reject_unless_ok(&ack)?;
            // Read back rather than assuming: the device is the source of truth.
            read_into(s, Param::Sidetone, state)
        }
        Command::SetGameChat(v) => {
            let req = encode_write(Param::GameChatBalance.id(), v).expect("allowlisted");
            let ack = s.exchange(&req, Param::GameChatBalance.id(), true)?;
            reject_unless_ok(&ack)?;
            read_into(s, Param::GameChatBalance, state)
        }
        Command::SetWheel(v) => {
            // Captured through the dongle only; never seen over the cable.
            if s.is_wired() || !crate::state::WHEEL_FUNCTIONS.iter().any(|(w, _)| *w == v) {
                return Ok(());
            }
            let req = encode_write(Param::SliderFunction.id(), v).expect("allowlisted");
            let ack = s.exchange(&req, Param::SliderFunction.id(), true)?;
            reject_unless_ok(&ack)?;
            read_into(s, Param::SliderFunction, state)
        }
        Command::SelectEq(slot) => {
            if !WRITE_SLOTS.contains(&slot) {
                return Ok(());
            }
            match read_eq_table(s, slot)? {
                Some(t) => write_eq(s, t, state),
                None => Ok(()),
            }
        }
        Command::SetEq(table) => write_eq(s, table, state),
        Command::ApplyProfile { bands, preset_id } => {
            let writes = encode_profile_writes(TRAY_SLOT, bands, preset_id)
                .map_err(|e| DeviceError::ProtocolMismatch(e.to_string()))?;
            for (param, req) in writes {
                let ack = s.exchange(&req, param, true)?;
                reject_unless_ok(&ack)?;
            }
            read_eq(s, state, Some(TRAY_SLOT))
        }
        Command::SetNoise(want) => {
            // No preamble was ever observed for this parameter, unlike
            // sidetone's 0x18. The vendor software's read before the write is
            // the UI's job here: it composed `want` from the state it holds.
            let req = encode_noise_write(want)
                .map_err(|e| DeviceError::ProtocolMismatch(e.to_string()))?;
            let ack = s.exchange(&req, Param::NoiseCancellation.id(), true)?;
            reject_unless_ok(&ack)?;
            read_into(s, Param::NoiseCancellation, state)
        }
    }
}

fn reject_unless_ok(ack: &headset_protocol::ParamFrame) -> Result<(), DeviceError> {
    match ack.result() {
        Some(ResultCode::Ok) | None => Ok(()),
        Some(ResultCode::Refused) => Err(DeviceError::ProtocolMismatch(
            "device refused the write (0xff); the mic mute switch or an unreachable \
             headset are the observed causes"
                .into(),
        )),
        Some(ResultCode::Unknown(b)) => Err(DeviceError::ProtocolMismatch(format!(
            "unrecognised result {b:#04x}; not treating it as success"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use headset_device::{resolve_control_device, FakeHidBackend};
    use headset_protocol::{checksum, NoiseMode, CONTROL_REPORT_LEN};
    use std::sync::mpsc;

    const FIXTURE: &str =
        include_str!("../../headset-device/tests/fixtures/blackshark-v3-pro-ps.json");

    fn response(param: u8, is_write: bool, payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; CONTROL_REPORT_LEN];
        b[0] = 0x02;
        b[1] = 0x02;
        b[2] = 0x60;
        b[6] = 4 + payload.len() as u8;
        b[9] = 0x80;
        b[10] = if is_write { param | 0x80 } else { param };
        b[11] = 0x01;
        b[12] = payload.len() as u8;
        b[13..13 + payload.len()].copy_from_slice(payload);
        b[62] = checksum(&b);
        b
    }

    /// Runs the worker to completion with `Shutdown` already queued, returning
    /// every state it published.
    ///
    /// Collects into a shared `Vec` rather than a channel on purpose: a channel
    /// receiver blocks until every sender is dropped, and a notify closure that
    /// captures the sender by reference keeps one alive for the whole test. That
    /// deadlocks the test, not the code under test.
    fn run_to_completion(b: &FakeHidBackend) -> Vec<HeadsetState> {
        let (tx, rx) = mpsc::channel();
        tx.send(Command::Shutdown).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        run(b, rx, move |s| sink.lock().unwrap().push(s));
        let out = seen.lock().unwrap().clone();
        out
    }

    /// The PS fixture with its ids rewritten to the headset on its cable.
    fn wired_fixture() -> String {
        FIXTURE
            .replace("\"product_id\": 4123", "\"product_id\": 1398")
            .replace("pid_101b", "pid_0576")
    }

    #[test]
    fn on_the_cable_there_is_no_link_to_ask_and_byte_9_is_zero() {
        let wired = wired_fixture();
        let mut b = FakeHidBackend::from_fixture_str(&wired).unwrap();
        let info = resolve_control_device(&b).unwrap();
        assert_eq!(info.product_id, WIRED_PRODUCT_ID);
        for r in [
            response(Param::Battery.id(), false, &[35]),
            response(Param::Sidetone.id(), false, &[8]),
            response(Param::GameChatBalance.id(), false, &[10]),
            response(Param::MicMute.id(), false, &[0]),
            response(Param::NoiseCancellation.id(), false, &[0x01, 0x04]),
            response(Param::Charging.id(), false, &[0x01]),
            response(Param::SliderFunction.id(), false, &[0x02]),
        ] {
            b.push_read(&info.id, r);
        }

        let last = run_to_completion(&b).pop().unwrap();
        assert_eq!(last.connected, Some(true));
        assert_eq!(last.battery, Some(35));
        assert_eq!(last.link_type(), "USB CABLE");
        let writes = b.writes();
        assert!(
            writes.iter().all(|w| w[10] != Param::LinkState.id()),
            "no 0x20 read"
        );
        for w in &writes {
            assert_eq!(w[9], 0x00, "byte 9 is 00 on the cable");
            assert_eq!(w[62], checksum(w), "checksum recomputed after the rewrite");
        }
    }

    #[test]
    fn the_cable_is_preferred_over_its_dongle() {
        let wired = wired_fixture();
        let body = |j: &str| {
            let start = j.find('[').unwrap() + 1;
            j[start..j.rfind(']').unwrap()].to_string()
        };
        let both = format!("{{\"collections\": [{}, {}]}}", body(FIXTURE), body(&wired));
        let b = FakeHidBackend::from_fixture_str(&both).unwrap();
        assert_eq!(
            resolve_control_device(&b).unwrap().product_id,
            WIRED_PRODUCT_ID
        );
    }

    #[test]
    fn the_active_eq_slot_is_found_through_0x60_and_its_bands_read() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        for r in [
            response(Param::LinkState.id(), false, &[0x01, 0x00]),
            response(Param::Battery.id(), false, &[49]),
            response(Param::Sidetone.id(), false, &[7]),
            response(Param::GameChatBalance.id(), false, &[10]),
            response(Param::MicMute.id(), false, &[0]),
            response(Param::NoiseCancellation.id(), false, &[0x01, 0x03]),
            response(Param::Charging.id(), false, &[0x00]),
            response(Param::SliderFunction.id(), false, &[0x00]),
            response(EQ_SLOT, false, &[0x00, 0x00, 0x01, 0x00, 0x00, 0x00]),
            response(EQ_SLOT, false, &[0x01, 0x01, 0x01, 0x01, 0x01, 0x01]),
            response(
                EQ_TABLE,
                false,
                &[
                    0x01, 0x02, 0x02, 0x00, 0x00, 0x01, 0x01, 0x02, 0x03, 0x03, 0x03,
                ],
            ),
        ] {
            b.push_read(&info.id, r);
        }
        let last = run_to_completion(&b).pop().unwrap();
        assert_eq!(
            last.eq,
            Some(EqTable {
                slot: 1,
                bands: [2, 2, 0, 0, 1, 1, 2, 3, 3, 3]
            })
        );
    }

    #[test]
    fn eq_preset_switch_uses_the_observed_writes_and_checks_the_target_slot_first() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        let table = EqTable {
            slot: 2,
            bands: [3, 3, 3, -1, -4, -4, 2, 3, 3, 3],
        };
        let payload = [2, 3, 3, 3, 0x81, 0x84, 0x84, 2, 3, 3, 3];
        for r in [
            response(EQ_TABLE, false, &payload),
            response(EQ_SLOT, false, &[0x02, 0x03, 0x01, 0x00, 0x03, 0x00]),
            response(0x61, true, &[0x00]),
            response(EQ_TABLE, true, &[0x00]),
            response(EQ_SLOT, true, &[0x00]),
            response(0x61, true, &[0x00]),
            response(0x6B, true, &[0x00]),
            response(EQ_SLOT, false, &[0x02, 0x03, 0x01, 0x01, 0x03, 0x00]),
            response(EQ_TABLE, false, &payload),
        ] {
            b.push_read(&info.id, r);
        }
        let mut s = ControlSession::open(&b).unwrap();
        let mut state = HeadsetState::default();
        apply(&mut s, Command::SelectEq(table.slot), &mut state).unwrap();
        assert_eq!(state.eq, Some(table));
        let writes = b.writes();
        let params: Vec<u8> = writes.iter().map(|w| w[10]).collect();
        assert_eq!(
            params,
            [0x15, 0x60, 0xE1, 0x95, 0xE0, 0xE1, 0xEB, 0x60, 0x15]
        );
        assert_eq!(writes[7][13], table.slot);
    }

    #[test]
    fn eq_read_checks_other_slots_when_the_written_slot_is_inactive() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        for r in [
            response(EQ_SLOT, false, &[0x02, 0, 0, 0, 0, 0]),
            response(EQ_SLOT, false, &[0x00, 0, 0, 0x01, 0, 0]),
            response(EQ_TABLE, false, &[0; 11]),
        ] {
            b.push_read(&info.id, r);
        }
        let mut s = ControlSession::open(&b).unwrap();
        let mut state = HeadsetState::default();
        read_eq(&mut s, &mut state, Some(2)).unwrap();
        assert_eq!(state.eq.unwrap().slot, 0);
    }

    #[test]
    fn a_profile_goes_to_the_tray_slot_without_a_read_first() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        for r in [
            response(0x61, true, &[0x00]),
            response(EQ_TABLE, true, &[0x00]),
            response(EQ_SLOT, true, &[0x00]),
            response(0x61, true, &[0x00]),
            response(0x6B, true, &[0x00]),
        ] {
            b.push_read(&info.id, r);
        }
        let mut s = ControlSession::open(&b).unwrap();
        let mut state = HeadsetState::default();
        let cmd = Command::ApplyProfile {
            bands: [1, 1, 2, 2, 2, -1, -1, 2, 2, 2],
            preset_id: 0x011D,
        };
        let _ = apply(&mut s, cmd, &mut state);
        let w = b.writes();
        let params: Vec<u8> = w.iter().take(5).map(|w| w[10]).collect();
        assert_eq!(params, vec![0xE1, 0x95, 0xE0, 0xE1, 0xEB]);
        // 0x60 as the vendor UI wrote it for Battlefield 6, moved to slot 8.
        assert_eq!(
            &w[2][13..19],
            &[TRAY_SLOT, TRAY_SLOT, 0x01, 0x01, 0x1D, 0x01]
        );
        assert_eq!(w[1][13], TRAY_SLOT);
    }

    #[test]
    fn a_disconnected_headset_short_circuits_the_refresh() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        b.push_read(
            &info.id,
            response(Param::LinkState.id(), false, &[0x00, 0x00]),
        );

        let states = run_to_completion(&b);
        let last = states.last().expect("at least one update");
        assert_eq!(last.connected, Some(false));
        assert_eq!(last.battery, None);
        // Link read only: the four proxied reads must be skipped.
        assert_eq!(b.writes().len(), 1);
    }

    #[test]
    fn a_full_refresh_reads_every_displayed_parameter() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        for r in [
            response(Param::LinkState.id(), false, &[0x01, 0x00]),
            response(Param::Battery.id(), false, &[49]),
            response(Param::Sidetone.id(), false, &[7]),
            response(Param::GameChatBalance.id(), false, &[10]),
            response(Param::MicMute.id(), false, &[1]),
            response(Param::NoiseCancellation.id(), false, &[0x01, 0x03]),
            response(Param::Charging.id(), false, &[0x01]),
            response(Param::SliderFunction.id(), false, &[0x03]),
        ] {
            b.push_read(&info.id, r);
        }

        let states = run_to_completion(&b);
        let last = states.last().unwrap();
        assert_eq!(last.connected, Some(true));
        assert_eq!(last.battery, Some(49));
        assert_eq!(last.sidetone, Some(7));
        assert_eq!(last.game_chat, Some(10));
        assert_eq!(last.mic_mute_hardware, Some(true));
        assert_eq!(last.charging, Some(true));
        assert_eq!(last.wheel, Some(0x03));
        assert_eq!(last.effectively_muted(), Some(true));
        assert_eq!(
            last.noise,
            Some(NoiseControl {
                mode: NoiseMode::Anc,
                anc_level: 3
            })
        );
    }

    #[test]
    fn setting_noise_writes_both_bytes_and_reads_back() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        // Link read short-circuits the rest of the refresh, so the only
        // exchanges after it are the write and its read-back.
        for r in [
            response(Param::LinkState.id(), false, &[0x00, 0x00]),
            response(Param::NoiseCancellation.id(), true, &[0x00]),
            response(Param::NoiseCancellation.id(), false, &[0x50, 0x03]),
        ] {
            b.push_read(&info.id, r);
        }

        let (tx, rx) = mpsc::channel();
        tx.send(Command::SetNoise(NoiseControl {
            mode: NoiseMode::Ambient,
            anc_level: 3,
        }))
        .unwrap();
        tx.send(Command::Shutdown).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        run(&b, rx, move |s| sink.lock().unwrap().push(s));
        let states = seen.lock().unwrap().clone();

        let writes = b.writes();
        let cmd = writes
            .iter()
            .find(|w| w[10] == 0x92)
            .expect("a noise write must reach the wire");
        assert_eq!(cmd[12], 2, "both bytes go out together");
        // Ambient carries the byte the vendor software was observed sending,
        // not the retained level.
        assert_eq!(&cmd[13..15], &[0x50, 0x01]);

        assert_eq!(
            states.last().unwrap().noise,
            Some(NoiseControl {
                mode: NoiseMode::Ambient,
                anc_level: 3
            }),
            "the state must come from the read-back, not from what was asked"
        );
    }

    #[test]
    fn a_refused_read_does_not_reach_the_screen_as_255() {
        let mut b = FakeHidBackend::from_fixture_str(FIXTURE).unwrap();
        let info = resolve_control_device(&b).unwrap();
        for r in [
            response(Param::LinkState.id(), false, &[0x01, 0x00]),
            response(Param::Battery.id(), false, &[0xFF]),
            response(Param::Sidetone.id(), false, &[0xFF]),
            response(Param::GameChatBalance.id(), false, &[0xFF]),
            response(Param::MicMute.id(), false, &[0xFF]),
            response(Param::NoiseCancellation.id(), false, &[0xFF]),
            response(Param::Charging.id(), false, &[0xFF]),
            response(Param::SliderFunction.id(), false, &[0xFF]),
        ] {
            b.push_read(&info.id, r);
        }

        let states = run_to_completion(&b);
        let last = states.last().unwrap();
        assert_eq!(last.battery, None);
        assert_eq!(last.sidetone, None);
        assert_eq!(last.noise, None);
        assert!(!last.tooltip().contains("255"), "{}", last.tooltip());
    }
}
