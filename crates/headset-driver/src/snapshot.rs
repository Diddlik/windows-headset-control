//! The device-owned half of what the tray shows.
//!
//! Nothing here is cached authoritatively. Every value is `Option`, and
//! unknown is a first-class state rather than a zero standing in for one: a
//! value not read, or one the device refused, must not render as a number.

use headset_protocol::{EqTable, NoiseControl};

use crate::caps::Capabilities;

/// Shown before the device has been identified, and if its product string is
/// missing. Deliberately generic rather than a guessed model number.
pub const FALLBACK_NAME: &str = "Headset";

/// A supported headset that is plugged in, for switching between them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceEntry {
    /// The profile's settings key.
    pub key: &'static str,
    pub name: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// What the connected headset has. Default (nothing) until one is open.
    pub caps: Capabilities,
    /// The open headset's profile key.
    pub device_key: Option<&'static str>,
    /// Every supported headset plugged in, the open one included.
    pub devices: Vec<DeviceEntry>,
    /// The HID product string, as reported by the device.
    pub device_name: Option<String>,
    /// The USB product id of the collection in use.
    pub product_id: Option<u16>,
    /// `None` until the link has been read at least once.
    pub connected: Option<bool>,
    pub battery: Option<u8>,
    pub charging: Option<bool>,
    pub sidetone: Option<u8>,
    /// `sidetone` is the value sent, not one read back. See `Access::Sent`.
    pub sidetone_sent: bool,
    pub game_chat: Option<u8>,
    /// Mode and ANC level, which the V3 Pro holds as one two-byte parameter.
    pub noise: Option<NoiseControl>,
    /// The headset's hardware mute switch.
    pub mic_mute_hardware: Option<bool>,
    /// What the wheel drives: a value of `caps.wheel`.
    pub wheel: Option<u8>,
    /// The active EQ slot and its bands.
    pub eq: Option<EqTable>,
    /// One value per `caps.extras`, in order.
    pub extras: Vec<Option<u8>>,
    /// The control channel opened but the dongle answered nothing, on a device
    /// whose dongle answers for itself. The remedy is a replug.
    pub dongle_silent: bool,
}

impl Snapshot {
    /// A dropped link invalidates everything proxied through it. Leaving stale
    /// numbers on screen would be worse than a gap.
    pub fn mark_disconnected(&mut self) {
        self.connected = Some(false);
        self.battery = None;
        self.charging = None;
        self.sidetone = None;
        self.sidetone_sent = false;
        self.game_chat = None;
        self.noise = None;
        self.mic_mute_hardware = None;
        self.wheel = None;
        self.eq = None;
        self.extras.iter_mut().for_each(|v| *v = None);
    }

    /// Display name for the header: the descriptor's product string without
    /// the " HID" the V3 Pro's carries and the "Razer " the V2 Pro's carries.
    pub fn device_name(&self) -> String {
        match &self.device_name {
            Some(n) => {
                let n = n.trim().trim_end_matches(" HID").trim();
                n.strip_prefix("Razer ").unwrap_or(n).trim().to_string()
            }
            None => FALLBACK_NAME.to_string(),
        }
    }

    /// How the headset is reached, for the status line. "2.4 GHZ" is a stated
    /// assumption about the dongle, not a reading.
    pub fn link_type(&self) -> &'static str {
        if self.caps.wired {
            "USB CABLE"
        } else {
            "2.4 GHZ"
        }
    }

    /// The value of the extra with this key, if it exists and is known.
    pub fn extra(&self, key: &str) -> Option<u8> {
        let i = self.caps.extras.iter().position(|e| e.key == key)?;
        self.extras.get(i).copied().flatten()
    }
}
