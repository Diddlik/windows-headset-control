//! Panel layout and hit-testing. Pure: no OS access, no device, no window.
//!
//! Everything that decides *where* something is lives here, so value-to-position
//! mapping and its inverse, and every clickable region, can be tested without a
//! GPU. `render` walks the primitive list and decides nothing.
//!
//! The arrangement follows `docs/design/redesign/` (Main, Equalizer, Settings
//! and DevicePicker mockups).

use headset_protocol::{
    EqTable, NoiseControl, NoiseMode, ANC_LEVEL_RANGE, BANDS_HZ, BAND_DB_RANGE, WRITE_SLOTS,
};

use crate::output::{Problem, Slot};
use crate::state::HeadsetState;
use crate::ui::theme::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn center_x(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn center_y(&self) -> f32 {
        self.y + self.h / 2.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Primitive {
    /// Filled and/or stroked rounded rectangle.
    RoundRect {
        rect: Rect,
        radius: f32,
        fill: Option<Color>,
        stroke: Option<Color>,
        stroke_w: f32,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        fill: Option<Color>,
        stroke: Option<Color>,
        stroke_w: f32,
    },
    /// A soft radial fade.
    Glow {
        cx: f32,
        cy: f32,
        r: f32,
        color: Color,
    },
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        w: f32,
        color: Color,
    },
    /// Open or closed polyline. Icons and the EQ curve are built from these.
    Path {
        points: Vec<(f32, f32)>,
        closed: bool,
        fill: Option<Color>,
        stroke: Option<Color>,
        stroke_w: f32,
    },
    /// Text, vertically centred in `rect` and wrapped to its width.
    Text {
        rect: Rect,
        text: String,
        size: f32,
        weight: u32,
        color: Color,
        align: Align,
        /// Extra spacing between characters, for the tracked-out captions.
        tracking: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitTarget {
    Gear,
    Back,
    MutePill,
    /// One of the two sliders in the Sound card.
    Slider(SliderParam),
    Refresh,
    ToggleStartup,
    ToggleWarning,
    ToggleLowBattery,
    ToggleHotkeys,
    ToggleOutputSwitch,
    ToggleSplit,
    /// Opens the device picker, for one of the three choices.
    OpenOutputPicker(Slot),
    /// One device in the picker, by its position in the drawn list. Positional
    /// rather than carrying the id because [`HitTarget`] is `Copy` and a `String`
    /// is not; [`Panel::output_ids`] resolves it against the list that was
    /// actually drawn, so a device appearing or vanishing between the paint and
    /// the click cannot silently select a different one.
    OutputChoice(usize),
    NoiseOff,
    NoiseAnc,
    NoiseAmbient,
    /// One of the four ANC level buttons. Only present while the mode is ANC.
    AncLevel(u8),
    AppearanceSystem,
    AppearanceDark,
    AppearanceLight,
    /// One segment of the wheel-function row: the value of `0x6A` it selects.
    Wheel(u8),
    /// One segment of the EQ preset row: the slot it makes active.
    EqPreset(u8),
    /// Opens the Equalizer view.
    OpenEq,
    /// The band sliders, live only while a writable slot is active.
    EqBands,
    /// One choice of a device's extra setting: its index in `caps.extras`.
    Extra {
        index: u8,
        value: u8,
    },
    /// One of the plugged-in headsets, by its index in `state.devices`.
    Device(u8),
    /// Game profiles on or off.
    ToggleGameProfiles,
    /// Opens the game profiles file.
    EditProfiles,
    ToggleAutoUpdate,
    ToggleOsd,
    /// "Check now", or "Install" once a newer release was found.
    UpdateAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Main,
    Equalizer,
    Settings,
    /// The output-device picker, reached from Settings. Carries which of the
    /// three choices is being made, because the list it draws is the same one
    /// either way and only the heading and the tick differ.
    Output(Slot),
}

/// The two sliders in the Sound card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliderParam {
    Sidetone,
    GameChat,
    /// The Windows mic level, not a headset setting.
    MicLevel,
}

impl SliderParam {
    /// Inclusive maximum.
    pub fn max(self) -> u8 {
        match self {
            SliderParam::Sidetone => 15,
            SliderParam::GameChat => 20,
            SliderParam::MicLevel => 100,
        }
    }
    fn end_labels(self) -> [&'static str; 3] {
        match self {
            SliderParam::Sidetone => ["OFF", "", "MAX"],
            // Low values are game, high values are chat: verified by listening,
            // not by the captures, which never established the direction.
            SliderParam::GameChat => ["GAME", "BALANCED", "CHAT"],
            SliderParam::MicLevel => ["0", "", "100"],
        }
    }
    fn device_value(self, s: &HeadsetState) -> Option<u8> {
        match self {
            SliderParam::Sidetone => s.sidetone,
            SliderParam::GameChat => s.game_chat,
            SliderParam::MicLevel => s.mic_level,
        }
    }
}

/// The state to draw while a slider is held or a released value awaits its
/// read-back.
///
/// `pending` is a value already sent but not yet confirmed; `drag` is the hand
/// on the knob right now and wins over it. Each is tagged with its parameter,
/// so a value never lands on the other slider. Dropping `pending` at release is
/// what once made the knob jump back to its old position until the device
/// answered.
pub fn with_sliders(
    mut state: HeadsetState,
    drag: Option<(SliderParam, u8)>,
    pending: Option<(SliderParam, u8)>,
) -> HeadsetState {
    for (param, v) in [pending, drag].into_iter().flatten() {
        match param {
            SliderParam::Sidetone => state.sidetone = Some(v),
            SliderParam::GameChat => state.game_chat = Some(v),
            SliderParam::MicLevel => state.mic_level = Some(v),
        }
    }
    state
}

/// The value text beside a slider's label.
pub fn format_value(param: SliderParam, value: Option<u8>) -> String {
    let Some(v) = value else {
        return "--".to_string();
    };
    match param {
        SliderParam::Sidetone => {
            if v == 0 {
                "Off".to_string()
            } else {
                v.to_string()
            }
        }
        SliderParam::GameChat => match v.cmp(&10) {
            std::cmp::Ordering::Equal => "Balanced".to_string(),
            std::cmp::Ordering::Greater => format!("Chat +{}", v - 10),
            std::cmp::Ordering::Less => format!("Game +{}", 10 - v),
        },
        SliderParam::MicLevel => format!("{v}%"),
    }
}

pub struct Panel {
    pub primitives: Vec<Primitive>,
    pub hits: Vec<(Rect, HitTarget)>,
    /// Panel height, excluding the shadow margin.
    pub height: f32,
    /// Slider geometry, retained so drag handling can map x back to a value.
    /// Empty while the sliders take no input.
    pub tracks: Vec<TrackGeometry>,
    /// EQ band sliders, present only while they accept input.
    pub eq_graph: Option<EqGraph>,
    /// Endpoint ids in the order they were drawn, so a
    /// [`HitTarget::OutputChoice`] resolves against this paint rather than a
    /// fresh enumeration. Empty in every view but [`View::Output`].
    pub output_ids: Vec<String>,
}

impl Panel {
    pub fn hit(&self, px: f32, py: f32) -> Option<HitTarget> {
        self.hits
            .iter()
            .find(|(r, _)| r.contains(px, py))
            .map(|(_, t)| *t)
    }
    pub fn track(&self, param: SliderParam) -> Option<TrackGeometry> {
        self.tracks.iter().copied().find(|t| t.param == param)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackGeometry {
    pub x0: f32,
    pub x1: f32,
    pub y: f32,
    pub param: SliderParam,
}

impl TrackGeometry {
    pub fn x_for(&self, value: u8) -> f32 {
        let max = self.param.max() as f32;
        self.x0 + (self.x1 - self.x0) * (value.min(self.param.max()) as f32 / max)
    }
    /// Nearest value to a pointer position, clamped to the ends.
    pub fn value_at(&self, px: f32) -> u8 {
        let max = self.param.max() as f32;
        let t = ((px - self.x0) / (self.x1 - self.x0)).clamp(0.0, 1.0);
        (t * max).round() as u8
    }
}

/// The EQ band sliders: ten columns, [`BAND_DB_RANGE`] from bottom to top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqGraph {
    pub x0: f32,
    pub x1: f32,
    pub top: f32,
    pub bottom: f32,
}

impl EqGraph {
    pub fn x_for(&self, band: usize) -> f32 {
        let n = (BANDS_HZ.len() - 1) as f32;
        self.x0 + (self.x1 - self.x0) * band as f32 / n
    }
    pub fn y_for(&self, db: i8) -> f32 {
        let (lo, hi) = BAND_DB_RANGE;
        let t = (db.clamp(lo, hi) - lo) as f32 / (hi - lo) as f32;
        self.bottom - (self.bottom - self.top) * t
    }
    /// Nearest band column to a pointer position.
    pub fn band_at(&self, px: f32) -> usize {
        let n = (BANDS_HZ.len() - 1) as f32;
        let t = ((px - self.x0) / (self.x1 - self.x0)).clamp(0.0, 1.0);
        (t * n).round() as usize
    }
    /// Nearest whole dB to a pointer position, clamped to the observed range.
    pub fn db_at(&self, py: f32) -> i8 {
        let (lo, hi) = BAND_DB_RANGE;
        let t = ((self.bottom - py) / (self.bottom - self.top)).clamp(0.0, 1.0);
        lo + (t * (hi - lo) as f32).round() as i8
    }
}

/// EQ slots 0-3 as the vendor UI names them.
pub const EQ_PRESETS: [&str; 4] = ["Standard", "Game", "Movie", "Music"];
const EQ_SEGMENTS: [&str; 4] = ["STD", "GAME", "MOVIE", "MUSIC"];

/// The active EQ slot as the panel words it.
pub fn format_eq(eq: Option<EqTable>) -> String {
    match eq {
        None => "--".to_string(),
        Some(t) => match EQ_PRESETS.get(t.slot as usize) {
            Some(name) => name.to_string(),
            None => format!("Slot {}", t.slot),
        },
    }
}

fn band_label(hz: u32) -> String {
    if hz >= 1000 {
        format!("{}k", hz / 1000)
    } else {
        hz.to_string()
    }
}

/// Which segment of the noise row is active, or `None` when the device's mode
/// is unknown or is a byte this project has no evidence for.
pub fn active_noise_segment(noise: Option<NoiseControl>) -> Option<usize> {
    match noise?.mode {
        NoiseMode::Off => Some(0),
        NoiseMode::Anc => Some(1),
        NoiseMode::Ambient => Some(2),
        NoiseMode::Unrecognised(_) => None,
    }
}

/// The noise state as the panel words it.
pub fn format_noise(noise: Option<NoiseControl>) -> String {
    let Some(n) = noise else {
        return "--".to_string();
    };
    match n.mode {
        NoiseMode::Off => "Off".to_string(),
        NoiseMode::Anc => format!("ANC {}", n.anc_level),
        // No level: the captures show ambient ignoring byte 1.
        NoiseMode::Ambient => "Ambient".to_string(),
        NoiseMode::Unrecognised(_) => "--".to_string(),
    }
}

/// Whether values on screen come from a headset that is answering. Anything
/// else (starting up, off, a silent dongle) dims the controls.
pub fn is_live(state: &HeadsetState) -> bool {
    state.connected == Some(true) && !state.dongle_silent
}

/// The line under the mic state: who is muting, and what a click does.
///
/// The click only ever moves the Windows mute, because no software can move
/// the headset's switch; naming the source is what makes that visible.
pub fn mic_source(state: &HeadsetState) -> &'static str {
    if !is_live(state) {
        return "Not read";
    }
    match (
        state.mic_mute_hardware == Some(true),
        state.mic_mute_os == Some(true),
    ) {
        (true, true) => "Headset switch and Windows",
        (true, false) => "By the headset switch",
        (false, true) => "In Windows · click to unmute",
        (false, false) => "Click to mute in Windows",
    }
}

/// Whether a click on the mic tile can change anything the user would see.
///
/// Muted by the switch alone, a click would only add a Windows mute under one
/// that is already showing, so it is not offered. Muted by both, it clears the
/// Windows half and the line beneath says what is left.
pub fn mic_clickable(state: &HeadsetState) -> bool {
    is_live(state) && !(state.mic_mute_hardware == Some(true) && state.mic_mute_os != Some(true))
}

/// The battery figure's colour: danger at or below the warning level unless
/// charging, muted while unknown.
pub fn battery_color(state: &HeadsetState, c: &Palette) -> Color {
    match state.battery {
        Some(b) if is_live(state) => {
            if b <= crate::state::LOW_BATTERY && state.charging != Some(true) {
                c.danger
            } else {
                c.text
            }
        }
        _ => c.muted,
    }
}

/// Rough Segoe UI advance width of one character, in em.
fn glyph_em(c: char) -> f32 {
    match c {
        ' ' | '·' | 'i' | 'l' | 'I' | 'j' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 0.27,
        'f' | 't' | 'r' | '(' | ')' | '-' => 0.36,
        'm' | 'w' | 'M' | 'W' | '%' => 0.82,
        c if c.is_ascii_uppercase() => 0.62,
        _ => 0.52,
    }
}

/// Height of wrapped text, from a word wrap over estimated glyph widths.
///
/// DirectWrite does the real wrapping and centres text vertically in its box,
/// so this only reserves the room. Close is good enough; the error it must
/// avoid is reserving a whole extra line, which leaves text floating.
fn text_h(s: &str, size: f32, width: f32) -> f32 {
    let w = |t: &str| t.chars().map(glyph_em).sum::<f32>() * size;
    let space = glyph_em(' ') * size;
    let mut lines = 0;
    for para in s.split('\n') {
        lines += 1;
        let mut x = 0.0;
        for word in para.split(' ') {
            let ww = w(word);
            if x > 0.0 && x + space + ww > width {
                lines += 1;
                x = ww;
            } else {
                x += if x > 0.0 { space } else { 0.0 } + ww;
            }
        }
    }
    lines as f32 * (size * 1.4).ceil()
}

/// Shortens a single-line label to `max` characters.
fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max - 1).collect();
        out.push('…');
        out
    }
}

struct Builder {
    p: Vec<Primitive>,
    hits: Vec<(Rect, HitTarget)>,
    /// Draw content at the disabled opacity.
    dim: bool,
    c: Palette,
}

impl Builder {
    fn tint(&self, c: Color) -> Color {
        if self.dim {
            c.with_alpha(DISABLED_ALPHA)
        } else {
            c
        }
    }
    fn text(&mut self, rect: Rect, s: &str, size: f32, weight: u32, color: Color, align: Align) {
        self.p.push(Primitive::Text {
            rect,
            text: s.to_string(),
            size,
            weight,
            color,
            align,
            tracking: 0.0,
        });
    }
    fn caption(&mut self, rect: Rect, s: &str, color: Color, align: Align) {
        self.p.push(Primitive::Text {
            rect,
            text: s.to_string(),
            size: FS_CAPTION,
            weight: W_SEMIBOLD,
            color,
            align,
            tracking: CAPTION_TRACKING,
        });
    }
    fn rrect(&mut self, rect: Rect, radius: f32, fill: Option<Color>, stroke: Option<Color>) {
        self.p.push(Primitive::RoundRect {
            rect,
            radius,
            fill,
            stroke,
            stroke_w: 1.0,
        });
    }
    fn card(&mut self, rect: Rect) {
        self.rrect(rect, CARD_RADIUS, Some(self.c.card), Some(self.c.line));
    }
    fn hline(&mut self, x0: f32, x1: f32, y: f32, color: Color) {
        self.p.push(Primitive::Line {
            x0,
            y0: y,
            x1,
            y1: y,
            w: 1.0,
            color,
        });
    }
    /// A 3-on, 4-off dashed horizontal line, built from short segments.
    fn dashed(&mut self, x0: f32, x1: f32, y: f32, color: Color) {
        let mut x = x0;
        while x < x1 {
            self.hline(x, (x + 3.0).min(x1), y, color);
            x += 7.0;
        }
    }
    /// Caption on the left, current value on the right.
    fn caption_row(&mut self, r: Rect, caption: &str, value: &str) {
        let (muted, text) = (self.tint(self.c.muted), self.tint(self.c.text));
        self.caption(r, caption, muted, Align::Left);
        self.text(r, value, FS_BODY, W_SEMIBOLD, text, Align::Right);
    }
    /// Outline for a `seg` fill, needed only where `seg` is the background
    /// colour (high contrast), or the control would have no visible edge.
    fn seg_stroke(&self) -> Option<Color> {
        (self.c.seg == self.c.bg).then(|| self.tint(self.c.line))
    }
    fn icon_button(&mut self, r: Rect, target: HitTarget) {
        self.rrect(r, ICON_BTN_RADIUS, Some(self.c.seg), self.seg_stroke());
        self.hits.push((r, target));
    }
}

/// Builds the panel for a given state.
pub fn build(state: &HeadsetState, view: View) -> Panel {
    let live = is_live(state);
    let mut b = Builder {
        p: Vec::new(),
        hits: Vec::new(),
        dim: false,
        c: palette(),
    };

    // Panel background is drawn first and sized at the end, once the content
    // height is known. A placeholder keeps its index stable.
    b.p.push(Primitive::RoundRect {
        rect: Rect::new(0.0, 0.0, PANEL_W, 0.0),
        radius: PANEL_RADIUS,
        fill: Some(b.c.bg),
        stroke: Some(b.c.line),
        stroke_w: 1.0,
    });

    let mut y = PAD;
    let mut tracks = Vec::new();
    let mut eq_graph = None;
    let mut output_ids = Vec::new();
    match view {
        View::Main => {
            main_header(&mut b, state, &mut y);
            main_body(&mut b, state, live, &mut y, &mut tracks);
        }
        View::Equalizer => {
            sub_header(
                &mut b,
                "Equalizer",
                None,
                Some(&format_eq(state.eq)),
                &mut y,
            );
            eq_body(&mut b, state, live, &mut y, &mut eq_graph);
        }
        View::Settings => {
            sub_header(&mut b, "Settings", None, None, &mut y);
            settings_body(&mut b, state, &mut y);
        }
        View::Output(slot) => {
            sub_header(
                &mut b,
                slot_title(slot),
                Some(slot_subtitle(slot)),
                None,
                &mut y,
            );
            output_body(&mut b, slot, &mut y, &mut output_ids);
        }
    }

    // Every block leaves one GAP below itself; the last one gets the padding.
    let height = y - GAP + PAD;
    if let Some(Primitive::RoundRect { rect, .. }) = b.p.first_mut() {
        rect.h = height;
    }

    Panel {
        primitives: b.p,
        hits: b.hits,
        height,
        tracks,
        eq_graph,
        output_ids,
    }
}

// ----------------------------------------------------------------- headers ---

/// The status dot's colour and the status line under the device name.
///
/// A silent dongle outranks the link state, because the link state is exactly
/// what a silent dongle has stopped telling us. Reporting SEARCHING there is
/// what made a wedge indistinguishable from a cold start.
pub fn connection_status(state: &HeadsetState, c: &Palette) -> (Color, String) {
    if state.dongle_silent {
        (c.warn, "NOT RESPONDING".to_string())
    } else {
        match state.connected {
            Some(true) => (c.live, format!("CONNECTED · {}", state.link_type())),
            Some(false) => (c.muted, "DISCONNECTED".to_string()),
            None => (c.accent, "SEARCHING".to_string()),
        }
    }
}

fn main_header(b: &mut Builder, state: &HeadsetState, y: &mut f32) {
    let c = b.c;
    let (dot, status) = connection_status(state, &c);
    b.p.push(Primitive::Circle {
        cx: PAD + 5.0,
        cy: *y + ICON_BTN / 2.0,
        r: 5.0,
        fill: Some(dot),
        stroke: None,
        stroke_w: 0.0,
    });
    let tw = CONTENT_W - 20.0 - ICON_BTN - 8.0;
    b.text(
        Rect::new(PAD + 20.0, *y + 1.0, tw, 20.0),
        &state.device_name(),
        FS_TITLE,
        W_SEMIBOLD,
        c.text,
        Align::Left,
    );
    b.text(
        Rect::new(PAD + 20.0, *y + 21.0, tw, 17.0),
        &status,
        FS_SMALL,
        W_REGULAR,
        c.muted,
        Align::Left,
    );
    let btn = Rect::new(PAD + CONTENT_W - ICON_BTN, *y, ICON_BTN, ICON_BTN);
    b.icon_button(btn, HitTarget::Gear);
    gear_icon(b, btn.center_x(), btn.center_y(), c.text);
    *y = btn.bottom() + GAP;
}

/// Back button, title, and either a subtitle under it or a value on the right.
fn sub_header(
    b: &mut Builder,
    title: &str,
    subtitle: Option<&str>,
    right: Option<&str>,
    y: &mut f32,
) {
    let c = b.c;
    let btn = Rect::new(PAD, *y, ICON_BTN, ICON_BTN);
    b.icon_button(btn, HitTarget::Back);
    back_icon(b, btn.center_x(), btn.center_y(), c.text);

    let x = btn.right() + 10.0;
    let w = PAD + CONTENT_W - x;
    match subtitle {
        Some(sub) => {
            b.text(
                Rect::new(x, *y + 1.0, w, 20.0),
                title,
                FS_TITLE,
                W_SEMIBOLD,
                c.text,
                Align::Left,
            );
            b.text(
                Rect::new(x, *y + 21.0, w, 17.0),
                sub,
                FS_SMALL,
                W_REGULAR,
                c.muted,
                Align::Left,
            );
        }
        None => b.text(
            Rect::new(x, *y, w, ICON_BTN),
            title,
            FS_TITLE,
            W_SEMIBOLD,
            c.text,
            Align::Left,
        ),
    }
    if let Some(v) = right {
        b.text(
            Rect::new(x, *y, w, ICON_BTN),
            v,
            FS_BODY,
            W_SEMIBOLD,
            c.text,
            Align::Right,
        );
    }
    *y = btn.bottom() + GAP;
}

// -------------------------------------------------------------------- main ---

pub fn banner_text(state: &HeadsetState) -> Option<&'static str> {
    // A silent dongle outranks the Synapse warning: a caution that something
    // may override these settings is noise when nothing can read or write them
    // at all, and only one banner fits.
    if state.dongle_silent {
        Some("Dongle not responding. Unplug it and plug it back in.")
    } else if state.warn_vendor_software {
        Some("Synapse is running and may override these settings.")
    } else {
        None
    }
}

fn main_body(
    b: &mut Builder,
    state: &HeadsetState,
    live: bool,
    y: &mut f32,
    tracks: &mut Vec<TrackGeometry>,
) {
    let c = b.c;

    // ---- warning banner ----------------------------------------------------
    if let Some(msg) = banner_text(state) {
        let tw = CONTENT_W - 40.0 - 12.0;
        let th = text_h(msg, FS_BODY, tw);
        let r = Rect::new(PAD, *y, CONTENT_W, th + 20.0);
        b.rrect(r, 10.0, Some(c.warn_bg), Some(c.warn));
        warning_icon(b, r.x + 21.0, r.y + 19.0, c.warn);
        b.text(
            Rect::new(r.x + 40.0, r.y + 10.0, tw, th),
            msg,
            FS_BODY,
            W_REGULAR,
            c.text,
            Align::Left,
        );
        *y = r.bottom() + GAP;
    }

    status_tiles(b, state, live, y);

    // Below the tiles, before anything is dimmed: this is the one fact a user
    // with a silent mic needs, and the app cannot fix it for them.
    if live && state.mic_mute_hardware == Some(true) {
        let msg = "The switch on the headset mutes the mic. The app can only change \
                   the Windows mute, so flip the switch to talk.";
        let h = text_h(msg, FS_SMALL, CONTENT_W - 4.0);
        b.text(
            Rect::new(PAD + 2.0, *y - 4.0, CONTENT_W - 4.0, h),
            msg,
            FS_SMALL,
            W_REGULAR,
            c.muted,
            Align::Left,
        );
        *y += h - 4.0 + GAP;
    }

    b.dim = !live;
    // What the headset lacks is left out, not drawn greyed: greyed means
    // "not readable right now".
    if state.caps.sidetone.is_some() || state.caps.game_chat.is_some() || state.mic_level.is_some()
    {
        sound_card(b, state, live, y, tracks);
    }
    if state.caps.noise.is_some() {
        noise_card(b, state, live, y);
    }
    if state.caps.eq.is_some() {
        eq_card(b, state, live, y);
    }
    if !state.caps.extras.is_empty() {
        extras_card(b, state, live, y);
    }
    b.dim = false;

    // ---- footer ------------------------------------------------------------
    let btn = Rect::new(PAD + CONTENT_W - 96.0, *y, 96.0, 36.0);
    b.text(
        Rect::new(PAD, *y, CONTENT_W - btn.w - 8.0, 36.0),
        "All values come from the headset.\n-- means not read yet.",
        FS_CAPTION,
        W_REGULAR,
        c.muted,
        Align::Left,
    );
    b.rrect(btn, SEG_BTN_RADIUS, None, Some(c.line));
    refresh_icon(b, btn.x + 20.0, btn.center_y(), c.text);
    b.text(
        Rect::new(btn.x + 34.0, btn.y, btn.w - 40.0, btn.h),
        "Refresh",
        FS_BODY,
        W_REGULAR,
        c.text,
        Align::Left,
    );
    // Refresh works without the headset, so it is never dimmed or withheld.
    b.hits.push((btn, HitTarget::Refresh));
    *y = btn.bottom() + GAP;
}

/// Battery and microphone, side by side.
fn status_tiles(b: &mut Builder, state: &HeadsetState, live: bool, y: &mut f32) {
    let c = b.c;
    let tw = (CONTENT_W - 8.0) / 2.0;
    let th = 114.0;

    // ---- battery -----------------------------------------------------------
    let bat = Rect::new(PAD, *y, tw, th);
    b.card(bat);
    let charging = state.charging == Some(true) && state.caps.charging;
    let ix = bat.x + CARD_PAD;
    let iw = bat.w - 2.0 * CARD_PAD;
    b.caption(
        Rect::new(ix, bat.y + 12.0, iw, 14.0),
        if charging { "CHARGING" } else { "BATTERY" },
        c.muted,
        Align::Left,
    );
    let pct = state.battery.filter(|_| live);
    let color = battery_color(state, &c);
    b.text(
        Rect::new(ix, bat.y + 32.0, iw, 38.0),
        &pct.map(|v| format!("{v}%"))
            .unwrap_or_else(|| "--".to_string()),
        FS_BATTERY,
        W_SEMIBOLD,
        color,
        Align::Left,
    );
    let bar = Rect::new(ix, bat.bottom() - CARD_PAD - 6.0, iw, 6.0);
    b.rrect(bar, 3.0, Some(c.seg), None);
    if let Some(p) = pct {
        let w = bar.w * p.min(100) as f32 / 100.0;
        if w > 0.0 {
            b.rrect(
                Rect::new(bar.x, bar.y, w.max(6.0), bar.h),
                3.0,
                Some(color),
                None,
            );
        }
    }

    // ---- microphone --------------------------------------------------------
    let mic = Rect::new(bat.right() + 8.0, *y, tw, th);
    let muted = state.effectively_muted().filter(|_| live);
    let (fill, stroke) = if muted == Some(true) {
        (c.danger_bg, c.danger)
    } else {
        (c.card, c.line)
    };
    b.rrect(mic, CARD_RADIUS, Some(fill), Some(stroke));
    let ix = mic.x + CARD_PAD;
    let iw = mic.w - 2.0 * CARD_PAD;
    b.caption(
        Rect::new(ix, mic.y + 12.0, iw, 14.0),
        "MICROPHONE",
        c.muted,
        Align::Left,
    );
    let (label, color) = match muted {
        Some(true) => ("Muted", c.danger),
        Some(false) => ("Live", c.live),
        None => ("--", c.muted),
    };
    let line = Rect::new(ix, mic.y + 32.0, iw, 32.0);
    mic_icon(b, ix + 8.0, line.center_y(), color, muted == Some(true));
    b.text(
        Rect::new(ix + 22.0, line.y, iw - 22.0, line.h),
        label,
        FS_MIC,
        W_SEMIBOLD,
        color,
        Align::Left,
    );
    b.text(
        Rect::new(ix, mic.y + 68.0, iw, 34.0),
        mic_source(state),
        FS_SMALL,
        W_REGULAR,
        c.muted,
        Align::Left,
    );
    if mic_clickable(state) {
        b.hits.push((mic, HitTarget::MutePill));
    }

    *y = bat.bottom() + GAP;
}

/// Game/Chat mix, sidetone and the Windows mic level, each with its own slider.
fn sound_card(
    b: &mut Builder,
    state: &HeadsetState,
    live: bool,
    y: &mut f32,
    tracks: &mut Vec<TrackGeometry>,
) {
    let mut sliders = Vec::new();
    if state.caps.game_chat.is_some() {
        sliders.push((SliderParam::GameChat, "Game / Chat mix", None));
    }
    if state.caps.sidetone.is_some() {
        // A level never read back is shown as sent, and says so.
        let hint = if state.sidetone_sent {
            "· as sent"
        } else {
            "· hear your own voice"
        };
        sliders.push((SliderParam::Sidetone, "Sidetone", Some(hint)));
    }
    if state.mic_level.is_some() {
        sliders.push((SliderParam::MicLevel, "Mic level", None));
    }
    let card = Rect::new(PAD, *y, CONTENT_W, 38.0 + 76.0 * sliders.len() as f32);
    b.card(card);
    let ix = card.x + CARD_PAD;
    let iw = card.w - 2.0 * CARD_PAD;
    let muted = b.tint(b.c.muted);
    b.caption(
        Rect::new(ix, card.y + 12.0, iw, 14.0),
        "SOUND",
        muted,
        Align::Left,
    );
    let mut sy = card.y + 38.0;
    for (param, label, hint) in sliders {
        slider(b, state, live, param, label, hint, ix, iw, &mut sy, tracks);
    }
    *y = card.bottom() + GAP;
}

#[allow(clippy::too_many_arguments)]
fn slider(
    b: &mut Builder,
    state: &HeadsetState,
    live: bool,
    param: SliderParam,
    label: &str,
    hint: Option<&str>,
    ix: f32,
    iw: f32,
    sy: &mut f32,
    tracks: &mut Vec<TrackGeometry>,
) {
    let (text, muted, accent, line) = (
        b.tint(b.c.text),
        b.tint(b.c.muted),
        b.tint(b.c.accent),
        b.tint(b.c.line),
    );
    let value = param.device_value(state).filter(|_| live);

    // ---- label row ---------------------------------------------------------
    let row = Rect::new(ix, *sy, iw, 18.0);
    b.text(row, label, FS_BODY, W_REGULAR, text, Align::Left);
    if let Some(h) = hint {
        // Placed after "Sidetone" by its measured width at this size.
        b.text(
            Rect::new(ix + 55.0, row.y, iw - 120.0, row.h),
            h,
            FS_BODY,
            W_REGULAR,
            muted,
            Align::Left,
        );
    }
    b.text(
        row,
        &format_value(param, value),
        FS_BODY,
        W_SEMIBOLD,
        text,
        Align::Right,
    );
    *sy += 22.0;

    // ---- track -------------------------------------------------------------
    let cy = *sy + 12.0;
    let g = TrackGeometry {
        x0: ix + SLIDER_KNOB_R,
        x1: ix + iw - SLIDER_KNOB_R,
        y: cy,
        param,
    };
    let track = Rect::new(ix, cy - SLIDER_TRACK_H / 2.0, iw, SLIDER_TRACK_H);
    b.rrect(track, SLIDER_TRACK_H / 2.0, Some(line), None);
    if let Some(v) = value {
        let kx = g.x_for(v);
        b.rrect(
            Rect::new(ix, track.y, kx - ix, track.h),
            SLIDER_TRACK_H / 2.0,
            Some(accent),
            None,
        );
        b.p.push(Primitive::Circle {
            cx: kx,
            cy,
            r: SLIDER_KNOB_R,
            fill: Some(accent),
            stroke: Some(b.c.card),
            stroke_w: 2.0,
        });
    }
    if live {
        b.hits.push((
            Rect::new(ix - 4.0, *sy, iw + 8.0, 24.0),
            HitTarget::Slider(param),
        ));
        tracks.push(g);
    }
    *sy += 28.0;

    // ---- end labels --------------------------------------------------------
    let labels = Rect::new(ix, *sy, iw, 14.0);
    for (text, align) in
        param
            .end_labels()
            .into_iter()
            .zip([Align::Left, Align::Center, Align::Right])
    {
        if !text.is_empty() {
            b.text(labels, text, FS_CAPTION, W_REGULAR, muted, align);
        }
    }
    *sy += 14.0 + 12.0;
}

/// A row of segments, the active one filled with the accent.
fn segmented(
    b: &mut Builder,
    row: Rect,
    segments: &[(&str, HitTarget)],
    active: Option<usize>,
    size: f32,
    enabled: bool,
) {
    let seg = b.tint(b.c.seg);
    b.rrect(row, SEG_RADIUS, Some(seg), b.seg_stroke());
    let n = segments.len() as f32;
    let w = (row.w - 2.0 * SEG_PAD - (n - 1.0) * 2.0) / n;
    for (i, (label, target)) in segments.iter().enumerate() {
        let r = Rect::new(
            row.x + SEG_PAD + i as f32 * (w + 2.0),
            row.y + SEG_PAD,
            w,
            row.h - 2.0 * SEG_PAD,
        );
        let on = active == Some(i);
        if on {
            let accent = b.tint(b.c.accent);
            b.rrect(r, SEG_BTN_RADIUS, Some(accent), None);
        }
        let (color, weight) = if on {
            (b.c.on_accent, W_SEMIBOLD)
        } else {
            (b.c.text, W_REGULAR)
        };
        let color = b.tint(color);
        b.text(r, label, size, weight, color, Align::Center);
        if enabled {
            b.hits.push((r, *target));
        }
    }
}

/// A device's extra settings, one segmented row each. Lets a headset add a
/// toggle or a choice without a widget of its own.
fn extras_card(b: &mut Builder, state: &HeadsetState, live: bool, y: &mut f32) {
    let extras = state.caps.extras;
    let row_h = 18.0 + 6.0 + SEG_BTN_H + 2.0 * SEG_PAD + 12.0;
    let card = Rect::new(PAD, *y, CONTENT_W, 38.0 + row_h * extras.len() as f32);
    b.card(card);
    let ix = card.x + CARD_PAD;
    let iw = card.w - 2.0 * CARD_PAD;
    let muted = b.tint(b.c.muted);
    b.caption(
        Rect::new(ix, card.y + 12.0, iw, 14.0),
        "HEADSET",
        muted,
        Align::Left,
    );
    let mut ry = card.y + 38.0;
    for (i, e) in extras.iter().enumerate() {
        let value = state.extras.get(i).copied().flatten().filter(|_| live);
        let text = b.tint(b.c.text);
        let row = Rect::new(ix, ry, iw, 18.0);
        b.text(row, e.title, FS_BODY, W_REGULAR, text, Align::Left);
        let shown = match value {
            Some(v) => e.label(v).map_or_else(|| format!("{v}"), str::to_string),
            None => "--".into(),
        };
        let shown = if e.access == headset_driver::Access::Sent && value.is_some() {
            format!("{shown} (sent)")
        } else {
            shown
        };
        b.text(row, &shown, FS_BODY, W_SEMIBOLD, text, Align::Right);
        let choices: Vec<(u8, &str)> = match e.kind {
            headset_driver::ExtraKind::Toggle => vec![(0, "Off"), (1, "On")],
            headset_driver::ExtraKind::Choice(c) => c.to_vec(),
        };
        let segs: Vec<(&str, HitTarget)> = choices
            .iter()
            .map(|(v, l)| {
                (
                    *l,
                    HitTarget::Extra {
                        index: i as u8,
                        value: *v,
                    },
                )
            })
            .collect();
        let active = value.and_then(|v| choices.iter().position(|(c, _)| *c == v));
        segmented(
            b,
            Rect::new(ix, ry + 24.0, iw, SEG_BTN_H + 2.0 * SEG_PAD),
            &segs,
            active,
            FS_SMALL,
            live,
        );
        ry += row_h;
    }
    *y = card.bottom() + GAP;
}

/// Mode segments and the four ANC level buttons.
///
/// The level buttons are drawn in every recognised mode, dimmed outside ANC:
/// the device retains the level and lands on it when ANC comes back, so
/// hiding it would claim the level is unknown while the device reports it.
fn noise_card(b: &mut Builder, state: &HeadsetState, live: bool, y: &mut f32) {
    let noise = state.noise.filter(|_| live);
    let active = active_noise_segment(noise);
    let anc = noise.is_some_and(|n| n.mode == NoiseMode::Anc);
    let hint = active.is_some() && !anc;

    let h = 12.0 + 16.0 + 10.0 + 40.0 + 10.0 + 32.0 + if hint { 20.0 } else { 0.0 } + 12.0;
    let card = Rect::new(PAD, *y, CONTENT_W, h);
    b.card(card);
    let ix = card.x + CARD_PAD;
    let iw = card.w - 2.0 * CARD_PAD;
    b.caption_row(
        Rect::new(ix, card.y + 12.0, iw, 16.0),
        "NOISE CONTROL",
        &format_noise(noise),
    );
    segmented(
        b,
        Rect::new(ix, card.y + 38.0, iw, SEG_BTN_H + 2.0 * SEG_PAD),
        &[
            ("Off", HitTarget::NoiseOff),
            ("ANC", HitTarget::NoiseAnc),
            ("Ambient", HitTarget::NoiseAmbient),
        ],
        active,
        FS_BODY,
        live,
    );

    // ---- ANC level ---------------------------------------------------------
    let ry = card.y + 88.0;
    let c = b.c;
    let shade = |col: Color| {
        if anc {
            col
        } else {
            col.with_alpha(DISABLED_ALPHA)
        }
    };
    b.text(
        Rect::new(ix, ry, 64.0, 32.0),
        "ANC level",
        FS_BODY,
        W_REGULAR,
        shade(c.text),
        Align::Left,
    );
    // An unrecognised mode byte lights nothing: byte 1's meaning is only
    // established alongside the three observed modes.
    let level = noise.filter(|_| active.is_some()).map(|n| n.anc_level);
    let bx = ix + 74.0;
    let bw = (iw - 74.0 - 3.0 * 4.0) / 4.0;
    for (i, l) in (ANC_LEVEL_RANGE.0..=ANC_LEVEL_RANGE.1).enumerate() {
        let r = Rect::new(bx + i as f32 * (bw + 4.0), ry, bw, 32.0);
        let on = level == Some(l);
        b.rrect(
            r,
            SEG_BTN_RADIUS,
            on.then_some(shade(c.accent)),
            Some(shade(c.line)),
        );
        // The vendor UI's own numbers. Nothing observed establishes which end
        // is the stronger cancellation, so they are not called low and high.
        b.text(
            r,
            &l.to_string(),
            FS_BODY,
            if on { W_SEMIBOLD } else { W_REGULAR },
            shade(if on { c.on_accent } else { c.text }),
            Align::Center,
        );
        if anc {
            b.hits.push((r, HitTarget::AncLevel(l)));
        }
    }
    if hint {
        b.text(
            Rect::new(ix, ry + 38.0, iw, 14.0),
            "Kept by the headset for when ANC is on again.",
            FS_CAPTION,
            W_REGULAR,
            c.muted,
            Align::Left,
        );
    }
    *y = card.bottom() + GAP;
}

/// Preset segments, a small curve of the active preset, and the way into the
/// band editor.
fn eq_card(b: &mut Builder, state: &HeadsetState, live: bool, y: &mut f32) {
    let eq = state.eq.filter(|_| live);
    let card = Rect::new(PAD, *y, CONTENT_W, 202.0);
    b.card(card);
    let ix = card.x + CARD_PAD;
    let iw = card.w - 2.0 * CARD_PAD;
    b.caption_row(
        Rect::new(ix, card.y + 12.0, iw, 16.0),
        "EQUALIZER",
        &format_eq(eq),
    );
    eq_presets(
        b,
        Rect::new(ix, card.y + 38.0, iw, SEG_BTN_H + 2.0 * SEG_PAD),
        eq,
        live,
    );

    // ---- mini curve --------------------------------------------------------
    let area = Rect::new(ix, card.y + 88.0, iw, 56.0);
    let mid = area.center_y();
    let line = b.tint(b.c.line);
    b.dashed(area.x, area.right(), mid, line);
    if let Some(t) = eq {
        let step = (area.w - 8.0) / (BANDS_HZ.len() - 1) as f32;
        let points = t
            .bands
            .iter()
            .enumerate()
            .map(|(i, db)| (area.x + 4.0 + i as f32 * step, mid - *db as f32 * 4.0))
            .collect();
        let accent = b.tint(b.c.accent);
        b.p.push(Primitive::Path {
            points,
            closed: false,
            fill: None,
            stroke: Some(accent),
            stroke_w: 2.0,
        });
    }

    // ---- link --------------------------------------------------------------
    let link = Rect::new(ix, card.y + 154.0, iw, 36.0);
    let (seg, text, muted) = (b.tint(b.c.seg), b.tint(b.c.text), b.tint(b.c.muted));
    b.rrect(link, SEG_BTN_RADIUS, Some(seg), b.seg_stroke());
    b.text(
        Rect::new(link.x + 10.0, link.y, link.w - 30.0, link.h),
        "Edit the 10 bands",
        FS_BODY,
        W_REGULAR,
        text,
        Align::Left,
    );
    chevron_icon(b, link.right() - 14.0, link.center_y(), muted);
    if live {
        b.hits.push((link, HitTarget::OpenEq));
    }
    *y = card.bottom() + GAP;
}

fn eq_presets(b: &mut Builder, row: Rect, eq: Option<EqTable>, live: bool) {
    let segments: Vec<(&str, HitTarget)> = EQ_SEGMENTS
        .iter()
        .zip(0u8..)
        .map(|(n, s)| (*n, HitTarget::EqPreset(s)))
        .collect();
    // Slots 4 to 8 light no segment: none of the four names them.
    let active = eq
        .map(|t| t.slot as usize)
        .filter(|s| *s < EQ_SEGMENTS.len());
    segmented(b, row, &segments, active, FS_SMALL, live);
}

// --------------------------------------------------------------- equalizer ---

fn eq_body(
    b: &mut Builder,
    state: &HeadsetState,
    live: bool,
    y: &mut f32,
    eq_graph: &mut Option<EqGraph>,
) {
    let c = b.c;
    let eq = state.eq.filter(|_| live);
    b.dim = !live;
    eq_presets(
        b,
        Rect::new(PAD, *y, CONTENT_W, SEG_BTN_H + 2.0 * SEG_PAD),
        eq,
        live,
    );
    *y += SEG_BTN_H + 2.0 * SEG_PAD + GAP;

    let writable = eq.is_some_and(|t| WRITE_SLOTS.contains(&t.slot));
    if let Some(t) = eq.filter(|_| !writable) {
        let msg = if t.slot == headset_protocol::TRAY_SLOT {
            "A game profile is active. Game profiles in the tray menu switch it as \
             games start and stop. Pick a preset above to edit bands."
                .to_string()
        } else {
            format!(
                "Slot {} is active. It was set in Synapse. This app can show it but not \
                 change it. Pick a preset above to edit bands.",
                t.slot
            )
        };
        let th = text_h(&msg, FS_SMALL, CONTENT_W - 24.0);
        let r = Rect::new(PAD, *y, CONTENT_W, th + 20.0);
        b.rrect(r, 10.0, None, Some(c.line));
        b.text(
            Rect::new(r.x + 12.0, r.y + 10.0, r.w - 24.0, th),
            &msg,
            FS_SMALL,
            W_REGULAR,
            c.muted,
            Align::Left,
        );
        *y = r.bottom() + GAP;
    }

    // ---- band card ---------------------------------------------------------
    let card = Rect::new(PAD, *y, CONTENT_W, 248.0);
    b.card(card);
    let ix = card.x + 6.0;
    let iw = card.w - 12.0;
    let muted = b.tint(c.muted);
    let head = Rect::new(ix + 6.0, card.y + 12.0, iw - 12.0, 14.0);
    b.text(head, "BANDS", FS_CAPTION, W_REGULAR, muted, Align::Left);
    b.text(
        head,
        "−6 … +6 dB",
        FS_CAPTION,
        W_REGULAR,
        muted,
        Align::Right,
    );

    let col = iw / BANDS_HZ.len() as f32;
    let vy = card.y + 34.0;
    let sy = vy + 22.0;
    let g = EqGraph {
        x0: ix + col / 2.0,
        x1: ix + col * (BANDS_HZ.len() as f32 - 0.5),
        top: sy + 8.0,
        bottom: sy + 152.0,
    };
    // Read-only slots are drawn but faded, so they do not look draggable.
    let shade = |col: Color| {
        if writable && live {
            col
        } else {
            col.with_alpha(DISABLED_ALPHA)
        }
    };
    let line = b.tint(c.line);
    b.hline(ix, ix + iw, g.top, line);
    b.hline(ix, ix + iw, g.bottom, line);
    b.dashed(ix, ix + iw, g.y_for(0), c.muted.with_alpha(0x99));

    for (i, hz) in BANDS_HZ.iter().enumerate() {
        let x = g.x_for(i);
        b.rrect(
            Rect::new(x - 2.0, g.top, 4.0, g.bottom - g.top),
            2.0,
            Some(shade(c.line)),
            None,
        );
        b.text(
            Rect::new(x - col / 2.0, sy + 166.0, col, 14.0),
            &band_label(*hz),
            FS_CAPTION,
            W_REGULAR,
            muted,
            Align::Center,
        );
    }
    if let Some(t) = eq {
        let points: Vec<(f32, f32)> = t
            .bands
            .iter()
            .enumerate()
            .map(|(i, db)| (g.x_for(i), g.y_for(*db)))
            .collect();
        b.p.push(Primitive::Path {
            points: points.clone(),
            closed: false,
            fill: None,
            stroke: Some(shade(c.accent).with_alpha(0x8C)),
            stroke_w: 2.0,
        });
        let zero = g.y_for(0);
        for ((x, py), db) in points.into_iter().zip(t.bands) {
            b.rrect(
                Rect::new(x - 2.0, py.min(zero), 4.0, (py - zero).abs()),
                2.0,
                Some(shade(c.accent)),
                None,
            );
            b.p.push(Primitive::Circle {
                cx: x,
                cy: py,
                r: 7.0,
                fill: Some(shade(c.accent)),
                stroke: Some(c.card),
                stroke_w: 2.0,
            });
            let label = if db > 0 {
                format!("+{db}")
            } else {
                db.to_string()
            };
            b.text(
                Rect::new(x - col / 2.0, vy, col, 16.0),
                &label,
                FS_CAPTION,
                W_SEMIBOLD,
                b.tint(c.text),
                Align::Center,
            );
        }
    }
    if writable {
        b.hits
            .push((Rect::new(ix, sy, iw, 160.0), HitTarget::EqBands));
        *eq_graph = Some(g);
    }
    b.dim = false;
    *y = card.bottom() + GAP;

    let help = "Drag a band and let go to send it. The headset stores each preset \
                itself, so your changes stay without the app. Slots 4–8 can be read \
                here but not written.";
    let h = text_h(help, FS_SMALL, CONTENT_W);
    b.text(
        Rect::new(PAD, *y, CONTENT_W, h),
        help,
        FS_SMALL,
        W_REGULAR,
        c.muted,
        Align::Left,
    );
    *y += h + GAP;
}

// ---------------------------------------------------------------- settings ---

/// What the Appearance card says above its segments.
///
/// `System` names the theme it actually resolved to, so `AUTO` is not a black
/// box on a machine whose Windows is dark.
pub fn appearance_subtitle(a: Appearance) -> String {
    match a {
        Appearance::Light => "Light theme".to_string(),
        Appearance::Dark => "Dark theme".to_string(),
        Appearance::System => {
            let resolved = if crate::settings::windows_prefers_light() {
                "light"
            } else {
                "dark"
            };
            format!("Following Windows — {resolved}")
        }
    }
}

/// One toggle row in a settings group.
struct Row<'a> {
    title: &'static str,
    desc: &'a str,
    target: HitTarget,
    on: bool,
    /// Replaces the description, in the danger colour, when the feature this
    /// row governs failed. The failure happens with nobody watching, so the
    /// row has to be able to answer "why not" whenever they get round to asking.
    problem: Option<Problem>,
    /// Device rows shown under the toggle.
    devices: Vec<Slot>,
}

fn settings_body(b: &mut Builder, state: &HeadsetState, y: &mut f32) {
    let c = b.c;

    // Problems are recorded one at a time, and each belongs to the feature that
    // earned it -- and only while it is on, because a message about something
    // switched off is noise.
    let switch_on = crate::settings_switch_output();
    let split_on = crate::settings_split_game_and_chat();
    let problem = crate::settings_output_problem();

    // ---- which headset -----------------------------------------------------
    // Shown with one headset too, so it is clear which profile is in use; a
    // second plugged-in headset adds a segment to switch to.
    if !state.devices.is_empty() {
        group_caption(b, y, "HEADSET IN USE", None);
        let card = Rect::new(
            PAD,
            *y,
            CONTENT_W,
            SEG_BTN_H + 2.0 * SEG_PAD + 2.0 * CARD_PAD,
        );
        b.card(card);
        let segs: Vec<(&str, HitTarget)> = state
            .devices
            .iter()
            .enumerate()
            .map(|(i, d)| (d.name, HitTarget::Device(i as u8)))
            .collect();
        let active = state
            .devices
            .iter()
            .position(|d| Some(d.key) == state.device_key);
        segmented(
            b,
            Rect::new(
                card.x + CARD_PAD,
                card.y + CARD_PAD,
                card.w - 2.0 * CARD_PAD,
                SEG_BTN_H + 2.0 * SEG_PAD,
            ),
            &segs,
            active,
            FS_SMALL,
            true,
        );
        *y = card.bottom() + GAP;
    }

    // ---- headset -----------------------------------------------------------
    // Only through the dongle the values were captured on, and only while the
    // headset says which one it holds: a segment lit on a guess would be a lie.
    if state.caps.wheel.is_some() {
        if let Some(current) = state.wheel {
            group_caption(b, y, "HEADSET", Some("stored on the headset"));
            let card = Rect::new(PAD, *y, CONTENT_W, 105.0);
            b.card(card);
            let ix = card.x + CARD_PAD;
            let iw = card.w - 2.0 * CARD_PAD;
            b.text(
                Rect::new(ix, card.y + 12.0, iw, 19.0),
                "Headset wheel",
                FS_ROW,
                W_REGULAR,
                c.text,
                Align::Left,
            );
            b.text(
                Rect::new(ix, card.y + 31.0, iw, 16.0),
                crate::state::wheel_meaning(Some(current)),
                FS_SMALL,
                W_REGULAR,
                c.muted,
                Align::Left,
            );
            let segs: Vec<(&str, HitTarget)> = crate::state::WHEEL_FUNCTIONS
                .iter()
                .map(|(v, label)| (*label, HitTarget::Wheel(*v)))
                .collect();
            let active = crate::state::WHEEL_FUNCTIONS
                .iter()
                .position(|(v, _)| *v == current);
            segmented(
                b,
                Rect::new(ix, card.y + 55.0, iw, 38.0),
                &segs,
                active,
                FS_SMALL,
                true,
            );
            *y = card.bottom() + GAP;
        }
    }

    // ---- sound output ------------------------------------------------------
    group_caption(b, y, "SOUND OUTPUT", Some("Windows"));
    row_group(
        b,
        y,
        &[
            Row {
                title: "Switch output when off",
                desc: "Move Windows sound to another device while the headset is off, and back.",
                target: HitTarget::ToggleOutputSwitch,
                on: switch_on,
                problem: problem.filter(|p| !p.is_about_split() && switch_on),
                // Always shown, even with the switch off: choosing the device
                // is what makes the toggle do anything, so it is not hidden
                // behind it.
                devices: vec![Slot::Fallback],
            },
            Row {
                title: "Split game and chat",
                desc: "Calls use the chat channel, everything else the game channel.",
                target: HitTarget::ToggleSplit,
                on: split_on,
                problem: problem.filter(|p| p.is_about_split() && split_on),
                // Revealed by the toggle right above them, so nothing is out
                // of reach and two inert rows are not on show.
                devices: if split_on {
                    vec![Slot::Game, Slot::Chat]
                } else {
                    Vec::new()
                },
            },
        ],
    );

    // ---- notifications & shortcuts -----------------------------------------
    // ---- equalizer profiles ------------------------------------------------
    if state.caps.eq.as_ref().is_some_and(|e| e.profiles) {
        group_caption(b, y, "EQUALIZER", Some("per game"));
        row_group(
            b,
            y,
            &[Row {
                title: "Game profiles",
                desc: "Switch the EQ while a listed game runs.",
                target: HitTarget::ToggleGameProfiles,
                on: crate::settings_game_profiles(),
                problem: None,
                devices: Vec::new(),
            }],
        );
        let btn = Rect::new(PAD, *y - GAP + 4.0, CONTENT_W, 32.0);
        b.rrect(btn, SEG_BTN_RADIUS, None, Some(c.line));
        b.text(
            Rect::new(btn.x + 12.0, btn.y, btn.w - 24.0, btn.h),
            "Edit game profiles...",
            FS_SMALL,
            W_REGULAR,
            c.text,
            Align::Left,
        );
        b.hits.push((btn, HitTarget::EditProfiles));
        *y = btn.bottom() + GAP;
    }

    group_caption(b, y, "NOTIFICATIONS & SHORTCUTS", None);
    row_group(
        b,
        y,
        &[
            Row {
                title: "Show changes on screen",
                desc: "A small notice when a setting changes on the headset.",
                target: HitTarget::ToggleOsd,
                on: crate::settings_osd(),
                problem: None,
                devices: Vec::new(),
            },
            Row {
                title: "Low battery warning",
                desc: "Notify once at 15% battery.",
                target: HitTarget::ToggleLowBattery,
                on: crate::settings_warn_low_battery(),
                problem: None,
                devices: Vec::new(),
            },
            Row {
                title: "Synapse warning",
                desc: "Warn when Synapse may override settings.",
                target: HitTarget::ToggleWarning,
                on: crate::settings_show_warning(),
                problem: None,
                devices: Vec::new(),
            },
            Row {
                title: "Global hotkeys",
                desc: "Ctrl+Alt + M mute · N noise · G/C balance · P EQ.",
                target: HitTarget::ToggleHotkeys,
                on: crate::settings_hotkeys(),
                problem: None,
                devices: Vec::new(),
            },
        ],
    );

    // ---- app ---------------------------------------------------------------
    group_caption(b, y, "APP", None);
    let update = crate::update::status();
    let update_text = update.text();
    row_group(
        b,
        y,
        &[
            Row {
                title: "Start with Windows",
                desc: "Launch the tray app when you sign in.",
                target: HitTarget::ToggleStartup,
                on: crate::settings_run_on_startup(),
                problem: None,
                devices: Vec::new(),
            },
            Row {
                title: "Check for updates",
                desc: &update_text,
                target: HitTarget::ToggleAutoUpdate,
                on: crate::settings_auto_update(),
                problem: None,
                devices: Vec::new(),
            },
        ],
    );
    let btn = Rect::new(PAD, *y - GAP + 4.0, CONTENT_W, 32.0);
    let install = update.available().is_some();
    b.rrect(
        btn,
        SEG_BTN_RADIUS,
        install.then_some(c.accent),
        Some(if install { c.accent } else { c.line }),
    );
    b.text(
        Rect::new(btn.x + 12.0, btn.y, btn.w - 24.0, btn.h),
        if install {
            "Install update"
        } else if update.busy() {
            "Checking..."
        } else {
            "Check now"
        },
        FS_SMALL,
        W_REGULAR,
        if install { c.on_accent } else { c.text },
        Align::Left,
    );
    if !update.busy() {
        b.hits.push((btn, HitTarget::UpdateAction));
    }
    *y = btn.bottom() + GAP;

    // ---- appearance --------------------------------------------------------
    group_caption(b, y, "APPEARANCE", None);
    let card = Rect::new(PAD, *y, CONTENT_W, 86.0);
    b.card(card);
    let ix = card.x + CARD_PAD;
    let iw = card.w - 2.0 * CARD_PAD;
    b.text(
        Rect::new(ix, card.y + 12.0, iw, 16.0),
        &appearance_subtitle(crate::settings::appearance()),
        FS_SMALL,
        W_REGULAR,
        c.muted,
        Align::Left,
    );
    let active = match crate::settings::appearance() {
        Appearance::System => 0,
        Appearance::Dark => 1,
        Appearance::Light => 2,
    };
    segmented(
        b,
        Rect::new(ix, card.y + 36.0, iw, 38.0),
        &[
            ("AUTO", HitTarget::AppearanceSystem),
            ("DARK", HitTarget::AppearanceDark),
            ("LIGHT", HitTarget::AppearanceLight),
        ],
        Some(active),
        FS_SMALL,
        true,
    );
    *y = card.bottom() + GAP;

    b.text(
        Rect::new(PAD, *y, CONTENT_W, 14.0),
        &format!(
            "Headset Tray {} · right-click the tray icon to exit",
            env!("CARGO_PKG_VERSION")
        ),
        FS_CAPTION,
        W_REGULAR,
        c.muted,
        Align::Center,
    );
    *y += 14.0 + GAP;
}

fn group_caption(b: &mut Builder, y: &mut f32, title: &str, sub: Option<&str>) {
    let r = Rect::new(PAD + 4.0, *y, CONTENT_W - 8.0, 14.0);
    let muted = b.c.muted;
    b.caption(r, title, muted, Align::Left);
    if let Some(s) = sub {
        b.text(r, s, FS_CAPTION, W_REGULAR, muted, Align::Right);
    }
    *y += 14.0 + 6.0;
}

/// Toggle rows joined into one card, separated by hairlines.
fn row_group(b: &mut Builder, y: &mut f32, rows: &[Row]) {
    let c = b.c;
    let desc_w = CONTENT_W - 2.0 * CARD_PAD - TOGGLE_W - 12.0;
    let row_h = |r: &Row| {
        let desc = r.problem.map(|p| p.short()).unwrap_or(r.desc);
        20.0 + 19.0 + text_h(desc, FS_SMALL, desc_w)
    };
    let total: f32 = rows
        .iter()
        .map(|r| row_h(r) + r.devices.len() as f32 * 40.0)
        .sum();
    let card = Rect::new(PAD, *y, CONTENT_W, total);
    b.card(card);
    let ix = card.x + CARD_PAD;

    let mut ry = card.y;
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            b.hline(card.x, card.right(), ry, c.line);
        }
        let h = row_h(r);
        let desc = r.problem.map(|p| p.short()).unwrap_or(r.desc);
        b.text(
            Rect::new(ix, ry + 10.0, desc_w, 19.0),
            r.title,
            FS_ROW,
            W_REGULAR,
            c.text,
            Align::Left,
        );
        b.text(
            Rect::new(ix, ry + 29.0, desc_w, h - 39.0),
            desc,
            FS_SMALL,
            W_REGULAR,
            if r.problem.is_some() {
                c.danger
            } else {
                c.muted
            },
            Align::Left,
        );
        toggle(
            b,
            Rect::new(
                card.right() - CARD_PAD - TOGGLE_W,
                ry + (h - TOGGLE_H) / 2.0,
                TOGGLE_W,
                TOGGLE_H,
            ),
            r.on,
        );
        b.hits.push((Rect::new(card.x, ry, card.w, h), r.target));
        ry += h;

        for slot in &r.devices {
            b.hline(card.x, card.right(), ry, c.line);
            let row = Rect::new(card.x, ry, card.w, 40.0);
            b.text(
                Rect::new(card.x + 24.0, ry, 110.0, row.h),
                slot_title(*slot),
                FS_BODY,
                W_REGULAR,
                c.text,
                Align::Left,
            );
            let chosen = crate::settings_output_choice(*slot);
            let value =
                output_choice_subtitle(*slot, chosen.as_ref().map(|(n, p)| (n.as_str(), *p)));
            b.text(
                Rect::new(card.x + 134.0, ry, card.w - 134.0 - 30.0, row.h),
                &ellipsize(&value, 24),
                FS_SMALL,
                W_REGULAR,
                c.muted,
                Align::Right,
            );
            chevron_icon(b, card.right() - 16.0, row.center_y(), c.muted);
            b.hits.push((row, HitTarget::OpenOutputPicker(*slot)));
            ry += row.h;
        }
    }
    *y = card.bottom() + GAP;
}

fn toggle(b: &mut Builder, r: Rect, on: bool) {
    let c = b.c;
    b.rrect(
        r,
        r.h / 2.0,
        Some(if on { c.accent } else { c.seg }),
        Some(if on { c.accent } else { c.line }),
    );
    let inset = r.h / 2.0;
    b.p.push(Primitive::Circle {
        cx: if on { r.right() - inset } else { r.x + inset },
        cy: r.center_y(),
        r: TOGGLE_KNOB_R,
        fill: Some(if on { c.on_accent } else { c.muted }),
        stroke: None,
        stroke_w: 0.0,
    });
}

// ------------------------------------------------------------------ picker ---

/// What a slot is called, in its settings row and as the picker's title.
fn slot_title(slot: Slot) -> &'static str {
    match slot {
        Slot::Fallback => "Play through",
        Slot::Game => "Game channel",
        Slot::Chat => "Chat channel",
    }
}

/// The picker's subtitle: what the slot is *for*. The settings row has no room
/// for it, and the picker is where somebody is actually deciding.
fn slot_subtitle(slot: Slot) -> &'static str {
    match slot {
        Slot::Fallback => "While the headset is powered off",
        Slot::Game => "Ordinary sound, while the split is on",
        Slot::Chat => "Calls, while the split is on",
    }
}

fn slot_note(slot: Slot) -> &'static str {
    match slot {
        Slot::Fallback => {
            "Windows sound moves here when the headset turns off, and back when it turns on."
        }
        Slot::Game => "Windows plays ordinary sound here while the split is on.",
        Slot::Chat => "Calls and voice chat play here while the split is on.",
    }
}

/// What a device row says on its right.
///
/// `chosen` is the stored device's name and whether it is present on the
/// machine right now. A stored device that is currently absent is named rather
/// than hidden: "Speakers (Realtek Audio)" being unplugged is worth seeing, and
/// falling back to the prompt would suggest the setting was never made. The
/// prompt names the slot, because "Choose a device" three times over does not
/// say which of the three is still unanswered.
pub fn output_choice_subtitle(slot: Slot, chosen: Option<(&str, bool)>) -> String {
    match chosen {
        Some((name, true)) => name.to_string(),
        Some((name, false)) => format!("{name} — not connected"),
        None => match slot {
            Slot::Fallback => "Choose a device".to_string(),
            Slot::Game => "Choose the game channel".to_string(),
            Slot::Chat => "Choose the chat channel".to_string(),
        },
    }
}

/// The output picker: every active playback device, with the chosen one marked.
///
/// A list rather than a native dropdown because the panel is a layered window
/// that hides as soon as it loses activation — opening a menu owned by another
/// window would close the very panel the menu belongs to.
fn output_body(b: &mut Builder, slot: Slot, y: &mut f32, ids: &mut Vec<String>) {
    let c = b.c;
    let devices = crate::output_devices();
    let chosen_id = crate::settings_output_choice_id(slot);

    if devices.is_empty() {
        let r = Rect::new(PAD, *y, CONTENT_W, 64.0);
        b.rrect(r, CARD_RADIUS, None, Some(c.line));
        b.text(
            r,
            "No playback devices found",
            FS_BODY,
            W_REGULAR,
            c.muted,
            Align::Center,
        );
        *y = r.bottom() + GAP;
    } else {
        // Every device, never a truncated list: silently dropping the one the
        // user was looking for is worse than a tall panel. Names wrap to a
        // second line rather than being cut: the end of "Speakers (BlackShark
        // V3 Pro USB - Chat)" is the part that tells two devices apart.
        const ROW: f32 = 52.0;
        let card = Rect::new(PAD, *y, CONTENT_W, devices.len() as f32 * ROW);
        b.card(card);
        for (i, (id, name)) in devices.iter().enumerate() {
            let row = Rect::new(card.x, card.y + i as f32 * ROW, card.w, ROW);
            if i > 0 {
                b.hline(card.x, card.right(), row.y, c.line);
            }
            let selected = chosen_id.as_deref() == Some(id.as_str());
            b.text(
                Rect::new(
                    row.x + CARD_PAD,
                    row.y,
                    row.w - 2.0 * CARD_PAD - 28.0,
                    row.h,
                ),
                name,
                FS_ROW,
                if selected { W_SEMIBOLD } else { W_REGULAR },
                c.text,
                Align::Left,
            );
            if selected {
                check_icon(b, row.right() - 22.0, row.center_y(), c.accent);
            }
            b.hits.push((row, HitTarget::OutputChoice(i)));
            ids.push(id.clone());
        }
        *y = card.bottom() + GAP;
    }

    let note = slot_note(slot);
    let h = text_h(note, FS_SMALL, CONTENT_W);
    b.text(
        Rect::new(PAD, *y, CONTENT_W, h),
        note,
        FS_SMALL,
        W_REGULAR,
        c.muted,
        Align::Left,
    );
    *y += h + GAP;
}

// ------------------------------------------------------------------- icons ---
// Drawn as primitives rather than an icon font, so they render identically
// regardless of which fonts are installed.

fn gear_icon(b: &mut Builder, cx: f32, cy: f32, c: Color) {
    b.p.push(Primitive::Circle {
        cx,
        cy,
        r: 3.5,
        fill: None,
        stroke: Some(c),
        stroke_w: 1.6,
    });
    for i in 0..8 {
        let a = std::f32::consts::PI * 2.0 * (i as f32 / 8.0);
        let (s, co) = a.sin_cos();
        b.p.push(Primitive::Line {
            x0: cx + co * 5.8,
            y0: cy + s * 5.8,
            x1: cx + co * 8.0,
            y1: cy + s * 8.0,
            w: 1.6,
            color: c,
        });
    }
}

fn mic_icon(b: &mut Builder, cx: f32, cy: f32, c: Color, muted: bool) {
    b.p.push(Primitive::RoundRect {
        rect: Rect::new(cx - 3.0, cy - 7.5, 6.0, 10.0),
        radius: 3.0,
        fill: None,
        stroke: Some(c),
        stroke_w: 1.6,
    });
    b.p.push(Primitive::Path {
        points: vec![
            (cx - 6.0, cy - 0.5),
            (cx - 6.0, cy + 1.5),
            (cx - 3.0, cy + 5.0),
            (cx + 3.0, cy + 5.0),
            (cx + 6.0, cy + 1.5),
            (cx + 6.0, cy - 0.5),
        ],
        closed: false,
        fill: None,
        stroke: Some(c),
        stroke_w: 1.6,
    });
    b.p.push(Primitive::Line {
        x0: cx,
        y0: cy + 5.0,
        x1: cx,
        y1: cy + 8.0,
        w: 1.6,
        color: c,
    });
    if muted {
        b.p.push(Primitive::Line {
            x0: cx - 7.5,
            y0: cy + 8.0,
            x1: cx + 7.5,
            y1: cy - 8.0,
            w: 1.8,
            color: c,
        });
    }
}

fn warning_icon(b: &mut Builder, cx: f32, cy: f32, c: Color) {
    b.p.push(Primitive::Path {
        points: vec![(cx, cy - 8.0), (cx + 8.5, cy + 7.0), (cx - 8.5, cy + 7.0)],
        closed: true,
        fill: None,
        stroke: Some(c),
        stroke_w: 1.6,
    });
    b.p.push(Primitive::Line {
        x0: cx,
        y0: cy - 2.0,
        x1: cx,
        y1: cy + 2.0,
        w: 1.6,
        color: c,
    });
    b.p.push(Primitive::Line {
        x0: cx,
        y0: cy + 4.0,
        x1: cx,
        y1: cy + 4.6,
        w: 1.6,
        color: c,
    });
}

fn refresh_icon(b: &mut Builder, cx: f32, cy: f32, c: Color) {
    b.p.push(Primitive::Path {
        points: vec![
            (cx + 6.0, cy - 1.0),
            (cx + 4.0, cy - 5.0),
            (cx - 1.0, cy - 6.5),
            (cx - 5.5, cy - 3.5),
            (cx - 6.0, cy + 1.5),
            (cx - 3.0, cy + 5.5),
            (cx + 2.0, cy + 6.0),
        ],
        closed: false,
        fill: None,
        stroke: Some(c),
        stroke_w: 1.5,
    });
    b.p.push(Primitive::Path {
        points: vec![
            (cx + 2.5, cy - 4.5),
            (cx + 6.5, cy - 1.5),
            (cx + 3.0, cy + 1.5),
        ],
        closed: false,
        fill: None,
        stroke: Some(c),
        stroke_w: 1.5,
    });
}

/// The "opens another screen" chevron, pointing the way the panel will move.
fn chevron_icon(b: &mut Builder, cx: f32, cy: f32, c: Color) {
    b.p.push(Primitive::Path {
        points: vec![(cx - 2.5, cy - 4.5), (cx + 2.5, cy), (cx - 2.5, cy + 4.5)],
        closed: false,
        fill: None,
        stroke: Some(c),
        stroke_w: 1.6,
    });
}

fn back_icon(b: &mut Builder, cx: f32, cy: f32, c: Color) {
    b.p.push(Primitive::Path {
        points: vec![(cx + 3.0, cy - 6.0), (cx - 3.0, cy), (cx + 3.0, cy + 6.0)],
        closed: false,
        fill: None,
        stroke: Some(c),
        stroke_w: 1.8,
    });
}

fn check_icon(b: &mut Builder, cx: f32, cy: f32, c: Color) {
    b.p.push(Primitive::Path {
        points: vec![
            (cx - 6.0, cy + 0.5),
            (cx - 1.5, cy + 5.0),
            (cx + 6.5, cy - 5.0),
        ],
        closed: false,
        fill: None,
        stroke: Some(c),
        stroke_w: 2.0,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> HeadsetState {
        let v3 = headset_device::profile_by_key("razer-blackshark-v3-pro").unwrap();
        HeadsetState {
            device: headset_driver::Snapshot {
                caps: headset_driver::capabilities_of(v3, 0x101B),
                device_key: Some(v3.key),
                device_name: Some("BlackShark V3 Pro PS HID".into()),
                connected: Some(true),
                battery: Some(49),
                sidetone: Some(0),
                game_chat: Some(10),
                noise: Some(NoiseControl {
                    mode: NoiseMode::Anc,
                    anc_level: 3,
                }),
                mic_mute_hardware: Some(false),
                product_id: Some(0x101B),
                eq: Some(EqTable {
                    slot: 1,
                    bands: [2, 2, 0, 0, 1, 1, 2, 3, 3, 3],
                }),
                ..Default::default()
            },
            mic_mute_os: Some(false),
            mic_level: None,
            warn_vendor_software: true,
        }
    }

    #[test]
    fn mic_level_slider_appears_only_when_windows_reports_a_level() {
        let p = build(&connected(), View::Main);
        assert!(p.track(SliderParam::MicLevel).is_none());
        let mut s = connected();
        s.mic_level = Some(42);
        let p = build(&s, View::Main);
        let g = p.track(SliderParam::MicLevel).expect("mic level track");
        assert_eq!(g.value_at(g.x1), 100);
        assert_eq!(format_value(SliderParam::MicLevel, Some(42)), "42%");
    }

    fn targets(p: &Panel) -> Vec<HitTarget> {
        p.hits.iter().map(|(_, t)| *t).collect()
    }

    fn texts(p: &Panel) -> Vec<&str> {
        p.primitives
            .iter()
            .filter_map(|prim| match prim {
                Primitive::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn hit_rect(p: &Panel, want: HitTarget) -> Rect {
        p.hits
            .iter()
            .find(|(_, t)| *t == want)
            .unwrap_or_else(|| panic!("{want:?} is not reachable"))
            .0
    }

    fn in_mode(mode: NoiseMode, anc_level: u8) -> HeadsetState {
        {
            let mut s = connected();
            s.noise = Some(NoiseControl { mode, anc_level });
            s
        }
    }

    // ---- sliders -----------------------------------------------------------

    #[test]
    fn both_sliders_are_offered_at_once() {
        // The old panel hid one behind a switch button. Both are now always on
        // screen, each with its own region and geometry.
        let p = build(&connected(), View::Main);
        for param in [SliderParam::GameChat, SliderParam::Sidetone] {
            let g = p.track(param).expect("geometry for both sliders");
            assert_eq!(p.hit(g.x_for(5), g.y), Some(HitTarget::Slider(param)));
        }
        let a = hit_rect(&p, HitTarget::Slider(SliderParam::GameChat));
        let b = hit_rect(&p, HitTarget::Slider(SliderParam::Sidetone));
        assert!(a.bottom() <= b.y, "the two sliders overlap");
    }

    #[test]
    fn value_and_position_round_trip_at_every_step() {
        for param in [SliderParam::Sidetone, SliderParam::GameChat] {
            let g = TrackGeometry {
                x0: 26.0,
                x1: 332.0,
                y: 100.0,
                param,
            };
            for v in 0..=param.max() {
                assert_eq!(g.value_at(g.x_for(v)), v, "{param:?} value {v}");
            }
        }
    }

    #[test]
    fn positions_clamp_outside_the_track() {
        let g = TrackGeometry {
            x0: 26.0,
            x1: 332.0,
            y: 0.0,
            param: SliderParam::GameChat,
        };
        assert_eq!(g.value_at(-500.0), 0);
        assert_eq!(g.value_at(9999.0), 20);
    }

    #[test]
    fn value_text_matches_the_mockups_exactly() {
        use SliderParam::*;
        assert_eq!(format_value(GameChat, Some(10)), "Balanced");
        assert_eq!(format_value(GameChat, Some(17)), "Chat +7");
        assert_eq!(format_value(GameChat, Some(3)), "Game +7");
        assert_eq!(format_value(Sidetone, Some(0)), "Off");
        assert_eq!(format_value(Sidetone, Some(14)), "14");
        assert_eq!(format_value(Sidetone, None), "--");
        assert_eq!(format_value(GameChat, None), "--");
    }

    #[test]
    fn a_released_slider_keeps_showing_where_it_was_released() {
        let s = with_sliders(connected(), None, Some((SliderParam::Sidetone, 12)));
        assert_eq!(s.sidetone, Some(12));
    }

    #[test]
    fn a_live_drag_wins_over_a_value_still_being_confirmed() {
        let s = with_sliders(
            connected(),
            Some((SliderParam::GameChat, 3)),
            Some((SliderParam::GameChat, 17)),
        );
        assert_eq!(s.game_chat, Some(3));
    }

    #[test]
    fn a_pending_value_stays_on_its_own_slider() {
        let s = with_sliders(connected(), None, Some((SliderParam::Sidetone, 12)));
        assert_eq!(s.game_chat, connected().game_chat);
    }

    #[test]
    fn the_dragged_value_is_what_gets_drawn() {
        let s = with_sliders(connected(), Some((SliderParam::GameChat, 17)), None);
        assert!(texts(&build(&s, View::Main)).contains(&"Chat +7"));
    }

    // ---- noise -------------------------------------------------------------

    #[test]
    fn the_noise_row_offers_all_three_modes_as_separate_regions() {
        let p = build(&connected(), View::Main);
        let segs: Vec<Rect> = [
            HitTarget::NoiseOff,
            HitTarget::NoiseAnc,
            HitTarget::NoiseAmbient,
        ]
        .iter()
        .map(|t| hit_rect(&p, *t))
        .collect();
        assert!(segs[0].right() <= segs[1].x, "off overlaps anc");
        assert!(segs[1].right() <= segs[2].x, "anc overlaps ambient");
        assert!(segs[0].x >= PAD && segs[2].right() <= PAD + CONTENT_W);
    }

    #[test]
    fn the_active_segment_follows_the_device_mode() {
        let at = |m| {
            active_noise_segment(Some(NoiseControl {
                mode: m,
                anc_level: 3,
            }))
        };
        assert_eq!(at(NoiseMode::Off), Some(0));
        assert_eq!(at(NoiseMode::Anc), Some(1));
        assert_eq!(at(NoiseMode::Ambient), Some(2));
        // A mode byte we have no evidence for must not light a segment.
        assert_eq!(at(NoiseMode::Unrecognised(0x02)), None);
        assert_eq!(active_noise_segment(None), None);
    }

    #[test]
    fn the_level_buttons_take_input_only_in_anc_mode() {
        let anc = build(&in_mode(NoiseMode::Anc, 3), View::Main);
        for l in 1..=4 {
            assert!(targets(&anc).contains(&HitTarget::AncLevel(l)));
        }
        for mode in [
            NoiseMode::Off,
            NoiseMode::Ambient,
            NoiseMode::Unrecognised(2),
        ] {
            let p = build(&in_mode(mode, 3), View::Main);
            assert!(
                !targets(&p)
                    .iter()
                    .any(|t| matches!(t, HitTarget::AncLevel(_))),
                "{mode:?} has no level to set"
            );
        }
    }

    #[test]
    fn outside_anc_the_panel_says_the_level_is_kept() {
        let hint = "Kept by the headset for when ANC is on again.";
        assert!(texts(&build(&in_mode(NoiseMode::Off, 2), View::Main)).contains(&hint));
        assert!(!texts(&build(&in_mode(NoiseMode::Anc, 2), View::Main)).contains(&hint));
    }

    #[test]
    fn noise_text_never_claims_more_than_was_observed() {
        let at = |m, l| {
            format_noise(Some(NoiseControl {
                mode: m,
                anc_level: l,
            }))
        };
        assert_eq!(at(NoiseMode::Off, 4), "Off");
        assert_eq!(at(NoiseMode::Anc, 3), "ANC 3");
        assert_eq!(at(NoiseMode::Ambient, 4), "Ambient");
        assert_eq!(at(NoiseMode::Unrecognised(0x02), 4), "--");
        assert_eq!(format_noise(None), "--");
    }

    // ---- equalizer ---------------------------------------------------------

    #[test]
    fn the_main_view_offers_presets_and_the_way_to_the_bands() {
        let p = build(&connected(), View::Main);
        for slot in 0..4 {
            assert!(targets(&p).contains(&HitTarget::EqPreset(slot)));
        }
        assert!(targets(&p).contains(&HitTarget::OpenEq));
        assert!(p.eq_graph.is_none(), "bands are edited in their own view");
        assert_eq!(format_eq(connected().eq), "Game");
    }

    #[test]
    fn eq_graph_maps_both_ways() {
        let p = build(&connected(), View::Equalizer);
        let g = p.eq_graph.expect("live with a writable slot active");
        for band in 0..BANDS_HZ.len() {
            assert_eq!(g.band_at(g.x_for(band)), band);
        }
        for db in -6..=6 {
            assert_eq!(g.db_at(g.y_for(db)), db);
        }
        assert_eq!(g.db_at(g.top - 50.0), 6);
        assert_eq!(g.db_at(g.bottom + 50.0), -6);
    }

    #[test]
    fn eq_bands_take_no_input_when_unknown_or_on_an_unwritten_slot() {
        let mut s = connected();
        s.eq = None;
        assert!(build(&s, View::Equalizer).eq_graph.is_none());
        assert_eq!(format_eq(None), "--");

        s.eq = Some(EqTable {
            slot: 4,
            bands: [0; 10],
        });
        let p = build(&s, View::Equalizer);
        assert!(p.eq_graph.is_none(), "slot 4 was never written");
        assert!(texts(&p).iter().any(|t| t.starts_with("Slot 4 is active")));
        assert_eq!(format_eq(s.eq), "Slot 4");
    }

    // ---- microphone and battery -------------------------------------------

    #[test]
    fn the_mic_tile_names_who_is_muting() {
        let at = |hw, os| {
            mic_source(&{
                let mut s = connected();
                s.mic_mute_hardware = Some(hw);
                s.mic_mute_os = Some(os);
                s
            })
        };
        assert_eq!(at(false, false), "Click to mute in Windows");
        assert_eq!(at(false, true), "In Windows · click to unmute");
        assert_eq!(at(true, false), "By the headset switch");
        assert_eq!(at(true, true), "Headset switch and Windows");
    }

    #[test]
    fn a_click_is_offered_only_when_it_changes_what_is_shown() {
        let p = |hw, os| {
            build(
                &{
                    let mut s = connected();
                    s.mic_mute_hardware = Some(hw);
                    s.mic_mute_os = Some(os);
                    s
                },
                View::Main,
            )
        };
        assert!(targets(&p(false, false)).contains(&HitTarget::MutePill));
        assert!(targets(&p(false, true)).contains(&HitTarget::MutePill));
        // Software cannot release the switch, so muted by it alone, a click
        // would change nothing visible.
        assert!(!targets(&p(true, false)).contains(&HitTarget::MutePill));
        // Muted by both, the click clears the Windows half.
        assert!(targets(&p(true, true)).contains(&HitTarget::MutePill));
    }

    #[test]
    fn a_low_battery_is_drawn_in_the_danger_colour_unless_charging() {
        let c = DARK;
        let at = |pct, charging| {
            battery_color(
                &{
                    let mut s = connected();
                    s.battery = Some(pct);
                    s.charging = charging;
                    s
                },
                &c,
            )
        };
        assert_eq!(at(15, None), c.danger);
        assert_eq!(at(16, None), c.text);
        assert_eq!(at(10, Some(true)), c.text);
        let unknown = {
            let mut s = connected();
            s.connected = Some(false);
            s
        };
        assert_eq!(battery_color(&unknown, &c), c.muted);
    }

    // ---- connection states -------------------------------------------------

    #[test]
    fn a_disconnected_panel_offers_no_headset_controls() {
        let mut s = connected();
        s.connected = Some(false);
        let p = build(&s, View::Main);
        for t in targets(&p) {
            assert!(
                matches!(t, HitTarget::Gear | HitTarget::Refresh),
                "{t:?} must not be clickable while disconnected"
            );
        }
        assert!(p.tracks.is_empty());
    }

    #[test]
    fn a_disconnected_panel_shows_no_stale_values() {
        // The fixture still holds the last values read; none may be drawn.
        let mut s = connected();
        s.connected = Some(false);
        let p = build(&s, View::Main);
        let t = texts(&p);
        for stale in ["49%", "Balanced", "ANC 3", "Game", "Live"] {
            assert!(!t.contains(&stale), "{stale} drawn while disconnected");
        }
    }

    #[test]
    fn a_silent_dongle_is_not_reported_as_searching_or_connected() {
        let mut s = connected();
        s.dongle_silent = true;
        let p = build(&s, View::Main);
        let t = texts(&p);
        assert!(!t.contains(&"SEARCHING"), "{t:?}");
        assert!(!t.iter().any(|x| x.starts_with("CONNECTED")), "{t:?}");
        assert!(t
            .iter()
            .any(|x| x.contains("Unplug it and plug it back in")));
    }

    #[test]
    fn the_banner_appears_only_when_warranted() {
        let with = build(&connected(), View::Main);
        let mut s = connected();
        s.warn_vendor_software = false;
        let without = build(&s, View::Main);
        assert!(with.height > without.height);
    }

    // ---- views -------------------------------------------------------------

    #[test]
    fn only_the_main_view_offers_the_gear_and_every_other_view_back() {
        let main = build(&connected(), View::Main);
        assert!(targets(&main).contains(&HitTarget::Gear));
        for view in [
            View::Equalizer,
            View::Settings,
            View::Output(Slot::Fallback),
        ] {
            let p = build(&connected(), view);
            assert!(!targets(&p).contains(&HitTarget::Gear), "{view:?}");
            assert!(targets(&p).contains(&HitTarget::Back), "{view:?}");
            assert!(p.tracks.is_empty(), "{view:?} has no slider");
        }
    }

    #[test]
    fn settings_offers_every_toggle() {
        let p = build(&connected(), View::Settings);
        for want in [
            HitTarget::ToggleStartup,
            HitTarget::ToggleWarning,
            HitTarget::ToggleLowBattery,
            HitTarget::ToggleHotkeys,
            HitTarget::ToggleOutputSwitch,
            HitTarget::ToggleSplit,
            HitTarget::OpenOutputPicker(Slot::Fallback),
            HitTarget::AppearanceSystem,
            HitTarget::AppearanceDark,
            HitTarget::AppearanceLight,
        ] {
            assert!(targets(&p).contains(&want), "{want:?} missing");
        }
    }

    #[test]
    fn no_two_settings_regions_overlap() {
        let p = build(&connected(), View::Settings);
        for (i, (a, ta)) in p.hits.iter().enumerate() {
            for (b, tb) in &p.hits[i + 1..] {
                let overlap =
                    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom();
                assert!(!overlap, "{ta:?} overlaps {tb:?}");
            }
        }
    }

    #[test]
    fn the_wheel_is_offered_only_on_the_pc_dongle_with_a_known_value() {
        let mut s = connected();
        s.wheel = Some(0x00);
        assert!(!targets(&build(&s, View::Settings)).contains(&HitTarget::Wheel(0x00)));
        s.caps = headset_driver::capabilities_of(
            headset_device::profile_by_key("razer-blackshark-v3-pro").unwrap(),
            headset_device::V3_PRO_PC_DONGLE,
        );
        assert!(targets(&build(&s, View::Settings)).contains(&HitTarget::Wheel(0x00)));
        s.wheel = None;
        assert!(!targets(&build(&s, View::Settings)).contains(&HitTarget::Wheel(0x00)));
    }

    /// The channel rows follow the split toggle, whichever way the machine
    /// running this has it set.
    #[test]
    fn the_channel_rows_are_shown_exactly_when_the_split_is_on() {
        let p = build(&connected(), View::Settings);
        let split_on = crate::settings_split_game_and_chat();
        assert_eq!(
            targets(&p).contains(&HitTarget::OpenOutputPicker(Slot::Game)),
            split_on
        );
        assert_eq!(
            targets(&p).contains(&HitTarget::OpenOutputPicker(Slot::Chat)),
            split_on
        );
    }

    #[test]
    fn the_appearance_subtitle_says_what_actually_resolved() {
        assert_eq!(appearance_subtitle(Appearance::Light), "Light theme");
        assert_eq!(appearance_subtitle(Appearance::Dark), "Dark theme");
        let s = appearance_subtitle(Appearance::System);
        assert!(s.starts_with("Following Windows"), "{s}");
        assert!(s.ends_with("light") || s.ends_with("dark"), "{s}");
    }

    /// The three slots are chosen from one picker drawing one list, so the
    /// wording is all that tells a user which choice they are making.
    #[test]
    fn the_three_slots_are_told_apart_wherever_they_are_named() {
        let slots = [Slot::Fallback, Slot::Game, Slot::Chat];
        for f in [slot_title, slot_subtitle, slot_note] {
            let set: std::collections::BTreeSet<&str> = slots.iter().map(|s| f(*s)).collect();
            assert_eq!(set.len(), slots.len(), "{set:?}");
        }
    }

    #[test]
    fn the_output_subtitle_distinguishes_unset_from_unplugged() {
        assert_eq!(
            output_choice_subtitle(Slot::Fallback, None),
            "Choose a device"
        );
        assert_eq!(
            output_choice_subtitle(Slot::Fallback, Some(("Speakers", true))),
            "Speakers"
        );
        let gone = output_choice_subtitle(Slot::Fallback, Some(("Speakers", false)));
        assert!(gone.starts_with("Speakers") && gone.contains("not connected"));
        let prompts: std::collections::BTreeSet<String> = [Slot::Fallback, Slot::Game, Slot::Chat]
            .iter()
            .map(|s| output_choice_subtitle(*s, None))
            .collect();
        assert_eq!(prompts.len(), 3);
    }

    #[test]
    fn the_picker_view_lists_ids_in_the_order_it_drew_them() {
        let p = build(&connected(), View::Output(Slot::Fallback));
        let choices: Vec<usize> = p
            .hits
            .iter()
            .filter_map(|(_, t)| match t {
                HitTarget::OutputChoice(i) => Some(*i),
                _ => None,
            })
            .collect();
        assert_eq!(choices.len(), p.output_ids.len());
        assert!(choices.iter().enumerate().all(|(n, i)| n == *i));
    }

    #[test]
    fn the_panel_is_the_specified_width() {
        let p = build(&connected(), View::Main);
        match p.primitives.first() {
            Some(Primitive::RoundRect { rect, .. }) => {
                assert_eq!(rect.w, 342.0);
                assert_eq!(rect.h, p.height);
            }
            other => panic!("expected the panel background first, got {other:?}"),
        }
    }

    #[test]
    fn wrapped_text_gets_room_for_every_line() {
        assert_eq!(text_h("short", 12.0, 300.0), 17.0);
        assert!(text_h(&"word ".repeat(40), 12.0, 300.0) >= 3.0 * 17.0);
        assert_eq!(text_h("a\nb", 11.0, 300.0), 2.0 * 16.0);
    }
}
