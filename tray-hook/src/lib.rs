//! Loaded into Explorer's taskbar thread through a WH_CALLWNDPROCRET hook
//! that System Tray 2.0 installs. After a window on that thread handles a
//! `Shell_NotifyIcon` call (WM_COPYDATA), this copies the call's data and the
//! window's answer to System Tray 2.0's listener window. It only watches:
//! Explorer handles every message exactly as it would without the hook.
//!
//! The rest of this crate is the protocol between the hook and the app.

use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::UI::WindowsAndMessaging::{
    CWPRETSTRUCT, CallNextHookEx, FindWindowExW, HC_ACTION, HWND_MESSAGE, RegisterWindowMessageW, SMTO_ABORTIFHUNG,
    SMTO_BLOCK, SendMessageTimeoutW, WM_COPYDATA,
};
use windows::core::{Error, HSTRING, PCWSTR, w};

pub const HOOK_PROCEDURE_NAME: &CStr = c"tray_hook_procedure";

/// The app's message-only window that receives the hook's reports.
pub const LISTENER_CLASS_NAME: PCWSTR = w!("SystemTray2.HookListener");

/// `COPYDATASTRUCT::dwData` shell32 uses for `Shell_NotifyIcon` calls.
pub const NOTIFY_ICON_DATA_KIND: usize = 1;

/// `dwData` of a report to the listener: an encoded [`ReportHeader`], then
/// the `Shell_NotifyIcon` data Explorer received. wParam is the window that
/// received the call.
pub const REPORT_DATA_KIND: usize = 0x5354_3201;

/// `dwData` of the hook's answer to the ping message. wParam is the window
/// that was pinged.
pub const PONG_DATA_KIND: usize = 0x5354_3202;

const PING_MESSAGE_NAME: PCWSTR = w!("SystemTray2.HookPing");

/// The app's listener only queues the report, so this is only reached when
/// the app is stuck. Explorer's taskbar thread waits this long at most.
const LISTENER_TIMEOUT_MILLISECONDS: u32 = 500;

const REPORT_HEADER_SIZE: usize = 16;

static PING_MESSAGE: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportHeader {
    /// What the window procedure returned; nonzero when Explorer accepted the call.
    pub explorer_result: isize,
    /// The caller's WM_COPYDATA wParam.
    pub caller_wparam: usize,
}

pub fn encode_report(header: ReportHeader, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(REPORT_HEADER_SIZE + payload.len());
    bytes.extend_from_slice(&(header.explorer_result as i64).to_le_bytes());
    bytes.extend_from_slice(&(header.caller_wparam as u64).to_le_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

/// Splits a report into its header and the `Shell_NotifyIcon` data.
pub fn decode_report(bytes: &[u8]) -> Result<(ReportHeader, &[u8]), String> {
    if bytes.len() < REPORT_HEADER_SIZE {
        return Err(format!("the report is only {} bytes", bytes.len()));
    }
    let (header, payload) = bytes.split_at(REPORT_HEADER_SIZE);
    let (result, wparam) = header.split_at(8);
    let explorer_result = i64::from_le_bytes(result.try_into().expect("the split leaves 8 bytes"));
    let caller_wparam = u64::from_le_bytes(wparam.try_into().expect("the split leaves 8 bytes"));
    let header = ReportHeader { explorer_result: explorer_result as isize, caller_wparam: caller_wparam as usize };
    Ok((header, payload))
}

/// The registered message the app sends to the hooked window to check the
/// hook is running there. Registered messages share one value across all
/// processes in the session.
pub fn ping_message() -> Result<u32, Error> {
    let cached = PING_MESSAGE.load(Ordering::Relaxed);
    if cached != 0 {
        return Ok(cached);
    }
    let message = unsafe { RegisterWindowMessageW(PING_MESSAGE_NAME) };
    if message == 0 {
        return Err(Error::from_thread());
    }
    PING_MESSAGE.store(message, Ordering::Relaxed);
    Ok(message)
}

/// # Safety
/// Called by Windows as a WH_CALLWNDPROCRET hook procedure.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn tray_hook_procedure(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let message = unsafe { &*(lparam.0 as *const CWPRETSTRUCT) };
        // This runs inside Explorer: unwinding out of here would take the
        // taskbar down, so failures are only reported through
        // OutputDebugString (DebugView shows them). The app notices a hook
        // that isn't reporting through the ping.
        if std::panic::catch_unwind(|| unsafe { observe(message) }).is_err() {
            debug_log("Observing a message panicked.");
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// # Safety
/// `message` must be the CWPRETSTRUCT Windows passed to the hook.
unsafe fn observe(message: &CWPRETSTRUCT) {
    if message.message == WM_COPYDATA {
        unsafe { report_copy_data(message) };
        return;
    }
    match ping_message() {
        Ok(ping) if message.message == ping => send_to_listener(message.hwnd, PONG_DATA_KIND, &[]),
        Ok(_) => {}
        Err(error) => debug_log(&format!("RegisterWindowMessageW(SystemTray2.HookPing) failed: {error}")),
    }
}

/// # Safety
/// `message` must be a WM_COPYDATA CWPRETSTRUCT Windows passed to the hook.
unsafe fn report_copy_data(message: &CWPRETSTRUCT) {
    let copy_data = message.lParam.0 as *const COPYDATASTRUCT;
    if copy_data.is_null() {
        return;
    }
    let copy_data = unsafe { &*copy_data };
    if copy_data.dwData != NOTIFY_ICON_DATA_KIND || copy_data.lpData.is_null() {
        return;
    }
    let payload = unsafe { std::slice::from_raw_parts(copy_data.lpData as *const u8, copy_data.cbData as usize) };
    let header = ReportHeader { explorer_result: message.lResult.0, caller_wparam: message.wParam.0 };
    send_to_listener(message.hwnd, REPORT_DATA_KIND, &encode_report(header, payload));
}

fn send_to_listener(window: HWND, kind: usize, data: &[u8]) {
    let listener = match unsafe { FindWindowExW(Some(HWND_MESSAGE), None, LISTENER_CLASS_NAME, PCWSTR::null()) } {
        Ok(listener) => listener,
        Err(_) => {
            debug_log("System Tray 2.0's listener window wasn't found.");
            return;
        }
    };
    let copy_data = COPYDATASTRUCT { dwData: kind, cbData: data.len() as u32, lpData: data.as_ptr() as *mut c_void };
    // SMTO_BLOCK keeps Explorer's thread from handling other messages while
    // it waits; the listener never sends anything back, so it can't deadlock.
    let sent = unsafe {
        SendMessageTimeoutW(
            listener,
            WM_COPYDATA,
            WPARAM(window.0 as usize),
            LPARAM((&raw const copy_data) as isize),
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            LISTENER_TIMEOUT_MILLISECONDS,
            None,
        )
    };
    if sent.0 == 0 {
        debug_log(&format!("Reporting to the listener failed: {}", Error::from_thread()));
    }
}

fn debug_log(message: &str) {
    unsafe { OutputDebugStringW(&HSTRING::from(format!("[tray-hook] {message}\n"))) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_round_trips() {
        let header = ReportHeader { explorer_result: -1, caller_wparam: 0x0001_0198 };
        let bytes = encode_report(header, &[1, 2, 3]);
        let (decoded, payload) = decode_report(&bytes).expect("an encoded report decodes");
        assert_eq!(decoded, header);
        assert_eq!(payload, &[1, 2, 3]);
    }

    #[test]
    fn empty_payload_round_trips() {
        let header = ReportHeader { explorer_result: 1, caller_wparam: 0 };
        let bytes = encode_report(header, &[]);
        assert_eq!(decode_report(&bytes).expect("an encoded report decodes"), (header, &[][..]));
    }

    #[test]
    fn rejects_a_report_shorter_than_the_header() {
        assert!(decode_report(&[0; REPORT_HEADER_SIZE - 1]).is_err());
    }
}
