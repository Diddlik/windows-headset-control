//! The on-screen notice: what changed on the headset, briefly, over every
//! window. The decision and the drawing only; `win32::osd` shows it.

use headset_driver::Snapshot;
use headset_protocol::NoiseMode;

use crate::ui::layout::{format_value, Align, Panel, Primitive, Rect, SliderParam};
use crate::ui::theme::*;

/// Width of the notice, in logical pixels.
pub const OSD_W: f32 = 280.0;

/// One change worth a notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Osd {
    pub title: String,
    pub value: String,
    /// `(value, max)` for a setting with a range, drawn as a bar.
    pub level: Option<(u8, u8)>,
}

fn osd(title: &str, value: impl Into<String>, level: Option<(u8, u8)>) -> Option<Osd> {
    Some(Osd {
        title: title.into(),
        value: value.into(),
        level,
    })
}

const EQ_NAMES: [&str; 4] = ["Standard", "Game", "Movie", "Music"];

/// What changed between two snapshots of the same headset, if anything a
/// person would want to see. Nothing while the headset is not answering, on a
/// switch to another headset, or for a reading that only became known.
pub fn change(prev: &Snapshot, now: &Snapshot) -> Option<Osd> {
    if prev.device_key != now.device_key {
        return None;
    }
    if prev.connected.is_some() && prev.connected != now.connected {
        return match now.connected {
            Some(true) => osd("Headset", "Connected", None),
            Some(false) => osd("Headset", "Off or out of range", None),
            None => None,
        };
    }
    if now.connected != Some(true) {
        return None;
    }
    // A value counts only when it was known before and is known now.
    fn moved<T: PartialEq + Copy>(a: Option<T>, b: Option<T>) -> Option<T> {
        match (a, b) {
            (Some(a), Some(b)) if a != b => Some(b),
            _ => None,
        }
    }
    if let Some(m) = moved(prev.mic_mute_hardware, now.mic_mute_hardware) {
        return osd("Microphone", if m { "Muted" } else { "Live" }, None);
    }
    if let (Some(v), Some(l)) = (moved(prev.game_chat, now.game_chat), now.caps.game_chat) {
        return osd(
            "Game / Chat",
            format_value(SliderParam::GameChat, Some(v)),
            Some((v, l.max)),
        );
    }
    if let (Some(v), Some(l)) = (moved(prev.sidetone, now.sidetone), now.caps.sidetone) {
        return osd(
            "Mic monitoring",
            format_value(SliderParam::Sidetone, Some(v)),
            Some((v, l.max)),
        );
    }
    if let Some(n) = moved(prev.noise, now.noise) {
        return match n.mode {
            NoiseMode::Anc => osd("Noise control", format!("ANC, level {}", n.anc_level), None),
            NoiseMode::Ambient => osd("Noise control", "Ambient", None),
            NoiseMode::Off => osd("Noise control", "Off", None),
            NoiseMode::Unrecognised(_) => None,
        };
    }
    if let Some(slot) = moved(prev.eq.map(|t| t.slot), now.eq.map(|t| t.slot)) {
        let name = EQ_NAMES
            .get(slot as usize)
            .map_or_else(|| format!("Slot {slot}"), |n| n.to_string());
        return osd("Equalizer", name, None);
    }
    if let (Some(v), Some(w)) = (moved(prev.wheel, now.wheel), now.caps.wheel) {
        let label = w.choices.iter().find(|(x, _)| *x == v).map(|(_, l)| *l)?;
        return osd("Headset wheel", label, None);
    }
    for (i, e) in now.caps.extras.iter().enumerate() {
        let before = prev.extras.get(i).copied().flatten();
        let after = now.extras.get(i).copied().flatten();
        if let Some(v) = moved(before, after) {
            let label = e.label(v).map_or_else(|| v.to_string(), str::to_string);
            return osd(e.title, label, None);
        }
    }
    None
}

/// The notice as primitives, at the origin of its own bitmap.
pub fn layout(o: &Osd, c: &Palette) -> Panel {
    let h = if o.level.is_some() { 76.0 } else { 62.0 };
    let mut p = vec![
        Primitive::RoundRect {
            rect: Rect::new(0.0, 0.0, OSD_W, h),
            radius: PANEL_RADIUS,
            fill: Some(c.card),
            stroke: Some(c.line),
            stroke_w: 1.0,
        },
        Primitive::Text {
            rect: Rect::new(16.0, 11.0, OSD_W - 32.0, 16.0),
            text: o.title.to_uppercase(),
            size: FS_CAPTION,
            weight: W_SEMIBOLD,
            color: c.muted,
            align: Align::Left,
            tracking: CAPTION_TRACKING,
        },
        Primitive::Text {
            rect: Rect::new(16.0, 29.0, OSD_W - 32.0, 22.0),
            text: o.value.clone(),
            size: FS_ROW + 2.0,
            weight: W_SEMIBOLD,
            color: c.text,
            align: Align::Left,
            tracking: 0.0,
        },
    ];
    if let Some((v, max)) = o.level {
        let track = Rect::new(16.0, 60.0, OSD_W - 32.0, 4.0);
        let frac = if max == 0 {
            0.0
        } else {
            f32::from(v.min(max)) / f32::from(max)
        };
        p.push(Primitive::RoundRect {
            rect: track,
            radius: 2.0,
            fill: Some(c.seg),
            stroke: None,
            stroke_w: 0.0,
        });
        p.push(Primitive::RoundRect {
            rect: Rect::new(track.x, track.y, (track.w * frac).max(4.0), track.h),
            radius: 2.0,
            fill: Some(c.accent),
            stroke: None,
            stroke_w: 0.0,
        });
    }
    Panel {
        primitives: p,
        hits: Vec::new(),
        height: h,
        tracks: Vec::new(),
        eq_graph: None,
        output_ids: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Snapshot {
        Snapshot {
            connected: Some(true),
            game_chat: Some(10),
            sidetone: Some(5),
            mic_mute_hardware: Some(false),
            wheel: Some(0x00),
            ..Default::default()
        }
    }

    #[test]
    fn nothing_changed_means_no_notice() {
        assert_eq!(change(&base(), &base()), None);
    }

    #[test]
    fn a_turned_wheel_and_the_mic_switch_are_shown() {
        let mut now = base();
        now.game_chat = Some(14);
        now.caps.game_chat = Some(headset_driver::Level {
            max: 20,
            access: headset_driver::Access::ReadWrite,
        });
        let o = change(&base(), &now).unwrap();
        assert_eq!(o.title, "Game / Chat");
        assert_eq!(o.level, Some((14, 20)));

        let mut now = base();
        now.mic_mute_hardware = Some(true);
        assert_eq!(change(&base(), &now).unwrap().value, "Muted");
    }

    #[test]
    fn a_first_reading_or_an_absent_headset_is_not_a_change() {
        let mut prev = base();
        prev.game_chat = None;
        let mut now = base();
        now.game_chat = Some(3);
        assert_eq!(change(&prev, &now), None);

        let mut off = base();
        off.connected = Some(false);
        assert_eq!(change(&base(), &off).unwrap().value, "Off or out of range");
        let mut off2 = off.clone();
        off2.mic_mute_hardware = Some(true);
        assert_eq!(change(&off, &off2), None);
    }

    #[test]
    fn the_wheel_function_is_named() {
        let mut prev = base();
        prev.caps.wheel = Some(headset_driver::ChoiceCap {
            choices: &headset_driver::WHEEL_FUNCTIONS,
        });
        let mut now = prev.clone();
        now.wheel = Some(0x03);
        assert_eq!(change(&prev, &now).unwrap().value, "BT volume");
    }
}
