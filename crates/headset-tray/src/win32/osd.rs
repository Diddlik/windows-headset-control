//! The on-screen notice window: layered, topmost, click-through, never takes
//! the focus. Shown at the bottom centre of the monitor the user is working on,
//! hidden again after a moment.

#![allow(unsafe_code)]

use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetForegroundWindow, KillTimer, RegisterClassW, SetTimer,
    ShowWindow, SW_HIDE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use headset_driver::Snapshot;

use crate::ui::osd;

/// How long a notice stays up.
const SHOW_MS: u32 = 1600;
/// Gap between the notice and the bottom of the work area (logical pixels).
const BOTTOM_GAP: f32 = 72.0;
const HIDE_TIMER: usize = 1;

thread_local! {
    static HWND_OSD: RefCell<Option<HWND>> = const { RefCell::new(None) };
    static RENDERER: RefCell<Option<crate::ui::render::Renderer>> = const { RefCell::new(None) };
    /// The state the last notice was decided against.
    static PREV: RefCell<Option<Snapshot>> = const { RefCell::new(None) };
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_TIMER && wp.0 == HIDE_TIMER {
        let _ = KillTimer(hwnd, HIDE_TIMER);
        let _ = ShowWindow(hwnd, SW_HIDE);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn window() -> Option<HWND> {
    HWND_OSD.with(|cell| {
        if let Some(h) = *cell.borrow() {
            return Some(h);
        }
        let h = unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let class = w!("HeadsetTrayOsd");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            // Transparent to the mouse and never activated: it must not take
            // a click or the focus from the game underneath.
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                instance,
                None,
            )
            .ok()?
        };
        *cell.borrow_mut() = Some(h);
        Some(h)
    })
}

/// Compares the new state with the last one and shows a notice for what
/// changed. `enabled` false only remembers the state, so turning the notices
/// back on does not replay an old change.
pub fn observe(now: &Snapshot, enabled: bool) {
    let prev = PREV.with(|p| p.borrow_mut().replace(now.clone()));
    if !enabled {
        return;
    }
    if let Some(o) = prev.and_then(|prev| osd::change(&prev, now)) {
        show(&o);
    }
}

/// Shows a notice now.
pub fn show(o: &osd::Osd) {
    let Some(hwnd) = window() else { return };
    unsafe {
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let scale = crate::win32::dpi::scale_for_dpi(dx);

        let panel = osd::layout(o, &crate::ui::theme::palette());
        let img = RENDERER.with(|r| {
            let mut r = r.borrow_mut();
            if r.is_none() {
                *r = crate::ui::render::Renderer::new().ok();
            }
            r.as_ref()?.render_sized(&panel, osd::OSD_W, scale).ok()
        });
        let Some(img) = img else { return };

        let work = info.rcWork;
        let x = work.left + (work.right - work.left - img.width as i32) / 2;
        let y = work.bottom - img.height as i32 - (BOTTOM_GAP * scale) as i32;
        if crate::win32::panel::show(hwnd, x, y, &img, false).is_ok() {
            let _ = SetTimer(hwnd, HIDE_TIMER, SHOW_MS, None);
        }
    }
}
