//! "Start with Windows", through the per-user Run key.

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::{PCWSTR, w};

use crate::win::{AppResult, Context, show_error, wide};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("SystemTray2");

pub fn is_enabled() -> bool {
    let status = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME, RRF_RT_REG_SZ, None, None, None) };
    status.is_ok()
}

/// Flips the setting, telling the user when the registry refuses.
pub fn toggle() {
    if let Err(error) = set_enabled(!is_enabled()) {
        log_error!("startup: {error}");
        show_error(&error);
    }
}

fn set_enabled(enabled: bool) -> AppResult<()> {
    if enabled {
        let executable = std::env::current_exe().context("Couldn't find our own executable")?;
        let command = wide(&format!("\"{}\"", executable.display()));
        let byte_length = (command.len() * size_of::<u16>()) as u32;
        unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME, REG_SZ.0, Some(command.as_ptr().cast()), byte_length)
        }
        .ok()
        .context("Couldn't add System Tray 2.0 to the Run key")
    } else {
        let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        status.ok().context("Couldn't remove System Tray 2.0 from the Run key")
    }
}
