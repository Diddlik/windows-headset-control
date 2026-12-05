//! Palette and metrics.
//!
//! Every value here comes from the redesign handoff
//! (`docs/design/redesign/HANDOFF.md`, tokens and sizes tables). This is the
//! only place appearance is decided: `layout` derives every position from
//! these constants and `render` reads colours from nowhere else.

/// Straight (non-premultiplied) RGBA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u8, pub u8, pub u8, pub u8);

impl Color {
    pub const fn rgb(hex: u32) -> Color {
        Color(
            ((hex >> 16) & 0xFF) as u8,
            ((hex >> 8) & 0xFF) as u8,
            (hex & 0xFF) as u8,
            0xFF,
        )
    }

    pub const fn with_alpha(self, a: u8) -> Color {
        Color(self.0, self.1, self.2, a)
    }

    pub fn as_f32(self) -> (f32, f32, f32, f32) {
        (
            self.0 as f32 / 255.0,
            self.1 as f32 / 255.0,
            self.2 as f32 / 255.0,
            self.3 as f32 / 255.0,
        )
    }
}

/// Disabled or unknown content is drawn at 0.45 opacity.
pub const DISABLED_ALPHA: u8 = 0x73;

// --------------------------------------------------------------- palettes ---

/// The handoff's colour tokens, one field per token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub bg: Color,
    pub card: Color,
    pub line: Color,
    /// Segmented-control track and secondary button fill.
    pub seg: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    /// Text and knobs drawn on an accent fill.
    pub on_accent: Color,
    pub live: Color,
    pub danger: Color,
    pub danger_bg: Color,
    pub warn: Color,
    pub warn_bg: Color,
}

pub const DARK: Palette = Palette {
    bg: Color::rgb(0x16171A),
    card: Color::rgb(0x1F2125),
    line: Color::rgb(0x2E3137),
    seg: Color::rgb(0x2A2D33),
    text: Color::rgb(0xECEDEF),
    muted: Color::rgb(0xA3A7AF),
    accent: Color::rgb(0x5AA9FF),
    on_accent: Color::rgb(0x0B1A2B),
    live: Color::rgb(0x3DDC97),
    danger: Color::rgb(0xFF7A7A),
    danger_bg: Color::rgb(0x2E1A1C),
    warn: Color::rgb(0xF5B841),
    warn_bg: Color::rgb(0x33290F),
};

pub const LIGHT: Palette = Palette {
    bg: Color::rgb(0xF4F5F7),
    card: Color::rgb(0xFFFFFF),
    line: Color::rgb(0xDADDE2),
    seg: Color::rgb(0xE9EBEF),
    text: Color::rgb(0x16171A),
    muted: Color::rgb(0x555A62),
    accent: Color::rgb(0x1A64C8),
    on_accent: Color::rgb(0xFFFFFF),
    live: Color::rgb(0x13804F),
    danger: Color::rgb(0xC0362F),
    danger_bg: Color::rgb(0xFCECEA),
    warn: Color::rgb(0x8A5A00),
    warn_bg: Color::rgb(0xFFF3D9),
};

/// Stand-in values from the handoff. Every surface is black and every
/// foreground is at full luminance, so nothing relies on a subtle shade.
pub const HIGH_CONTRAST: Palette = Palette {
    bg: Color::rgb(0x000000),
    card: Color::rgb(0x000000),
    line: Color::rgb(0xFFFFFF),
    seg: Color::rgb(0x000000),
    text: Color::rgb(0xFFFFFF),
    muted: Color::rgb(0xFFFFFF),
    accent: Color::rgb(0xFFFF00),
    on_accent: Color::rgb(0x000000),
    live: Color::rgb(0x3FF23F),
    danger: Color::rgb(0xFF8080),
    danger_bg: Color::rgb(0x000000),
    warn: Color::rgb(0xFFFF00),
    warn_bg: Color::rgb(0x000000),
};

/// What the user asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    /// Follow Windows. The default a fresh install gets.
    System,
    Light,
    Dark,
}

/// What will actually be drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Light,
    Dark,
    HighContrast,
}

/// Decides the palette. High contrast wins over everything: a user who turned
/// it on did not mean "unless the app has a light theme".
pub fn resolve(appearance: Appearance, windows_prefers_light: bool, high_contrast: bool) -> Which {
    if high_contrast {
        return Which::HighContrast;
    }
    match appearance {
        Appearance::Light => Which::Light,
        Appearance::Dark => Which::Dark,
        Appearance::System => {
            if windows_prefers_light {
                Which::Light
            } else {
                Which::Dark
            }
        }
    }
}

/// The resolved palette. An atomic rather than a lock: read on every primitive
/// during a paint and written approximately never.
static RESOLVED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

pub fn set_palette(which: Which) {
    let v = match which {
        Which::Light => 0,
        Which::Dark => 1,
        Which::HighContrast => 2,
    };
    RESOLVED.store(v, std::sync::atomic::Ordering::Relaxed);
}

pub fn set_high_contrast(on: bool) {
    set_palette(if on { Which::HighContrast } else { Which::Dark });
}

pub fn palette() -> Palette {
    match RESOLVED.load(std::sync::atomic::Ordering::Relaxed) {
        0 => LIGHT,
        2 => HIGH_CONTRAST,
        _ => DARK,
    }
}

// ---------------------------------------------------------------- metrics ---
// Logical px, from the handoff's sizes list.

pub const PANEL_W: f32 = 342.0;
/// Shadow margin on every side. The window is this much larger than the panel.
pub const SHADOW: f32 = 8.0;
pub const PAD: f32 = 16.0;
pub const CONTENT_W: f32 = PANEL_W - 2.0 * PAD;
pub const GAP: f32 = 12.0;

pub const PANEL_RADIUS: f32 = 14.0;
pub const CARD_RADIUS: f32 = 12.0;
pub const CARD_PAD: f32 = 12.0;

/// Segmented control: track padding, track radius, button radius and height.
pub const SEG_PAD: f32 = 2.0;
pub const SEG_RADIUS: f32 = 10.0;
pub const SEG_BTN_RADIUS: f32 = 8.0;
pub const SEG_BTN_H: f32 = 36.0;

pub const ICON_BTN: f32 = 40.0;
pub const ICON_BTN_RADIUS: f32 = 10.0;
pub const TOGGLE_W: f32 = 46.0;
pub const TOGGLE_H: f32 = 28.0;
pub const TOGGLE_KNOB_R: f32 = 10.0;

pub const SLIDER_TRACK_H: f32 = 4.0;
pub const SLIDER_KNOB_R: f32 = 8.0;

// ------------------------------------------------------------------ fonts ---

pub const FONT_FAMILY: &str = "Segoe UI";

/// Text sizes in logical px.
pub const FS_CAPTION: f32 = 11.0;
pub const FS_SMALL: f32 = 12.0;
pub const FS_BODY: f32 = 13.0;
pub const FS_ROW: f32 = 14.0;
pub const FS_TITLE: f32 = 15.0;
pub const FS_MIC: f32 = 22.0;
pub const FS_BATTERY: f32 = 30.0;
/// Caption letter spacing, 0.08em.
pub const CAPTION_TRACKING: f32 = 0.88;

pub const W_REGULAR: u32 = 400;
pub const W_SEMIBOLD: u32 = 600;

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color) -> f32 {
        0.2126 * (c.0 as f32) + 0.7152 * (c.1 as f32) + 0.0722 * (c.2 as f32)
    }

    /// Text that must be read against the surface it sits on, in every palette.
    fn readable_pairs(p: &Palette) -> [(Color, Color, &'static str); 6] {
        [
            (p.text, p.bg, "text on panel"),
            (p.text, p.card, "text on card"),
            (p.muted, p.card, "secondary on card"),
            (p.on_accent, p.accent, "selected segment"),
            (p.danger, p.danger_bg, "muted mic tile"),
            (p.text, p.warn_bg, "banner text"),
        ]
    }

    #[test]
    fn every_palette_keeps_its_text_readable() {
        for (p, min, name) in [
            (DARK, 60.0, "dark"),
            (LIGHT, 60.0, "light"),
            (HIGH_CONTRAST, 128.0, "high contrast"),
        ] {
            for (fg, bg, what) in readable_pairs(&p) {
                let gap = (luminance(fg) - luminance(bg)).abs();
                assert!(gap > min, "{name}, {what}: luminance gap only {gap:.0}");
            }
        }
    }

    #[test]
    fn high_contrast_beats_every_appearance_choice() {
        for a in [Appearance::System, Appearance::Light, Appearance::Dark] {
            for win_light in [true, false] {
                assert_eq!(resolve(a, win_light, true), Which::HighContrast);
            }
        }
    }

    #[test]
    fn an_override_beats_the_windows_preference() {
        for win_light in [true, false] {
            assert_eq!(resolve(Appearance::Light, win_light, false), Which::Light);
            assert_eq!(resolve(Appearance::Dark, win_light, false), Which::Dark);
        }
    }

    #[test]
    fn system_follows_windows() {
        assert_eq!(resolve(Appearance::System, true, false), Which::Light);
        assert_eq!(resolve(Appearance::System, false, false), Which::Dark);
    }

    #[test]
    fn the_resolved_palette_is_the_one_that_gets_drawn() {
        set_palette(Which::Light);
        assert_eq!(palette(), LIGHT);
        set_palette(Which::HighContrast);
        assert_eq!(palette(), HIGH_CONTRAST);
        set_palette(Which::Dark);
        assert_eq!(palette(), DARK);
    }

    #[test]
    fn content_width_follows_the_padding() {
        assert_eq!(CONTENT_W, 310.0);
    }
}
