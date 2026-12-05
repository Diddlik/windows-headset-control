//! The device thread.
//!
//! Owns the one open [`Driver`] and is the only thing that talks to the
//! headset. The UI thread sends `Command`s and receives [`Snapshot`]s; it never
//! blocks on HID I/O, which is what keeps the tray menu responsive while an
//! exchange is in flight.
//!
//! Reconnect is handled here too: if the session dies (the dongle re-enumerates
//! on replug, and its path changes when it does) the thread re-resolves rather
//! than exiting. Which headset to open, when several are plugged in, is the
//! user's preference; the cable beats its own dongle.

use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use headset_device::{find_devices, resolve, DeviceError, HidBackend};
use headset_driver::{fresh_snapshot, is_fatal, open, plugged_in, Driver, Setting, Snapshot};
use headset_protocol::{EqTable, NoiseControl};

/// How long to sit in `listen` between polls. Events arrive on their own, so
/// this is not a polling interval for values: it is how often the thread wakes
/// to notice commands and connection changes.
const LISTEN_SLICE: Duration = Duration::from_millis(500);

/// How often to re-read everything even without an event, as a backstop
/// against a missed push.
const FULL_REFRESH: Duration = Duration::from_secs(60);

/// Consecutive silent refreshes before the tray calls the dongle unresponsive.
/// Only on a headset whose dongle answers the link read for itself.
const SILENCE_THRESHOLD: u32 = 3;

/// How soon to retry a refresh that failed without killing the session.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(2);

/// Retry interval once the dongle has been declared unresponsive. A wedged
/// dongle stays wedged until it is replugged and every attempt costs a full
/// exchange timeout.
const SILENT_RETRY: Duration = Duration::from_secs(15);

/// How often to look again at what is plugged in while the open headset is
/// away: plugging the cable in is what drops the wireless link, and a second
/// headset may be the one in use.
const LOOK_AGAIN: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    SetSidetone(u8),
    SetGameChat(u8),
    /// Both bytes of the noise state. Never one: the V3 Pro holds mode and
    /// level together, so the caller composes the whole state.
    SetNoise(NoiseControl),
    /// A value of `caps.wheel`.
    SetWheel(u8),
    /// Make an EQ slot active with the bands it already holds.
    SelectEq(u8),
    /// Store these bands in their slot and make it active.
    SetEq(EqTable),
    /// A game profile's curve, written into its own slot and made active.
    ApplyProfile {
        bands: [i8; 10],
        preset_id: u16,
    },
    /// The extra at this index of `caps.extras`.
    SetExtra {
        index: usize,
        value: u8,
    },
    /// Open the headset with this profile key, and prefer it from now on.
    SelectDevice(&'static str),
    Refresh,
    Shutdown,
}

impl Command {
    fn setting(self) -> Option<Setting> {
        Some(match self {
            Command::SetSidetone(v) => Setting::Sidetone(v),
            Command::SetGameChat(v) => Setting::GameChat(v),
            Command::SetNoise(n) => Setting::Noise(n),
            Command::SetWheel(v) => Setting::Wheel(v),
            Command::SelectEq(s) => Setting::SelectEq(s),
            Command::SetEq(t) => Setting::Eq(t),
            Command::ApplyProfile { bands, preset_id } => Setting::Profile { bands, preset_id },
            Command::SetExtra { index, value } => Setting::Extra { index, value },
            Command::SelectDevice(_) | Command::Refresh | Command::Shutdown => return None,
        })
    }
}

/// Whether what is plugged in now would open a different collection than the
/// open one: the cable has come in, or the preferred headset has appeared.
fn better_choice(backend: &dyn HidBackend, preferred: Option<&str>, open: &dyn Driver) -> bool {
    resolve(backend, preferred).is_ok_and(|f| f.info.id != open.found().info.id)
}

/// The supported headsets plugged in now.
fn devices(backend: &dyn HidBackend) -> Vec<headset_driver::DeviceEntry> {
    find_devices(backend)
        .map(|f| plugged_in(&f))
        .unwrap_or_default()
}

pub fn run<B: HidBackend, F: Fn(Snapshot)>(
    backend: &B,
    mut preferred: Option<String>,
    commands: Receiver<Command>,
    notify: F,
) {
    let mut snap = Snapshot::default();
    let mut driver: Option<Box<dyn Driver>> = None;
    let mut since_refresh = Duration::ZERO;
    // How long to wait before the next refresh, which varies with the last
    // outcome: a healthy device needs only the slow backstop, a failing one is
    // retried sooner, and a silent one is left mostly alone.
    let mut refresh_due = Duration::ZERO;
    let mut silent_reads: u32 = 0;
    let mut since_look = Duration::ZERO;

    loop {
        // (Re)open. A failure here is normal, not fatal: the dongle may be
        // unplugged, so back off and try again rather than exit.
        if driver.is_none() {
            let opened = resolve(backend, preferred.as_deref()).and_then(|f| open(backend, f));
            match opened {
                Ok(d) => {
                    // Values read through one device are not another's.
                    snap = fresh_snapshot(d.as_ref(), devices(backend));
                    driver = Some(d);
                    silent_reads = 0;
                    since_refresh = Duration::ZERO;
                    refresh_due = Duration::ZERO; // read immediately
                }
                Err(e) => {
                    tracing::debug!("no headset to open: {e}");
                    // Absent is not silent: there is no dongle to advise
                    // replugging.
                    snap = Snapshot {
                        devices: devices(backend),
                        ..Snapshot::default()
                    };
                    silent_reads = 0;
                    notify(snap.clone());
                    match commands.recv_timeout(Duration::from_secs(3)) {
                        Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                        Ok(Command::SelectDevice(key)) => preferred = Some(key.to_string()),
                        _ => {}
                    }
                    continue;
                }
            }
        }
        let Some(d) = driver.as_mut() else { continue };

        if since_refresh >= refresh_due {
            since_refresh = Duration::ZERO;
            snap.devices = devices(backend);
            match d.refresh(&mut snap) {
                Ok(()) => {
                    silent_reads = 0;
                    snap.dongle_silent = false;
                    refresh_due = FULL_REFRESH;
                    notify(snap.clone());
                }
                Err(e) if is_fatal(&e) => {
                    tracing::warn!("session lost, will re-resolve: {e}");
                    driver = None;
                    continue;
                }
                Err(e) => {
                    // Silence is the wedged-dongle signature, on a headset
                    // whose dongle answers for itself. Anything else means the
                    // device answered, so it is talking.
                    if matches!(e, DeviceError::NoResponse { .. })
                        && d.capabilities().link_answered_without_headset
                    {
                        silent_reads = silent_reads.saturating_add(1);
                        if silent_reads >= SILENCE_THRESHOLD && !snap.dongle_silent {
                            tracing::warn!(
                                "dongle answered none of the last {silent_reads} reads; \
                                 reporting it as unresponsive"
                            );
                            snap.dongle_silent = true;
                            notify(snap.clone());
                        }
                    }
                    refresh_due = if snap.dongle_silent {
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
            Ok(Command::SelectDevice(key)) => {
                preferred = Some(key.to_string());
                if better_choice(backend, preferred.as_deref(), d.as_ref()) {
                    driver = None;
                }
                continue;
            }
            Ok(Command::Refresh) => {
                since_refresh = refresh_due;
                continue;
            }
            Ok(cmd) => {
                if let Some(setting) = cmd.setting() {
                    if let Err(e) = d.apply(setting, &mut snap) {
                        if is_fatal(&e) {
                            driver = None;
                            continue;
                        }
                        tracing::warn!("command failed: {e}");
                    }
                }
                notify(snap.clone());
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }

        // While the open headset is away, look again at what is plugged in.
        if snap.connected == Some(false) {
            since_look += LISTEN_SLICE;
            if since_look >= LOOK_AGAIN {
                since_look = Duration::ZERO;
                if better_choice(backend, preferred.as_deref(), d.as_ref()) {
                    tracing::info!("another collection is the better choice; switching");
                    driver = None;
                    continue;
                }
            }
        }

        // No command pending: spend the slice listening for pushes.
        match d.listen(LISTEN_SLICE, &mut snap) {
            Ok(heard) => {
                if heard.link {
                    // A link transition invalidates everything; re-read rather
                    // than wait for individual pushes that may not come.
                    since_refresh = refresh_due;
                }
                if heard.changed {
                    notify(snap.clone());
                }
            }
            Err(e) if is_fatal(&e) => {
                driver = None;
                continue;
            }
            Err(e) => tracing::debug!("listen failed: {e}"),
        }
        since_refresh += LISTEN_SLICE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use headset_device::{resolve_control_device, FakeHidBackend, V3_PRO_WIRED};
    use headset_protocol::{checksum, NoiseMode, CONTROL_REPORT_LEN};
    use headset_protocol::{Param, EQ_SLOT, EQ_TABLE};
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
    fn run_to_completion(b: &FakeHidBackend) -> Vec<Snapshot> {
        let (tx, rx) = mpsc::channel();
        tx.send(Command::Shutdown).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        run(b, None, rx, move |s| sink.lock().unwrap().push(s));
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
        assert_eq!(info.product_id, V3_PRO_WIRED);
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
        assert_eq!(resolve_control_device(&b).unwrap().product_id, V3_PRO_WIRED);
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
        run(&b, None, rx, move |s| sink.lock().unwrap().push(s));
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
        let tip = crate::state::HeadsetState::from(last.clone()).tooltip();
        assert!(!tip.contains("255"), "{tip}");
    }
}
