//! The tray's view of the headset. Safe Rust; no OS access.
//!
//! Nothing here is cached authoritatively. Every field is `Option`, and
//! `Unknown` is a first-class state rather than a zero standing in for one.
//! That is the whole point of the device-is-source-of-truth rule: a value we
//! have not read, or that the device refused, must not render as a number.

use std::ops::{Deref, DerefMut};

use headset_driver::Snapshot;
use headset_protocol::{EqTable, NoiseControl, NoiseMode};

/// Wheel functions of the V3 Pro's PC dongle, for the panel's labels.
pub use headset_driver::WHEEL_FUNCTIONS;

/// What a wheel function does, in the vendor software's terms: "Standard" is
/// the game/chat balance; the "audio functions" are Bluetooth volume, step
/// scaling and mic monitoring; "Deactivated" is off.
pub fn wheel_meaning(value: Option<u8>) -> &'static str {
    match value {
        Some(0x00) => "Standard: the wheel sets the game/chat balance.",
        Some(0x03) => "Audio function: the wheel sets the Bluetooth volume.",
        Some(0x02) => "Audio function: the wheel sets step scaling.",
        Some(0x01) => "Audio function: the wheel sets mic monitoring (sidetone).",
        Some(0x2F) => "Deactivated: the wheel does nothing.",
        _ => "What the wheel on the ear cup adjusts.",
    }
}

/// At or below this the tray warns once.
pub const LOW_BATTERY: u8 = 15;
/// The warning re-arms only once the battery climbs back to this, so a reading
/// that wobbles around the threshold does not raise one balloon per wobble.
const LOW_BATTERY_REARM: u8 = 20;

/// Whether to warn about the battery now. `warned` is whether the warning for
/// the current discharge has already been shown.
///
/// An unknown battery (headset off, or a refused read) changes nothing: it is
/// neither evidence of a low battery nor of a charged one.
pub fn low_battery_alert(warned: &mut bool, battery: Option<u8>) -> bool {
    match battery {
        Some(b) if b <= LOW_BATTERY && !*warned => {
            *warned = true;
            true
        }
        Some(b) if b >= LOW_BATTERY_REARM => {
            *warned = false;
            false
        }
        _ => false,
    }
}

/// The mode the noise hotkey moves to: off, ANC, ambient, and round again.
///
/// `None` for a mode byte nobody has identified: stepping "past" it would mean
/// claiming to know where it sits in the cycle.
pub fn next_noise_mode(mode: NoiseMode) -> Option<NoiseMode> {
    match mode {
        NoiseMode::Off => Some(NoiseMode::Anc),
        NoiseMode::Anc => Some(NoiseMode::Ambient),
        NoiseMode::Ambient => Some(NoiseMode::Off),
        NoiseMode::Unrecognised(_) => None,
    }
}

/// What the tray shows: the device-owned [`Snapshot`] and the two fields the
/// UI thread owns. Derefs to the snapshot, so `state.battery` reads through.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeadsetState {
    /// Everything read from the headset, and what it can do. The worker's.
    pub device: Snapshot,
    /// The Windows capture endpoint's mute, which is a separate state.
    pub mic_mute_os: Option<bool>,
    /// The Windows capture endpoint's level, 0 to 100.
    pub mic_level: Option<u8>,
    /// Whether to warn that the vendor software is running and may contend
    /// for settings. Detection **and** the user's preference combined.
    pub warn_vendor_software: bool,
}

impl Deref for HeadsetState {
    type Target = Snapshot;
    fn deref(&self) -> &Snapshot {
        &self.device
    }
}

impl DerefMut for HeadsetState {
    fn deref_mut(&mut self) -> &mut Snapshot {
        &mut self.device
    }
}

impl From<Snapshot> for HeadsetState {
    fn from(device: Snapshot) -> Self {
        HeadsetState {
            device,
            ..Default::default()
        }
    }
}

impl HeadsetState {
    /// Takes the worker's snapshot, leaving the UI-owned fields alone.
    ///
    /// State has two owners and they must not overwrite each other: replacing
    /// the whole struct silently reverted the user's Synapse-warning choice
    /// and the OS mute.
    pub fn apply_device_snapshot(&mut self, from: &Snapshot) {
        self.device = from.clone();
    }

    /// This state as the panel should draw it while a noise write is in flight.
    ///
    /// The device is still the source of truth -- this does not touch `self`,
    /// and the read-back that follows every write is what finally decides. A
    /// pending write against an unknown state is ignored: there is nothing to
    /// preview against, and the device may refuse the write outright.
    pub fn with_pending_noise(&self, pending: Option<NoiseControl>) -> HeadsetState {
        let mut out = self.clone();
        if self.noise.is_some() {
            if let Some(p) = pending {
                out.noise = Some(p);
            }
        }
        out
    }

    /// This state with an EQ write that has not been confirmed yet, drawn the
    /// same way as [`Self::with_pending_noise`].
    pub fn with_pending_eq(&self, pending: Option<EqTable>) -> HeadsetState {
        let mut out = self.clone();
        if self.eq.is_some() && pending.is_some() {
            out.eq = pending;
        }
        out
    }

    /// Audio is silenced if either mute is set, so the tray reports the union.
    pub fn effectively_muted(&self) -> Option<bool> {
        match (self.mic_mute_hardware, self.mic_mute_os) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(false) || b.unwrap_or(false)),
        }
    }

    pub fn tooltip(&self) -> String {
        let mut s = self.device_name();
        if self.caps.wired {
            s.push_str(" (USB cable)");
        }
        if self.dongle_silent {
            s.push_str(" - dongle not responding; unplug it and plug it back in");
            return s;
        }
        match (self.connected, self.battery) {
            (Some(false), _) => s.push_str(" - off"),
            (_, Some(b)) => s.push_str(&format!(" - battery {b}%")),
            (_, None) => s.push_str(" - battery unknown"),
        }
        if self.charging == Some(true) && self.caps.charging {
            s.push_str(" - charging");
        }
        if self.effectively_muted() == Some(true) {
            s.push_str(" - mic muted");
        }
        if self.warn_vendor_software {
            s.push_str(&format!(
                "\n{} is running and may change settings",
                self.caps.vendor_software_name
            ));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use headset_driver::Capabilities;

    fn with(f: impl FnOnce(&mut Snapshot)) -> HeadsetState {
        let mut s = HeadsetState::default();
        f(&mut s.device);
        s
    }

    #[test]
    fn charging_shows_only_where_its_meaning_was_captured() {
        let mut s = with(|d| {
            d.connected = Some(true);
            d.battery = Some(40);
            d.charging = Some(true);
        });
        assert!(!s.tooltip().contains("charging"));
        s.caps.charging = true;
        assert!(s.tooltip().contains("charging"));
    }

    #[test]
    fn the_noise_hotkey_cycles_known_modes_only() {
        let mut m = NoiseMode::Off;
        for want in [NoiseMode::Anc, NoiseMode::Ambient, NoiseMode::Off] {
            m = next_noise_mode(m).unwrap();
            assert_eq!(m, want);
        }
        assert_eq!(next_noise_mode(NoiseMode::Unrecognised(0x33)), None);
    }

    #[test]
    fn low_battery_warns_once_per_discharge() {
        let mut warned = false;
        assert!(!low_battery_alert(&mut warned, Some(40)));
        assert!(low_battery_alert(&mut warned, Some(15)), "crossing warns");
        assert!(!low_battery_alert(&mut warned, Some(14)), "only once");
        assert!(
            !low_battery_alert(&mut warned, Some(16)),
            "wobble is not a recharge"
        );
        assert!(!low_battery_alert(&mut warned, Some(15)));
        assert!(
            !low_battery_alert(&mut warned, None),
            "unknown changes nothing"
        );
        assert!(warned);
        assert!(!low_battery_alert(&mut warned, Some(80)));
        assert!(
            low_battery_alert(&mut warned, Some(10)),
            "re-armed by charging"
        );
    }

    #[test]
    fn a_silent_dongle_tooltip_names_the_remedy() {
        let tip = with(|d| d.dongle_silent = true).tooltip();
        assert!(tip.contains("plug it back in"), "{tip}");
        assert!(!tip.contains("battery unknown"), "{tip}");
        assert!(tip.len() <= 127, "szTip limit: {}", tip.len());
    }

    #[test]
    fn either_mute_source_counts_as_muted() {
        let mut s = HeadsetState::default();
        assert_eq!(s.effectively_muted(), None);
        s.mic_mute_hardware = Some(false);
        s.mic_mute_os = Some(false);
        assert_eq!(s.effectively_muted(), Some(false));
        s.mic_mute_os = Some(true);
        assert_eq!(s.effectively_muted(), Some(true));
        s.mic_mute_os = Some(false);
        s.mic_mute_hardware = Some(true);
        assert_eq!(s.effectively_muted(), Some(true));
    }

    #[test]
    fn tooltip_says_off_rather_than_showing_a_stale_battery() {
        let mut s = with(|d| d.battery = Some(52));
        s.mark_disconnected();
        let t = s.tooltip();
        assert!(t.contains("off") && !t.contains("52"), "{t}");
    }

    #[test]
    fn tooltip_stays_within_the_windows_limit() {
        let mut s = with(|d| {
            d.device_name = Some("Razer BlackShark V3 Pro PS HID".into());
            d.connected = Some(true);
            d.battery = Some(100);
            d.mic_mute_hardware = Some(true);
            d.caps = headset_driver::Capabilities {
                vendor_software_name: "Synapse",
                ..Capabilities::default()
            };
        });
        s.warn_vendor_software = true;
        assert!(s.tooltip().chars().count() < 128, "{}", s.tooltip());
        assert!(s.tooltip().contains("Synapse"));
    }

    #[test]
    fn a_device_snapshot_does_not_clobber_ui_owned_fields() {
        let mut ui = HeadsetState {
            warn_vendor_software: false,
            mic_mute_os: Some(true),
            ..with(|d| d.battery = Some(10))
        };
        let from_worker = Snapshot {
            battery: Some(54),
            connected: Some(true),
            dongle_silent: true,
            ..Default::default()
        };
        ui.apply_device_snapshot(&from_worker);
        assert_eq!((ui.battery, ui.connected), (Some(54), Some(true)));
        assert!(ui.dongle_silent);
        assert!(!ui.warn_vendor_software);
        assert_eq!(ui.mic_mute_os, Some(true));
    }

    #[test]
    fn the_device_name_comes_from_the_descriptor_not_a_hardcoded_model() {
        let s = with(|d| d.device_name = Some("BlackShark V3 Pro PS HID".into()));
        assert_eq!(s.device_name(), "BlackShark V3 Pro PS");
        let s = with(|d| d.device_name = Some("Razer BlackShark V2 Pro".into()));
        assert_eq!(s.device_name(), "BlackShark V2 Pro");
        assert_eq!(HeadsetState::default().device_name(), "Headset");
    }

    #[test]
    fn a_pending_noise_write_is_shown_until_the_device_answers() {
        let s = with(|d| {
            d.noise = Some(NoiseControl {
                mode: NoiseMode::Anc,
                anc_level: 3,
            })
        });
        let asked = NoiseControl {
            mode: NoiseMode::Ambient,
            anc_level: 3,
        };
        assert_eq!(s.with_pending_noise(Some(asked)).noise, Some(asked));
        assert_eq!(s.noise.map(|n| n.mode), Some(NoiseMode::Anc));
        assert_eq!(s.with_pending_noise(None), s);
        // Nothing read: nothing to preview against.
        assert_eq!(
            HeadsetState::default()
                .with_pending_noise(Some(asked))
                .noise,
            None
        );
    }
}
