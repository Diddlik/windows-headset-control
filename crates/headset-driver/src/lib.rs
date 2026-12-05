//! Drivers: one per protocol family, behind one trait.
//!
//! The device layer finds a supported headset and opens its control channel;
//! a driver owns everything after that: which reads make up a refresh, which
//! sequence of writes a setting takes, and what an unprompted report means. A
//! driver owns whole operations, not single parameters -- an EQ change on the
//! V3 Pro is five writes -- so nothing above it can assemble a sequence the
//! device was never seen receiving.
//!
//! What the UI shows comes from [`Capabilities`], never from product ids.

pub mod caps;
mod razer_v2;
mod razer_v3;
pub mod snapshot;

use std::time::Duration;

use headset_device::{ControlSession, DeviceError, DeviceProfile, Found, HidBackend, Protocol};
use headset_protocol::{EqTable, NoiseControl};

pub use caps::{Access, Capabilities, ChoiceCap, EqCap, Extra, ExtraKind, Level};
pub use razer_v3::WHEEL_FUNCTIONS;
pub use snapshot::{DeviceEntry, Snapshot, FALLBACK_NAME};

/// A change the user asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Sidetone(u8),
    GameChat(u8),
    /// Mode and level together: the V3 Pro holds them as one parameter, so the
    /// caller composes the whole state.
    Noise(NoiseControl),
    /// A value of `caps.wheel`.
    Wheel(u8),
    /// Make an EQ preset active with the bands it already holds.
    SelectEq(u8),
    /// Store these bands in their slot and make it active.
    Eq(EqTable),
    /// A game profile's curve, written to a slot of its own and made active.
    Profile {
        bands: [i8; 10],
        preset_id: u16,
    },
    /// The extra at this index of `caps.extras`.
    Extra {
        index: usize,
        value: u8,
    },
}

/// What a listen slice brought.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Heard {
    /// Something in the snapshot changed.
    pub changed: bool,
    /// The link went up or down: everything should be re-read.
    pub link: bool,
}

/// One open headset.
pub trait Driver {
    /// What this headset has. Fixed while it is open.
    fn capabilities(&self) -> &Capabilities;

    /// The open collection and the profile it matched.
    fn found(&self) -> &Found;

    /// Reads everything readable. A failed optional read leaves that value
    /// unknown and does not fail the refresh.
    fn refresh(&mut self, snap: &mut Snapshot) -> Result<(), DeviceError>;

    /// Writes one setting and reads it back. A setting the headset does not
    /// have, or a value it was never seen taking, is ignored, not sent.
    fn apply(&mut self, setting: Setting, snap: &mut Snapshot) -> Result<(), DeviceError>;

    /// Waits up to `wait` for unprompted reports and folds them in.
    fn listen(&mut self, wait: Duration, snap: &mut Snapshot) -> Result<Heard, DeviceError>;
}

/// Opens the headset `found` names with the driver for its protocol.
pub fn open(backend: &dyn HidBackend, found: Found) -> Result<Box<dyn Driver>, DeviceError> {
    let protocol = found.profile.protocol;
    let product_id = found.info.product_id;
    let session = ControlSession::open_found(backend, found)?;
    Ok(match protocol {
        Protocol::RazerV3 => Box::new(razer_v3::RazerV3::new(session, product_id)),
        Protocol::RazerV2 => Box::new(razer_v2::RazerV2::new(session)),
    })
}

/// What a profile's headset has when reached through `product_id`, without
/// opening it. For the CLI's listing and the panel's offscreen previews.
pub fn capabilities_of(profile: &DeviceProfile, product_id: u16) -> Capabilities {
    match profile.protocol {
        Protocol::RazerV3 => razer_v3::capabilities(product_id),
        Protocol::RazerV2 => razer_v2::capabilities(),
    }
}

/// A fresh snapshot for a just-opened headset: its capabilities and name, and
/// nothing read yet. Values read through one device are not another's.
pub fn fresh_snapshot(driver: &dyn Driver, devices: Vec<DeviceEntry>) -> Snapshot {
    let f = driver.found();
    let caps = driver.capabilities().clone();
    Snapshot {
        extras: vec![None; caps.extras.len()],
        caps,
        device_key: Some(f.profile.key),
        devices,
        device_name: f.info.product.clone(),
        product_id: Some(f.info.product_id),
        ..Snapshot::default()
    }
}

/// Every supported headset plugged in, one entry per headset: a headset on its
/// cable and through its dongle is listed once.
pub fn plugged_in(found: &[Found]) -> Vec<DeviceEntry> {
    let mut out: Vec<DeviceEntry> = Vec::new();
    for f in found {
        if !out.iter().any(|d| d.key == f.profile.key) {
            out.push(DeviceEntry {
                key: f.profile.key,
                name: f.profile.name,
            });
        }
    }
    out
}

/// Errors that mean the handle is gone rather than the device being slow.
pub fn is_fatal(e: &DeviceError) -> bool {
    matches!(
        e,
        DeviceError::DisconnectedDuringOp
            | DeviceError::DongleNotFound
            | DeviceError::AccessDenied
            | DeviceError::Os(_)
    )
}

#[cfg(test)]
mod conformance;
