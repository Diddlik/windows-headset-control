//! The BlackShark V3 Pro: PlayStation and PC dongles, and the headset on its
//! cable. Evidence: `docs/device-research.md`.
//!
//! Moved here from the tray's worker and state without changing a byte on the
//! wire: the same reads in the same order, the same write sequences, the same
//! read-back after each.

use std::time::Duration;

use headset_device::{ControlSession, DeviceError, Found, V3_PRO_PC_DONGLE, V3_PRO_WIRED};
use headset_protocol::{
    encode_eq_writes, encode_noise_write, encode_profile_writes, encode_read, encode_write,
    slot_is_active, EqTable, NoiseControl, Param, ParamFrame, ResultCode, ANC_LEVEL_RANGE,
    BANDS_HZ, BAND_DB_RANGE, EQ_SLOT, EQ_TABLE, READ_SLOTS, TRAY_SLOT, WRITE_SLOTS,
};

use crate::caps::{Access, Capabilities, ChoiceCap, EqCap, Level};
use crate::snapshot::Snapshot;
use crate::{Driver, Heard, Setting};

/// The refusal byte. A named parameter answering with it means "unavailable",
/// not the value 255.
const REFUSED: u8 = 0xFF;

/// Mic monitoring on/off. The vendor software wrote `01` here before every
/// sidetone level write.
const SIDETONE_ENABLE: u8 = 0x18;

/// Wheel functions as `(value of 0x6A, label)`, as captured on the PC dongle,
/// in the vendor software's order: Standard (game/chat balance), the three
/// audio functions, Deactivated. Each value was written by one selection in a
/// capture that changed one option at a time.
pub const WHEEL_FUNCTIONS: [(u8, &str); 5] = [
    (0x00, "Game/Chat"),
    (0x03, "BT volume"),
    (0x02, "Step scaling"),
    (0x01, "Mic monitor"),
    (0x2F, "Off"),
];

const EQ_PRESETS: [&str; 4] = ["Standard", "Game", "Movie", "Music"];

/// What the V3 Pro has, which depends on how it is reached.
pub fn capabilities(product_id: u16) -> Capabilities {
    let wired = product_id == V3_PRO_WIRED;
    let pc = matches!(product_id, V3_PRO_PC_DONGLE | V3_PRO_WIRED);
    let rw = |max| {
        Some(Level {
            max,
            access: Access::ReadWrite,
        })
    };
    Capabilities {
        link_answered_without_headset: true,
        wired,
        // Its meaning was captured on the PC variant only.
        charging: pc,
        mic_switch: true,
        sidetone: rw(15),
        game_chat: rw(20),
        noise: Some(ANC_LEVEL_RANGE.0..=ANC_LEVEL_RANGE.1),
        eq: Some(EqCap {
            presets: &EQ_PRESETS,
            writable: WRITE_SLOTS,
            bands_hz: &BANDS_HZ,
            db: BAND_DB_RANGE.0..=BAND_DB_RANGE.1,
            profiles: true,
        }),
        // Captured through the PC dongle only; never seen over the cable.
        wheel: (product_id == V3_PRO_PC_DONGLE).then_some(ChoiceCap {
            choices: &WHEEL_FUNCTIONS,
        }),
        extras: &[],
        vendor_software: &["RazerAppEngine.exe", "Razer Synapse Service.exe"],
        vendor_software_name: "Synapse",
    }
}

pub struct RazerV3 {
    s: ControlSession,
    caps: Capabilities,
    found: Found,
}

impl RazerV3 {
    pub fn new(s: ControlSession, product_id: u16) -> Self {
        let found = Found {
            info: s.info().clone(),
            profile: s.profile(),
        };
        RazerV3 {
            s,
            caps: capabilities(product_id),
            found,
        }
    }

    fn read_into(&mut self, param: Param, snap: &mut Snapshot) -> Result<(), DeviceError> {
        let req = encode_read(param.id(), None).expect("named parameters are allowlisted");
        let frame = self.s.exchange(&req, param.id(), false)?;
        apply_frame(snap, &frame);
        Ok(())
    }

    fn write(&mut self, param: u8, value: u8) -> Result<(), DeviceError> {
        let req = encode_write(param, value).expect("allowlisted");
        let ack = self.s.exchange(&req, param, true)?;
        reject_unless_ok(&ack)
    }

    fn read_eq_entry(&mut self, slot: u8) -> Result<Vec<u8>, DeviceError> {
        let req = encode_read(EQ_SLOT, Some(slot)).expect("allowlisted");
        Ok(self.s.exchange(&req, EQ_SLOT, false)?.payload)
    }

    fn read_eq_table(&mut self, slot: u8) -> Result<Option<EqTable>, DeviceError> {
        let req = encode_read(EQ_TABLE, Some(slot)).expect("allowlisted");
        let frame = self.s.exchange(&req, EQ_TABLE, false)?;
        Ok(EqTable::from_payload(&frame.payload).filter(|t| t.slot == slot))
    }

    /// Finds the active slot through `0x60` byte 3, then reads its bands.
    /// Checks `preferred` first -- the slot just written -- then the others.
    fn read_eq(&mut self, snap: &mut Snapshot, preferred: Option<u8>) -> Result<(), DeviceError> {
        snap.eq = None;
        for slot in preferred
            .into_iter()
            .chain(READ_SLOTS.filter(|&slot| Some(slot) != preferred))
        {
            let entry = self.read_eq_entry(slot)?;
            if entry.first() == Some(&slot) && slot_is_active(&entry) == Some(true) {
                snap.eq = self.read_eq_table(slot)?;
                break;
            }
        }
        Ok(())
    }

    /// The five-write sequence of `headset_protocol::eq`, then a read-back.
    fn write_eq(&mut self, table: EqTable, snap: &mut Snapshot) -> Result<(), DeviceError> {
        if !WRITE_SLOTS.contains(&table.slot) {
            return Ok(());
        }
        let entry = self.read_eq_entry(table.slot)?;
        let writes = encode_eq_writes(table, &entry)
            .map_err(|e| DeviceError::ProtocolMismatch(e.to_string()))?;
        for (param, req) in writes {
            let ack = self.s.exchange(&req, param, true)?;
            reject_unless_ok(&ack)?;
        }
        self.read_eq(snap, Some(table.slot))
    }
}

impl Driver for RazerV3 {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn found(&self) -> &Found {
        &self.found
    }

    fn refresh(&mut self, snap: &mut Snapshot) -> Result<(), DeviceError> {
        // On its cable the headset is the device itself: there is no link to
        // ask about, and the vendor software was never seen asking.
        if self.s.is_wired() {
            snap.connected = Some(true);
        } else {
            // Link first: if the headset is unreachable every other read
            // returns the refusal byte, and would have to be discarded anyway.
            self.read_into(Param::LinkState, snap)?;
        }
        if snap.connected == Some(false) {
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
            self.read_into(p, snap)?;
        }
        // The EQ comes last and alone may fail: a missing answer here must not
        // take the battery and everything above off the screen with it.
        match self.read_eq(snap, None) {
            Err(e) if crate::is_fatal(&e) => Err(e),
            Err(e) => {
                tracing::debug!("eq read failed: {e}");
                snap.eq = None;
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    fn apply(&mut self, setting: Setting, snap: &mut Snapshot) -> Result<(), DeviceError> {
        match setting {
            Setting::Sidetone(v) => {
                if v > 15 {
                    return Ok(());
                }
                self.write(SIDETONE_ENABLE, 1)?;
                self.write(Param::Sidetone.id(), v)?;
                // Read back rather than assuming: the device is the source of
                // truth.
                self.read_into(Param::Sidetone, snap)
            }
            Setting::GameChat(v) => {
                if v > 20 {
                    return Ok(());
                }
                self.write(Param::GameChatBalance.id(), v)?;
                self.read_into(Param::GameChatBalance, snap)
            }
            Setting::Wheel(v) => {
                let known = self
                    .caps
                    .wheel
                    .is_some_and(|w| w.choices.iter().any(|(x, _)| *x == v));
                if !known {
                    return Ok(());
                }
                self.write(Param::SliderFunction.id(), v)?;
                self.read_into(Param::SliderFunction, snap)
            }
            Setting::SelectEq(slot) => {
                if !WRITE_SLOTS.contains(&slot) {
                    return Ok(());
                }
                match self.read_eq_table(slot)? {
                    Some(t) => self.write_eq(t, snap),
                    None => Ok(()),
                }
            }
            Setting::Eq(table) => self.write_eq(table, snap),
            Setting::Profile { bands, preset_id } => {
                let writes = encode_profile_writes(TRAY_SLOT, bands, preset_id)
                    .map_err(|e| DeviceError::ProtocolMismatch(e.to_string()))?;
                for (param, req) in writes {
                    let ack = self.s.exchange(&req, param, true)?;
                    reject_unless_ok(&ack)?;
                }
                self.read_eq(snap, Some(TRAY_SLOT))
            }
            Setting::Noise(want) => {
                // No preamble was ever observed for this parameter, unlike
                // sidetone's 0x18. The caller composed `want` from the state it
                // holds, as the vendor software read before writing.
                let req = encode_noise_write(want)
                    .map_err(|e| DeviceError::ProtocolMismatch(e.to_string()))?;
                let ack = self.s.exchange(&req, Param::NoiseCancellation.id(), true)?;
                reject_unless_ok(&ack)?;
                self.read_into(Param::NoiseCancellation, snap)
            }
            Setting::Extra { .. } => Ok(()),
        }
    }

    fn listen(&mut self, wait: Duration, snap: &mut Snapshot) -> Result<Heard, DeviceError> {
        let events = self.s.listen(wait)?;
        for e in &events {
            apply_frame(snap, e);
        }
        Ok(Heard {
            changed: !events.is_empty(),
            link: events.iter().any(|e| e.param == Param::LinkState.id()),
        })
    }
}

/// Folds one decoded response or event into the snapshot. Both carry the same
/// parameter and payload layout, so one decoder serves both.
pub fn apply_frame(snap: &mut Snapshot, frame: &ParamFrame) {
    let value = frame.value().filter(|v| *v != REFUSED);
    match frame.param {
        id if id == Param::LinkState.id() => {
            if frame.payload.first() == Some(&0x01) {
                snap.connected = Some(true);
            } else {
                snap.mark_disconnected();
            }
        }
        id if id == Param::Battery.id() => snap.battery = value,
        id if id == Param::Sidetone.id() => snap.sidetone = value,
        id if id == Param::GameChatBalance.id() => snap.game_chat = value,
        id if id == Param::MicMute.id() => snap.mic_mute_hardware = value.map(|v| v != 0),
        // One byte only: the dongle answers a dongle-addressed read of the
        // same id with four bytes that mean something else.
        id if id == Param::Charging.id() => {
            snap.charging = match frame.payload.as_slice() {
                [0] => Some(false),
                [1] => Some(true),
                _ => None,
            }
        }
        id if id == Param::SliderFunction.id() => snap.wheel = value,
        // Both bytes or nothing: a refusal is one byte and decodes to `None`.
        id if id == Param::NoiseCancellation.id() => {
            snap.noise = NoiseControl::from_payload(&frame.payload)
        }
        // Parameters with no established meaning are ignored rather than
        // guessed at.
        _ => {}
    }
}

fn reject_unless_ok(ack: &ParamFrame) -> Result<(), DeviceError> {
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
    use headset_protocol::{NoiseMode, Role};

    fn frame(param: u8, payload: &[u8]) -> ParamFrame {
        ParamFrame {
            param,
            is_write: false,
            role: Role::Response,
            payload: payload.to_vec(),
        }
    }

    #[test]
    fn charging_is_one_byte_and_cleared_with_the_link() {
        let mut s = Snapshot::default();
        apply_frame(&mut s, &frame(Param::Charging.id(), &[0x01]));
        assert_eq!(s.charging, Some(true));
        apply_frame(&mut s, &frame(Param::Charging.id(), &[0x00]));
        assert_eq!(s.charging, Some(false));
        apply_frame(
            &mut s,
            &frame(Param::Charging.id(), &[0xFF, 0x00, 0x00, 0x2A]),
        );
        assert_eq!(
            s.charging, None,
            "the dongle's own four-byte answer is not this"
        );
        apply_frame(&mut s, &frame(Param::Charging.id(), &[0x01]));
        apply_frame(&mut s, &frame(Param::SliderFunction.id(), &[0x03]));
        apply_frame(&mut s, &frame(Param::LinkState.id(), &[0x00, 0x00]));
        assert_eq!((s.charging, s.wheel), (None, None));
    }

    #[test]
    fn a_refused_value_leaves_the_field_unknown() {
        let mut s = Snapshot::default();
        apply_frame(&mut s, &frame(Param::Battery.id(), &[0xFF]));
        assert_eq!(s.battery, None);
    }

    #[test]
    fn losing_the_link_clears_proxied_values() {
        let mut s = Snapshot::default();
        apply_frame(&mut s, &frame(Param::LinkState.id(), &[0x01]));
        apply_frame(&mut s, &frame(Param::Battery.id(), &[80]));
        apply_frame(&mut s, &frame(Param::Sidetone.id(), &[5]));
        apply_frame(&mut s, &frame(Param::NoiseCancellation.id(), &[0x01, 0x03]));
        apply_frame(&mut s, &frame(Param::LinkState.id(), &[0x00]));
        assert_eq!(s.connected, Some(false));
        assert_eq!((s.battery, s.sidetone, s.noise), (None, None, None));
    }

    #[test]
    fn regaining_the_link_does_not_invent_values() {
        let mut s = Snapshot::default();
        apply_frame(&mut s, &frame(Param::LinkState.id(), &[0x00]));
        apply_frame(&mut s, &frame(Param::LinkState.id(), &[0x01]));
        assert_eq!((s.connected, s.battery), (Some(true), None));
    }

    #[test]
    fn the_noise_state_comes_from_both_payload_bytes() {
        let mut s = Snapshot::default();
        apply_frame(&mut s, &frame(Param::NoiseCancellation.id(), &[0x01, 0x02]));
        assert_eq!(
            s.noise,
            Some(NoiseControl {
                mode: NoiseMode::Anc,
                anc_level: 2
            })
        );
        apply_frame(&mut s, &frame(Param::NoiseCancellation.id(), &[0xFF]));
        assert_eq!(s.noise, None, "a refusal is one byte");
    }

    #[test]
    fn unidentified_parameters_are_ignored() {
        let mut s = Snapshot::default();
        apply_frame(&mut s, &frame(0x77, &[0x05]));
        assert_eq!(s, Snapshot::default());
    }

    #[test]
    fn the_wheel_and_charging_follow_the_variant() {
        assert!(capabilities(V3_PRO_PC_DONGLE).wheel.is_some());
        assert!(capabilities(V3_PRO_WIRED).wheel.is_none());
        assert!(capabilities(0x101B).wheel.is_none());
        assert!(!capabilities(0x101B).charging);
        assert!(capabilities(V3_PRO_WIRED).charging && capabilities(V3_PRO_WIRED).wired);
    }

    mod on_the_wire {
        use super::super::*;
        use headset_device::{resolve_control_device, FakeHidBackend};
        use headset_protocol::{checksum, CONTROL_REPORT_LEN};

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
            let mut d = RazerV3::new(ControlSession::open(&b).unwrap(), info.product_id);
            let mut state = Snapshot::default();
            d.apply(Setting::SelectEq(table.slot), &mut state).unwrap();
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
            let mut d = RazerV3::new(ControlSession::open(&b).unwrap(), info.product_id);
            let mut state = Snapshot::default();
            d.read_eq(&mut state, Some(2)).unwrap();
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
            let mut d = RazerV3::new(ControlSession::open(&b).unwrap(), info.product_id);
            let mut state = Snapshot::default();
            let cmd = Setting::Profile {
                bands: [1, 1, 2, 2, 2, -1, -1, 2, 2, 2],
                preset_id: 0x011D,
            };
            let _ = d.apply(cmd, &mut state);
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
    }
}
