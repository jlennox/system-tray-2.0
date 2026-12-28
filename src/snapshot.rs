//! `--snapshot <directory>`: watch Explorer's taskbar for a few seconds, then
//! write what was captured (icons.txt) and offscreen renders of the list
//! (preview*.bmp) without showing any window. Used to check the app without
//! clicking.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::Shell_NotifyIconGetRect;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, PostQuitMessage, SetTimer};
use windows::core::Error;

use crate::app::{Mode, app};
use crate::gdi::MemoryCanvas;
use crate::win::{AppResult, Context};

const DELAY_MILLISECONDS: u32 = 4_000;

pub fn schedule() -> AppResult<()> {
    if unsafe { SetTimer(None, 0, DELAY_MILLISECONDS, Some(on_timer)) } == 0 {
        return Err(format!("SetTimer for the snapshot failed: {}", Error::from_thread()));
    }
    Ok(())
}

unsafe extern "system" fn on_timer(_window: HWND, _message: u32, timer_id: usize, _time: u32) {
    if let Err(error) = unsafe { KillTimer(None, timer_id) } {
        log_warn!("snapshot: KillTimer failed: {error}");
    }
    match write_snapshot() {
        Ok(()) => log_info!("snapshot: written"),
        Err(error) => log_error!("snapshot: failed: {error}"),
    }
    unsafe { PostQuitMessage(0) };
}

fn write_snapshot() -> AppResult<()> {
    let Mode::Snapshot { directory } = &app().mode else {
        unreachable!("the snapshot timer only runs in snapshot mode");
    };
    fs::create_dir_all(directory).context(&format!("Couldn't create {}", directory.display()))?;

    // Collected first: asking Explorer for positions waits on it, and icon
    // updates arriving meanwhile need the store.
    let mut lines = Vec::new();
    let mut identifiers = Vec::new();
    for record in app().store.borrow().records() {
        lines.push(format!(
            "{}\tpid={}\tversion={}\tcallback={:#x}\thidden={}\ticon={}\t{:?}\ttip={:?}",
            record.executable.as_ref().map_or_else(|error| format!("<{error}>"), |path| path.display().to_string()),
            record.process_id,
            record.version,
            record.callback_message,
            record.hidden,
            record.icon.is_some(),
            record.key,
            record.tooltip,
        ));
        identifiers.push(record.identifier());
    }
    let mut listing = String::new();
    for (line, identifier) in lines.iter().zip(&identifiers) {
        let position = match unsafe { Shell_NotifyIconGetRect(identifier) } {
            Ok(rect) => format!("{rect:?}"),
            Err(error) => format!("<{error}>"),
        };
        writeln!(listing, "{line}\trect={position}").expect("writing to a String can't fail");
    }
    fs::write(directory.join("icons.txt"), listing).context("Couldn't write icons.txt")?;

    let primary = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    let (mut dpi, mut unused) = (96u32, 96u32);
    unsafe { GetDpiForMonitor(primary, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused) }.context("GetDpiForMonitor")?;
    for (name, highlight_first, open_fold) in [("preview.bmp", false, false), ("preview-open.bmp", true, true)] {
        let canvas = app().flyout.render_preview(dpi, highlight_first, open_fold)?;
        write_bitmap(&directory.join(name), &canvas)?;
    }
    Ok(())
}

fn write_bitmap(path: &Path, canvas: &MemoryCanvas) -> AppResult<()> {
    const HEADERS_SIZE: u32 = 14 + 40;
    let pixels = canvas.pixels();
    let mut bytes = Vec::with_capacity(HEADERS_SIZE as usize + pixels.len());
    bytes.extend_from_slice(b"BM");
    bytes.extend_from_slice(&(HEADERS_SIZE + pixels.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&HEADERS_SIZE.to_le_bytes());
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(&canvas.width().to_le_bytes());
    bytes.extend_from_slice(&(-canvas.height()).to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&2_835i32.to_le_bytes());
    bytes.extend_from_slice(&2_835i32.to_le_bytes());
    bytes.extend_from_slice(&[0; 8]);
    bytes.extend_from_slice(pixels);
    fs::write(path, bytes).context(&format!("Couldn't write {}", path.display()))
}
