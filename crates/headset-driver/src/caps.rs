//! What a headset can do, as data the UI renders from.
//!
//! The panel, the main window and the CLI decide what to show from these, not
//! from product ids: a feature whose capability is `None` is left out
//! entirely, rather than drawn greyed. Greyed means "exists, but not readable
//! right now"; a headset without the feature has nothing to show for it.

use std::ops::RangeInclusive;

/// Whether a setting's value can be confirmed from the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Read, written, and read back after every write.
    ReadWrite,
    /// Written, but never seen read back. The UI shows the value it sent,
    /// marked as sent, rather than claiming the device confirmed it.
    Sent,
}

/// A level set with a slider, `0..=max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub max: u8,
    pub access: Access,
}

/// The headset's equalizer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EqCap {
    /// The presets the user picks between, by slot.
    pub presets: &'static [&'static str],
    /// Slots whose bands may be written.
    pub writable: RangeInclusive<u8>,
    pub bands_hz: &'static [u32],
    pub db: RangeInclusive<i8>,
    /// Whether game-profile curves can be written to a slot of their own.
    pub profiles: bool,
}

/// One choice of a [`ChoiceCap`]: the value on the wire, and its label.
pub type Choice = (u8, &'static str);

/// A setting with a fixed set of values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChoiceCap {
    pub choices: &'static [Choice],
}

/// How an extra setting is controlled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraKind {
    /// `0` off, `1` on.
    Toggle,
    Choice(&'static [Choice]),
}

/// A simple setting a device has and others do not. Lets a new device add a
/// toggle or a choice without a new widget: the panel and the main window list
/// extras generically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extra {
    /// Stable, for the CLI and settings.
    pub key: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub kind: ExtraKind,
    pub access: Access,
}

impl Extra {
    /// Whether `value` is one this setting takes.
    pub fn accepts(&self, value: u8) -> bool {
        match self.kind {
            ExtraKind::Toggle => value <= 1,
            ExtraKind::Choice(c) => c.iter().any(|(v, _)| *v == value),
        }
    }

    /// The label for `value`, if it is one of the choices.
    pub fn label(&self, value: u8) -> Option<&'static str> {
        match self.kind {
            ExtraKind::Toggle => Some(if value == 0 { "Off" } else { "On" }),
            ExtraKind::Choice(c) => c.iter().find(|(v, _)| *v == value).map(|(_, l)| *l),
        }
    }
}

/// Everything the UI needs to know about what the connected headset has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Whether the dongle answers the link read while the headset is off. If
    /// it does, silence means a wedged dongle; if not, a headset that is off.
    pub link_answered_without_headset: bool,
    /// Reached over its USB cable rather than a dongle.
    pub wired: bool,
    /// The charging flag has an established meaning on this device.
    pub charging: bool,
    /// The hardware mic switch is reported.
    pub mic_switch: bool,
    pub sidetone: Option<Level>,
    /// The game/chat balance; the middle of the range is balanced, low is game.
    pub game_chat: Option<Level>,
    /// Off, ANC with a level, and ambient.
    pub noise: Option<RangeInclusive<u8>>,
    pub eq: Option<EqCap>,
    /// What the wheel on the ear cup drives.
    pub wheel: Option<ChoiceCap>,
    pub extras: &'static [Extra],
    /// Process names of the vendor software that contends for the settings.
    pub vendor_software: &'static [&'static str],
    /// The vendor software's name, for the warning.
    pub vendor_software_name: &'static str,
}

impl Default for Capabilities {
    /// No device: nothing to show.
    fn default() -> Self {
        Capabilities {
            link_answered_without_headset: true,
            wired: false,
            charging: false,
            mic_switch: false,
            sidetone: None,
            game_chat: None,
            noise: None,
            eq: None,
            wheel: None,
            extras: &[],
            vendor_software: &[],
            vendor_software_name: "",
        }
    }
}
