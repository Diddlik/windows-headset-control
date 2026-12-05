//! The network side of `crate::update`: WinHTTP to github.com, SHA-256 via
//! CNG, and the installer launch. Everything runs on a worker thread and
//! reports back by posting a WM_COMMAND to the tray window.

use std::path::PathBuf;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_COMMAND};

use crate::update::{self, Status};

const HOST: &str = "github.com";

/// Closes a WinHTTP handle when dropped.
struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn handle(h: *mut core::ffi::c_void, what: &str) -> Result<Handle, String> {
    if h.is_null() {
        Err(format!(
            "{what}: {}",
            windows::core::Error::from_win32().message()
        ))
    } else {
        Ok(Handle(h))
    }
}

/// GETs `https://github.com{path}`, following redirects (the release
/// downloads move to GitHub's download host). The body, on status 200.
fn get(path: &str) -> Result<Vec<u8>, String> {
    unsafe {
        let agent = HSTRING::from(format!("HeadsetTray/{}", update::current()));
        let session = handle(
            WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ),
            "open",
        )?;
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000);
        let connect = handle(
            WinHttpConnect(
                session.0,
                &HSTRING::from(HOST),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ),
            "connect",
        )?;
        let request = handle(
            WinHttpOpenRequest(
                connect.0,
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ),
            "request",
        )?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(|e| e.message())?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| e.message())?;
        let mut code = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut code as *mut u32 as *mut _),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(|e| e.message())?;
        if code != 200 {
            return Err(format!("HTTP {code} for {path}"));
        }
        let mut body = Vec::new();
        loop {
            let mut available = 0u32;
            WinHttpQueryDataAvailable(request.0, &mut available).map_err(|e| e.message())?;
            if available == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + available as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                body[start..].as_mut_ptr().cast(),
                available,
                &mut read,
            )
            .map_err(|e| e.message())?;
            body.truncate(start + read as usize);
        }
        Ok(body)
    }
}

fn sha256(data: &[u8]) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }
        .ok()
        .map_err(|e| e.message())?;
    Ok(out)
}

fn report(hwnd: isize, id: usize) {
    unsafe {
        let _ = PostMessageW(HWND(hwnd as *mut _), WM_COMMAND, WPARAM(id), LPARAM(0));
    }
}

/// Looks for a newer release in the background; posts `done` when finished.
/// Does nothing while a check or a download is already under way.
pub fn check(hwnd: isize, done: usize) {
    if update::status().busy() {
        return;
    }
    update::set_status(Status::Checking);
    report(hwnd, done);
    std::thread::spawn(move || {
        let _ = crate::settings::set_last_update_check(now());
        let status = match get(&update::feed_path()) {
            Ok(body) => update::outcome(update::newest_in_feed(
                &String::from_utf8_lossy(&body),
                update::on_prerelease(),
            )),
            Err(e) => Status::Failed(e),
        };
        tracing::info!("update check: {status:?}");
        update::set_status(status);
        report(hwnd, done);
    });
}

/// Downloads the release's installer, checks it against the release's
/// `.sha256`, and starts it. Posts `done` on failure; on success posts
/// `quit`, because the installer replaces the running executable.
pub fn install(hwnd: isize, done: usize, quit: usize) {
    let Some(tag) = update::status().available().map(str::to_string) else {
        return;
    };
    update::set_status(Status::Downloading { tag: tag.clone() });
    report(hwnd, done);
    std::thread::spawn(move || match download(&tag) {
        Ok(path) => {
            // Silent: the progress bar only, no questions. The installer
            // closes this app if it is still running and starts it again.
            let started = std::process::Command::new(&path)
                .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
                .spawn();
            match started {
                Ok(_) => report(hwnd, quit),
                Err(e) => {
                    update::set_status(Status::Failed(format!("cannot start the installer: {e}")));
                    report(hwnd, done);
                }
            }
        }
        Err(e) => {
            tracing::warn!("update download: {e}");
            update::set_status(Status::Failed(e));
            report(hwnd, done);
        }
    });
}

fn download(tag: &str) -> Result<PathBuf, String> {
    let name = update::setup_name(tag.trim_start_matches('v'));
    let sums = get(&update::asset_path(tag, &format!("{name}.sha256")))
        .map_err(|e| format!("no checksum for {tag} ({e})"))?;
    let want = update::parse_sha256(&String::from_utf8_lossy(&sums))
        .ok_or_else(|| format!("the checksum file of {tag} is unreadable"))?;
    let exe = get(&update::asset_path(tag, &name))?;
    if sha256(&exe)? != want {
        return Err(format!("the download of {tag} does not match its checksum"));
    }
    let dir = std::env::temp_dir().join("HeadsetTray-update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&name);
    std::fs::write(&path, &exe).map_err(|e| e.to_string())?;
    Ok(path)
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether the daily automatic check is due.
pub fn due() -> bool {
    crate::settings::auto_update()
        && now().saturating_sub(crate::settings::last_update_check()) >= 24 * 60 * 60
}

#[cfg(test)]
mod tests {
    #[test]
    fn sha256_matches_a_known_digest() {
        let d = super::sha256(b"abc").unwrap();
        assert_eq!(
            d[..4],
            [0xba, 0x78, 0x16, 0xbf],
            "SHA-256(\"abc\") starts ba7816bf"
        );
    }

    /// Reaches github.com: run by hand with `--ignored`.
    #[test]
    #[ignore]
    fn the_live_feed_names_a_release() {
        let body = super::get(&crate::update::feed_path()).unwrap();
        let tag = crate::update::newest_in_feed(&String::from_utf8_lossy(&body), true);
        println!("newest: {tag:?}");
        assert!(tag.is_some());
        let exe = super::get(&crate::update::asset_path(
            "v0.3.0-beta.2",
            "HeadsetTray-0.3.0-beta.2-setup.exe",
        ))
        .unwrap();
        println!("setup: {} bytes", exe.len());
        assert!(exe.starts_with(b"MZ"));
    }
}
