//! The control pipe's server. One request per connection: a JSON line in, the
//! state as a JSON line out. The action runs on the UI thread, posted there
//! like every other input, so the pipe never touches the tray state directly.

use std::sync::mpsc;
use std::time::Duration;

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    FlushFileBuffers, ReadFile, WriteFile, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::control::{self, Action};

/// Posted to the tray window; `lParam` owns a boxed [`Call`].
pub const WM_CONTROL: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 4;

/// A request handed to the UI thread, and where its reply goes.
pub struct Call {
    pub action: Action,
    pub reply: mpsc::SyncSender<String>,
}

/// A request is a short JSON object; anything longer is not one.
const MAX_REQUEST: usize = 4096;

/// Starts the server for the tray window `hwnd`. Runs for the life of the
/// process.
pub fn serve(hwnd: isize) {
    std::thread::spawn(move || {
        let pipe = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(control::PIPE_NAME),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                MAX_REQUEST as u32,
                0,
                None,
            )
        };
        if pipe.is_invalid() {
            tracing::warn!(
                "control pipe: {}",
                windows::core::Error::from_win32().message()
            );
            return;
        }
        loop {
            let connected = unsafe { ConnectNamedPipe(pipe, None) };
            if connected.is_ok()
                || connected.as_ref().err().map(|e| e.code())
                    == Some(ERROR_PIPE_CONNECTED.to_hresult())
            {
                let answer = match read_line(pipe) {
                    Some(line) => match control::parse(&line) {
                        Ok(action) => ask(hwnd, action),
                        Err(e) => control::reply(&Default::default(), Some(&e)),
                    },
                    None => String::new(),
                };
                if !answer.is_empty() {
                    let bytes = format!("{answer}\n");
                    unsafe {
                        let _ = WriteFile(pipe, Some(bytes.as_bytes()), None, None);
                        let _ = FlushFileBuffers(pipe);
                    }
                }
            }
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
            }
        }
        #[allow(unreachable_code)]
        unsafe {
            let _ = CloseHandle(pipe);
        }
    });
}

fn read_line(pipe: HANDLE) -> Option<String> {
    let mut line = Vec::new();
    let mut buf = [0u8; 512];
    while !line.contains(&b'\n') {
        let mut read = 0u32;
        unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) }.ok()?;
        if read == 0 {
            break;
        }
        line.extend_from_slice(&buf[..read as usize]);
        if line.len() > MAX_REQUEST {
            return None;
        }
    }
    let end = line.iter().position(|&b| b == b'\n').unwrap_or(line.len());
    String::from_utf8(line[..end].to_vec()).ok()
}

/// Runs `action` on the UI thread and waits for the state it leaves behind.
fn ask(hwnd: isize, action: Action) -> String {
    let (tx, rx) = mpsc::sync_channel(1);
    let call = Box::into_raw(Box::new(Call { action, reply: tx }));
    let posted = unsafe {
        PostMessageW(
            HWND(hwnd as *mut _),
            WM_CONTROL,
            WPARAM(0),
            LPARAM(call as isize),
        )
    };
    if posted.is_err() {
        // Never delivered, so still ours to free.
        drop(unsafe { Box::from_raw(call) });
        return control::reply(&Default::default(), Some("the tray is not running"));
    }
    rx.recv_timeout(Duration::from_secs(3))
        .unwrap_or_else(|_| control::reply(&Default::default(), Some("the tray is busy")))
}
