//! A small log file in %LOCALAPPDATA%\system-tray-2, mirrored to the debugger.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::HSTRING;

static LOG_FILE: Mutex<Option<File>> = Mutex::new(None);

macro_rules! log_info {
    ($($argument:tt)*) => { $crate::logging::write("INFO", &format!($($argument)*)) };
}

macro_rules! log_warn {
    ($($argument:tt)*) => { $crate::logging::write("WARN", &format!($($argument)*)) };
}

macro_rules! log_error {
    ($($argument:tt)*) => { $crate::logging::write("ERROR", &format!($($argument)*)) };
}

pub fn directory() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("system-tray-2")
}

/// Starts a fresh log.txt, keeping the previous run's log as log.previous.txt.
pub fn init() {
    let directory = directory();
    if let Err(error) = fs::create_dir_all(&directory) {
        debug_output(&format!("Couldn't create the log directory {}: {error}\r\n", directory.display()));
        return;
    }
    let path = directory.join("log.txt");
    if path.exists()
        && let Err(error) = fs::rename(&path, directory.join("log.previous.txt"))
    {
        debug_output(&format!("Couldn't keep the previous log: {error}\r\n"));
    }
    match File::create(&path) {
        Ok(file) => *LOG_FILE.lock().expect("the log lock isn't poisoned") = Some(file),
        Err(error) => debug_output(&format!("Couldn't create {}: {error}\r\n", path.display())),
    }
    let time = unsafe { GetLocalTime() };
    write(
        "INFO",
        &format!(
            "System Tray 2.0 {} starting on {:04}-{:02}-{:02}.",
            env!("CARGO_PKG_VERSION"),
            time.wYear,
            time.wMonth,
            time.wDay
        ),
    );
}

pub fn write(level: &str, message: &str) {
    let time = unsafe { GetLocalTime() };
    let line = format!(
        "{:02}:{:02}:{:02}.{:03} {level:<5} {message}\r\n",
        time.wHour, time.wMinute, time.wSecond, time.wMilliseconds
    );
    debug_output(&line);
    let Ok(mut guard) = LOG_FILE.lock() else { return };
    if let Some(file) = guard.as_mut()
        && let Err(error) = file.write_all(line.as_bytes())
    {
        debug_output(&format!("Writing the log failed: {error}\r\n"));
    }
}

fn debug_output(text: &str) {
    unsafe { OutputDebugStringW(&HSTRING::from(text)) };
}
