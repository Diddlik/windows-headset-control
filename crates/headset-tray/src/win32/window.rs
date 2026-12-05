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

use crate::state::HeadsetState;
use crate::ui::layout::{self, SliderParam};
use crate::ui::theme;

slint::include_modules!();

thread_local! {
    /// Created on first open and kept: closing only hides it.
    static WINDOW: RefCell<Option<MainWindow>> = const { RefCell::new(None) };
}

/// Shows the window, creating it on first use.
pub fn open(owner: isize, state: &HeadsetState, refresh: usize, mute: usize) {
    WINDOW.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            match MainWindow::new() {
                Ok(w) => {
                    w.on_refresh(move || post(owner, refresh));
                    w.on_toggle_mic(move || post(owner, mute));
                    *cell = Some(w);
                }
                Err(e) => {
                    tracing::error!("creating the main window failed: {e}");
                    return;
                }
            }
        }
        let Some(w) = cell.as_ref() else { return };
        apply(w, state);
        if let Err(e) = w.show() {
            tracing::error!("showing the main window failed: {e}");
        }
    });
}

/// Pushes new state into the window, if it exists.
pub fn update(state: &HeadsetState) {
    WINDOW.with(|cell| {
        if let Some(w) = cell.borrow().as_ref() {
            apply(w, state);
        }
    });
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

    let charging = s.charging == Some(true) && s.pc_variant();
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
    let model = if s.pc_variant() {
        "PC model"
    } else {
        "PS model"
    };
    w.set_conn_sub(if live {
        let link = if s.link_type() == "USB CABLE" {
            "USB cable"
        } else {
            "2.4 GHz"
        };
        format!("{model} · {link}").into()
    } else {
        model.into()
    });
    w.set_banner(layout::banner_text(s).unwrap_or("").into());

    w.set_mix_text(
        layout::format_value(SliderParam::GameChat, s.game_chat.filter(|_| live)).into(),
    );
    w.set_side_text(
        layout::format_value(SliderParam::Sidetone, s.sidetone.filter(|_| live)).into(),
    );
    w.set_noise_text(layout::format_noise(s.noise.filter(|_| live)).into());
    w.set_eq_text(layout::format_eq(s.eq.filter(|_| live)).into());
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
