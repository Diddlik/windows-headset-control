//! The main window, drawn by Slint.
//!
//! It runs on the tray's own thread: Slint's event loop replaces the tray's
//! message loop and pumps the tray and panel windows along with its own. So the
//! window reads the same state the panel does, without locks across threads.
//!
//! The window decides nothing. Clicks are posted to the tray window as the same
//! `WM_COMMAND` ids the tray menu uses, and every text comes from the
//! formatters the panel uses, so the two cannot disagree.

use std::cell::RefCell;

use slint::ComponentHandle;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_COMMAND};

use crate::output::Slot;
use crate::state::{HeadsetState, WHEEL_FUNCTIONS};
use crate::ui::layout::{self, SliderParam};
use crate::ui::theme;
use headset_protocol::WRITE_SLOTS;

slint::include_modules!();

thread_local! {
    /// Created on first open and kept: closing only hides it.
    static WINDOW: RefCell<Option<MainWindow>> = const { RefCell::new(None) };
    /// Endpoint ids behind the `outputs` names the window last showed, so a
    /// picked index resolves to the device that was on screen.
    static OUTPUT_IDS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The slots the window's pickers count, in order.
pub const SLOTS: [Slot; 3] = [Slot::Fallback, Slot::Game, Slot::Chat];

/// The endpoint id behind the `i`th device the window offered.
pub fn output_id(i: usize) -> Option<String> {
    OUTPUT_IDS.with(|ids| ids.borrow().get(i).cloned())
}

/// Shows the window on one of its pages.
pub fn open_page(owner: isize, state: &HeadsetState, page: i32) {
    open(owner, state);
    WINDOW.with(|cell| {
        if let Some(w) = cell.borrow().as_ref() {
            w.set_page(page);
        }
    });
}

/// Shows the window, creating it on first use.
pub fn open(owner: isize, state: &HeadsetState) {
    WINDOW.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            match MainWindow::new() {
                Ok(w) => {
                    wire(&w, owner);
                    *cell = Some(w);
                }
                Err(e) => {
                    tracing::error!("creating the main window failed: {e}");
                    return;
                }
            }
        }
        let Some(w) = cell.as_ref() else { return };
        load_outputs(w);
        apply(w, state);
        if let Err(e) = w.show() {
            tracing::error!("showing the main window failed: {e}");
        }
    });
}

/// What the Game profiles page shows. Set by the tray before every update,
/// because the profiles live with the tray, not in the headset state.
#[derive(Clone, Debug, Default)]
pub struct ProfilesView {
    pub on: bool,
    pub applied: Option<String>,
    pub file: Option<crate::profiles::ProfileFile>,
    pub error: Option<String>,
    /// Executables with a window open, offered as games to add.
    pub programs: Vec<String>,
}

thread_local! {
    static PROFILES_VIEW: RefCell<ProfilesView> = RefCell::new(ProfilesView::default());
    /// Why the last change from the page was not saved.
    static EDIT_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Changes the profile file from the page, then has the tray reload it.
fn change_profiles(owner: isize, change: impl FnOnce(&mut crate::profiles::ProfileFile)) {
    let result = crate::profiles::default_path()
        .ok_or_else(|| "no APPDATA folder".to_string())
        .and_then(|path| crate::profiles::edit(&path, change));
    if let Err(e) = &result {
        tracing::warn!("game profiles not saved: {e}");
    }
    EDIT_ERROR.with(|x| *x.borrow_mut() = result.err());
    post(owner, super::ID_PROFILES_EDITED);
}

pub fn set_profiles(view: ProfilesView) {
    PROFILES_VIEW.with(|v| *v.borrow_mut() = view);
}

/// The curve a profile names, for its row.
fn curve_label(p: &crate::profiles::Profile) -> String {
    match (&p.preset, p.bands) {
        (_, Some(_)) => "Custom curve".into(),
        (Some(key), None) => headset_protocol::library_preset(key)
            .map_or_else(|| key.clone(), |l| l.name.to_string()),
        (None, None) => "--".into(),
    }
}

fn apply_profiles(w: &MainWindow, s: &HeadsetState) {
    w.set_has_eq_profiles(s.caps.eq.as_ref().is_some_and(|e| e.profiles));
    let v = PROFILES_VIEW.with(|v| v.borrow().clone());
    w.set_profiles_on(v.on);
    let error = EDIT_ERROR.with(|x| x.borrow().clone()).or(v.error.clone());
    w.set_profiles_error(error.unwrap_or_default().into());
    let status = match (&v.applied, v.on) {
        (_, false) => "Off. When on, the EQ changes to a game's curve while it runs.".to_string(),
        (Some(name), true) => format!("On. In use now: {name}"),
        (None, true) => "On. Waiting for a game below, or for the headset.".to_string(),
    };
    w.set_profiles_status(status.into());
    let file = v.file.unwrap_or_default();
    let default = file.default.as_deref().and_then(|d| {
        file.profiles
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(d))
    });
    w.set_default_options(list(
        std::iter::once("Leave the EQ as it is".into())
            .chain(file.profiles.iter().map(|p| p.name.as_str().into()))
            .collect(),
    ));
    w.set_default_index(default.map_or(0, |i| i as i32 + 1));
    w.set_programs(list(v.programs.iter().map(|p| p.as_str().into()).collect()));
    w.set_profile_rows(list(
        file.profiles
            .iter()
            .map(|p| ProfileRow {
                name: p.name.clone().into(),
                games: if p.processes.is_empty() {
                    "no program: for when no game runs".into()
                } else {
                    p.processes.join(", ").into()
                },
                curve: match (&p.preset, p.bands) {
                    (Some(key), None) => headset_protocol::LIBRARY
                        .iter()
                        .position(|l| l.key == key)
                        .map_or(-1, |i| i as i32),
                    _ => -1,
                },
                curve_label: curve_label(p).into(),
                applied: v.on && v.applied.as_deref() == Some(p.name.as_str()),
                is_default: file
                    .default
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(&p.name)),
            })
            .collect(),
    ));
    w.set_library(list(
        headset_protocol::LIBRARY
            .iter()
            .map(|l| l.name.into())
            .collect(),
    ));
    w.set_headsets(list(
        headset_device::PROFILES
            .iter()
            .map(|p| {
                let plugged = s.devices.iter().any(|d| d.key == p.key);
                let active = s.device_key == Some(p.key);
                HeadsetRow {
                    name: p.name.into(),
                    status: if active {
                        "In use"
                    } else if plugged {
                        "Plugged in"
                    } else {
                        "Not plugged in"
                    }
                    .into(),
                    can_use: plugged && !active,
                    active,
                }
            })
            .collect(),
    ));
}

/// An extra's segments as `(value, label)`, in the order the window and the
/// panel draw them.
pub(super) fn extra_choices(e: &headset_driver::Extra) -> Vec<(u8, &'static str)> {
    match e.kind {
        headset_driver::ExtraKind::Toggle => vec![(0, "Off"), (1, "On")],
        headset_driver::ExtraKind::Choice(c) => c.to_vec(),
    }
}

/// Pushes new state into the window, if it exists.
pub fn update(state: &HeadsetState) {
    WINDOW.with(|cell| {
        if let Some(w) = cell.borrow().as_ref() {
            apply(w, state);
        }
    });
}

/// Every control posts the `WM_COMMAND` id the tray already handles. Values
/// arrive from Slint as `i32` and are clamped to what the id range accepts.
fn wire(w: &MainWindow, owner: isize) {
    use super::*;
    let at = |base: usize, v: i32, max: u8| base + v.clamp(0, max as i32) as usize;
    w.on_refresh(move || post(owner, ID_REFRESH));
    w.on_toggle_mic(move || post(owner, ID_MUTE));
    w.on_set_mix(move |v| post(owner, at(ID_GAMECHAT_BASE, v, GAMECHAT_MAX)));
    w.on_set_side(move |v| post(owner, at(ID_SIDETONE_BASE, v, SIDETONE_MAX)));
    w.on_set_mic_level(move |v| post(owner, at(ID_MIC_LEVEL_BASE, v, 100)));
    w.on_set_noise(move |i| post(owner, at(ID_NOISE_BASE, i, 2)));
    w.on_set_anc(move |l| post(owner, at(ID_ANC_BASE, l, 4).max(ID_ANC_BASE + 1)));
    w.on_set_eq_preset(move |i| post(owner, at(ID_EQ_PRESET_BASE, i, 3)));
    w.on_set_eq_band(move |band, db| {
        let band = band.clamp(0, 9) as usize;
        let db = (db.clamp(-6, 6) + 6) as usize;
        post(owner, ID_EQ_BAND_BASE + band * 13 + db);
    });
    w.on_set_wheel(move |i| post(owner, at(ID_WHEEL_BASE, i, 3)));
    w.on_toggle(move |i| post(owner, at(ID_TOGGLE_BASE, i, 6)));
    w.on_choose_device(move |i| post(owner, at(ID_DEVICE_BASE, i, 9)));
    w.on_use_headset(move |i| post(owner, at(ID_HEADSET_BASE, i, 9)));
    w.on_toggle_profiles(move || post(owner, ID_GAME_PROFILES));
    w.on_edit_profiles(move || post(owner, ID_EDIT_PROFILES));
    w.on_apply_library(move |i| post(owner, at(ID_LIBRARY_BASE, i, 19)));
    w.on_set_curve(move |p, c| {
        if let Some(l) = headset_protocol::LIBRARY.get(c.max(0) as usize) {
            change_profiles(owner, |f| f.set_preset(p.max(0) as usize, l.key));
        }
    });
    w.on_remove_profile(move |p| change_profiles(owner, |f| f.remove(p.max(0) as usize)));
    w.on_set_default(move |i| {
        change_profiles(owner, |f| f.set_default((i > 0).then(|| i as usize - 1)));
    });
    w.on_add_game(move |i| {
        let exe = PROFILES_VIEW.with(|v| v.borrow().programs.get(i.max(0) as usize).cloned());
        if let Some(exe) = exe {
            change_profiles(owner, |f| {
                f.add_game(&exe);
            });
        }
    });
    w.on_toggle_auto_update(move || post(owner, ID_AUTO_UPDATE));
    w.on_check_update(move || post(owner, ID_CHECK_UPDATE));
    w.on_install_update(move || post(owner, ID_INSTALL_UPDATE));
    w.on_set_extra(move |i, c| post(owner, ID_EXTRA_BASE + at(0, i, 9) * 20 + at(0, c, 19)));
    w.on_set_appearance(move |i| post(owner, at(ID_APPEARANCE_BASE, i, 2)));
    w.on_choose_output(move |slot, i| {
        post(owner, ID_OUTPUT_BASE + at(0, slot, 2) * 100 + at(0, i, 99));
    });
}

/// Re-reads the playback devices the pickers offer.
fn load_outputs(w: &MainWindow) {
    let (ids, names): (Vec<String>, Vec<slint::SharedString>) = crate::output_devices()
        .into_iter()
        .map(|(id, name)| (id, name.into()))
        .unzip();
    OUTPUT_IDS.with(|o| *o.borrow_mut() = ids);
    w.set_outputs(list(names));
}

fn list<T: Clone + 'static>(v: Vec<T>) -> slint::ModelRc<T> {
    slint::ModelRc::new(slint::VecModel::from(v))
}

/// The curve through the knob centres, in the graph's 540 x 204 px: ten
/// 54 px columns, +6 dB at the top.
fn eq_path(bands: &[i8; 10]) -> String {
    bands
        .iter()
        .enumerate()
        .map(|(i, db)| {
            let cmd = if i == 0 { 'M' } else { 'L' };
            let x = 54 * i + 27;
            let y = 17 * (6 - i32::from(*db));
            format!("{cmd}{x} {y}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn post(owner: isize, id: usize) {
    unsafe {
        let _ = PostMessageW(HWND(owner as *mut _), WM_COMMAND, WPARAM(id), LPARAM(0));
    }
}

fn color(c: theme::Color) -> slint::Color {
    slint::Color::from_argb_u8(c.3, c.0, c.1, c.2)
}

fn apply(w: &MainWindow, s: &HeadsetState) {
    let p = theme::palette();
    let t = w.global::<Theme>();
    t.set_bg(color(p.bg));
    t.set_card(color(p.card));
    t.set_line(color(p.line));
    t.set_seg(color(p.seg));
    t.set_text(color(p.text));
    t.set_muted(color(p.muted));
    t.set_accent(color(p.accent));
    t.set_on_accent(color(p.on_accent));
    t.set_live(color(p.live));
    t.set_danger(color(p.danger));
    t.set_danger_bg(color(p.danger_bg));
    t.set_warn(color(p.warn));
    t.set_warn_bg(color(p.warn_bg));

    let live = layout::is_live(s);
    let (dot, status) = layout::connection_status(s, &p);
    w.set_device_name(s.device_name().into());
    w.set_dot(color(dot));
    w.set_status_text(status.into());

    let charging = s.charging == Some(true) && s.caps.charging;
    w.set_battery_caption(if charging { "CHARGING" } else { "BATTERY" }.into());
    let pct = s.battery.filter(|_| live);
    w.set_battery_text(
        pct.map(|v| format!("{v}%"))
            .unwrap_or_else(|| "--".into())
            .into(),
    );
    w.set_battery_fraction(pct.map(|v| v.min(100) as f32 / 100.0).unwrap_or(-1.0));
    w.set_battery_color(color(layout::battery_color(s, &p)));

    let muted = s.effectively_muted().filter(|_| live);
    let (mic, mic_color) = match muted {
        Some(true) => ("Muted", p.danger),
        Some(false) => ("Live", p.live),
        None => ("--", p.muted),
    };
    w.set_mic_text(mic.into());
    w.set_mic_color(color(mic_color));
    w.set_mic_muted(muted == Some(true));
    w.set_mic_sub(layout::mic_source(s).into());
    w.set_mic_clickable(layout::mic_clickable(s));

    let short = if s.dongle_silent {
        "Not responding"
    } else {
        match s.connected {
            Some(true) => "Connected",
            Some(false) => "Disconnected",
            None => "Searching",
        }
    };
    w.set_conn_short(short.into());
    // The V3 Pro comes in a PC and a PlayStation variant; nothing else here
    // has a variant worth naming.
    let model = match s.product_id {
        Some(headset_device::V3_PRO_PS_DONGLE) => "PS model",
        Some(headset_device::V3_PRO_PC_DONGLE | headset_device::V3_PRO_WIRED) => "PC model",
        _ => "",
    };
    w.set_conn_sub(if live {
        let link = if s.link_type() == "USB CABLE" {
            "USB cable"
        } else {
            "2.4 GHz"
        };
        if model.is_empty() {
            link.into()
        } else {
            format!("{model} · {link}").into()
        }
    } else {
        model.into()
    });
    w.set_banner(layout::banner_text(s).unwrap_or("").into());

    let int = |v: Option<u8>| v.filter(|_| live).map_or(-1, i32::from);
    w.set_live(live);
    w.set_mix_value(int(s.game_chat));
    w.set_side_value(int(s.sidetone));
    w.set_mic_level_value(int(s.mic_level));
    w.set_mic_level_text(
        layout::format_value(SliderParam::MicLevel, s.mic_level.filter(|_| live)).into(),
    );
    let noise = s.noise.filter(|_| live);
    let mode = layout::active_noise_segment(noise);
    w.set_noise_mode(mode.map_or(-1, |m| m as i32));
    // The level only means something alongside a recognised mode.
    w.set_anc_level(int(noise.filter(|_| mode.is_some()).map(|n| n.anc_level)));
    w.set_mix_text(
        layout::format_value(SliderParam::GameChat, s.game_chat.filter(|_| live)).into(),
    );
    w.set_noise_text(layout::format_noise(s.noise.filter(|_| live)).into());
    w.set_eq_text(layout::format_eq(s.eq.filter(|_| live)).into());

    let eq = s.eq.filter(|_| live);
    w.set_eq_slot(eq.map_or(-1, |t| i32::from(t.slot)));
    w.set_eq_writable(eq.is_some_and(|t| WRITE_SLOTS.contains(&t.slot)));
    w.set_eq_bands(list(
        eq.map(|t| t.bands.iter().map(|b| i32::from(*b)).collect())
            .unwrap_or_default(),
    ));
    w.set_eq_path(eq.map(|t| eq_path(&t.bands)).unwrap_or_default().into());

    // Only through the dongle the values were captured on, and only while the
    // headset says which one it holds.
    let dongle = s.caps.wheel.is_some();
    w.set_wheel_available(dongle);
    let wheel = s
        .wheel
        .filter(|_| live && dongle)
        .and_then(|v| WHEEL_FUNCTIONS.iter().position(|(x, _)| *x == v));
    w.set_wheel_active(wheel.map_or(-1, |i| i as i32));
    w.set_wheel_meaning(crate::state::wheel_meaning(s.wheel.filter(|_| live && dongle)).into());

    apply_profiles(w, s);
    let update = crate::update::status();
    w.set_auto_update(crate::settings::auto_update());
    w.set_update_status(update.text().into());
    w.set_update_available(update.available().is_some());
    w.set_update_busy(update.busy());

    // What the headset has; the rest is left out.
    let caps = &s.caps;
    w.set_has_mix(caps.game_chat.is_some());
    w.set_has_side(caps.sidetone.is_some());
    w.set_has_mic_level(s.mic_level.is_some());
    w.set_has_noise(caps.noise.is_some());
    w.set_has_eq(caps.eq.is_some());
    let side_text = if s.sidetone_sent && s.sidetone.is_some() {
        format!(
            "{} (sent)",
            layout::format_value(SliderParam::Sidetone, s.sidetone.filter(|_| live))
        )
    } else {
        layout::format_value(SliderParam::Sidetone, s.sidetone.filter(|_| live))
    };
    w.set_side_text(side_text.clone().into());
    let mut rows = Vec::new();
    let mut row = |label: &str, value: String, page: i32| {
        rows.push(OverviewRow {
            label: label.into(),
            value: value.into(),
            page,
        })
    };
    if caps.game_chat.is_some() {
        row(
            "Game / Chat mix",
            layout::format_value(SliderParam::GameChat, s.game_chat.filter(|_| live)),
            1,
        );
    }
    if caps.sidetone.is_some() {
        row("Sidetone", side_text, 1);
    }
    if s.mic_level.is_some() {
        row(
            "Mic level",
            layout::format_value(SliderParam::MicLevel, s.mic_level.filter(|_| live)),
            1,
        );
    }
    if caps.noise.is_some() {
        row(
            "Noise control",
            layout::format_noise(s.noise.filter(|_| live)),
            1,
        );
    }
    if caps.eq.is_some() {
        row("Equalizer", layout::format_eq(s.eq.filter(|_| live)), 2);
    }
    for (i, e) in caps.extras.iter().enumerate() {
        let v = s.extras.get(i).copied().flatten().filter(|_| live);
        row(
            e.title,
            v.and_then(|v| e.label(v)).unwrap_or("--").to_string(),
            4,
        );
    }
    w.set_overview_rows(list(rows));
    w.set_extras(list(
        caps.extras
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let choices = extra_choices(e);
                let v = s.extras.get(i).copied().flatten().filter(|_| live);
                let shown = v.and_then(|v| e.label(v)).unwrap_or("--");
                ExtraRow {
                    title: e.title.into(),
                    desc: e.desc.into(),
                    items: list(choices.iter().map(|(_, l)| (*l).into()).collect()),
                    active: v
                        .and_then(|v| choices.iter().position(|(c, _)| *c == v))
                        .map_or(-1, |i| i as i32),
                    value: if e.access == headset_driver::Access::Sent && v.is_some() {
                        format!("{shown} (sent)").into()
                    } else {
                        shown.into()
                    },
                }
            })
            .collect(),
    ));
    w.set_devices(list(s.devices.iter().map(|d| d.name.into()).collect()));
    w.set_device_active(
        s.devices
            .iter()
            .position(|d| Some(d.key) == s.device_key)
            .map_or(-1, |i| i as i32),
    );

    // Same order as the tray's `TOGGLES`.
    let switch_on = crate::settings_switch_output();
    let split_on = crate::settings_split_game_and_chat();
    w.set_toggles(list(vec![
        switch_on,
        split_on,
        crate::settings_warn_low_battery(),
        crate::settings_show_warning(),
        crate::settings_hotkeys(),
        crate::settings_run_on_startup(),
        crate::settings_osd(),
    ]));
    // A problem is shown only while the feature that earned it is on.
    let problem = crate::settings_output_problem();
    let short = |on: bool, split: bool| {
        problem
            .filter(|p| on && p.is_about_split() == split)
            .map_or("", |p| p.short())
    };
    w.set_switch_problem(short(switch_on, false).into());
    w.set_split_problem(short(split_on, true).into());
    w.set_slot_values(list(
        SLOTS
            .iter()
            .map(|slot| {
                let chosen = crate::settings_output_choice(*slot);
                layout::output_choice_subtitle(
                    *slot,
                    chosen.as_ref().map(|(n, p)| (n.as_str(), *p)),
                )
                .into()
            })
            .collect(),
    ));

    let look = crate::settings::appearance();
    w.set_appearance(match look {
        theme::Appearance::System => 0,
        theme::Appearance::Dark => 1,
        theme::Appearance::Light => 2,
    });
    w.set_appearance_text(layout::appearance_subtitle(look).into());
    w.set_version(env!("CARGO_PKG_VERSION").into());
}

/// Draws the window offscreen at 1x, as premultiplied BGRA, for
/// `--render-panel`.
///
/// Installs an offscreen Slint platform, so it must only run in a process that
/// never opens the real window.
pub fn render_offscreen(
    state: &HeadsetState,
    page: i32,
) -> Result<crate::ui::render::RenderedPanel, slint::PlatformError> {
    use slint::platform::software_renderer::{
        MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
    };
    use std::rc::Rc;

    struct Offscreen(Rc<MinimalSoftwareWindow>);
    impl slint::platform::Platform for Offscreen {
        fn create_window_adapter(
            &self,
        ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }
    thread_local! {
        static OFFSCREEN: RefCell<Option<(Rc<MinimalSoftwareWindow>, MainWindow)>> =
            const { RefCell::new(None) };
    }

    const W: u32 = 900;
    const H: u32 = 640;
    OFFSCREEN.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            let surface = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            slint::platform::set_platform(Box::new(Offscreen(surface.clone())))
                .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
            let w = MainWindow::new()?;
            surface.set_size(slint::PhysicalSize::new(W, H));
            w.show()?;
            *cell = Some((surface, w));
        }
        let (surface, w) = cell.as_ref().expect("set above");
        apply(w, state);
        w.set_page(page);
        surface.request_redraw();
        let mut px = vec![PremultipliedRgbaColor::default(); (W * H) as usize];
        surface.draw_if_needed(|r| {
            r.render(&mut px, W as usize);
        });
        Ok(crate::ui::render::RenderedPanel {
            width: W,
            height: H,
            bgra: px
                .iter()
                .flat_map(|p| [p.blue, p.green, p.red, p.alpha])
                .collect(),
        })
    })
}
