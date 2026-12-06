//! The local control pipe's language: one JSON request per line in, one JSON
//! state per line out. Used by the OpenDeckN3 plugin; see
//! `docs/control-pipe.md`. Parsing and the reply only; `win32::control` owns
//! the pipe and the UI thread carries the action out.

use headset_protocol::NoiseMode;
use serde_json::{json, Value};

use crate::state::HeadsetState;
use crate::ui::layout::{format_value, SliderParam};

pub const PIPE_NAME: &str = r"\\.\pipe\HeadsetTray.Control";

/// A relative or an absolute value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    By(i32),
    To(u8),
}

impl Change {
    /// The new value within `0..=max`.
    pub fn apply(self, current: u8, max: u8) -> u8 {
        match self {
            Change::By(d) => (i32::from(current) + d).clamp(0, i32::from(max)) as u8,
            Change::To(v) => v.min(max),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    State,
    /// Toggles the Windows microphone mute.
    MicMute,
    /// Sets the Windows microphone level, 0 to 100.
    MicLevel(Change),
    /// `None` steps off, ANC, ambient.
    Noise(Option<NoiseMode>),
    GameChat(Change),
    Sidetone(Change),
    /// `By` steps through the slots and wraps.
    Eq(Change),
}

fn change(req: &Value) -> Result<Change, String> {
    if let Some(d) = req["delta"].as_i64() {
        return Ok(Change::By(d.clamp(-100, 100) as i32));
    }
    match req["value"].as_u64() {
        Some(v) => Ok(Change::To(v.min(255) as u8)),
        None => Err("needs \"delta\" or \"value\"".into()),
    }
}

pub fn parse(line: &str) -> Result<Action, String> {
    let req: Value = serde_json::from_str(line).map_err(|_| "not JSON".to_string())?;
    Ok(match req["command"].as_str().unwrap_or_default() {
        "state" => Action::State,
        "micMute" => Action::MicMute,
        "micLevel" => Action::MicLevel(change(&req)?),
        "noise" => Action::Noise(match req["mode"].as_str() {
            None => None,
            Some("off") => Some(NoiseMode::Off),
            Some("anc") => Some(NoiseMode::Anc),
            Some("ambient") => Some(NoiseMode::Ambient),
            Some(m) => return Err(format!("unknown noise mode {m:?}")),
        }),
        "gameChat" => Action::GameChat(change(&req)?),
        "sidetone" => Action::Sidetone(change(&req)?),
        "eq" => Action::Eq(change(&req)?),
        c => return Err(format!("unknown command {c:?}")),
    })
}

fn level(v: Option<u8>, max: Option<u8>, param: SliderParam) -> Value {
    match (v, max) {
        (Some(v), Some(max)) => {
            json!({ "value": v, "max": max, "text": format_value(param, Some(v)) })
        }
        _ => Value::Null,
    }
}

/// The state as the plugin sees it. A value the headset does not have or has
/// not reported is `null`.
pub fn reply(s: &HeadsetState, error: Option<&str>) -> String {
    let noise = s.noise.and_then(|n| match n.mode {
        NoiseMode::Off => Some("off"),
        NoiseMode::Anc => Some("anc"),
        NoiseMode::Ambient => Some("ambient"),
        NoiseMode::Unrecognised(_) => None,
    });
    let presets = s.caps.eq.as_ref().map_or(&[][..], |e| e.presets);
    let eq = s.eq.map(|t| {
        let name = presets
            .get(usize::from(t.slot))
            .copied()
            .unwrap_or("Custom");
        json!({ "slot": t.slot, "name": name, "presets": presets })
    });
    json!({
        "ok": error.is_none(),
        "error": error,
        "device": s.device_name,
        "connected": s.connected,
        "battery": s.battery,
        "charging": s.charging,
        "micMuted": s.mic_mute_os,
        "micSwitchMuted": s.mic_mute_hardware,
        "micLevel": level(s.mic_level, Some(100), SliderParam::MicLevel),
        "noise": noise,
        "gameChat": level(s.game_chat, s.caps.game_chat.map(|l| l.max), SliderParam::GameChat),
        "sidetone": level(s.sidetone, s.caps.sidetone.map(|l| l.max), SliderParam::Sidetone),
        "eq": eq,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_parsed() {
        assert_eq!(parse(r#"{"command":"state"}"#), Ok(Action::State));
        assert_eq!(
            parse(r#"{"command":"noise","mode":"anc"}"#),
            Ok(Action::Noise(Some(NoiseMode::Anc)))
        );
        assert_eq!(parse(r#"{"command":"noise"}"#), Ok(Action::Noise(None)));
        assert_eq!(
            parse(r#"{"command":"gameChat","delta":-2}"#),
            Ok(Action::GameChat(Change::By(-2)))
        );
        assert_eq!(
            parse(r#"{"command":"eq","value":3}"#),
            Ok(Action::Eq(Change::To(3)))
        );
        assert!(parse(r#"{"command":"sidetone"}"#).is_err());
        assert!(parse(r#"{"command":"format"}"#).is_err());
        assert!(parse("nope").is_err());
    }

    #[test]
    fn changes_stay_in_range() {
        assert_eq!(Change::By(3).apply(19, 20), 20);
        assert_eq!(Change::By(-3).apply(1, 20), 0);
        assert_eq!(Change::To(99).apply(5, 15), 15);
    }

    #[test]
    fn the_reply_names_what_is_known() {
        let s = HeadsetState::from(headset_driver::Snapshot {
            connected: Some(true),
            game_chat: Some(12),
            caps: headset_driver::Capabilities {
                game_chat: Some(headset_driver::Level {
                    max: 20,
                    access: headset_driver::Access::ReadWrite,
                }),
                ..Default::default()
            },
            ..Default::default()
        });
        let r: Value = serde_json::from_str(&reply(&s, None)).unwrap();
        assert_eq!(r["ok"], true);
        assert_eq!(r["gameChat"]["text"], "Chat +2");
        assert_eq!(r["sidetone"], Value::Null);
        let r: Value = serde_json::from_str(&reply(&s, Some("busy"))).unwrap();
        assert_eq!(r["error"], "busy");
    }
}
