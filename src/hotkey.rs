//! The global hotkey that opens the list: registering it and naming it.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MapVirtualKeyW,
    RegisterHotKey, UnregisterHotKey, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};

use crate::settings::Hotkey;
use crate::win::AppResult;

/// The id WM_HOTKEY carries for our hotkey.
pub const HOTKEY_ID: i32 = 1;

pub fn register(window: HWND, hotkey: Hotkey) -> AppResult<()> {
    let mut modifiers = MOD_NOREPEAT;
    if hotkey.control {
        modifiers |= MOD_CONTROL;
    }
    if hotkey.alt {
        modifiers |= MOD_ALT;
    }
    if hotkey.shift {
        modifiers |= MOD_SHIFT;
    }
    unsafe { RegisterHotKey(Some(window), HOTKEY_ID, modifiers, u32::from(hotkey.key)) }.map_err(|error| {
        format!("Windows didn't allow {} as a hotkey; another program may already use it. ({error})", describe(hotkey))
    })
}

pub fn unregister(window: HWND) {
    if let Err(error) = unsafe { UnregisterHotKey(Some(window), HOTKEY_ID) } {
        log_warn!("hotkey: UnregisterHotKey failed: {error}");
    }
}

/// "Ctrl+Shift+T".
pub fn describe(hotkey: Hotkey) -> String {
    format_combination(hotkey.control, hotkey.alt, hotkey.shift, &key_name(hotkey.key))
}

/// Keys that only modify another key, so they can't be the hotkey's key.
pub fn is_modifier(key: VIRTUAL_KEY) -> bool {
    [VK_CONTROL, VK_LCONTROL, VK_RCONTROL, VK_MENU, VK_LMENU, VK_RMENU, VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN]
        .contains(&key)
}

/// The keyboard layout's name for a key, such as "T", "F5" or "Page Up".
pub fn key_name(key: u16) -> String {
    let scan_code = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC_EX) };
    // GetKeyNameTextW takes a WM_KEYDOWN lParam: the scan code in bits
    // 16-23 and the extended-key flag (an E0 prefix) in bit 24.
    let extended = if scan_code & 0xFF00 == 0xE000 { 1 << 24 } else { 0 };
    let parameter = (((scan_code & 0xFF) << 16) | extended) as i32;
    let mut buffer = [0u16; 64];
    let length = unsafe { GetKeyNameTextW(parameter, &mut buffer) };
    if scan_code == 0 || length <= 0 {
        return format!("Key {key:#04X}");
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

fn format_combination(control: bool, alt: bool, shift: bool, key: &str) -> String {
    let mut parts = Vec::with_capacity(4);
    if control {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    parts.push(key);
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combinations_list_modifiers_in_windows_order() {
        assert_eq!(format_combination(true, true, true, "T"), "Ctrl+Alt+Shift+T");
        assert_eq!(format_combination(false, false, true, "F5"), "Shift+F5");
        assert_eq!(format_combination(false, false, false, "Pause"), "Pause");
    }

    #[test]
    fn modifier_keys_are_recognized() {
        assert!(is_modifier(VK_LSHIFT));
        assert!(!is_modifier(VIRTUAL_KEY(0x54)));
    }
}
