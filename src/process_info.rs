use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::PWSTR;

pub fn process_id_of_window(window: HWND) -> u32 {
    let mut process_id = 0u32;
    unsafe { GetWindowThreadProcessId(window, Some(&mut process_id)) };
    process_id
}

pub fn executable_path(process_id: u32) -> Result<PathBuf, String> {
    if process_id == 0 {
        return Err("the icon's window doesn't belong to a process".to_string());
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) }
        .map_err(|error| format!("OpenProcess({process_id}) failed: {error}"))?;
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    let query = unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length)
    };
    if let Err(error) = unsafe { CloseHandle(process) } {
        log_warn!("CloseHandle on process {process_id} failed: {error}");
    }
    query.map_err(|error| format!("QueryFullProcessImageNameW({process_id}) failed: {error}"))?;
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length as usize])))
}
