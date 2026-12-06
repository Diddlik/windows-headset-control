//! The only `unsafe` in this crate.
//!
//! Holds the shell notification icon, the popup menu, the message loop, and the
//! Core Audio calls for microphone mute. This module exists instead of a
//! tray-icon dependency: the phase's footprint rule is zero new crates, and a
//! second confined `unsafe` module was judged the better trade. Every other
//! module in `headset-tray` is safe Rust.
//!
//! Mute lives here rather than in the device layer because it is a USB Audio
//! Class control, not a vendor command — see `docs/device-research.md`. There is
//! no vendor set-mute to call.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, BOOL, FALSE, HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eMultimedia, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_GUID, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP,
    NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFYICONDATAW,
    NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, EnumWindows, GetCursorPos, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    TrackPopupMenu, HICON, ICONINFO, IDC_ARROW, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    TPM_BOTTOMALIGN, TPM_RIGHTALIGN, WINDOW_EX_STYLE, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};

// Not part of any public API: these are the tray's own window plumbing, and
// several are `unsafe` in ways only this module's call sites can uphold.
pub(crate) mod audio;
pub(crate) mod control;
pub(crate) mod dpi;
pub(crate) mod osd;
pub(crate) mod panel;
pub(crate) mod place;
pub(crate) mod update;
pub mod window;

use crate::state::HeadsetState;
use crate::state::WHEEL_FUNCTIONS;
use crate::ui::{self, HitTarget, SliderParam, View};
use crate::worker::Command;
use headset_protocol::{EqTable, NoiseControl, NoiseMode};

/// Tray icon callback.
const WM_TRAY: u32 = WM_APP + 1;
/// Posted by the worker thread when state changed.
pub const WM_STATE: u32 = WM_APP + 2;

/// Posted by a second instance to ask the first to show itself.
pub const WM_SHOW_PANEL: u32 = WM_APP + 3;

/// Sent when the icon is activated by keyboard, under notification version 4.
///
/// `NIN_SELECT` is in the `windows` crate; `NIN_KEYSELECT` is not, so it is
/// spelled out here. The shell defines it as `NIN_SELECT | 1` and sends it for
/// Enter or Space on a focused icon — the whole reason for moving to version 4.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

/// The shell's "I have restarted, re-add your icon" broadcast.
///
/// Registered at runtime rather than being a constant: `RegisterWindowMessageW`
/// allocates the value, and every process that registers the same string gets
/// the same number. Zero means registration failed, which must never match an
/// incoming message.
static TASKBAR_CREATED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

const ID_EXIT: usize = 1;
const ID_MUTE: usize = 2;
const ID_REFRESH: usize = 3;
const ID_STARTUP: usize = 4;
const ID_SYNAPSE_WARNING: usize = 5;
const ID_GAME_PROFILES: usize = 6;
const ID_EDIT_PROFILES: usize = 7;
const ID_OPEN_WINDOW: usize = 8;
const ID_AUTO_UPDATE: usize = 9;
const ID_CHECK_UPDATE: usize = 10;
const ID_INSTALL_UPDATE: usize = 11;
/// Posted by the update thread when its status changed.
const ID_UPDATE_DONE: usize = 12;
/// Posted by the update thread once the installer runs: time to exit.
const ID_UPDATE_QUIT: usize = 13;
/// Posted by the window after it changed the game profile file.
const ID_PROFILES_EDITED: usize = 14;
const ID_SIDETONE_BASE: usize = 100;
const ID_GAMECHAT_BASE: usize = 200;
/// Noise mode by segment index: off, ANC, ambient.
const ID_NOISE_BASE: usize = 300;
/// ANC level, plus the level (1 to 4).
const ID_ANC_BASE: usize = 310;
/// EQ preset, plus the slot (0 to 3).
const ID_EQ_PRESET_BASE: usize = 320;
/// Wheel function, plus its index in `WHEEL_FUNCTIONS`.
const ID_WHEEL_BASE: usize = 330;
/// A settings switch, plus its index in `TOGGLES`.
const ID_TOGGLE_BASE: usize = 340;
/// Appearance: auto, dark, light.
const ID_APPEARANCE_BASE: usize = 350;
/// EQ band: plus `band * 13 + (dB + 6)`.
const ID_EQ_BAND_BASE: usize = 400;
/// Output choice: plus `slot * 100 + index` in the window's device list.
const ID_OUTPUT_BASE: usize = 600;
/// A headset in use: plus its index in `state.devices`.
const ID_DEVICE_BASE: usize = 360;
/// A vendor EQ curve to apply now: plus its index in `LIBRARY`.
const ID_LIBRARY_BASE: usize = 370;
/// A supported headset model: plus its index in `PROFILES`.
const ID_HEADSET_BASE: usize = 390;
/// An extra setting: plus `index * 20 + choice`, `choice` counting the
/// setting's segments (off and on, for a toggle).
const ID_EXTRA_BASE: usize = 900;
/// The switches the main window shows, in the order its ids count them.
const TOGGLES: [HitTarget; 7] = [
    HitTarget::ToggleOutputSwitch,
    HitTarget::ToggleSplit,
    HitTarget::ToggleLowBattery,
    HitTarget::ToggleWarning,
    HitTarget::ToggleHotkeys,
    HitTarget::ToggleStartup,
    HitTarget::ToggleOsd,
];

const SIDETONE_MAX: u8 = 15;
const GAMECHAT_MAX: u8 = 20;
/// Windows mic level, plus the level (0 to 100).
const ID_MIC_LEVEL_BASE: usize = 1200;

/// Global hotkeys: id, the letter each sits on with Ctrl+Alt, and what it
/// does. Letters whose AltGr combination types a character on common layouts
/// (E, Q on German) are avoided: Ctrl+Alt is AltGr there.
const HOTKEYS: [(i32, u8, crate::control::Action); 5] = {
    use crate::control::{Action, Change};
    [
        (1, b'M', Action::MicMute),
        (2, b'N', Action::Noise(None)),
        (3, b'G', Action::GameChat(Change::By(-2))),
        (4, b'C', Action::GameChat(Change::By(2))),
        (5, b'P', Action::Eq(Change::By(1))),
    ]
};

/// Timer that debounces the output switch.
const ID_OUTPUT_TIMER: usize = 1;

/// Timer that looks at the running programs for game profiles.
const ID_PROFILE_TIMER: usize = 2;

/// Timer that asks, once an hour, whether the daily update check is due.
const ID_UPDATE_TIMER: usize = 3;
const UPDATE_POLL_MS: u32 = 60 * 60 * 1000;

/// The release last announced in a notification, so it is announced once.
static ANNOUNCED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// How often. A game takes longer than this to get past its splash screen, and
/// a snapshot of the process list is cheap.
const PROFILE_POLL_MS: u32 = 2000;

/// How long the link has to hold its new state before the sound is moved.
///
/// The link parameter carries no reason, so a deliberate power-off, an
/// auto-sleep, and a walk out of range are the same event to us. Two seconds is
/// what stops a momentary dropout from bouncing the whole machine's audio to
/// the speakers and straight back — which is far more disruptive than reacting
/// two seconds late to a real power-off.
const OUTPUT_SWITCH_DEBOUNCE_MS: u32 = 2000;

struct Ctx {
    icon: HICON,
    commands: Sender<Command>,
    state: Arc<Mutex<HeadsetState>>,
    nid: NOTIFYICONDATAW,
    /// The popup. Created once and shown/hidden, so its Direct2D resources and
    /// window handle survive across openings.
    panel_hwnd: HWND,
    renderer: Option<crate::ui::render::Renderer>,
    view: crate::ui::View,
    /// Hit regions from the last render, so a click can be resolved against
    /// what is actually on screen rather than a freshly computed guess.
    hits: Vec<(crate::ui::layout::Rect, crate::ui::HitTarget)>,
    /// Slider geometry from the last render. Empty while they take no input.
    tracks: Vec<crate::ui::layout::TrackGeometry>,
    /// Render scale for the display the panel is on. Mouse coordinates arrive
    /// in physical pixels and `ui::layout` works in logical ones, so this is
    /// also the divisor for hit-testing.
    scale: f32,
    /// Value being dragged. Shown instead of the device's value until release,
    /// which is what makes one write per adjustment rather than twenty.
    drag: Option<(SliderParam, u8)>,
    /// Value released but not yet confirmed by the device, tagged with the
    /// parameter it belongs to. Held until the read-back arrives: dropping it at
    /// release made the knob snap back to the old value for the length of the
    /// write, because the panel then had nothing to draw but stale state.
    pending_slider: Option<(SliderParam, u8)>,
    /// Noise state asked for but not yet confirmed. Shown in place of the
    /// device's own until the read-back arrives, exactly as `drag` is for the
    /// slider.
    pending_noise: Option<NoiseControl>,
    /// EQ graph from the last render. `None` while it takes no input.
    eq_graph: Option<crate::ui::layout::EqGraph>,
    /// Band being dragged and the table it produces; written on release.
    eq_drag: Option<(usize, EqTable)>,
    /// EQ written but not yet read back, drawn like `pending_noise`.
    pending_eq: Option<EqTable>,
    panel_visible: bool,
    /// The link state the output switch has already reacted to. `None` until
    /// the first read lands, which is why a fresh start does not count as a
    /// transition and does not move anybody's sound.
    link: Option<bool>,
    /// How many times the endpoint owed a move back has been looked for since
    /// the last link change. Held in memory, unlike the record itself: the
    /// debt has to survive a restart, but a count of how long we have been
    /// waiting on this particular power-on does not.
    restore_attempts: u8,
    /// Endpoint ids in the order the picker last drew them, so a click resolves
    /// against that paint rather than a re-enumeration that may have shifted.
    output_ids: Vec<String>,
    /// The battery level the icon was last drawn with, so the icon is only
    /// rebuilt when the bar would actually change.
    icon_battery: Option<u8>,
    /// Whether the low-battery warning for the current discharge was shown.
    low_battery_warned: bool,
    /// Game profiles: the file, and which profile was last sent.
    profiles: crate::profiles::Watcher,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
}

/// Runs `f` with the tray context, or does nothing if we are already inside a
/// handler that holds it.
///
/// This guard is not optional. `ShowWindow`, `SetForegroundWindow` and
/// `UpdateLayeredWindow` dispatch messages **synchronously**, so a handler that
/// calls them re-enters this window procedure before returning. Holding a
/// `RefCell` borrow across that is a double-borrow panic, and with
/// `panic = "abort"` the process dies on the spot — which looks from outside
/// like the panel opening and then freezing, because a layered window's pixels
/// outlive the process that drew them.
///
/// Skipping the nested call is the correct behaviour, not a workaround: the
/// outer call is already mutating the same state, and the message that provoked
/// the re-entry was caused by us rather than by the user.
fn with_ctx<R>(f: impl FnOnce(&mut Ctx) -> R) -> Option<R> {
    CTX.with(|c| match c.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().map(f),
        Err(_) => {
            tracing::debug!("ignoring a re-entrant window message");
            None
        }
    })
}

/// Holds the single-instance mutex for the life of the process.
///
/// Dropping this releases the claim, so it must be bound to a named local for
/// the whole run — `let _ = claim_single_instance()` would drop it immediately
/// and let a second instance straight in.
pub struct OwnedMutex(windows::Win32::Foundation::HANDLE);

impl Drop for OwnedMutex {
    fn drop(&mut self) {
        // May be null: the "could not create a mutex" branch below still hands
        // back an OwnedMutex so the caller has one code path, and closing a
        // null handle is an error rather than a no-op.
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub enum SingleInstance {
    Claimed(OwnedMutex),
    AlreadyRunning,
}

/// Claims the right to be the one running tray for this user session.
///
/// `Local\` rather than `Global\`: the tray is per-user and per-session by
/// design — it installs to `%LOCALAPPDATA%` and writes only to
/// `HKEY_CURRENT_USER` — and `Global\` would additionally block a second user
/// on the same machine from running their own.
pub fn claim_single_instance() -> SingleInstance {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    unsafe {
        match CreateMutexW(None, TRUE, w!("Local\\HeadsetTray.SingleInstance")) {
            // The handle is returned even when the mutex already existed, so
            // the error code is what distinguishes the two, not the result.
            Ok(h) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(h);
                    SingleInstance::AlreadyRunning
                } else {
                    SingleInstance::Claimed(OwnedMutex(h))
                }
            }
            // Without a mutex there is no way to tell. Starting is the less
            // annoying failure: a duplicate icon beats refusing to run.
            Err(e) => {
                tracing::warn!("single-instance mutex unavailable: {e}");
                SingleInstance::Claimed(OwnedMutex(windows::Win32::Foundation::HANDLE::default()))
            }
        }
    }
}

/// Asks an already-running tray to show its panel, so a second launch does
/// something useful instead of nothing.
pub fn signal_existing_instance() {
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    unsafe {
        if let Ok(h) = FindWindowW(w!("HeadsetTrayWindow"), PCWSTR::null()) {
            let _ = PostMessageW(h, WM_SHOW_PANEL, WPARAM(0), LPARAM(0));
        }
    }
}

/// Runs the tray UI on the calling thread until the user exits.
///
/// Blocks. `state` is shared with the worker thread, which posts [`WM_STATE`]
/// after updating it. `on_window` is called once the window exists, so the
/// caller can hand the handle to that worker.
pub fn run_ui_with<F: FnOnce(isize)>(
    commands: Sender<Command>,
    state: Arc<Mutex<HeadsetState>>,
    on_window: F,
) -> windows::core::Result<()> {
    unsafe {
        // Before any window exists: the awareness context is fixed at first use.
        dpi::make_process_per_monitor_aware();
        apply_appearance();

        // Apartment-threaded because this thread also pumps messages, which is
        // what COM's STA contract expects.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let instance = GetModuleHandleW(None)?;
        let class = w!("HeadsetTrayWindow");
        // A class with a null hCursor never sets the pointer shape, so the
        // cursor keeps whatever it was when it entered -- which is the
        // app-starting hourglass for a freshly launched process. That is the
        // "loading cursor that never goes away" over the panel.
        let arrow = LoadCursorW(None, IDC_ARROW)?;

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: class,
            hCursor: arrow,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(windows::core::Error::from_win32());
        }
        let panel_class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: panel::CLASS_NAME,
            hCursor: arrow,
            ..Default::default()
        };
        if RegisterClassW(&panel_class) == 0 {
            return Err(windows::core::Error::from_win32());
        }

        // A real (never-shown) window rather than a message-only one:
        // TrackPopupMenu needs a foreground-capable owner to dismiss cleanly.
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("Headset Tray"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )?;

        // Registered before the icon is added: if the shell restarts between the
        // two, the broadcast still has somewhere to land.
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(w!("TaskbarCreated")),
            std::sync::atomic::Ordering::Relaxed,
        );

        let icon = build_icon(None)?;
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            // NIF_SHOWTIP as well as NIF_TIP: under NOTIFYICON_VERSION_4, which
            // `add_icon` opts into, the shell shows the standard tooltip only
            // when asked to. Without it `szTip` is stored and never displayed.
            // (Ported from m0n0rail's fork, 3798a0d.)
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        write_tip(&mut nid, "BlackShark V3 Pro - starting");
        if !add_icon(&mut nid) {
            return Err(windows::core::Error::from_win32());
        }
        set_icon_version(&nid);

        let panel_hwnd = panel::create(instance)?;
        panel::set_tag(panel_hwnd, panel::TAG_PANEL);

        // A failed renderer must not take the tray down with it: the icon,
        // tooltip and right-click menu still work without the panel.
        let renderer = match ui::render::Renderer::new() {
            Ok(r) => Some(r),
            Err(e) => {
                tracing::error!("panel renderer unavailable: {e}");
                None
            }
        };

        CTX.with(|c| {
            *c.borrow_mut() = Some(Ctx {
                icon,
                commands,
                state,
                nid,
                panel_hwnd,
                renderer,
                view: View::Main,
                hits: Vec::new(),
                tracks: Vec::new(),
                scale: 1.0,
                drag: None,
                pending_slider: None,
                pending_noise: None,
                eq_graph: None,
                eq_drag: None,
                pending_eq: None,
                panel_visible: false,
                link: None,
                restore_attempts: 0,
                output_ids: Vec::new(),
                icon_battery: None,
                low_battery_warned: false,
                profiles: crate::profiles::Watcher::default(),
            })
        });
        let _ = SetTimer(hwnd, ID_PROFILE_TIMER, PROFILE_POLL_MS, None);
        let _ = SetTimer(hwnd, ID_UPDATE_TIMER, UPDATE_POLL_MS, None);
        if update::due() {
            update::check(hwnd.0 as isize, ID_UPDATE_DONE);
        }
        if crate::settings::hotkeys() {
            with_ctx(|ctx| set_hotkeys(ctx, true));
        }
        control::serve(hwnd.0 as isize);

        on_window(hwnd.0 as isize);

        // Slint's loop pumps every window on this thread, the tray's and the
        // panel's included, so it replaces ours rather than running beside it.
        // It ends when WM_DESTROY asks it to.
        if let Err(e) = slint::run_event_loop_until_quit() {
            tracing::error!("event loop failed: {e}");
        }
        Ok(())
    }
}

/// Copies text into the fixed 128-wchar tooltip buffer.
fn write_tip(nid: &mut NOTIFYICONDATAW, text: &str) {
    write_fixed(&mut nid.szTip, text);
}

/// Resolves the palette from the user's choice, Windows' preference, and high
/// contrast, and stores it for the next paint.
///
/// Called at startup and on every `WM_SETTINGCHANGE`, so a user on `AUTO` who
/// switches Windows to light sees the panel follow without reopening it.
fn apply_appearance() {
    crate::ui::theme::set_palette(crate::ui::theme::resolve(
        crate::settings::appearance(),
        crate::settings::windows_prefers_light(),
        high_contrast_enabled(),
    ));
}

/// Whether Windows is in high-contrast mode.
fn high_contrast_enabled() -> bool {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    unsafe {
        let mut hc = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let ok = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            std::mem::size_of::<HIGHCONTRASTW>() as u32,
            Some(&mut hc as *mut HIGHCONTRASTW as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        ok.is_ok() && (hc.dwFlags & HCF_HIGHCONTRASTON).0 != 0
    }
}

/// Identifies this tray icon to the shell across restarts and reinstalls.
///
/// Arbitrary but permanent: the value itself means nothing, and changing it
/// discards every user preference attached to the icon. Do not regenerate it.
const ICON_GUID: GUID = GUID::from_u128(0x7f3a_2c14_9b6d_4e58_a1c2_5d90_e3b4_7f61);

/// Adds the notification icon, preferring a stable GUID identity.
///
/// Windows binds a notification GUID to the registering executable's path, so
/// the first run from a new location — which `--install` creates by design —
/// is rejected. Falling back to hWnd+uID identity keeps the icon working; the
/// user loses their pin-to-taskbar choice that once, rather than losing the
/// icon entirely.
///
/// Mutates `nid` so the caller keeps whichever identity actually succeeded:
/// every later `NIM_MODIFY` and the final `NIM_DELETE` must use the same one.
fn add_icon(nid: &mut NOTIFYICONDATAW) -> bool {
    nid.uFlags |= NIF_GUID;
    nid.guidItem = ICON_GUID;
    unsafe {
        if Shell_NotifyIconW(NIM_ADD, nid).as_bool() {
            return true;
        }
        tracing::warn!(
            "the shell refused this icon's GUID, most likely because the executable \
             moved; falling back to window-handle identity"
        );
        nid.uFlags &= !NIF_GUID;
        nid.guidItem = GUID::zeroed();
        Shell_NotifyIconW(NIM_ADD, nid).as_bool()
    }
}

/// Opts the icon into notification version 4.
///
/// Must follow every `NIM_ADD`, including the one in `readd_icon`: the shell
/// forgets the version along with the icon when it restarts, and an icon that
/// silently reverts to the legacy version stops answering the keyboard.
fn set_icon_version(nid: &NOTIFYICONDATAW) {
    let mut versioned = *nid;
    // uVersion shares a union with uTimeout; this field is only read by
    // NIM_SETVERSION, so setting it here affects nothing else.
    versioned.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    unsafe {
        if !Shell_NotifyIconW(NIM_SETVERSION, &versioned).as_bool() {
            tracing::warn!(
                "could not set notification version 4; icon will not answer the keyboard"
            );
        }
    }
}

fn refresh_tray(ctx: &mut Ctx) {
    let (tip, battery) = ctx
        .state
        .lock()
        .map(|s| (s.tooltip(), s.battery))
        .unwrap_or_else(|_| ("BlackShark V3 Pro".into(), None));
    write_tip(&mut ctx.nid, &tip);
    if battery != ctx.icon_battery {
        if let Ok(icon) = unsafe { build_icon(battery) } {
            unsafe {
                let _ = DestroyIcon(ctx.icon);
            }
            ctx.icon = icon;
            ctx.nid.hIcon = icon;
            ctx.icon_battery = battery;
        }
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &ctx.nid);
    }
}

/// Re-registers the notification icon after the shell restarted.
///
/// The previous icon was destroyed with the old taskbar, so this is `NIM_ADD`
/// and not `NIM_MODIFY`; modifying an icon the shell no longer knows about
/// fails silently and leaves the tray empty.
fn readd_icon(ctx: &mut Ctx) {
    unsafe {
        // Delete first, ignoring failure. If the shell somehow does still hold
        // the icon, adding a second one would leave a duplicate that no message
        // ever reaches.
        let _ = Shell_NotifyIconW(NIM_DELETE, &ctx.nid);
    }
    if add_icon(&mut ctx.nid) {
        set_icon_version(&ctx.nid);
        tracing::info!("re-added the tray icon after a shell restart");
    } else {
        tracing::error!("could not re-add the tray icon after a shell restart");
    }
    refresh_tray(ctx);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            // Version 4 packing: notification in the low word of lParam, icon
            // id in the high word. Masking is required -- comparing the whole
            // lParam against WM_LBUTTONUP silently stops matching.
            let notification = (lp.0 as u32) & 0xFFFF;
            match notification {
                // NIN_SELECT is a click; NIN_KEYSELECT is Enter or Space on a
                // focused icon. Both mean "activate", and handling only the
                // first is what makes an icon mouse-only.
                NIN_SELECT | NIN_KEYSELECT => {
                    with_ctx(toggle_panel);
                }
                // A double-click opens the window. Its first click has already
                // toggled the panel, which the window replaces.
                WM_LBUTTONDBLCLK => {
                    with_ctx(|ctx| {
                        if ctx.panel_visible {
                            hide_panel(ctx);
                        }
                        open_window(ctx);
                    });
                }
                // Replaces WM_RBUTTONUP under version 4, and is also what the
                // Menu key and Shift+F10 produce on a focused icon. The classic
                // menu is where Exit lives: the panel design has no room for it.
                WM_CONTEXTMENU => {
                    // Read before the menu opens: its modal loop must run
                    // with CTX free, so state updates are not dropped.
                    let applied =
                        with_ctx(|ctx| ctx.profiles.applied().map(|p| p.name.clone())).flatten();
                    let eq_profiles = with_ctx(|ctx| {
                        ctx.state
                            .lock()
                            .ok()
                            .is_some_and(|s| s.caps.eq.as_ref().is_some_and(|e| e.profiles))
                    })
                    .unwrap_or(false);
                    show_menu(hwnd, applied, eq_profiles);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_STATE => {
            CTX.with(|c| {
                if let Some(ctx) = c.borrow_mut().as_mut() {
                    // The device has spoken; stop showing what was asked for.
                    ctx.pending_noise = None;
                    ctx.pending_eq = None;
                    ctx.pending_slider = None;
                    read_os_mic(ctx);
                    // Not while the panel is open: what changed is in front of
                    // the user already.
                    if let Some(now) = ctx.state.lock().ok().map(|s| s.device.clone()) {
                        osd::observe(&now, crate::settings::osd() && !ctx.panel_visible);
                    }
                    note_link_change(hwnd, ctx);
                    check_battery(ctx);
                    refresh_tray(ctx);
                    if ctx.panel_visible {
                        redraw_panel(ctx);
                    }
                    update_window(ctx);
                }
            });
            LRESULT(0)
        }
        // The debounce elapsed and the link has held its new state. Only the
        // owner window arms this timer; the panel shares the procedure.
        WM_TIMER if wp.0 == ID_OUTPUT_TIMER && panel::tag(hwnd) != panel::TAG_PANEL => {
            let _ = KillTimer(hwnd, ID_OUTPUT_TIMER);
            with_ctx(reconcile_output);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == ID_UPDATE_TIMER && panel::tag(hwnd) != panel::TAG_PANEL => {
            if update::due() {
                update::check(hwnd.0 as isize, ID_UPDATE_DONE);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == ID_PROFILE_TIMER && panel::tag(hwnd) != panel::TAG_PANEL => {
            with_ctx(tick_profiles);
            LRESULT(0)
        }
        WM_LBUTTONDOWN if panel::tag(hwnd) == panel::TAG_PANEL => {
            let (x, y) = panel::point_from_lparam(lp);
            with_ctx(|ctx| on_panel_press(ctx, x, y));
            LRESULT(0)
        }
        WM_MOUSEMOVE if panel::tag(hwnd) == panel::TAG_PANEL => {
            if panel::left_button_down(wp) {
                let (x, y) = panel::point_from_lparam(lp);
                with_ctx(|ctx| on_panel_drag(ctx, x, y));
            }
            LRESULT(0)
        }
        WM_LBUTTONUP if panel::tag(hwnd) == panel::TAG_PANEL => {
            with_ctx(on_panel_release);
            LRESULT(0)
        }
        // Clicking away closes the panel, which is what a tray popup should do.
        WM_ACTIVATE if panel::tag(hwnd) == panel::TAG_PANEL && wp.0 == 0 => {
            with_ctx(hide_panel);
            LRESULT(0)
        }
        control::WM_CONTROL => {
            // Owned by this message: the pipe thread gave it up on posting.
            let call = Box::from_raw(lp.0 as *mut control::Call);
            let out = with_ctx(|ctx| {
                let error = run_control(ctx, call.action).err();
                crate::control::reply(&shown_state(ctx), error)
            })
            .unwrap_or_else(|| {
                crate::control::reply(&HeadsetState::default(), Some("the tray is busy"))
            });
            let _ = call.reply.send(out);
            LRESULT(0)
        }
        WM_HOTKEY => {
            if let Some((_, _, action)) = HOTKEYS.iter().find(|(id, _, _)| *id == wp.0 as i32) {
                with_ctx(|ctx| {
                    let _ = run_control(ctx, *action);
                });
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wp.0 & 0xFFFF;
            with_ctx(|ctx| on_command(id, ctx));
            LRESULT(0)
        }
        // Only the owner window's destruction ends the application. Both windows
        // share this procedure, and tearing down on the panel's WM_DESTROY would
        // take the context away while leaving the panel on screen — a live
        // process with an orphaned window that ignores every click.
        WM_DESTROY if panel::tag(hwnd) != panel::TAG_PANEL => {
            CTX.with(|c| {
                if let Some(ctx) = c.borrow_mut().take() {
                    for (id, _, _) in HOTKEYS {
                        let _ = UnregisterHotKey(hwnd, id);
                    }
                    let _ = Shell_NotifyIconW(NIM_DELETE, &ctx.nid);
                    let _ = DestroyIcon(ctx.icon);
                    let _ = ctx.commands.send(Command::Shutdown);
                    // Take the panel with us; otherwise its pixels outlive the
                    // message loop and look like a frozen window.
                    if !ctx.panel_hwnd.is_invalid() {
                        let _ = DestroyWindow(ctx.panel_hwnd);
                    }
                }
            });
            PostQuitMessage(0);
            let _ = slint::quit_event_loop();
            LRESULT(0)
        }
        // The user turned high contrast on or off while we were running.
        WM_SETTINGCHANGE => {
            apply_appearance();
            with_ctx(|ctx| {
                if ctx.panel_visible {
                    redraw_panel(ctx);
                }
                update_window(ctx);
            });
            LRESULT(0)
        }
        // A second instance asked us to show ourselves rather than starting a
        // duplicate tray.
        WM_SHOW_PANEL => {
            with_ctx(|ctx| {
                if !ctx.panel_visible {
                    toggle_panel(ctx);
                }
            });
            LRESULT(0)
        }
        // Dragged onto a display with a different scale, or the user changed the
        // scaling while the panel was open. Re-render at the new density.
        WM_DPICHANGED if panel::tag(hwnd) == panel::TAG_PANEL => {
            with_ctx(redraw_panel);
            LRESULT(0)
        }
        // The shell restarted and took every tray icon with it. Re-register, and
        // drop the panel: it was anchored to an icon that no longer exists.
        m if m != 0 && m == TASKBAR_CREATED.load(std::sync::atomic::Ordering::Relaxed) => {
            with_ctx(|ctx| {
                if ctx.panel_visible {
                    hide_panel(ctx);
                }
                readd_icon(ctx);
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Notices the headset coming or going, and starts the debounce.
///
/// Restarting the timer on every edge is the debounce: a link that flaps twice
/// inside the window arms it twice and fires once, against whatever state it
/// finally settled on.
fn note_link_change(hwnd: HWND, ctx: &mut Ctx) {
    let now = ctx.state.lock().ok().and_then(|s| s.connected);
    if now == ctx.link {
        return;
    }
    ctx.link = now;
    // Each transition gets its own budget of looks for the endpoint owed. A
    // previous power-on that gave up must not leave the next one with none.
    ctx.restore_attempts = 0;
    // A vanished dongle reads as `None`, not as a powered-down headset, and is
    // deliberately not acted on: its endpoints go with it and Windows moves the
    // sound by itself.
    if now.is_some() {
        let _ = unsafe { SetTimer(hwnd, ID_OUTPUT_TIMER, OUTPUT_SWITCH_DEBOUNCE_MS, None) };
    }
}

/// Moves the sound, or moves it back, according to where the link settled.
///
/// The rule itself is in `crate::output`, which is handed facts and answers
/// with an action; this function gathers those facts and carries the action
/// out. Everything here is best-effort by design: setting the default output
/// uses an interface Windows does not document (see `win32::audio`), so a
/// failure is a thing that can simply happen — and when it does, the user is
/// left exactly where they were rather than half-moved, and told.
fn reconcile_output(ctx: &mut Ctx) {
    use crate::output::{Action, Problem};

    match plan_output(ctx.link, ctx.restore_attempts) {
        // Deliberately not a retraction. "Nothing to do" is the answer for a
        // powered-on headset with nothing owed, which is the state the machine
        // is in moments after a power-off that could not find a device to move
        // to — clearing here would wipe that complaint off the settings row and
        // then raise it as news all over again on the next power-off. A
        // complaint is retracted by a switch that works, or by the user
        // changing the setting it is about.
        Action::Nothing => {}
        Action::MoveAway { to, owing } => {
            if audio::set_default_output(&to) {
                // Recorded only after the move actually took. A debt for a move
                // that never happened would drag the sound somewhere it never
                // left.
                let _ = crate::settings::set_restore_output(Some(&owing));
                tracing::info!("headset powered down; sound moved to {to}");
                report_output_issue(ctx, None);
            } else {
                report_output_issue(ctx, Some(Problem::SwitchFailed));
            }
        }
        Action::MoveBack { to } => {
            if audio::set_default_output(&to) {
                let _ = crate::settings::set_restore_output(None);
                tracing::info!("headset back; sound restored");
                report_output_issue(ctx, None);
            } else {
                report_output_issue(ctx, Some(Problem::SwitchFailed));
            }
        }
        Action::Split { game, chat } => {
            if audio::set_split_output(&game, &chat) {
                // Whatever was owed is settled: the sound has been put on the
                // headset deliberately, and leaving the record standing would
                // drag it back off at the next opportunity.
                let _ = crate::settings::set_restore_output(None);
                tracing::info!("headset back; game on {game}, calls on {chat}");
                report_output_issue(ctx, None);
            } else {
                report_output_issue(ctx, Some(Problem::SwitchFailed));
            }
        }
        Action::Retry => {
            // The endpoint may be moments from appearing — a wireless link
            // comes up before its audio endpoints do. Look again rather than
            // concluding anything.
            ctx.restore_attempts = ctx.restore_attempts.saturating_add(1);
            tracing::debug!(
                "the endpoint to restore is not present yet (look {})",
                ctx.restore_attempts
            );
            let _ =
                unsafe { SetTimer(ctx.nid.hWnd, ID_OUTPUT_TIMER, crate::output::RETRY_MS, None) };
        }
        Action::GiveUp => {
            // The endpoint is gone for good — a reinstalled driver or a
            // re-enumerated dongle is enough to retire an endpoint id. Letting
            // the record go is what stops it blocking every later switch.
            let _ = crate::settings::set_restore_output(None);
            tracing::warn!("gave up restoring the previous output; the endpoint is gone");
            report_output_issue(ctx, Some(Problem::RestoreGone));
        }
        Action::Blocked(p) => report_output_issue(ctx, Some(p)),
    }
}

/// Gathers what the machine currently says and asks `output::decide` about it.
///
/// Reads only — every write is `reconcile_output`'s. Separating the two is what
/// lets the decision be inspected on a real machine (`--explain-output`)
/// without moving anybody's sound to find out what it would have done.
pub fn plan_output(link: Option<bool>, attempts: u8) -> crate::output::Action {
    use crate::output::{decide, Facts, Slot};

    let fallback = crate::settings::output_choice(Slot::Fallback);
    let game = crate::settings::output_choice(Slot::Game);
    let chat = crate::settings::output_choice(Slot::Chat);
    let fallback_id = fallback.as_ref().map(|(id, _)| id.as_str());
    let game_id = game.as_ref().map(|(id, _)| id.as_str());
    let chat_id = chat.as_ref().map(|(id, _)| id.as_str());
    let debt = crate::settings::restore_output();
    let current = audio::default_output_id();

    // Enumerated once and asked repeatedly: `audio::is_present` is a full Core
    // Audio enumeration each time, and every question is about one snapshot.
    let present = audio::render_outputs();
    let has = |id: Option<&str>| id.is_some_and(|i| present.iter().any(|d| d.id == i));

    decide(&Facts {
        enabled: crate::settings::switch_output_when_off(),
        split: crate::settings::split_game_and_chat(),
        link,
        fallback: fallback_id,
        fallback_present: has(fallback_id),
        game: game_id,
        game_present: has(game_id),
        chat: chat_id,
        chat_present: has(chat_id),
        current: current.as_deref(),
        debt: debt.as_deref(),
        debt_present: has(debt.as_deref()),
        attempts,
    })
}

/// Whether the user is visibly halfway through setting the split up.
///
/// The settings handlers act on the current state the moment something changes,
/// so that a switch turned on with the headset already powered does something
/// rather than appearing broken. That is the wrong thing to do between the two
/// halves of one choice: picking the game channel and immediately being told
/// off for not having picked the chat channel is a complaint about the step the
/// user is in the middle of taking. Only the powered-on case is held back —
/// that is the only one the split has any say over.
fn mid_split_setup(link: Option<bool>) -> bool {
    use crate::output::Slot;

    link == Some(true)
        && crate::settings::split_game_and_chat()
        && (crate::settings::output_choice(Slot::Game).is_none()
            || crate::settings::output_choice(Slot::Chat).is_none())
}

/// Records a problem (or its absence) and tells the user the first time.
///
/// Persisting it is what lets the settings panel explain itself hours later,
/// when nobody was watching the balloon. `set_output_problem` reports whether the
/// stored value actually changed, so a condition that recurs on every power-off
/// interrupts once rather than every time.
fn report_output_issue(ctx: &Ctx, problem: Option<crate::output::Problem>) {
    let changed = crate::settings::set_output_problem(problem);
    if let Some(p) = problem {
        tracing::warn!("output switch: {}", p.detail());
        if changed {
            notify_balloon(ctx, "Headset audio switching", p.detail());
        }
    }
}

/// Raises the low-battery balloon once per discharge, if the user wants it.
fn check_battery(ctx: &mut Ctx) {
    let battery = ctx.state.lock().ok().and_then(|s| s.battery);
    if crate::state::low_battery_alert(&mut ctx.low_battery_warned, battery)
        && crate::settings::warn_low_battery()
    {
        let body = format!(
            "Battery at {}%. Charge the headset soon.",
            battery.unwrap_or(0)
        );
        notify_balloon(ctx, "Headset battery low", &body);
    }
}

/// Registers or releases the global hotkeys.
///
/// A combination another program already holds cannot be taken; the user is
/// told which one, and the rest still work.
fn set_hotkeys(ctx: &Ctx, on: bool) {
    let hwnd = ctx.nid.hWnd;
    let mut taken = Vec::new();
    for (id, key, _) in HOTKEYS {
        unsafe {
            if on {
                if RegisterHotKey(
                    hwnd,
                    id,
                    MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                    u32::from(key),
                )
                .is_err()
                {
                    taken.push(format!("Ctrl+Alt+{}", key as char));
                }
            } else {
                let _ = UnregisterHotKey(hwnd, id);
            }
        }
    }
    if !taken.is_empty() {
        let body = format!("{} is already used by another program.", taken.join(", "));
        tracing::warn!("hotkeys: {body}");
        notify_balloon(ctx, "Headset hotkeys", &body);
    }
}

/// Re-reads the Windows mic level, which other programs may have moved.
fn read_os_mic(ctx: &Ctx) {
    if let (Ok(level), Ok(mut s)) = (get_mic_level(), ctx.state.lock()) {
        s.mic_level = Some(level);
    }
}

/// Toggles the Windows side of the microphone mute. The headset's own switch
/// is hardware and cannot be moved from here.
fn toggle_os_mute(ctx: &mut Ctx) {
    let current = get_mic_mute().unwrap_or(false);
    if set_mic_mute(!current).is_ok() {
        if let Ok(mut s) = ctx.state.lock() {
            s.mic_mute_os = Some(!current);
        }
        refresh_tray(ctx);
        if ctx.panel_visible {
            redraw_panel(ctx);
        }
    }
}

/// Carries out a control-pipe request, the way the panel would. The error
/// says why nothing was sent.
fn run_control(ctx: &mut Ctx, action: crate::control::Action) -> Result<(), &'static str> {
    use crate::control::{Action, Change};
    let s = shown_state(ctx);
    if !matches!(
        action,
        Action::State | Action::MicMute | Action::MicLevel(_)
    ) && s.connected != Some(true)
    {
        return Err("the headset is not connected");
    }
    // A relative change needs the current value; an absolute one does not,
    // which matters for sidetone on headsets that never report it.
    let slider = |v: Option<u8>, max: Option<u8>, c: Change| match (v, max, c) {
        (Some(v), Some(max), c) => Some(c.apply(v, max)),
        (None, Some(max), Change::To(_)) => Some(c.apply(0, max)),
        _ => None,
    };
    match action {
        Action::State => {}
        Action::MicMute => toggle_os_mute(ctx),
        Action::MicLevel(c) => {
            let v = slider(s.mic_level, Some(100), c).ok_or("the mic level cannot be read")?;
            send_slider(ctx, SliderParam::MicLevel, v);
        }
        Action::Noise(_) if s.noise.is_none() => return Err("no noise control"),
        Action::Noise(None) => cycle_noise(ctx),
        Action::Noise(Some(mode)) => set_noise_mode(ctx, mode),
        Action::GameChat(c) => {
            let v = slider(s.game_chat, s.caps.game_chat.map(|l| l.max), c);
            send_slider(ctx, SliderParam::GameChat, v.ok_or("no game/chat balance")?);
        }
        Action::Sidetone(c) => {
            let v = slider(s.sidetone, s.caps.sidetone.map(|l| l.max), c);
            send_slider(ctx, SliderParam::Sidetone, v.ok_or("no mic monitoring")?);
        }
        Action::Eq(c) => {
            let count = s.caps.eq.as_ref().map_or(0, |e| e.presets.len()) as i32;
            if count == 0 {
                return Err("no equalizer");
            }
            let current = s.eq.map_or(0, |t| i32::from(t.slot)).min(count - 1);
            let slot = match c {
                Change::By(d) => (current + d).rem_euclid(count),
                Change::To(v) if i32::from(v) < count => i32::from(v),
                Change::To(_) => return Err("no such equalizer preset"),
            };
            let _ = ctx.commands.send(Command::SelectEq(slot as u8));
        }
    }
    Ok(())
}

/// Steps the noise mode: off, ANC, ambient. Does nothing while the current
/// mode is unknown, for the same reason `send_noise` does.
fn cycle_noise(ctx: &mut Ctx) {
    let current = ctx.state.lock().ok().and_then(|s| s.noise);
    let Some(next) = current.and_then(|n| crate::state::next_noise_mode(n.mode)) else {
        return;
    };
    let want = NoiseControl {
        mode: next,
        ..current.expect("checked above")
    };
    let _ = ctx.commands.send(Command::SetNoise(want));
    ctx.pending_noise = Some(want);
    if ctx.panel_visible {
        redraw_panel(ctx);
    }
}

/// Shows a balloon from the tray icon.
///
/// The panel is the wrong place for news: it is only on screen when the user
/// opened it, and the whole failure being reported is one they notice by
/// *not* seeing anything happen. Windows may suppress this — focus assist,
/// or notifications turned off for the app — which is why the same text is
/// also persisted for the settings row.
fn notify_balloon(ctx: &Ctx, title: &str, body: &str) {
    // A copy carrying only NIF_INFO: the identity fields (hWnd/uID, or the
    // GUID when the icon was added with one) come along in the copy, and
    // re-sending NIF_ICON | NIF_TIP here would rewrite them for no reason.
    let mut nid = ctx.nid;
    nid.uFlags = (ctx.nid.uFlags & NIF_GUID) | NIF_INFO;
    write_fixed(&mut nid.szInfoTitle, title);
    write_fixed(&mut nid.szInfo, body);
    nid.dwInfoFlags = NIIF_WARNING;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

/// Copies text into one of the notification struct's fixed wide buffers,
/// truncating rather than overflowing and always leaving the final NUL.
///
/// Windows silently drops an unterminated string, so a body that exactly
/// filled the buffer would produce no balloon at all rather than a clipped one.
fn write_fixed(buf: &mut [u16], text: &str) {
    let wide: Vec<u16> = text.encode_utf16().take(buf.len() - 1).collect();
    buf.fill(0);
    buf[..wide.len()].copy_from_slice(&wide);
}

/// The state to draw: the device's, with every change that was sent but not
/// yet read back laid over it. Shared by the panel and the window, so both
/// show a new value at once and the read-back confirms or corrects it.
fn shown_state(ctx: &Ctx) -> HeadsetState {
    let state = ctx.state.lock().map(|s| s.clone()).unwrap_or_default();
    let state = state
        .with_pending_noise(ctx.pending_noise)
        .with_pending_eq(ctx.eq_drag.map(|(_, t)| t).or(ctx.pending_eq));
    crate::ui::layout::with_sliders(state, ctx.drag, ctx.pending_slider)
}

/// Repaints whichever views are open. `redraw_panel` alone would also *show*
/// the panel, which a change made from the window must not do.
fn refresh_views(ctx: &mut Ctx) {
    if ctx.panel_visible {
        redraw_panel(ctx);
    }
    update_window(ctx);
}

/// Renders the current state and pushes it into the layered window.
fn redraw_panel(ctx: &mut Ctx) {
    let Some(renderer) = ctx.renderer.as_ref() else {
        return;
    };
    let state = shown_state(ctx);
    let panel = ui::build(&state, ctx.view);
    ctx.scale = unsafe { dpi::window_scale(ctx.panel_hwnd) };
    let img = match renderer.render(&panel, ctx.scale) {
        Ok(i) => i,
        Err(e) => {
            tracing::error!("panel render failed: {e}");
            return;
        }
    };
    // Keep the regions that match what is now on screen, so a click resolves
    // against the drawn layout rather than a recomputed one.
    ctx.hits = panel.hits.clone();
    ctx.tracks = panel.tracks.clone();
    ctx.eq_graph = panel.eq_graph;
    ctx.output_ids = panel.output_ids.clone();

    let first_show = !ctx.panel_visible;
    unsafe {
        let (x, y) = if first_show {
            panel::anchor(
                ctx.nid.hWnd,
                ctx.nid.uID,
                img.width as i32,
                img.height as i32,
            )
        } else {
            // Keep the panel where it is across repaints; re-anchoring to the
            // cursor would make it walk around the screen as values update.
            // Held by the bottom edge, because that is the edge sitting just
            // above the tray icon and a repaint can change the height.
            panel::reanchor_bottom(ctx.panel_hwnd, img.height as i32)
        };
        if let Err(e) = panel::show(ctx.panel_hwnd, x, y, &img, first_show) {
            tracing::error!("showing the panel failed: {e}");
            return;
        }
    }
    ctx.panel_visible = true;
}

fn hide_panel(ctx: &mut Ctx) {
    unsafe { panel::hide(ctx.panel_hwnd) };
    ctx.panel_visible = false;
    ctx.drag = None;
    ctx.pending_slider = None;
    ctx.pending_noise = None;
    ctx.eq_drag = None;
    ctx.pending_eq = None;
    // Always reopen on the main view; landing back in Settings is disorienting.
    ctx.view = View::Main;
}

fn toggle_panel(ctx: &mut Ctx) {
    if ctx.panel_visible {
        hide_panel(ctx);
    } else {
        // Ask for fresh values on open rather than showing whatever was last
        // pushed: the device is the source of truth.
        let _ = ctx.commands.send(Command::Refresh);
        // Re-evaluate the warning here rather than trusting a cached answer:
        // Synapse may have started or stopped since the panel was last open.
        if let Ok(mut s) = ctx.state.lock() {
            s.warn_vendor_software = crate::warn_vendor_software();
        }
        redraw_panel(ctx);
    }
}

fn on_panel_press(ctx: &mut Ctx, x: f32, y: f32) {
    // Physical pixels in, logical units out: the window is sized in physical
    // pixels but every hit region came from `ui::layout`, which works in the
    // same logical units as the theme's metrics. The window also includes the
    // shadow margin, which is in those logical units.
    let s = if ctx.scale > 0.0 { ctx.scale } else { 1.0 };
    let (lx, ly) = (
        x / s - crate::ui::theme::SHADOW,
        y / s - crate::ui::theme::SHADOW,
    );
    let Some(target) = ctx
        .hits
        .iter()
        .find(|(r, _)| r.contains(lx, ly))
        .map(|(_, t)| *t)
    else {
        return;
    };

    match target {
        HitTarget::Gear => {
            ctx.view = View::Settings;
            redraw_panel(ctx);
        }
        HitTarget::Back => {
            // One step back, not all the way out: the picker is reached from
            // Settings, so leaving it should land where it was opened from.
            ctx.view = match ctx.view {
                View::Output(_) => View::Settings,
                _ => View::Main,
            };
            redraw_panel(ctx);
        }
        HitTarget::Slider(param) => {
            if let Some(g) = ctx.tracks.iter().find(|g| g.param == param) {
                ctx.drag = Some((param, g.value_at(lx)));
                redraw_panel(ctx);
            }
        }
        HitTarget::OpenEq => {
            ctx.view = View::Equalizer;
            redraw_panel(ctx);
        }
        HitTarget::EqBands => {
            let current = ctx.state.lock().ok().and_then(|s| s.eq);
            if let (Some(g), Some(mut t)) = (ctx.eq_graph, current) {
                let band = g.band_at(lx);
                t.bands[band] = g.db_at(ly);
                ctx.eq_drag = Some((band, t));
                redraw_panel(ctx);
            }
        }
        HitTarget::OpenOutputPicker(slot) => {
            ctx.view = View::Output(slot);
            redraw_panel(ctx);
        }
        HitTarget::OutputChoice(i) => {
            // Which of the three choices is being made is carried by the view,
            // because the picker draws the same list for all three.
            let View::Output(slot) = ctx.view else {
                return;
            };
            if let Some(id) = ctx.output_ids.get(i).cloned() {
                ctx.view = View::Settings;
                choose_output(ctx, slot, &id);
            }
        }
        t => apply_target(ctx, t),
    }
}

/// Stores the appearance choice, re-resolves the palette, and repaints.
///
/// Re-resolves rather than assuming the choice maps straight to a palette:
/// `System` depends on Windows, and high contrast overrides all three.
fn set_appearance(ctx: &mut Ctx, a: crate::ui::theme::Appearance) {
    if crate::settings::set_appearance(a) {
        apply_appearance();
        refresh_views(ctx);
    }
}

fn set_noise_mode(ctx: &mut Ctx, mode: NoiseMode) {
    send_noise(ctx, |n| NoiseControl { mode, ..n });
}

/// Read-modify-write, on the UI side of the wire.
///
/// The device holds mode and level in one two-byte parameter, so a change to
/// either has to carry the other. `f` is handed the state the panel is
/// currently showing and returns the whole thing.
///
/// Nothing is sent when the current state is unknown: composing a write would
/// mean inventing the byte we did not read, and the panel does not hit-test the
/// noise row while the headset is unreachable anyway.
fn send_noise(ctx: &mut Ctx, f: impl FnOnce(NoiseControl) -> NoiseControl) {
    let current = ctx.state.lock().ok().and_then(|s| s.noise);
    let Some(current) = current else { return };
    let want = f(current);
    let _ = ctx.commands.send(Command::SetNoise(want));
    // Show it immediately. The worker's read-back replaces it with whatever
    // the device actually holds, including when the device refuses.
    ctx.pending_noise = Some(want);
    refresh_views(ctx);
}

fn on_panel_drag(ctx: &mut Ctx, x: f32, y: f32) {
    let s = if ctx.scale > 0.0 { ctx.scale } else { 1.0 };
    if let (Some((band, mut t)), Some(g)) = (ctx.eq_drag, ctx.eq_graph) {
        let db = g.db_at(y / s - crate::ui::theme::SHADOW);
        if t.bands[band] != db {
            t.bands[band] = db;
            ctx.eq_drag = Some((band, t));
            redraw_panel(ctx);
        }
        return;
    }
    let Some((param, old)) = ctx.drag else { return };
    let Some(g) = ctx.tracks.iter().find(|g| g.param == param) else {
        return;
    };
    let v = g.value_at(x / s - crate::ui::theme::SHADOW);
    if old != v {
        ctx.drag = Some((param, v));
        redraw_panel(ctx);
    }
}

/// Commits the dragged value.
///
/// One write per adjustment: requests are paced at 250 ms and a sidetone write
/// costs two exchanges, so writing every step of a drag would put the device
/// seconds behind the knob.
fn on_panel_release(ctx: &mut Ctx) {
    if let Some((_, t)) = ctx.eq_drag.take() {
        let _ = ctx.commands.send(Command::SetEq(t));
        ctx.pending_eq = Some(t);
        redraw_panel(ctx);
        return;
    }
    let Some((param, v)) = ctx.drag.take() else {
        return;
    };
    send_slider(ctx, param, v);
}

fn on_command(id: usize, ctx: &mut Ctx) {
    match id {
        ID_EXIT => unsafe {
            // WM_CLOSE, not a synthetic WM_DESTROY: posting WM_DESTROY runs the
            // teardown handler without the window actually being destroyed,
            // which leaves a live process holding windows nothing can reach.
            let _ = PostMessageW(ctx.nid.hWnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        ID_REFRESH => {
            let _ = ctx.commands.send(Command::Refresh);
        }
        ID_OPEN_WINDOW => open_window(ctx),
        ID_AUTO_UPDATE => apply_target(ctx, HitTarget::ToggleAutoUpdate),
        ID_CHECK_UPDATE => update::check(ctx.nid.hWnd.0 as isize, ID_UPDATE_DONE),
        ID_INSTALL_UPDATE => {
            update::install(ctx.nid.hWnd.0 as isize, ID_UPDATE_DONE, ID_UPDATE_QUIT)
        }
        ID_UPDATE_DONE => {
            if let Some(tag) = crate::update::status().available().map(str::to_string) {
                let mut seen = ANNOUNCED.lock().unwrap_or_else(|e| e.into_inner());
                if seen.as_deref() != Some(tag.as_str()) {
                    *seen = Some(tag.clone());
                    drop(seen);
                    notify_balloon(
                        ctx,
                        "Update available",
                        &format!("Headset Tray {tag} is out. Install it from the settings."),
                    );
                }
            }
            refresh_views(ctx);
        }
        ID_UPDATE_QUIT => unsafe {
            let _ = PostMessageW(ctx.nid.hWnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        ID_PROFILES_EDITED => {
            tick_profiles(ctx);
            update_window(ctx);
        }
        ID_GAME_PROFILES => apply_target(ctx, HitTarget::ToggleGameProfiles),
        ID_EDIT_PROFILES => edit_profiles(ctx),
        ID_STARTUP => {
            // Point the Run entry at the installed copy when there is one, so
            // enabling startup from a freshly built binary still survives the
            // build directory being cleaned.
            let target = crate::install::installed_exe()
                .filter(|p| p.exists())
                .or_else(|| std::env::current_exe().ok());
            if let Some(exe) = target {
                let now = crate::settings::run_on_startup();
                let _ = crate::settings::set_run_on_startup(!now, &exe);
            }
        }
        ID_SYNAPSE_WARNING => {
            let now = crate::settings::show_synapse_warning();
            if crate::settings::set_show_synapse_warning(!now) {
                if let Ok(mut s) = ctx.state.lock() {
                    // Recompute rather than just clearing: turning the warning
                    // back on must restore it only if Synapse is actually there.
                    s.warn_vendor_software = crate::warn_vendor_software();
                }
                unsafe {
                    let _ = PostMessageW(ctx.nid.hWnd, WM_STATE, WPARAM(0), LPARAM(0));
                }
            }
        }
        ID_MUTE => {
            // Only the OS endpoint can be toggled. The headset's hardware switch
            // is not software-writable and no vendor set-mute command exists.
            let current = get_mic_mute().unwrap_or(false);
            if set_mic_mute(!current).is_ok() {
                if let Ok(mut s) = ctx.state.lock() {
                    s.mic_mute_os = Some(!current);
                }
                unsafe {
                    let _ = PostMessageW(ctx.nid.hWnd, WM_STATE, WPARAM(0), LPARAM(0));
                }
            }
        }
        i if (ID_SIDETONE_BASE..=ID_SIDETONE_BASE + SIDETONE_MAX as usize).contains(&i) => {
            send_slider(ctx, SliderParam::Sidetone, (i - ID_SIDETONE_BASE) as u8);
        }
        i if (ID_GAMECHAT_BASE..=ID_GAMECHAT_BASE + GAMECHAT_MAX as usize).contains(&i) => {
            send_slider(ctx, SliderParam::GameChat, (i - ID_GAMECHAT_BASE) as u8);
        }
        i if (ID_MIC_LEVEL_BASE..=ID_MIC_LEVEL_BASE + 100).contains(&i) => {
            send_slider(ctx, SliderParam::MicLevel, (i - ID_MIC_LEVEL_BASE) as u8);
        }
        i if (ID_NOISE_BASE..ID_NOISE_BASE + 3).contains(&i) => {
            let mode = [NoiseMode::Off, NoiseMode::Anc, NoiseMode::Ambient][i - ID_NOISE_BASE];
            set_noise_mode(ctx, mode);
        }
        i if (ID_EQ_PRESET_BASE..ID_EQ_PRESET_BASE + 4).contains(&i) => {
            apply_target(ctx, HitTarget::EqPreset((i - ID_EQ_PRESET_BASE) as u8));
        }
        i if (ID_WHEEL_BASE..ID_WHEEL_BASE + WHEEL_FUNCTIONS.len()).contains(&i) => {
            apply_target(ctx, HitTarget::Wheel(WHEEL_FUNCTIONS[i - ID_WHEEL_BASE].0));
        }
        i if (ID_TOGGLE_BASE..ID_TOGGLE_BASE + TOGGLES.len()).contains(&i) => {
            apply_target(ctx, TOGGLES[i - ID_TOGGLE_BASE]);
        }
        i if (ID_APPEARANCE_BASE..ID_APPEARANCE_BASE + 3).contains(&i) => {
            let t = [
                HitTarget::AppearanceSystem,
                HitTarget::AppearanceDark,
                HitTarget::AppearanceLight,
            ];
            apply_target(ctx, t[i - ID_APPEARANCE_BASE]);
        }
        i if (ID_EQ_BAND_BASE..ID_EQ_BAND_BASE + 130).contains(&i) => {
            let k = i - ID_EQ_BAND_BASE;
            set_eq_band(ctx, k / 13, (k % 13) as i8 - 6);
        }
        i if (ID_LIBRARY_BASE..ID_LIBRARY_BASE + headset_protocol::LIBRARY.len()).contains(&i) => {
            let l = &headset_protocol::LIBRARY[i - ID_LIBRARY_BASE];
            let _ = ctx.commands.send(Command::ApplyProfile {
                bands: l.bands,
                preset_id: l.id,
            });
        }
        i if (ID_HEADSET_BASE..ID_HEADSET_BASE + headset_device::PROFILES.len()).contains(&i) => {
            let key = headset_device::PROFILES[i - ID_HEADSET_BASE].key;
            let index = ctx
                .state
                .lock()
                .ok()
                .and_then(|s| s.devices.iter().position(|d| d.key == key));
            if let Some(index) = index {
                apply_target(ctx, HitTarget::Device(index as u8));
            }
        }
        i if (ID_DEVICE_BASE..ID_DEVICE_BASE + 10).contains(&i) => {
            apply_target(ctx, HitTarget::Device((i - ID_DEVICE_BASE) as u8));
        }
        i if (ID_EXTRA_BASE..ID_EXTRA_BASE + 200).contains(&i) => {
            let (index, choice) = ((i - ID_EXTRA_BASE) / 20, (i - ID_EXTRA_BASE) % 20);
            let value = ctx.state.lock().ok().and_then(|s| {
                let e = s.caps.extras.get(index)?;
                window::extra_choices(e).get(choice).map(|(v, _)| *v)
            });
            if let Some(value) = value {
                apply_target(
                    ctx,
                    HitTarget::Extra {
                        index: index as u8,
                        value,
                    },
                );
            }
        }
        i if (ID_OUTPUT_BASE..ID_OUTPUT_BASE + 300).contains(&i) => {
            let k = i - ID_OUTPUT_BASE;
            let slot = window::SLOTS[k / 100];
            if let Some(id) = window::output_id(k % 100) {
                choose_output(ctx, slot, &id);
            }
        }
        i if (ID_ANC_BASE + 1..=ID_ANC_BASE + 4).contains(&i) => {
            let level = (i - ID_ANC_BASE) as u8;
            send_noise(ctx, |n| NoiseControl {
                anc_level: level,
                ..n
            });
        }
        _ => {}
    }
}

/// Sends a slider value and shows it until the read-back replaces it.
fn send_slider(ctx: &mut Ctx, param: SliderParam, v: u8) {
    let cmd = match param {
        SliderParam::Sidetone => Command::SetSidetone(v),
        SliderParam::GameChat => Command::SetGameChat(v),
        // Windows answers at once, so there is nothing to wait for.
        SliderParam::MicLevel => {
            if set_mic_level(v).is_ok() {
                if let Ok(mut s) = ctx.state.lock() {
                    s.mic_level = Some(v.min(100));
                }
            }
            refresh_views(ctx);
            return;
        }
    };
    let _ = ctx.commands.send(cmd);
    // The device has not answered yet. Keep drawing the sent value until it
    // does; the read-back that follows every write replaces it with whatever
    // the device actually holds.
    ctx.pending_slider = Some((param, v));
    refresh_views(ctx);
}

/// Opens the main window with fresh values, as opening the panel does.
fn open_window(ctx: &Ctx) {
    let _ = ctx.commands.send(Command::Refresh);
    window::set_profiles(profiles_view(ctx));
    window::open(ctx.nid.hWnd.0 as isize, &shown_state(ctx));
}

fn update_window(ctx: &Ctx) {
    window::set_profiles(profiles_view(ctx));
    window::update(&shown_state(ctx));
}

/// The game profiles as the window shows them. The file is read directly while
/// the feature is off, because the watcher only loads it while on.
fn profiles_view(ctx: &Ctx) -> window::ProfilesView {
    // The file on disk first: the watcher loads it only while the feature is
    // on, and only on its timer.
    let file = crate::profiles::default_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| crate::profiles::ProfileFile::parse(&text).ok())
        .or_else(|| ctx.profiles.file().cloned());
    window::ProfilesView {
        on: crate::settings::game_profiles(),
        applied: ctx.profiles.applied().map(|p| p.name.clone()),
        file: file.or_else(|| Some(crate::profiles::ProfileFile::seed())),
        error: ctx.profiles.error.clone(),
        programs: windowed_programs(),
    }
}

/// The executables that have a visible, titled top-level window: what a user
/// would recognise as a running program. Sorted, without this app.
fn windowed_programs() -> Vec<String> {
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let pids = &mut *(lp.0 as *mut std::collections::HashSet<u32>);
        if IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0 {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            pids.insert(pid);
        }
        BOOL(1)
    }
    let mut pids = std::collections::HashSet::<u32>::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut pids as *mut _ as isize));
    }
    // Shell parts that own windows but are not programs anyone plays.
    const SKIP: &[&str] = &[
        "explorer.exe",
        "applicationframehost.exe",
        "textinputhost.exe",
        "systemsettings.exe",
        "shellexperiencehost.exe",
        "searchhost.exe",
        "startmenuexperiencehost.exe",
        "headset-tray.exe",
    ];
    let mut names = std::collections::BTreeMap::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                if pids.contains(&entry.th32ProcessID) {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    let key = name.to_ascii_lowercase();
                    if !SKIP.contains(&key.as_str()) {
                        names.insert(key, name);
                    }
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    names.into_values().collect()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The right-click menu.
///
/// Deliberately minimal: everything about the headset lives in the panel now.
/// This exists because the panel design has nowhere sensible to put Exit, and a
/// tray icon with no way to quit is hostile.
unsafe fn show_menu(hwnd: HWND, applied_profile: Option<String>, eq_profiles: bool) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        ID_OPEN_WINDOW,
        PCWSTR(wide("Open window").as_ptr()),
    );
    let _ = AppendMenuW(
        menu,
        MF_STRING,
        ID_REFRESH,
        PCWSTR(wide("Refresh").as_ptr()),
    );
    // Only for a headset whose EQ takes a profile's curve.
    if eq_profiles {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let profiles_on = crate::settings::game_profiles();
        let label = match applied_profile.filter(|_| profiles_on) {
            Some(name) => format!("Game profiles: {name}"),
            None => "Game profiles".to_string(),
        };
        let check = if profiles_on {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        let _ = AppendMenuW(
            menu,
            MF_STRING | check,
            ID_GAME_PROFILES,
            PCWSTR(wide(&label).as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            ID_EDIT_PROFILES,
            PCWSTR(wide("Edit game profiles...").as_ptr()),
        );
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, PCWSTR(wide("Exit").as_ptr()));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // Required so the menu dismisses when focus moves elsewhere.
    let _ = SetForegroundWindow(hwnd);
    // The modal menu dispatches WM_STATE while it is open. Leave CTX available
    // so the window procedure can process those updates.
    let _ = TrackPopupMenu(
        menu,
        TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
}

unsafe fn build_icon(battery: Option<u8>) -> windows::core::Result<HICON> {
    const N: usize = 32;
    let pixels = crate::ui::icon::with_battery(crate::ui::icon::icon_pixels(N), N, battery);

    let color: HBITMAP = CreateBitmap(
        N as i32,
        N as i32,
        1,
        32,
        Some(pixels.as_ptr() as *const std::ffi::c_void),
    );
    // An all-zero mask means "use the colour bitmap's alpha everywhere".
    let mask: HBITMAP = CreateBitmap(N as i32, N as i32, 1, 1, None);
    let info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = CreateIconIndirect(&info)?;
    let _ = DeleteObject(color);
    let _ = DeleteObject(mask);
    Ok(icon)
}

fn endpoint_volume() -> windows::core::Result<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eCapture, eMultimedia)?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
    }
}

/// Reads the default capture endpoint's mute.
///
/// This is the Windows-side mute, which is independent of the headset's
/// hardware switch: toggling one was observed to produce no traffic for the
/// other.
pub fn get_mic_mute() -> windows::core::Result<bool> {
    unsafe { Ok(endpoint_volume()?.GetMute()?.as_bool()) }
}

pub fn set_mic_mute(muted: bool) -> windows::core::Result<()> {
    unsafe {
        endpoint_volume()?.SetMute(BOOL::from(muted), std::ptr::null::<GUID>())?;
        Ok(())
    }
}

/// Reads the default capture endpoint's level, 0 to 100, as the Windows sound
/// settings show it. This is what Synapse's mic volume moves: a USB Audio Class
/// volume request, not a vendor command.
pub fn get_mic_level() -> windows::core::Result<u8> {
    unsafe { Ok((endpoint_volume()?.GetMasterVolumeLevelScalar()? * 100.0).round() as u8) }
}

pub fn set_mic_level(level: u8) -> windows::core::Result<()> {
    unsafe {
        endpoint_volume()?
            .SetMasterVolumeLevelScalar(f32::from(level.min(100)) / 100.0, std::ptr::null())?;
        Ok(())
    }
}

/// Posts a state-changed message to the UI thread. Safe to call from the worker.
pub fn post_state(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            HWND(hwnd as *mut std::ffi::c_void),
            WM_STATE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

/// Switches the EQ to the profile the running programs call for.
///
/// The choice is `crate::profiles`'; this gathers the facts and sends the
/// command. A headset that is not answering gets nothing, and is sent its
/// profile again once it is: what was sent before it went away is gone with
/// whatever the vendor software did meanwhile.
fn tick_profiles(ctx: &mut Ctx) {
    if !crate::settings::game_profiles() {
        ctx.profiles.forget();
        return;
    }
    let Some(path) = crate::profiles::default_path() else {
        return;
    };
    if let Err(e) = crate::profiles::ensure_file(&path) {
        tracing::warn!("cannot create {}: {e}", path.display());
        return;
    }
    if ctx.profiles.reload(&path) {
        if let Some(e) = ctx.profiles.error.clone() {
            notify_balloon(ctx, "Game profiles not loaded", &e);
        }
    }
    let up = ctx
        .state
        .lock()
        .ok()
        // A headset whose EQ takes no profile curve has nothing to switch.
        .is_some_and(|s| {
            s.connected == Some(true) && s.caps.eq.as_ref().is_some_and(|e| e.profiles)
        });
    if !up {
        ctx.profiles.forget();
        return;
    }
    let Some(want) = ctx.profiles.tick(&running_processes()) else {
        return;
    };
    tracing::info!("game profile: {}", want.name);
    let cmd = match want.target {
        crate::profiles::Target::VendorSlot(slot) => Command::SelectEq(slot),
        crate::profiles::Target::Curve { bands, preset_id } => {
            Command::ApplyProfile { bands, preset_id }
        }
    };
    if ctx.commands.send(cmd).is_err() {
        ctx.profiles.forget();
    }
}

/// Opens the profiles file in Notepad, writing the starting set first if there
/// is none yet. Notepad rather than the `.json` association, which is as often
/// a browser as an editor.
fn edit_profiles(ctx: &Ctx) {
    let Some(path) = crate::profiles::default_path() else {
        return;
    };
    let opened = crate::profiles::ensure_file(&path).and_then(|()| {
        std::process::Command::new("notepad.exe")
            .arg(&path)
            .spawn()
            .map(drop)
    });
    if let Err(e) = opened {
        notify_balloon(
            ctx,
            "Cannot open game profiles",
            &format!("{}: {e}", path.display()),
        );
    }
}

/// Lower-cased executable names of every running process, for game profiles.
pub fn running_processes() -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return names;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                names
                    .insert(String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase());
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    names
}

/// Whether a process with this executable name is running.
///
/// Used to warn that the vendor engine will contend for settings. Advisory
/// only: a false negative costs a missing tooltip line, nothing more.
pub fn process_running(exe_name: &str) -> bool {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case(exe_name) {
                    found = true;
                    break;
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

/// `FALSE` exists to keep the unused-import lint quiet in builds where the
/// Core Audio path is compiled but never called.
#[allow(dead_code)]
const _UNUSED: BOOL = FALSE;

/// What a control does, wherever it was pressed: the panel and the main window
/// both land here, so the two cannot drift apart. Repaints only what is open.
fn apply_target(ctx: &mut Ctx, target: HitTarget) {
    match target {
        HitTarget::Refresh => {
            let _ = ctx.commands.send(Command::Refresh);
            // Refresh means "re-read everything", including whether Synapse is
            // still running. Only the device half comes back from the worker.
            if let Ok(mut s) = ctx.state.lock() {
                s.warn_vendor_software = crate::warn_vendor_software();
            }
            refresh_views(ctx);
        }
        HitTarget::MutePill => toggle_os_mute(ctx),
        HitTarget::NoiseOff => set_noise_mode(ctx, NoiseMode::Off),
        HitTarget::NoiseAnc => set_noise_mode(ctx, NoiseMode::Anc),
        HitTarget::NoiseAmbient => set_noise_mode(ctx, NoiseMode::Ambient),
        HitTarget::AncLevel(level) => send_noise(ctx, |n| NoiseControl {
            anc_level: level,
            ..n
        }),
        HitTarget::AppearanceSystem => set_appearance(ctx, crate::ui::theme::Appearance::System),
        HitTarget::AppearanceDark => set_appearance(ctx, crate::ui::theme::Appearance::Dark),
        HitTarget::AppearanceLight => set_appearance(ctx, crate::ui::theme::Appearance::Light),
        HitTarget::ToggleStartup => {
            let target_exe = crate::install::installed_exe()
                .filter(|p| p.exists())
                .or_else(|| std::env::current_exe().ok());
            if let Some(exe) = target_exe {
                let now = crate::settings::run_on_startup();
                let _ = crate::settings::set_run_on_startup(!now, &exe);
                refresh_views(ctx);
            }
        }
        HitTarget::ToggleWarning => {
            let now = crate::settings::show_synapse_warning();
            if crate::settings::set_show_synapse_warning(!now) {
                if let Ok(mut s) = ctx.state.lock() {
                    s.warn_vendor_software = crate::warn_vendor_software();
                }
                refresh_views(ctx);
            }
        }
        HitTarget::Wheel(v) => {
            let _ = ctx.commands.send(Command::SetWheel(v));
        }
        HitTarget::Extra { index, value } => {
            let _ = ctx.commands.send(Command::SetExtra {
                index: index.into(),
                value,
            });
        }
        HitTarget::Device(i) => {
            let key = ctx
                .state
                .lock()
                .ok()
                .and_then(|s| s.devices.get(usize::from(i)).map(|d| d.key));
            if let Some(key) = key {
                crate::settings::set_preferred_device(key);
                let _ = ctx.commands.send(Command::SelectDevice(key));
            }
        }
        HitTarget::EqPreset(slot) => {
            let _ = ctx.commands.send(Command::SelectEq(slot));
        }
        HitTarget::ToggleLowBattery => {
            let now = crate::settings::warn_low_battery();
            if crate::settings::set_warn_low_battery(!now) {
                refresh_views(ctx);
            }
        }
        HitTarget::ToggleGameProfiles => {
            let now = crate::settings::game_profiles();
            if crate::settings::set_game_profiles(!now) {
                refresh_views(ctx);
            }
        }
        // The window's Game profiles page: the file stays one click further.
        HitTarget::EditProfiles => {
            let _ = ctx.commands.send(Command::Refresh);
            window::set_profiles(profiles_view(ctx));
            window::open_page(ctx.nid.hWnd.0 as isize, &shown_state(ctx), 6);
        }
        HitTarget::ToggleOsd => {
            let on = !crate::settings::osd();
            if crate::settings::set_osd(on) {
                if on {
                    // A sample, so the user sees what was turned on.
                    osd::show(&crate::ui::osd::Osd {
                        title: "Screen notices".into(),
                        value: "On".into(),
                        level: None,
                    });
                }
                refresh_views(ctx);
            }
        }
        HitTarget::ToggleAutoUpdate => {
            let now = crate::settings::auto_update();
            if crate::settings::set_auto_update(!now) {
                refresh_views(ctx);
            }
        }
        HitTarget::UpdateAction => {
            let hwnd = ctx.nid.hWnd.0 as isize;
            if crate::update::status().available().is_some() {
                update::install(hwnd, ID_UPDATE_DONE, ID_UPDATE_QUIT);
            } else {
                update::check(hwnd, ID_UPDATE_DONE);
            }
        }
        HitTarget::ToggleHotkeys => {
            let now = crate::settings::hotkeys();
            if crate::settings::set_hotkeys(!now) {
                set_hotkeys(ctx, !now);
                refresh_views(ctx);
            }
        }
        HitTarget::ToggleOutputSwitch => {
            let now = crate::settings::switch_output_when_off();
            if crate::settings::set_switch_output_when_off(!now) {
                if now {
                    // Turning it off cancels any move still owed. The sound is
                    // left where it is — the user may well be listening to it —
                    // but a switched-off feature must not act on a later
                    // power-on. The complaint goes with it: a feature that is
                    // off has nothing to report.
                    let _ = crate::settings::set_restore_output(None);
                    let _ = crate::settings::set_output_problem(None);
                } else {
                    // Turning it on acts on the state the headset is in now.
                    // Waiting for the next transition would mean switching it
                    // on with the headset already off and watching nothing
                    // happen, which reads as a setting that does not work.
                    //
                    // The old complaint goes first: it was about a setting the
                    // user has just changed, so it has to be re-earned rather
                    // than left standing over a fresh attempt.
                    let _ = crate::settings::set_output_problem(None);
                    reconcile_output(ctx);
                }
                refresh_views(ctx);
            }
        }
        HitTarget::ToggleSplit => {
            let now = crate::settings::split_game_and_chat();
            if crate::settings::set_split_game_and_chat(!now) {
                // The complaint goes either way: turning the split off retires
                // a message about a feature that is no longer running, and
                // turning it on means any standing one was about the settings
                // as they were, so it has to be re-earned.
                let _ = crate::settings::set_output_problem(None);
                if !now && !mid_split_setup(ctx.link) {
                    // Turning it on acts on the state the headset is in now,
                    // for the same reason the switch above it does: waiting for
                    // the next power cycle reads as a setting that does nothing.
                    reconcile_output(ctx);
                }
                refresh_views(ctx);
            }
        }
        _ => {}
    }
}

/// Stores the device chosen for a slot and acts on it.
fn choose_output(ctx: &mut Ctx, slot: crate::output::Slot, id: &str) {
    // Re-read from the system for its current name: the id is the durable
    // half, and the stored name is only ever a label for it.
    let name = audio::render_outputs()
        .into_iter()
        .find(|d| d.id == id)
        .map(|d| d.name)
        .unwrap_or_else(|| id.to_string());
    let _ = crate::settings::set_output_choice(slot, id, &name);
    // Same reasoning as turning the switch on: choosing the device is the step
    // that made the setting actionable, so act on where the headset is now
    // rather than waiting for it to move. Any standing complaint was about the
    // device chosen before, so it is dropped and has to be re-earned.
    let _ = crate::settings::set_output_problem(None);
    if !mid_split_setup(ctx.link) {
        reconcile_output(ctx);
    }
    refresh_views(ctx);
}

/// Sets one band of the active preset, if the headset lets it be written.
fn set_eq_band(ctx: &mut Ctx, band: usize, db: i8) {
    let Some(mut t) = shown_state(ctx)
        .eq
        .filter(|t| headset_protocol::WRITE_SLOTS.contains(&t.slot))
    else {
        return;
    };
    t.bands[band] = db;
    let _ = ctx.commands.send(Command::SetEq(t));
    ctx.pending_eq = Some(t);
    refresh_views(ctx);
}
