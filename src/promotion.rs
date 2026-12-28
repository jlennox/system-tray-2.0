//! Which icons Windows' "Show hidden icons" overflow holds. The list shows
//! exactly those.
//!
//! Shell_NotifyIconGetRect reports an overflow icon's position as the
//! overflow button (the chevron) and a taskbar icon's as its own spot on the
//! taskbar. It fails for icons Explorer doesn't display at all, such as its
//! own legacy volume icon, which Windows 11 replaced.

use std::collections::HashSet;

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::app::app;
use crate::chevron;
use crate::icon_store::IconKey;
use crate::win::rect_contains;

/// Explorer's rectangle for the chevron can differ from UI Automation's by a pixel.
const CHEVRON_TOLERANCE: i32 = 2;

/// The icons that aren't in the overflow: those on the taskbar, and those
/// Explorer doesn't display anywhere. Taskbar icons are only told apart while
/// the chevron is located; otherwise they stay in, rather than leaving
/// overflow icons out on a guess.
///
/// Each query waits on Explorer and other messages can arrive meanwhile, so
/// callers must not hold any borrow of the app's state.
pub fn icons_outside_overflow(icons: &[(IconKey, NOTIFYICONIDENTIFIER)]) -> HashSet<IconKey> {
    let chevron = chevron::current_rect().map(|chevron| RECT {
        left: chevron.left - CHEVRON_TOLERANCE,
        top: chevron.top - CHEVRON_TOLERANCE,
        right: chevron.right + CHEVRON_TOLERANCE,
        bottom: chevron.bottom + CHEVRON_TOLERANCE,
    });
    let taskbar = taskbar_rect();
    if chevron.is_none() {
        log_info!("The chevron isn't located, so icons on the taskbar are listed too.");
    }
    let mut outside = HashSet::new();
    let (mut on_taskbar, mut not_displayed) = (0, 0);
    for (key, identifier) in icons {
        match unsafe { Shell_NotifyIconGetRect(identifier) } {
            Ok(rect) => {
                let center = POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 };
                if let (Some(chevron), Some(taskbar)) = (chevron, taskbar)
                    && rect_contains(&taskbar, center)
                    && !rect_contains(&chevron, center)
                {
                    outside.insert(*key);
                    on_taskbar += 1;
                }
            }
            Err(_) => {
                outside.insert(*key);
                not_displayed += 1;
            }
        }
    }
    log_info!(
        "{} icon(s) in the overflow, {on_taskbar} on the taskbar, {not_displayed} not displayed by Explorer.",
        icons.len() - outside.len()
    );
    outside
}

fn taskbar_rect() -> Option<RECT> {
    let taskbar = app().observer.explorer_tray_window()?;
    let mut rect = RECT::default();
    match unsafe { GetWindowRect(taskbar, &mut rect) } {
        Ok(()) => Some(rect),
        Err(error) => {
            log_warn!("GetWindowRect on the taskbar failed: {error}");
            None
        }
    }
}
