//! Pure protocol logic. No operating-system access.
#![forbid(unsafe_code)]

pub mod eq;
pub mod error;
pub mod frame;
pub mod noise;
pub mod param;
pub mod v2pro;

pub use eq::{
    encode_eq_writes, encode_profile_writes, library_preset, slot_is_active, EqTable,
    LibraryPreset, BANDS_HZ, BAND_DB_RANGE, EQ_SLOT, EQ_TABLE, LIBRARY, PROFILE_SLOTS, READ_SLOTS,
    TRAY_SLOT, WRITE_SLOTS,
};
pub use error::ProtocolError;
pub use frame::{ControlFrame, CONTROL_PAYLOAD_LEN, CONTROL_REPORT_ID, CONTROL_REPORT_LEN};
pub use noise::{encode_noise_write, NoiseControl, NoiseMode, ANC_LEVEL_RANGE, NOISE_PARAM};
pub use param::{
    checksum, direct, encode_read, encode_write, encode_write_payload, parse, write_payload_len,
    Param, ParamFrame, ResultCode, Role, INDEXED_READS, MAX_PAYLOAD, MULTI_BYTE_WRITES,
    READ_ALLOWLIST, WRITE_ALLOWLIST,
};
