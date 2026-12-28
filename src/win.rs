//! Small helpers around raw Win32 values.

use std::ffi::c_void;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowTextLengthW, GetWindowTextW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
};
use windows::core::{HSTRING, w};

pub type AppResult<T> = Result<T, String>;

pub trait Context<T> {
    fn context(self, what: &str) -> AppResult<T>;
}

impl<T, E: std::fmt::Display> Context<T> for Result<T, E> {
    fn context(self, what: &str) -> AppResult<T> {
        self.map_err(|error| format!("{what}: {error}"))
    }
}

/// UTF-16 with a trailing NUL.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 without a trailing NUL, for APIs that take a length.
pub fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Reads a NUL-terminated (or full) fixed-size UTF-16 buffer.
pub fn string_from_wide(buffer: &[u16]) -> String {
    let length = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..length])
}

/// Copies text into a fixed-size UTF-16 buffer, truncating and always NUL-terminating.
pub fn copy_to_wide_buffer(text: &str, buffer: &mut [u16]) {
    let capacity = buffer.len() - 1;
    let mut length = 0;
    for (slot, unit) in buffer.iter_mut().zip(text.encode_utf16().take(capacity)) {
        *slot = unit;
        length += 1;
    }
    buffer[length] = 0;
}

pub fn low_word(value: usize) -> u16 {
    (value & 0xFFFF) as u16
}

pub fn high_word(value: usize) -> u16 {
    ((value >> 16) & 0xFFFF) as u16
}

pub fn make_long(low: u16, high: u16) -> u32 {
    u32::from(low) | (u32::from(high) << 16)
}

/// Unpacks signed 16-bit x/y coordinates (GET_X_LPARAM / GET_Y_LPARAM).
pub fn point_from_packed(value: usize) -> POINT {
    POINT { x: i32::from(low_word(value) as i16), y: i32::from(high_word(value) as i16) }
}

/// Widens a handle that crossed a process boundary as 32 bits. Windows
/// documents sign extension as the correct way to restore such handles.
pub fn handle_from_u32(value: u32) -> *mut c_void {
    value as i32 as isize as *mut c_void
}

pub fn scale(value: i32, dpi: u32) -> i32 {
    ((i64::from(value) * i64::from(dpi) + 48) / 96) as i32
}

pub fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16))
}

pub fn rect_contains(rect: &RECT, point: POINT) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

/// "left,top,right,bottom", for the log.
pub fn describe_rect(rect: &RECT) -> String {
    format!("{},{},{},{}", rect.left, rect.top, rect.right, rect.bottom)
}

/// "x,y", for the log.
pub fn describe_point(point: POINT) -> String {
    format!("{},{}", point.x, point.y)
}

/// Windows' build and revision, such as "26100.4351".
pub fn windows_build() -> AppResult<String> {
    let key = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let mut build = [0u16; 16];
    let mut build_size = size_of_val(&build) as u32;
    let mut revision = 0u32;
    let mut revision_size = size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key,
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(build.as_mut_ptr().cast::<c_void>()),
            Some(&mut build_size),
        )
        .ok()
        .context("RegGetValueW(CurrentBuildNumber)")?;
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key,
            w!("UBR"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut revision).cast::<c_void>()),
            Some(&mut revision_size),
        )
        .ok()
        .context("RegGetValueW(UBR)")?;
    }
    Ok(format!("{}.{revision}", string_from_wide(&build)))
}

pub fn cursor_position() -> POINT {
    let mut point = POINT::default();
    if let Err(error) = unsafe { GetCursorPos(&mut point) } {
        log_warn!("GetCursorPos failed: {error}");
    }
    point
}

pub fn module_instance() -> AppResult<HINSTANCE> {
    unsafe { GetModuleHandleW(None) }.map(HINSTANCE::from).context("GetModuleHandleW")
}

pub fn window_text(window: HWND) -> String {
    let length = unsafe { GetWindowTextLengthW(window) };
    if length <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = unsafe { GetWindowTextW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
}

pub fn monitor_dpi(monitor: HMONITOR) -> u32 {
    let (mut x, mut y) = (96u32, 96u32);
    if let Err(error) = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
        log_warn!("GetDpiForMonitor failed: {error} default=96");
        return 96;
    }
    x
}

pub fn show_error(message: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(message), w!("System Tray 2.0"), MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_to_wide_buffer_truncates_and_terminates() {
        let mut buffer = [0xFFFFu16; 4];
        copy_to_wide_buffer("abcdef", &mut buffer);
        assert_eq!(buffer, [97, 98, 99, 0]);
        assert_eq!(string_from_wide(&buffer), "abc");
    }

    #[test]
    fn point_from_packed_keeps_negative_coordinates() {
        let packed = make_long((-5i16) as u16, 300) as usize;
        let point = point_from_packed(packed);
        assert_eq!((point.x, point.y), (-5, 300));
    }

    #[test]
    fn handle_from_u32_sign_extends() {
        assert_eq!(handle_from_u32(0xFFFF_FFFE) as isize, -2);
        assert_eq!(handle_from_u32(0x0001_0198) as isize, 0x0001_0198);
    }

    #[test]
    fn scale_rounds() {
        assert_eq!(scale(16, 96), 16);
        assert_eq!(scale(16, 144), 24);
        assert_eq!(scale(5, 120), 6);
    }
}
