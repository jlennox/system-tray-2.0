//! A small log file in %LOCALAPPDATA%\system-tray-2, mirrored to the debugger.
//!
//! Messages are "area: event key=value ...", not sentences.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::HSTRING;

use crate::win::windows_build;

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
        debug_output(&format!("log: create_dir_all failed: {error} path=\"{}\"\r\n", directory.display()));
        return;
    }
    let path = directory.join("log.txt");
    if path.exists()
        && let Err(error) = fs::rename(&path, directory.join("log.previous.txt"))
    {
        debug_output(&format!("log: rename to log.previous.txt failed: {error}\r\n"));
    }
    match File::create(&path) {
        Ok(file) => *LOG_FILE.lock().expect("the log lock isn't poisoned") = Some(file),
        Err(error) => debug_output(&format!("log: create failed: {error} path=\"{}\"\r\n", path.display())),
    }
    let time = unsafe { GetLocalTime() };
    write(
        "INFO",
        &format!(
            "start: version={} date={:04}-{:02}-{:02} windows={} process={}",
            env!("CARGO_PKG_VERSION"),
            time.wYear,
            time.wMonth,
            time.wDay,
            windows_build().unwrap_or_else(|error| format!("<{error}>")),
            std::process::id()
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
        debug_output(&format!("log: write failed: {error}\r\n"));
    }
}

fn debug_output(text: &str) {
    unsafe { OutputDebugStringW(&HSTRING::from(text)) };
}
