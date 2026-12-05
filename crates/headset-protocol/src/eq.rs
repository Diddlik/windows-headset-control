//! The 10-band audio equalizer, stored on the headset in numbered slots.
//!
//! Established by capturing the vendor software driving our own hardware
//! (`0x0576`, 2026-12-05; see `docs/device-research.md`):
//!
//! ```text
//! 0x15[slot]  11 bytes   slot, then one byte per band, 31 Hz .. 16 kHz
//!                        band = sign-magnitude dB: bit 7 negative, bits 0-6 magnitude
//! 0x60[slot]   6 bytes   byte 0 slot, byte 3 = 01 on the active slot, else 00;
//!                        bytes 1, 2, 4, 5 not identified
//! ```
//!
//! Every preset switch and every band change was the same five writes:
//!
//! ```text
//! 0x61 = 01
//! 0x15 = slot, ten bands
//! 0x60 = the slot's 0x60 entry as read, with byte 3 = 01
//! 0x61 = 02
//! 0x6B = slot, 00 00 01 01 00 00 00 00 00 00
//! ```
//!
//! That sequence is reproduced whole. `0x61` and `0x6B` are not interpreted.

use std::ops::RangeInclusive;

use crate::error::ProtocolError;
use crate::frame::CONTROL_REPORT_LEN;
use crate::param::encode_write_payload;

/// Band table, read and written indexed by slot.
pub const EQ_TABLE: u8 = 0x15;
/// Per-slot entry whose byte 3 marks the active slot.
pub const EQ_SLOT: u8 = 0x60;
const EQ_STAGE: u8 = 0x61;
const EQ_SELECT: u8 = 0x6B;

/// Band centre frequencies, in the order they sit in the payload.
pub const BANDS_HZ: [u32; 10] = [31, 63, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];

/// The vendor UI clamped at both ends while being dragged past them, and the
/// writes carried `0x86` and `0x06`.
pub const BAND_DB_RANGE: (i8, i8) = (-6, 6);

/// Slots the vendor software reads during its connect handshake.
pub const READ_SLOTS: RangeInclusive<u8> = 0..=8;

/// Slots observed being written: the vendor UI's Standard, Game, Movie and
/// Music presets, in that order.
pub const WRITE_SLOTS: RangeInclusive<u8> = 0..=3;

const ACTIVE_BYTE: usize = 3;
const SELECT_TAIL: [u8; 10] = [0x00, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];

/// One slot of `0x15`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EqTable {
    pub slot: u8,
    /// Gain per band in dB, ordered as [`BANDS_HZ`].
    pub bands: [i8; 10],
}

impl EqTable {
    /// Decodes a `0x15` payload, or `None` when it is not eleven bytes or a band
    /// lies outside [`BAND_DB_RANGE`] — the lone `0xff` an unreachable headset
    /// answers with lands here too.
    pub fn from_payload(payload: &[u8]) -> Option<EqTable> {
        let (&slot, rest) = payload.split_first()?;
        if rest.len() != BANDS_HZ.len() {
            return None;
        }
        let mut bands = [0i8; 10];
        for (out, &b) in bands.iter_mut().zip(rest) {
            *out = decode_band(b)?;
        }
        Some(EqTable { slot, bands })
    }

    fn to_payload(self) -> [u8; 11] {
        let mut p = [0u8; 11];
        p[0] = self.slot;
        for (out, db) in p[1..].iter_mut().zip(self.bands) {
            *out = encode_band(db);
        }
        p
    }
}

fn decode_band(b: u8) -> Option<i8> {
    let mag = (b & 0x7F) as i8;
    if mag > BAND_DB_RANGE.1 {
        return None;
    }
    Some(if b & 0x80 != 0 { -mag } else { mag })
}

fn encode_band(db: i8) -> u8 {
    if db < 0 {
        0x80 | db.unsigned_abs()
    } else {
        db as u8
    }
}

/// Whether a `0x60` entry marks its slot active. `None` for anything but the
/// six bytes, `00` or `01` in byte 3, that were observed.
pub fn slot_is_active(entry: &[u8]) -> Option<bool> {
    match entry {
        [_, _, _, 0x00, _, _] => Some(false),
        [_, _, _, 0x01, _, _] => Some(true),
        _ => None,
    }
}

/// Builds the five writes that store `table` and make its slot the active one,
/// in the order they must be sent, each with the parameter its response will
/// carry.
///
/// `slot_entry` is the slot's `0x60` entry as just read from the device; it is
/// sent back with only the active byte set, as the vendor software did.
pub fn encode_eq_writes(
    table: EqTable,
    slot_entry: &[u8],
) -> Result<[(u8, [u8; CONTROL_REPORT_LEN]); 5], ProtocolError> {
    if !WRITE_SLOTS.contains(&table.slot) {
        return Err(ProtocolError::UnobservedValue {
            param: EQ_TABLE,
            byte: 0,
            value: table.slot,
        });
    }
    let (lo, hi) = BAND_DB_RANGE;
    if let Some(i) = table.bands.iter().position(|db| *db < lo || *db > hi) {
        return Err(ProtocolError::UnobservedValue {
            param: EQ_TABLE,
            byte: i + 1,
            value: encode_band(table.bands[i]),
        });
    }
    let mut entry: [u8; 6] =
        slot_entry
            .try_into()
            .map_err(|_| ProtocolError::WrongWritePayloadLen {
                param: EQ_SLOT,
                expected: 6,
                actual: slot_entry.len(),
            })?;
    if entry[0] != table.slot || slot_is_active(&entry).is_none() {
        return Err(ProtocolError::UnobservedValue {
            param: EQ_SLOT,
            byte: if entry[0] != table.slot {
                0
            } else {
                ACTIVE_BYTE
            },
            value: if entry[0] != table.slot {
                entry[0]
            } else {
                entry[ACTIVE_BYTE]
            },
        });
    }
    entry[ACTIVE_BYTE] = 0x01;
    let mut select = [0u8; 11];
    select[0] = table.slot;
    select[1..].copy_from_slice(&SELECT_TAIL);

    Ok([
        (EQ_STAGE, encode_write_payload(EQ_STAGE, &[0x01])?),
        (
            EQ_TABLE,
            encode_write_payload(EQ_TABLE, &table.to_payload())?,
        ),
        (EQ_SLOT, encode_write_payload(EQ_SLOT, &entry)?),
        (EQ_STAGE, encode_write_payload(EQ_STAGE, &[0x02])?),
        (EQ_SELECT, encode_write_payload(EQ_SELECT, &select)?),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::param::{parse, WRITE_BIT};

    fn payload_of(frame: &[u8; CONTROL_REPORT_LEN]) -> Vec<u8> {
        let n = frame[12] as usize;
        frame[13..13 + n].to_vec()
    }

    #[test]
    fn decodes_the_captured_movie_preset() {
        // Preset switch to Movie: 0x95 carried 02 03 03 03 81 84 84 02 03 03 03.
        let t = EqTable::from_payload(&[
            0x02, 0x03, 0x03, 0x03, 0x81, 0x84, 0x84, 0x02, 0x03, 0x03, 0x03,
        ])
        .unwrap();
        assert_eq!(t.slot, 2);
        assert_eq!(t.bands, [3, 3, 3, -1, -4, -4, 2, 3, 3, 3]);
    }

    #[test]
    fn the_clamped_ends_round_trip() {
        // 1 kHz dragged past both ends: 0x86 and 0x06.
        assert_eq!(decode_band(0x86), Some(-6));
        assert_eq!(decode_band(0x06), Some(6));
        assert_eq!(encode_band(-6), 0x86);
        assert_eq!(encode_band(6), 0x06);
    }

    #[test]
    fn refusal_and_out_of_range_are_not_a_table() {
        assert_eq!(EqTable::from_payload(&[0xFF]), None);
        let mut p = [0u8; 11];
        p[5] = 0x07;
        assert_eq!(EqTable::from_payload(&p), None);
    }

    #[test]
    fn active_flag_is_byte_three() {
        // Read with Game active, then with Movie active.
        assert_eq!(
            slot_is_active(&[0x01, 0x01, 0x01, 0x01, 0x01, 0x01]),
            Some(true)
        );
        assert_eq!(
            slot_is_active(&[0x01, 0x01, 0x01, 0x00, 0x01, 0x01]),
            Some(false)
        );
        assert_eq!(slot_is_active(&[0x01, 0x01, 0x01, 0x02, 0x01, 0x01]), None);
        assert_eq!(slot_is_active(&[0xFF]), None);
    }

    #[test]
    fn reproduces_the_captured_switch_to_movie() {
        let table = EqTable {
            slot: 2,
            bands: [3, 3, 3, -1, -4, -4, 2, 3, 3, 3],
        };
        // 0x60[2] as read while Game was active.
        let writes = encode_eq_writes(table, &[0x02, 0x03, 0x01, 0x00, 0x03, 0x00]).unwrap();
        let seen: Vec<(u8, Vec<u8>)> = writes
            .iter()
            .map(|(p, f)| {
                assert_eq!(f[10], p | WRITE_BIT);
                assert!(parse(f).unwrap().is_some());
                (*p, payload_of(f))
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                (0x61, vec![0x01]),
                (
                    0x15,
                    vec![0x02, 0x03, 0x03, 0x03, 0x81, 0x84, 0x84, 0x02, 0x03, 0x03, 0x03]
                ),
                (0x60, vec![0x02, 0x03, 0x01, 0x01, 0x03, 0x00]),
                (0x61, vec![0x02]),
                (
                    0x6B,
                    vec![0x02, 0x00, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
                ),
            ]
        );
    }

    #[test]
    fn refuses_what_was_not_observed() {
        let entry = [0x04, 0x00, 0x01, 0x00, 0x00, 0x00];
        let t = EqTable {
            slot: 4,
            bands: [0; 10],
        };
        assert!(encode_eq_writes(t, &entry).is_err(), "slot 4 never written");

        let t = EqTable {
            slot: 0,
            bands: [0, 0, 0, 0, 0, 7, 0, 0, 0, 0],
        };
        assert!(encode_eq_writes(t, &[0, 0, 1, 0, 0, 0]).is_err(), "+7 dB");

        let t = EqTable {
            slot: 0,
            bands: [0; 10],
        };
        assert!(
            encode_eq_writes(t, &[1, 0, 1, 0, 0, 0]).is_err(),
            "entry for another slot"
        );
        assert!(encode_eq_writes(t, &[0xFF]).is_err(), "refused read");
    }
}
