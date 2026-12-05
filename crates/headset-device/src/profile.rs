//! The devices this project supports, and how each is recognised and reached.
//!
//! A product is supported exactly when a profile here names it. A profile
//! matches on vendor id, product id **and** the control collection's shape:
//! a device whose ids match but whose collection does not is refused, and
//! nothing is written to it on the assumption that the profile applies.
//!
//! Every entry stands on its own capture evidence, named in `evidence`. A
//! profile is never added on the strength of another product's protocol:
//! issue #5 showed two Razer models differ in transport, framing, start-up
//! and power-off behaviour while sharing a vendor id and some parameter ids.

use headset_protocol::{v2pro, CONTROL_REPORT_LEN};

use crate::model::{CollectionInfo, WriteMethod};

/// The descriptor shape a profile's protocol was derived from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlShape {
    pub usage_page: u16,
    /// Including the report-ID byte.
    pub input_report_len: u16,
    /// Including the report-ID byte.
    pub output_report_len: u16,
}

/// How a device's reports are framed, which decides how the session decodes
/// what it reads and which driver speaks to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    /// One message per report, XOR checksum at byte 62. The BlackShark V3 Pro.
    RazerV3,
    /// `02 LEN` and several concatenated messages, no checksum. The
    /// BlackShark V2 Pro.
    RazerV2,
}

/// One supported model. Its dongles and its cable are one profile: they are
/// one headset reached in different ways.
pub struct DeviceProfile {
    /// Stable key for settings that belong to this headset. Never shown.
    pub key: &'static str,
    /// For messages; the UI shows the device's own product string.
    pub name: &'static str,
    pub vendor_id: u16,
    pub product_ids: &'static [u16],
    /// The headset itself on its USB cable, where it can be reached that way.
    /// Preferred over a dongle when both are present: the dongle then reports
    /// the wireless link down.
    pub wired_product_id: Option<u16>,
    pub control: ControlShape,
    /// How output reports reach the device, as the vendor software sent them.
    pub write_method: WriteMethod,
    pub protocol: Protocol,
    /// A report the device must see before it answers anything but the link
    /// read, sent once when a session opens.
    pub open_report: Option<fn() -> [u8; CONTROL_REPORT_LEN]>,
    /// The `docs/` record every fact in the profile and its driver stands on.
    pub evidence: &'static str,
}

impl std::fmt::Debug for DeviceProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceProfile")
            .field("key", &self.key)
            .field("vendor_id", &format_args!("{:#06x}", self.vendor_id))
            .field("product_ids", &self.product_ids)
            .field("protocol", &self.protocol)
            .finish()
    }
}

/// The BlackShark V3 Pro, on its cable.
pub const V3_PRO_WIRED: u16 = 0x0576;
/// The BlackShark V3 Pro's PC-variant dongle.
pub const V3_PRO_PC_DONGLE: u16 = 0x0577;
/// The BlackShark V3 Pro's PlayStation-variant dongle.
pub const V3_PRO_PS_DONGLE: u16 = 0x101B;
/// The BlackShark V2 Pro's dongle.
pub const V2_PRO_DONGLE: u16 = 0x0555;

/// Every supported model.
pub static PROFILES: &[DeviceProfile] = &[
    DeviceProfile {
        key: "razer-blackshark-v3-pro",
        name: "BlackShark V3 Pro",
        vendor_id: 0x1532,
        product_ids: &[V3_PRO_PS_DONGLE, V3_PRO_PC_DONGLE, V3_PRO_WIRED],
        wired_product_id: Some(V3_PRO_WIRED),
        control: ControlShape {
            usage_page: 0xFF14,
            input_report_len: 64,
            output_report_len: 64,
        },
        write_method: WriteMethod::SetOutputReport,
        protocol: Protocol::RazerV3,
        open_report: None,
        evidence: "docs/device-research.md",
    },
    DeviceProfile {
        key: "razer-blackshark-v2-pro",
        name: "BlackShark V2 Pro",
        vendor_id: 0x1532,
        product_ids: &[V2_PRO_DONGLE],
        wired_product_id: None,
        control: ControlShape {
            usage_page: 0xFF00,
            input_report_len: 64,
            output_report_len: 64,
        },
        write_method: WriteMethod::InterruptOut,
        protocol: Protocol::RazerV2,
        open_report: Some(v2pro::session_open_report),
        evidence: "docs/device-research-blackshark-v2-pro.md",
    },
];

/// The profile for the product `c` belongs to, if any. Ids only: the shape is
/// checked separately, so a mismatch can be reported rather than ignored.
pub fn profile_for(c: &CollectionInfo) -> Option<&'static DeviceProfile> {
    PROFILES
        .iter()
        .find(|p| p.vendor_id == c.vendor_id && p.product_ids.contains(&c.product_id))
}

/// The profile with this settings key.
pub fn profile_by_key(key: &str) -> Option<&'static DeviceProfile> {
    PROFILES.iter().find(|p| p.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_profiles_claim_the_same_product() {
        let mut seen = Vec::new();
        for p in PROFILES {
            for pid in p.product_ids {
                assert!(
                    !seen.contains(&(p.vendor_id, *pid)),
                    "{:#06x} is claimed twice",
                    pid
                );
                seen.push((p.vendor_id, *pid));
            }
        }
    }

    #[test]
    fn keys_are_unique_and_wired_ids_belong_to_their_profile() {
        for (i, p) in PROFILES.iter().enumerate() {
            assert!(PROFILES[i + 1..].iter().all(|q| q.key != p.key));
            if let Some(w) = p.wired_product_id {
                assert!(p.product_ids.contains(&w));
            }
        }
    }

    #[test]
    fn every_profile_names_its_evidence() {
        for p in PROFILES {
            assert!(p.evidence.starts_with("docs/"), "{}", p.key);
        }
    }
}
