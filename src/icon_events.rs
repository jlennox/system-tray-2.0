//! Sends an icon's owner the same callback messages Explorer sends when its
//! icon is clicked.

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{NINF_KEY, NIN_SELECT, NOTIFYICON_VERSION, NOTIFYICON_VERSION_4};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, SendNotifyMessageW, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
};

use crate::win::make_long;

/// Not in the windows crate: NIN_SELECT | NINF_KEY.
pub const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconEvent {
    LeftClick,
    LeftDoubleClick,
    RightDown,
    RightUp,
    MiddleDown,
    MiddleUp,
    MouseMove,
    KeySelect,
    ContextMenuKey,
}

#[derive(Clone, Copy, Debug)]
pub struct IconTarget {
    pub window: HWND,
    pub id: u32,
    pub callback_message: u32,
    pub version: u32,
    pub process_id: u32,
}

/// The notifications, in order, that Explorer delivers for an event. Version
/// 3 and later icons also get NIN_SELECT / WM_CONTEXTMENU after the button
/// goes up, and keyboard notifications instead of synthesized clicks.
pub fn notifications(event: IconEvent, version: u32) -> Vec<u32> {
    let modern = version >= NOTIFYICON_VERSION;
    match event {
        IconEvent::LeftClick if modern => vec![WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT],
        IconEvent::LeftClick => vec![WM_LBUTTONDOWN, WM_LBUTTONUP],
        IconEvent::LeftDoubleClick => vec![WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        IconEvent::RightDown => vec![WM_RBUTTONDOWN],
        IconEvent::RightUp if modern => vec![WM_RBUTTONUP, WM_CONTEXTMENU],
        IconEvent::RightUp => vec![WM_RBUTTONUP],
        IconEvent::MiddleDown => vec![WM_MBUTTONDOWN],
        IconEvent::MiddleUp => vec![WM_MBUTTONUP],
        IconEvent::MouseMove => vec![WM_MOUSEMOVE],
        IconEvent::KeySelect if modern => vec![NIN_KEYSELECT],
        IconEvent::KeySelect => vec![WM_LBUTTONDOWN, WM_LBUTTONUP],
        IconEvent::ContextMenuKey if modern => vec![WM_CONTEXTMENU],
        IconEvent::ContextMenuKey => vec![WM_RBUTTONDOWN, WM_RBUTTONUP],
    }
}

/// Version 4 packs the anchor point into wParam and the notification plus
/// icon ID into lParam; older versions pass the ID and the notification.
pub fn message_parameters(notification: u32, id: u32, version: u32, anchor: POINT) -> (WPARAM, LPARAM) {
    if version >= NOTIFYICON_VERSION_4 {
        let position = make_long(anchor.x as i16 as u16, anchor.y as i16 as u16);
        let notification_and_id = make_long(notification as u16, id as u16);
        (WPARAM(position as usize), LPARAM(notification_and_id as isize))
    } else {
        (WPARAM(id as usize), LPARAM(notification as isize))
    }
}

pub fn send(target: &IconTarget, event: IconEvent, anchor: POINT) {
    if target.callback_message == 0 {
        if event != IconEvent::MouseMove {
            log_warn!("icon: {event:?} dropped reason=no_callback window={:?} id={}", target.window, target.id);
        }
        return;
    }
    if event != IconEvent::MouseMove
        && let Err(error) = unsafe { AllowSetForegroundWindow(target.process_id) }
    {
        log_warn!("icon: AllowSetForegroundWindow({}) failed: {error}", target.process_id);
    }
    for notification in notifications(event, target.version) {
        let (wparam, lparam) = message_parameters(notification, target.id, target.version, anchor);
        if let Err(error) = unsafe { SendNotifyMessageW(target.window, target.callback_message, wparam, lparam) } {
            log_warn!(
                "icon: SendNotifyMessageW({event:?}, {notification:#x}) failed: {error} window={:?} id={}",
                target.window,
                target.id
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::{high_word, low_word, point_from_packed};

    #[test]
    fn legacy_icons_get_plain_mouse_messages() {
        assert_eq!(notifications(IconEvent::LeftClick, 0), vec![WM_LBUTTONDOWN, WM_LBUTTONUP]);
        assert_eq!(notifications(IconEvent::RightUp, 0), vec![WM_RBUTTONUP]);
        assert_eq!(notifications(IconEvent::KeySelect, 0), vec![WM_LBUTTONDOWN, WM_LBUTTONUP]);
        assert_eq!(notifications(IconEvent::ContextMenuKey, 0), vec![WM_RBUTTONDOWN, WM_RBUTTONUP]);
    }

    #[test]
    fn modern_icons_also_get_select_and_context_menu() {
        assert_eq!(notifications(IconEvent::LeftClick, 4), vec![WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT]);
        assert_eq!(notifications(IconEvent::RightUp, 3), vec![WM_RBUTTONUP, WM_CONTEXTMENU]);
        assert_eq!(notifications(IconEvent::KeySelect, 4), vec![NIN_KEYSELECT]);
        assert_eq!(notifications(IconEvent::LeftDoubleClick, 4), vec![WM_LBUTTONDBLCLK, WM_LBUTTONUP]);
    }

    #[test]
    fn version_4_packs_anchor_and_id() {
        let (wparam, lparam) = message_parameters(WM_CONTEXTMENU, 9, 4, POINT { x: -20, y: 1400 });
        let anchor = point_from_packed(wparam.0);
        assert_eq!((anchor.x, anchor.y), (-20, 1400));
        assert_eq!(u32::from(low_word(lparam.0 as usize)), WM_CONTEXTMENU);
        assert_eq!(high_word(lparam.0 as usize), 9);
    }

    #[test]
    fn older_versions_pass_id_and_message() {
        let (wparam, lparam) = message_parameters(WM_LBUTTONUP, 9, 3, POINT { x: 5, y: 6 });
        assert_eq!(wparam.0, 9);
        assert_eq!(lparam.0 as u32, WM_LBUTTONUP);
    }
}
