//! The BlackShark V2 Pro, through its dongle. Evidence:
//! `docs/device-research-blackshark-v2-pro.md`, from captures by m0n0rail.
//!
//! Differs from the V3 Pro in ways that matter here:
//! - the dongle answers nothing while the headset is off, so silence means
//!   "off", not "wedged";
//! - the mic monitoring level was never seen read, so it is shown as sent;
//! - there is no game/chat balance, noise control or wheel;
//! - do not disturb, the power-saving timeout and the mic EQ mode exist.

use std::time::Duration;

use headset_device::{ControlSession, DeviceError, Found};
use headset_protocol::{v2pro, ParamFrame, ResultCode};

use crate::caps::{Access, Capabilities, Extra, ExtraKind, Level};
use crate::snapshot::Snapshot;
use crate::{Driver, Heard, Setting};

const POWER_SAVING: &[(u8, &str)] = &[
    (0, "Off"),
    (15, "15 min"),
    (30, "30 min"),
    (45, "45 min"),
    (60, "60 min"),
];

/// `0xFF` (custom) is left out: the custom curve is applied on the PC, and
/// choosing it sends nothing but the mode.
const MIC_EQ: &[(u8, &str)] = &[
    (0x00, "Default"),
    (0x01, "Mic boost"),
    (0x02, "Broadcast"),
    (0x03, "Conference"),
];

/// Indexes into [`EXTRAS`], and the parameter each one is.
const DND: usize = 0;
const POWER: usize = 1;
const EXTRA_PARAMS: [u8; 3] = [v2pro::DO_NOT_DISTURB, v2pro::POWER_SAVING, v2pro::MIC_EQ];

static EXTRAS: [Extra; 3] = [
    Extra {
        key: "do-not-disturb",
        title: "Do not disturb",
        desc: "Silence the headset's own prompts",
        kind: ExtraKind::Toggle,
        access: Access::ReadWrite,
    },
    Extra {
        key: "power-saving",
        title: "Auto power off",
        desc: "Turn off after this long idle on battery",
        kind: ExtraKind::Choice(POWER_SAVING),
        access: Access::ReadWrite,
    },
    Extra {
        key: "mic-eq",
        title: "Mic EQ",
        desc: "Microphone voice preset",
        kind: ExtraKind::Choice(MIC_EQ),
        access: Access::Sent,
    },
];

pub fn capabilities() -> Capabilities {
    Capabilities {
        link_answered_without_headset: false,
        wired: false,
        charging: false,
        mic_switch: true,
        sidetone: Some(Level {
            max: v2pro::SIDETONE_RANGE.1,
            access: Access::Sent,
        }),
        game_chat: None,
        noise: None,
        eq: None,
        wheel: None,
        extras: &EXTRAS,
        vendor_software: &["RazerAppEngine.exe", "Razer Synapse Service.exe"],
        vendor_software_name: "Synapse",
    }
}

pub struct RazerV2 {
    s: ControlSession,
    caps: Capabilities,
    found: Found,
}

impl RazerV2 {
    pub fn new(s: ControlSession) -> Self {
        let found = Found {
            info: s.info().clone(),
            profile: s.profile(),
        };
        RazerV2 {
            s,
            caps: capabilities(),
            found,
        }
    }

    fn read(&mut self, param: u8) -> Result<ParamFrame, DeviceError> {
        let req = v2pro::encode_read(param, None).expect("allowlisted");
        self.s.exchange(&req, param, false)
    }

    fn write(&mut self, param: u8, value: u8) -> Result<(), DeviceError> {
        let req = v2pro::encode_write(param, &[value]).expect("allowlisted");
        let ack = self.s.exchange(&req, param, true)?;
        match ack.value().map(|b| v2pro::result_code(param, b)) {
            Some(ResultCode::Ok) | None => Ok(()),
            Some(other) => Err(DeviceError::ProtocolMismatch(format!(
                "unrecognised write status {other:?}; not treating it as success"
            ))),
        }
    }

    fn read_into(&mut self, param: u8, snap: &mut Snapshot) -> Result<(), DeviceError> {
        let f = self.read(param)?;
        apply_frame(snap, &f);
        Ok(())
    }

    fn refresh_inner(&mut self, snap: &mut Snapshot) -> Result<(), DeviceError> {
        self.read_into(v2pro::LINK, snap)?;
        if snap.connected == Some(false) {
            return Ok(());
        }
        for p in [v2pro::BATTERY, v2pro::DO_NOT_DISTURB, v2pro::POWER_SAVING] {
            self.read_into(p, snap)?;
        }
        Ok(())
    }

    fn apply_inner(&mut self, setting: Setting, snap: &mut Snapshot) -> Result<(), DeviceError> {
        match setting {
            Setting::Sidetone(v) => {
                if v > v2pro::SIDETONE_RANGE.1 {
                    return Ok(());
                }
                // Every observed level write was preceded by `98 01`.
                self.write(v2pro::SIDETONE_ENABLE, 1)?;
                self.write(v2pro::SIDETONE, v)?;
                // Never seen read: show what was sent and acknowledged, marked.
                snap.sidetone = Some(v);
                snap.sidetone_sent = true;
                Ok(())
            }
            Setting::Extra { index, value } => {
                let Some(extra) = EXTRAS.get(index) else {
                    return Ok(());
                };
                if !extra.accepts(value) {
                    return Ok(());
                }
                let param = EXTRA_PARAMS[index];
                self.write(param, value)?;
                if extra.access == Access::ReadWrite {
                    self.read_into(param, snap)
                } else {
                    if let Some(slot) = snap.extras.get_mut(index) {
                        *slot = Some(value);
                    }
                    Ok(())
                }
            }
            // Not on this headset.
            _ => Ok(()),
        }
    }
}

/// Silence on this headset is the headset being off or out of range: the
/// dongle does not answer for itself. Reported as a dropped link, not as an
/// error and never as a wedged dongle.
fn silence_is_off(r: Result<(), DeviceError>, snap: &mut Snapshot) -> Result<(), DeviceError> {
    match r {
        Err(DeviceError::NoResponse { .. }) => {
            snap.mark_disconnected();
            Ok(())
        }
        other => other,
    }
}

impl Driver for RazerV2 {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn found(&self) -> &Found {
        &self.found
    }

    fn refresh(&mut self, snap: &mut Snapshot) -> Result<(), DeviceError> {
        let r = self.refresh_inner(snap);
        silence_is_off(r, snap)
    }

    fn apply(&mut self, setting: Setting, snap: &mut Snapshot) -> Result<(), DeviceError> {
        let r = self.apply_inner(setting, snap);
        silence_is_off(r, snap)
    }

    fn listen(&mut self, wait: Duration, snap: &mut Snapshot) -> Result<Heard, DeviceError> {
        let events = self.s.listen(wait)?;
        for e in &events {
            apply_frame(snap, e);
        }
        Ok(Heard {
            changed: !events.is_empty(),
            link: events.iter().any(|e| e.param == v2pro::LINK),
        })
    }
}

/// Folds one response or event into the snapshot. `0xFF` is a real value on
/// this device, so nothing is treated as a refusal.
pub fn apply_frame(snap: &mut Snapshot, frame: &ParamFrame) {
    let value = frame.value();
    let set_extra = |snap: &mut Snapshot, i: usize| {
        let v = value.filter(|v| EXTRAS[i].accepts(*v) || i == POWER);
        if let Some(slot) = snap.extras.get_mut(i) {
            *slot = v;
        }
    };
    match frame.param {
        v2pro::LINK => {
            if frame.payload.first() == Some(&0x01) {
                snap.connected = Some(true);
            } else {
                snap.mark_disconnected();
            }
        }
        v2pro::BATTERY => snap.battery = value.filter(|v| *v <= 100),
        v2pro::MIC_MUTE => snap.mic_mute_hardware = value.map(|v| v != 0),
        v2pro::DO_NOT_DISTURB => set_extra(snap, DND),
        // Any minute count 15..=60 was seen, not only the listed steps.
        v2pro::POWER_SAVING => set_extra(snap, POWER),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use headset_protocol::Role;

    fn frame(param: u8, payload: &[u8]) -> ParamFrame {
        ParamFrame {
            param,
            is_write: false,
            role: Role::Event,
            payload: payload.to_vec(),
        }
    }

    fn snap() -> Snapshot {
        Snapshot {
            caps: capabilities(),
            extras: vec![None; EXTRAS.len()],
            ..Snapshot::default()
        }
    }

    #[test]
    fn extras_and_their_parameters_line_up() {
        assert_eq!(EXTRAS.len(), EXTRA_PARAMS.len());
        for (i, p) in EXTRA_PARAMS.iter().enumerate() {
            let readable = v2pro::READ_ALLOWLIST.contains(p);
            assert_eq!(readable, EXTRAS[i].access == Access::ReadWrite, "{p:#04x}");
            assert!(v2pro::WRITE_ALLOWLIST.contains(p));
        }
        for (m, _) in MIC_EQ {
            assert!(v2pro::MIC_EQ_MODES.contains(m));
        }
        for (m, _) in POWER_SAVING.iter().skip(1) {
            assert!((v2pro::POWER_SAVING_MINUTES.0..=v2pro::POWER_SAVING_MINUTES.1).contains(m));
        }
    }

    #[test]
    fn events_update_dnd_power_saving_and_mute() {
        let mut s = snap();
        apply_frame(&mut s, &frame(v2pro::DO_NOT_DISTURB, &[1]));
        apply_frame(&mut s, &frame(v2pro::POWER_SAVING, &[22]));
        apply_frame(&mut s, &frame(v2pro::MIC_MUTE, &[1]));
        assert_eq!(s.extra("do-not-disturb"), Some(1));
        assert_eq!(s.extra("power-saving"), Some(22));
        assert_eq!(s.mic_mute_hardware, Some(true));
        apply_frame(&mut s, &frame(v2pro::LINK, &[0]));
        assert_eq!(s.extra("do-not-disturb"), None);
    }
}
