//! `get`, `set`, `param`, and `watch`.
//!
//! Everything here goes through `ControlSession`, so device resolution and
//! request/response correlation are solved once, below this layer.

use std::time::Duration;

use anyhow::{bail, Result};
use headset_device::{ControlSession, HidBackend};
use headset_protocol::{
    encode_eq_writes, encode_noise_write, encode_profile_writes, encode_read, encode_write,
    library_preset, slot_is_active, write_payload_len, EqTable, NoiseControl, NoiseMode, Param,
    ParamFrame, ResultCode, ANC_LEVEL_RANGE, BANDS_HZ, BAND_DB_RANGE, EQ_SLOT, EQ_TABLE,
    INDEXED_READS, LIBRARY, NOISE_PARAM, READ_ALLOWLIST, READ_SLOTS, TRAY_SLOT, WRITE_ALLOWLIST,
    WRITE_SLOTS,
};
use serde_json::json;

use crate::cli::{
    EqArgs, GetArgs, NoiseArgs, NoiseModeArg, ParamAction, ParamArgs, SetArgs, WatchArgs,
};
use crate::render::json::SCHEMA_VERSION;

/// Sidetone writes are preceded by `0x18 = 01`, which is what the vendor
/// software was observed doing before every level write. Reproducing the
/// observed sequence is the only behaviour we can defend; sending the level
/// alone was never seen on the wire.
const SIDETONE_ENABLE: u8 = 0x18;

/// Opens the headset for the commands below, which speak the BlackShark V3
/// Pro's protocol by parameter id. Another headset is refused before anything
/// is sent: the same id can mean something else there, or nothing.
fn open_v3(backend: &dyn HidBackend) -> Result<ControlSession> {
    let found = headset_device::resolve(backend, crate::preferred_device().as_deref())?;
    if found.profile.protocol != headset_device::Protocol::RazerV3 {
        bail!(
            "this command speaks the BlackShark V3 Pro's protocol; the headset found is              the {}. Use `headsetctl status` and `headsetctl apply` instead.",
            found.profile.name
        );
    }
    Ok(ControlSession::open_found(backend, found)?)
}

fn hex_list(ids: &[u8]) -> String {
    ids.iter()
        .map(|i| format!("{i:#04x}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn lookup(name: &str) -> Result<Param> {
    Param::from_name(name).ok_or_else(|| {
        let names = Param::ALL
            .iter()
            .map(|p| p.name())
            .collect::<Vec<_>>()
            .join(", ");
        anyhow::anyhow!("unknown parameter `{name}`; known parameters are: {names}")
    })
}

/// Whether a read came back refused.
///
/// The dongle answers a read of a headset-proxied parameter with the same
/// `0xff` it uses to refuse a write when the headset is not reachable. Observed
/// directly: with the headset powered off, `link` reported `00 00` while every
/// other parameter returned a lone `0xff` in the same session.
///
/// Only applied to named parameters. The raw `param get` path prints whatever
/// byte arrived, because an unidentified parameter might legitimately hold
/// `0xff` and this project does not guess.
fn looks_refused(param: Param, frame: &ParamFrame) -> bool {
    param != Param::LinkState && frame.value() == Some(0xFF)
}

/// `true` when the headset is reachable over the wireless link.
fn link_is_up(frame: &ParamFrame) -> bool {
    frame.payload.first() == Some(&0x01)
}

pub fn run_get(backend: &dyn HidBackend, args: &GetArgs, as_json: bool) -> Result<String> {
    let param = lookup(&args.name)?;
    let mut session = open_v3(backend)?;
    let request = encode_read(param.id(), None)?;
    let frame = session.exchange(&request, param.id(), false)?;

    // Only pay for the extra exchange when something is actually wrong: a
    // healthy read costs one round trip, and the link is consulted purely to
    // explain a refusal.
    let link_up = if looks_refused(param, &frame) {
        let probe = encode_read(Param::LinkState.id(), None)?;
        session
            .exchange(&probe, Param::LinkState.id(), false)
            .ok()
            .map(|f| link_is_up(&f))
    } else {
        None
    };

    let refused = looks_refused(param, &frame);

    Ok(if as_json {
        serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "parameter": param.name(),
            "id": format!("{:#04x}", param.id()),
            // Null rather than 255 when refused: 255 is not a battery level,
            // and emitting it would put a wrong number into a machine-readable
            // contract.
            "value": if refused { None } else { frame.value() },
            "available": !refused,
            "headset_connected": link_up,
            "payload_hex": frame.hex_payload(),
            "wrote_to_device": true,
        }))
        .expect("serialization cannot fail")
    } else if refused {
        match link_up {
            Some(false) => format!(
                "{}: unavailable - the headset is powered off or out of range\n",
                param.name()
            ),
            _ => format!(
                "{}: unavailable - the device returned the refusal byte 0xff\n",
                param.name()
            ),
        }
    } else {
        match frame.value() {
            Some(v) => format!("{}: {v}\n", param.name()),
            // Multi-byte parameters such as link state have no single value.
            None if param == Param::LinkState => format!(
                "{}: {}\n",
                param.name(),
                if link_is_up(&frame) {
                    "connected"
                } else {
                    "not connected"
                }
            ),
            None if param == Param::NoiseCancellation => {
                match NoiseControl::from_payload(&frame.payload) {
                    Some(c) => format!("{}: {}\n", param.name(), c.describe()),
                    None => format!("{}: {}\n", param.name(), frame.hex_payload()),
                }
            }
            None => format!("{}: {}\n", param.name(), frame.hex_payload()),
        }
    })
}

pub fn run_set(backend: &dyn HidBackend, args: &SetArgs, as_json: bool) -> Result<String> {
    let param = lookup(&args.name)?;
    if param == Param::NoiseCancellation {
        bail!(
            "`noise-cancellation` holds a mode and a level in two bytes that the device was \
             only ever seen written together, so a single value cannot express it. Use \
             `headsetctl noise --mode <off|anc|ambient> --level <1-4>`."
        );
    }
    if !param.is_writable() {
        bail!(
            "`{}` is read-only: no write for it was ever observed on the wire, so this \
             project has no command to send",
            param.name()
        );
    }
    if let Some((lo, hi)) = param.range() {
        if args.value < lo || args.value > hi {
            bail!(
                "{} accepts {lo}..={hi}; {} is outside the range observed on this hardware",
                param.name(),
                args.value
            );
        }
    }

    let mut session = open_v3(backend)?;

    if param == Param::Sidetone {
        let enable = encode_write(SIDETONE_ENABLE, 1)?;
        let ack = session.exchange(&enable, SIDETONE_ENABLE, true)?;
        check_result(&ack, "sidetone enable")?;
    }

    let request = encode_write(param.id(), args.value)?;
    let ack = session.exchange(&request, param.id(), true)?;
    check_result(&ack, param.name())?;

    // Device is the source of truth: a successful write is not evidence that
    // the value changed. Read it back and report what the device actually holds.
    let verify = encode_read(param.id(), None)?;
    let now = session.exchange(&verify, param.id(), false)?;
    let readback = now.value();

    Ok(if as_json {
        serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "parameter": param.name(),
            "id": format!("{:#04x}", param.id()),
            "requested": args.value,
            "readback": readback,
            "applied": readback == Some(args.value),
            "wrote_to_device": true,
        }))
        .expect("serialization cannot fail")
    } else {
        match readback {
            Some(v) if v == args.value => format!("{}: {v}\n", param.name()),
            Some(v) => format!(
                "{}: wrote {} but the device reports {v}\n",
                param.name(),
                args.value
            ),
            None => format!(
                "{}: wrote {}; read-back returned {}\n",
                param.name(),
                args.value,
                now.hex_payload()
            ),
        }
    })
}

fn mode_of(arg: NoiseModeArg) -> NoiseMode {
    match arg {
        NoiseModeArg::Off => NoiseMode::Off,
        NoiseModeArg::Anc => NoiseMode::Anc,
        NoiseModeArg::Ambient => NoiseMode::Ambient,
    }
}

/// Show or change noise cancellation.
///
/// Mode and level live in one two-byte parameter, so every change is a
/// read-modify-write: whichever field the caller left out is taken from the
/// device and sent back unchanged. That is what the vendor software was
/// observed doing, and writing one byte without the other would clobber it.
pub fn run_noise(backend: &dyn HidBackend, args: &NoiseArgs, as_json: bool) -> Result<String> {
    // Checked before the device is opened: a level never seen on the wire must
    // not be sent, and nothing about the current state changes that.
    let (lo, hi) = ANC_LEVEL_RANGE;
    if let Some(level) = args.level {
        if level < lo || level > hi {
            bail!(
                "anc level accepts {lo}..={hi}; {level} was never observed on this hardware, \
                 so there is no evidence for what the device would do with it"
            );
        }
    }

    let mut session = open_v3(backend)?;
    let read = encode_read(NOISE_PARAM, None)?;
    let frame = session.exchange(&read, NOISE_PARAM, false)?;

    let Some(current) = NoiseControl::from_payload(&frame.payload) else {
        // Same refusal the other proxied parameters give when the headset is
        // unreachable. Consult the link only to explain it.
        let probe = encode_read(Param::LinkState.id(), None)?;
        let link_up = session
            .exchange(&probe, Param::LinkState.id(), false)
            .ok()
            .map(|f| link_is_up(&f));
        return Ok(render_noise(&frame, None, link_up, None, as_json));
    };

    if args.mode.is_none() && args.level.is_none() {
        return Ok(render_noise(&frame, Some(current), None, None, as_json));
    }

    let desired = NoiseControl {
        mode: args.mode.map_or(current.mode, mode_of),
        anc_level: args.level.unwrap_or(current.anc_level),
    };
    let request = encode_noise_write(desired)?;
    let ack = session.exchange(&request, NOISE_PARAM, true)?;
    check_result(&ack, "noise-cancellation")?;

    // Device is the source of truth: a successful write is not evidence that
    // the value changed.
    let verify = encode_read(NOISE_PARAM, None)?;
    let now = session.exchange(&verify, NOISE_PARAM, false)?;
    let readback = NoiseControl::from_payload(&now.payload);

    Ok(render_noise(&now, readback, None, Some(desired), as_json))
}

/// Renders a noise-control state, whether it was just read or just written.
///
/// `requested` is present only after a write, and is what makes the difference
/// between "this is the state" and "this is the state despite what was asked".
fn render_noise(
    frame: &ParamFrame,
    state: Option<NoiseControl>,
    link_up: Option<bool>,
    requested: Option<NoiseControl>,
    as_json: bool,
) -> String {
    let name = Param::NoiseCancellation.name();
    if as_json {
        return serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "parameter": name,
            "id": format!("{:#04x}", NOISE_PARAM),
            // Null rather than a guess: an unrecognised mode byte has no name,
            // and a refused read has no state at all.
            "mode": state.and_then(|s| s.mode.name()),
            "mode_byte": state.map(|s| format!("{:#04x}", s.mode.to_byte())),
            "anc_level": state.map(|s| s.anc_level),
            "available": state.is_some(),
            "headset_connected": link_up,
            "requested_mode": requested.and_then(|r| r.mode.name()),
            "requested_anc_level": requested.map(|r| r.anc_level),
            "applied": requested.map(|r| state == Some(r)),
            "payload_hex": frame.hex_payload(),
            "wrote_to_device": true,
        }))
        .expect("serialization cannot fail");
    }

    match (state, requested) {
        (None, _) => match link_up {
            Some(false) => {
                format!("{name}: unavailable - the headset is powered off or out of range\n")
            }
            _ => format!(
                "{name}: unavailable - the device answered with {}\n",
                frame.hex_payload()
            ),
        },
        (Some(now), Some(asked)) if now != asked => format!(
            "{name}: wrote {} but the device reports {}\n",
            asked.describe(),
            now.describe()
        ),
        (Some(now), _) => format!("{name}: {}\n", now.describe()),
    }
}

/// Preset names as the vendor UI labels slots 0-3. Higher slots were read but
/// never selected, so they are shown by number only.
const SLOT_NAMES: [&str; 4] = ["standard", "game", "movie", "music"];

fn slot_name(slot: u8) -> Option<&'static str> {
    SLOT_NAMES.get(slot as usize).copied()
}

/// One slot as read: its table and whether `0x60` marks it active. Either is
/// `None` when the device refused or answered with something unobserved.
struct EqSlot {
    slot: u8,
    table: Option<EqTable>,
    active: Option<bool>,
}

fn read_eq_slot(session: &mut ControlSession, slot: u8) -> Result<(EqSlot, Vec<u8>)> {
    let t = session.exchange(&encode_read(EQ_TABLE, Some(slot))?, EQ_TABLE, false)?;
    let e = session.exchange(&encode_read(EQ_SLOT, Some(slot))?, EQ_SLOT, false)?;
    let table = EqTable::from_payload(&t.payload).filter(|t| t.slot == slot);
    let active = slot_is_active(&e.payload).filter(|_| e.payload[0] == slot);
    Ok((
        EqSlot {
            slot,
            table,
            active,
        },
        e.payload,
    ))
}

/// Show the EQ slots, or make one active, optionally with new bands.
///
/// A write is the five-frame sequence the vendor software sent for every preset
/// switch and band change; see `headset_protocol::eq`.
pub fn run_eq(backend: &dyn HidBackend, args: &EqArgs, as_json: bool) -> Result<String> {
    if args.library {
        return Ok(render_library(as_json));
    }
    if let Some(name) = &args.preset {
        return run_eq_preset(backend, name, as_json);
    }
    if let Some(slot) = args.slot {
        if !WRITE_SLOTS.contains(&slot) {
            bail!(
                "only slots {}..={} were observed being written; {slot} was not",
                WRITE_SLOTS.start(),
                WRITE_SLOTS.end()
            );
        }
    }
    let (lo, hi) = BAND_DB_RANGE;
    if let Some(bands) = &args.bands {
        if bands.len() != BANDS_HZ.len() {
            bail!(
                "--bands takes {} values, got {}",
                BANDS_HZ.len(),
                bands.len()
            );
        }
        if let Some(db) = bands.iter().find(|db| **db < lo || **db > hi) {
            bail!("band gains accept {lo}..={hi} dB; {db} was never observed");
        }
    }

    let mut session = open_v3(backend)?;
    let Some(slot) = args.slot else {
        let mut slots = Vec::new();
        for s in READ_SLOTS {
            slots.push(read_eq_slot(&mut session, s)?.0);
        }
        return Ok(render_eq(&slots, None, as_json));
    };

    let (current, entry) = read_eq_slot(&mut session, slot)?;
    let Some(table) = current.table else {
        bail!("the headset did not return slot {slot}'s EQ; it may be powered off or out of range");
    };
    let desired = EqTable {
        slot,
        bands: args
            .bands
            .as_deref()
            .map_or(table.bands, |b| b.try_into().expect("length checked above")),
    };
    for (param, frame) in encode_eq_writes(desired, &entry)? {
        let ack = session.exchange(&frame, param, true)?;
        check_result(&ack, "eq")?;
    }

    let (now, _) = read_eq_slot(&mut session, slot)?;
    Ok(render_eq(&[now], Some(desired), as_json))
}

/// Writes a library curve into slot 8, the five frames the vendor UI sent for
/// its own library slots; see `headset_protocol::encode_profile_writes`.
fn run_eq_preset(backend: &dyn HidBackend, name: &str, as_json: bool) -> Result<String> {
    let Some(preset) = library_preset(name) else {
        let known: Vec<_> = LIBRARY.iter().map(|p| p.key).collect();
        bail!(
            "unknown preset `{name}`; known presets are: {}",
            known.join(", ")
        );
    };
    let mut session = open_v3(backend)?;
    for (param, frame) in encode_profile_writes(TRAY_SLOT, preset.bands, preset.id)? {
        let ack = session.exchange(&frame, param, true)?;
        check_result(&ack, "eq")?;
    }
    let (now, _) = read_eq_slot(&mut session, TRAY_SLOT)?;
    let desired = EqTable {
        slot: TRAY_SLOT,
        bands: preset.bands,
    };
    Ok(render_eq(&[now], Some(desired), as_json))
}

fn render_library(as_json: bool) -> String {
    if as_json {
        let items: Vec<_> = LIBRARY
            .iter()
            .map(|p| json!({ "key": p.key, "name": p.name, "id": p.id, "bands_db": p.bands }))
            .collect();
        return serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "parameter": "eq-library",
            "bands_hz": BANDS_HZ,
            "presets": items,
        }))
        .expect("serialization cannot fail");
    }
    let mut out = String::from("eq library (Hz):  31 63 125 250 500 1k 2k 4k 8k 16k\n");
    for p in LIBRARY {
        let bands = p.bands.map(|b| format!("{b:+}")).join(" ");
        out.push_str(&format!("{:<13} {bands}  ({})\n", p.key, p.name));
    }
    out
}

fn render_eq(slots: &[EqSlot], requested: Option<EqTable>, as_json: bool) -> String {
    if as_json {
        let items: Vec<_> = slots
            .iter()
            .map(|s| {
                json!({
                    "slot": s.slot,
                    "name": slot_name(s.slot),
                    "active": s.active,
                    "bands_db": s.table.map(|t| t.bands),
                })
            })
            .collect();
        return serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "parameter": "eq",
            "bands_hz": BANDS_HZ,
            "slots": items,
            "requested_bands_db": requested.map(|r| r.bands),
            "applied": requested.map(|r| slots.first().and_then(|s| s.table) == Some(r)
                && slots.first().and_then(|s| s.active) == Some(true)),
            "wrote_to_device": requested.is_some(),
        }))
        .expect("serialization cannot fail");
    }

    let mut out = String::from("eq bands (Hz): 31 63 125 250 500 1k 2k 4k 8k 16k\n");
    for s in slots {
        let mark = match s.active {
            Some(true) => "*",
            Some(false) => " ",
            None => "?",
        };
        let label = slot_name(s.slot).map_or(format!("slot {}", s.slot), str::to_string);
        let bands = s.table.map_or("--".to_string(), |t| {
            t.bands
                .iter()
                .map(|b| format!("{b:+}"))
                .collect::<Vec<_>>()
                .join(" ")
        });
        out.push_str(&format!("{mark} {:<8} {bands}\n", label));
    }
    if let (Some(asked), Some(now)) = (requested, slots.first()) {
        if now.table != Some(asked) || now.active != Some(true) {
            out.push_str("eq: the device does not report what was written\n");
        }
    }
    out
}

fn check_result(ack: &ParamFrame, what: &str) -> Result<()> {
    match ack.result() {
        Some(ResultCode::Ok) | None => Ok(()),
        Some(ResultCode::Refused) => bail!(
            "the device refused the {what} write (result 0xff). This was observed when the \
             microphone is muted by the headset's own switch; unmuting it and retrying is \
             the first thing to try."
        ),
        Some(ResultCode::Unknown(b)) => bail!(
            "the device answered the {what} write with an unrecognised result {b:#04x}; \
             only 0x00 and 0xff have been observed, so this is not being treated as success"
        ),
    }
}

pub fn run_param(backend: &dyn HidBackend, args: &ParamArgs, as_json: bool) -> Result<String> {
    match &args.action {
        ParamAction::Get { id, index } => {
            if !READ_ALLOWLIST.contains(id) {
                bail!(
                    "{id:#04x} is not in the observed read allowlist. Only identifiers seen \
                     on the wire may be sent. Allowed: {}",
                    hex_list(&READ_ALLOWLIST)
                );
            }
            if index.is_some() && !INDEXED_READS.contains(id) {
                bail!(
                    "{id:#04x} was not observed taking an index; indexed reads are: {}",
                    hex_list(&INDEXED_READS)
                );
            }
            let mut session = open_v3(backend)?;
            let request = encode_read(*id, *index)?;
            let frame = session.exchange(&request, *id, false)?;
            Ok(render_raw(*id, false, &frame, as_json))
        }
        ParamAction::Set { id, value } => {
            if !WRITE_ALLOWLIST.contains(id) {
                bail!(
                    "{id:#04x} is not in the observed write allowlist. Only identifiers seen \
                     being written may be sent. Allowed: {}",
                    hex_list(&WRITE_ALLOWLIST)
                );
            }
            let len = write_payload_len(*id);
            if len != 1 {
                bail!(
                    "{id:#04x} was only ever observed being written with {len} payload \
                     bytes, which `param set` cannot express. Use `headsetctl noise` or \
                     `headsetctl eq` for it."
                );
            }
            let mut session = open_v3(backend)?;
            let request = encode_write(*id, *value)?;
            let frame = session.exchange(&request, *id, true)?;
            Ok(render_raw(*id, true, &frame, as_json))
        }
    }
}

fn render_raw(id: u8, is_write: bool, frame: &ParamFrame, as_json: bool) -> String {
    if as_json {
        serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "id": format!("{id:#04x}"),
            "write": is_write,
            "payload_hex": frame.hex_payload(),
            "value": frame.value(),
            // Deliberately absent: any interpretation of these bytes. Eleven
            // observed parameters have no established meaning, and inventing
            // one here would put it into a machine-readable contract.
            "interpretation": serde_json::Value::Null,
            "wrote_to_device": true,
        }))
        .expect("serialization cannot fail")
    } else {
        format!("{id:#04x}: {}\n", frame.hex_payload())
    }
}

pub fn run_watch(backend: &dyn HidBackend, args: &WatchArgs, as_json: bool) -> Result<String> {
    let mut session = ControlSession::open_read_only(backend)?;
    let events = session.listen(Duration::from_secs(args.seconds.clamp(1, 3600)))?;

    Ok(if as_json {
        let items: Vec<serde_json::Value> = events
            .iter()
            .map(|e| {
                json!({
                    "id": format!("{:#04x}", e.param),
                    "name": name_of(e.param),
                    "value": e.value(),
                    "payload_hex": e.hex_payload(),
                })
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "seconds": args.seconds,
            "events": items,
            "wrote_to_device": false,
        }))
        .expect("serialization cannot fail")
    } else if events.is_empty() {
        "no events. The device pushes only when something changes - move the onboard \
         wheel or toggle the mic mute to produce one.\n"
            .to_string()
    } else {
        let mut s = String::new();
        for e in &events {
            use std::fmt::Write as _;
            let label = name_of(e.param).unwrap_or("unidentified");
            let _ = writeln!(
                s,
                "{:#04x} {:<16} {}",
                e.param,
                label,
                e.value().map_or_else(|| e.hex_payload(), |v| v.to_string())
            );
        }
        s
    })
}

/// The name of a parameter, or `None` when its meaning is not established.
fn name_of(id: u8) -> Option<&'static str> {
    Param::ALL.iter().find(|p| p.id() == id).map(|p| p.name())
}
