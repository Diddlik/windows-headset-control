//! Commands that work on every supported headset, through its driver.

use std::fmt::Write as _;

use anyhow::{bail, Result};
use headset_device::{find_devices, resolve, HidBackend, PROFILES};
use headset_driver::{fresh_snapshot, open, plugged_in, Access, Driver, Setting, Snapshot};
use serde_json::json;

use crate::cli::{ApplyArgs, StatusArgs};
use crate::render::json::SCHEMA_VERSION;

fn open_preferred(backend: &dyn HidBackend) -> Result<(Box<dyn Driver>, Snapshot)> {
    let preferred = crate::preferred_device();
    let found = resolve(backend, preferred.as_deref())?;
    if let Some(key) = &preferred {
        if found.profile.key != key {
            bail!(
                "`{key}` is not plugged in (or not a supported headset); \
                 `headsetctl status --supported` lists the keys"
            );
        }
    }
    let devices = plugged_in(&find_devices(backend)?);
    let d = open(backend, found)?;
    let snap = fresh_snapshot(d.as_ref(), devices);
    Ok((d, snap))
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map_or_else(|| "--".into(), |v| v.to_string())
}

pub fn run_status(backend: &dyn HidBackend, args: &StatusArgs, as_json: bool) -> Result<String> {
    if args.supported {
        return Ok(supported(as_json));
    }
    let (mut d, mut snap) = open_preferred(backend)?;
    d.refresh(&mut snap)?;
    Ok(render(&snap, as_json))
}

fn supported(as_json: bool) -> String {
    if as_json {
        let items: Vec<_> = PROFILES
            .iter()
            .map(|p| {
                json!({
                    "key": p.key,
                    "name": p.name,
                    "vendor_id": format!("{:#06x}", p.vendor_id),
                    "product_ids": p.product_ids.iter().map(|i| format!("{i:#06x}")).collect::<Vec<_>>(),
                    "evidence": p.evidence,
                })
            })
            .collect();
        return serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "supported": items,
        }))
        .expect("serialization cannot fail");
    }
    let mut s = String::new();
    for p in PROFILES {
        let ids: Vec<String> = p.product_ids.iter().map(|i| format!("{i:#06x}")).collect();
        let _ = writeln!(
            s,
            "{:<26} {:<20} {:#06x}:{}  ({})",
            p.key,
            p.name,
            p.vendor_id,
            ids.join(","),
            p.evidence
        );
    }
    s
}

fn render(snap: &Snapshot, as_json: bool) -> String {
    let caps = &snap.caps;
    let extras: Vec<(&str, Option<u8>, Option<&str>)> = caps
        .extras
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let v = snap.extras.get(i).copied().flatten();
            (e.key, v, v.and_then(|v| e.label(v)))
        })
        .collect();
    if as_json {
        return serde_json::to_string_pretty(&json!({
            "schema_version": SCHEMA_VERSION,
            "device": snap.device_key,
            "name": snap.device_name(),
            "plugged_in": snap.devices.iter().map(|d| d.key).collect::<Vec<_>>(),
            "connected": snap.connected,
            "battery": snap.battery,
            "charging": snap.charging.filter(|_| caps.charging),
            "mic_muted_by_switch": snap.mic_mute_hardware,
            "sidetone": caps.sidetone.map(|l| json!({
                "value": snap.sidetone,
                "max": l.max,
                "read_back": l.access == Access::ReadWrite,
            })),
            "game_chat": caps.game_chat.map(|l| json!({ "value": snap.game_chat, "max": l.max })),
            "noise": caps.noise.as_ref().map(|_| json!({
                "mode": snap.noise.and_then(|n| n.mode.name()),
                "anc_level": snap.noise.map(|n| n.anc_level),
            })),
            "eq": caps.eq.as_ref().map(|_| json!({
                "slot": snap.eq.map(|t| t.slot),
                "bands": snap.eq.map(|t| t.bands),
            })),
            "wheel": caps.wheel.map(|_| snap.wheel),
            "extras": extras.iter().map(|(k, v, l)| json!({ "key": k, "value": v, "label": l })).collect::<Vec<_>>(),
            "wrote_to_device": false,
        }))
        .expect("serialization cannot fail");
    }
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{} ({})",
        snap.device_name(),
        snap.device_key.unwrap_or("?")
    );
    if snap.devices.len() > 1 {
        let keys: Vec<&str> = snap.devices.iter().map(|d| d.key).collect();
        let _ = writeln!(s, "  plugged in: {} (pick with --device)", keys.join(", "));
    }
    let link = match snap.connected {
        Some(true) => "connected",
        Some(false) => "off or out of range",
        None => "unknown",
    };
    let _ = writeln!(s, "  link       {link} ({})", snap.link_type());
    let _ = writeln!(
        s,
        "  battery    {}",
        opt(snap.battery.map(|b| format!("{b}%")))
    );
    if caps.charging {
        let _ = writeln!(s, "  charging   {}", opt(snap.charging));
    }
    let _ = writeln!(
        s,
        "  mic switch {}",
        opt(snap
            .mic_mute_hardware
            .map(|m| if m { "muted" } else { "live" }))
    );
    if let Some(l) = caps.sidetone {
        let note = if l.access == Access::Sent {
            "  (not readable; set with `apply`)"
        } else {
            ""
        };
        let _ = writeln!(s, "  sidetone   {} / {}{note}", opt(snap.sidetone), l.max);
    }
    if let Some(l) = caps.game_chat {
        let _ = writeln!(s, "  game-chat  {} / {}", opt(snap.game_chat), l.max);
    }
    if caps.noise.is_some() {
        let _ = writeln!(
            s,
            "  noise      {}",
            opt(snap
                .noise
                .map(|n| format!("{:?} level {}", n.mode, n.anc_level)))
        );
    }
    if caps.eq.is_some() {
        let _ = writeln!(
            s,
            "  eq         {}",
            opt(snap.eq.map(|t| format!("slot {} {:?}", t.slot, t.bands)))
        );
    }
    if let Some(w) = caps.wheel {
        let label = snap
            .wheel
            .and_then(|v| w.choices.iter().find(|(x, _)| *x == v).map(|(_, l)| *l));
        let _ = writeln!(s, "  wheel      {}", opt(label));
    }
    for (i, e) in caps.extras.iter().enumerate() {
        let (_, v, l) = extras[i];
        let shown = l.map(str::to_string).or(v.map(|v| v.to_string()));
        let note = if e.access == Access::Sent {
            "  (not readable)"
        } else {
            ""
        };
        let _ = writeln!(s, "  {:<10} {}{note}", e.key, opt(shown));
    }
    s
}

pub fn run_apply(backend: &dyn HidBackend, args: &ApplyArgs, as_json: bool) -> Result<String> {
    let (mut d, mut snap) = open_preferred(backend)?;
    let caps = d.capabilities().clone();
    let v = args.value;
    let setting = match args.name.as_str() {
        "sidetone" => {
            let Some(l) = caps.sidetone else {
                bail!("this headset has no sidetone")
            };
            if v > l.max {
                bail!("sidetone goes from 0 to {}", l.max);
            }
            Setting::Sidetone(v)
        }
        "game-chat" => {
            let Some(l) = caps.game_chat else {
                bail!("this headset has no game/chat balance")
            };
            if v > l.max {
                bail!("game-chat goes from 0 to {}", l.max);
            }
            Setting::GameChat(v)
        }
        "wheel" => {
            let Some(w) = caps.wheel else {
                bail!("the wheel can be set only through the V3 Pro's PC dongle")
            };
            if !w.choices.iter().any(|(x, _)| *x == v) {
                bail!("wheel takes {:?}", w.choices);
            }
            Setting::Wheel(v)
        }
        name => {
            let Some(index) = caps.extras.iter().position(|e| e.key == name) else {
                let mut known = vec!["sidetone", "game-chat", "wheel"];
                known.extend(caps.extras.iter().map(|e| e.key));
                bail!(
                    "unknown setting `{name}`; this headset takes: {}",
                    known.join(", ")
                );
            };
            if !caps.extras[index].accepts(v) {
                bail!("`{name}` does not take {v}");
            }
            Setting::Extra { index, value: v }
        }
    };
    d.apply(setting, &mut snap)?;
    let _ = d.refresh(&mut snap);
    Ok(if as_json {
        render(&snap, true)
    } else {
        format!("set {} = {v}\n{}", args.name, render(&snap, false))
    })
}
