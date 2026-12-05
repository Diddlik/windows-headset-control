pub mod cli;
pub mod cmd;
pub mod redact;
pub mod render;

/// The headset `--device` named, for every command that opens one.
static PREFERRED_DEVICE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

pub fn set_preferred_device(key: Option<String>) {
    let _ = PREFERRED_DEVICE.set(key);
}

pub fn preferred_device() -> Option<String> {
    PREFERRED_DEVICE.get().cloned().flatten()
}
