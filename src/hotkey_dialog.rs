//! The "Global hotkey" dialog: a box that captures the key, Ctrl/Alt/Shift
//! checkboxes, a description of the result, where the hotkey opens the list,
//! and Cancel / Remove / Set. Modeless: the message loop routes its keyboard
//! input through `pre_translate`. The hotkey is paused while it's open, so
//! pressing the current one reaches the key box instead of opening the list.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_BTNFACE, GetMonitorInfoW, HBRUSH, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::SystemServices::{SS_LEFT, SS_NOPREFIX};
use windows::Win32::UI::Controls::EM_SETCUEBANNER;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetKeyState, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_MENU, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL,
    CB_SETCURSEL, CBS_DROPDOWNLIST, CreateWindowExW, DefWindowProcW, DestroyWindow, ES_AUTOHSCROLL, ES_CENTER,
    HMENU, HideCaret, IDC_ARROW, IsDialogMessageW, LoadCursorW, MB_ICONWARNING, MB_OK, MSG, MessageBoxW, RegisterClassExW,
    SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetWindowPos,
    SetWindowTextW, ShowWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CHAR, WM_CLEAR, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_CUT,
    WM_DESTROY, WM_DPICHANGED, WM_SETFOCUS, WM_KEYDOWN, WM_KEYUP, WM_PASTE, WM_SETFONT, WM_SYSCHAR, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_UNDO, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_CONTROLPARENT, WS_EX_DLGMODALFRAME,
    WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{Error, HSTRING, PCWSTR, w};

use crate::app::{app, save_settings};
use crate::flyout::POSITION_ITEMS;
use crate::gdi::OwnedFont;
use crate::hotkey;
use crate::settings::Hotkey;
use crate::theme;
use crate::win::{
    AppResult, Context, cursor_position, high_word, low_word, module_instance, monitor_dpi, scale, show_error, wide,
};

const CLASS_NAME: PCWSTR = w!("SystemTray2.HotkeyDialog");
const KEY_BOX_SUBCLASS_ID: usize = 1;

/// IsDialogMessageW sends IDOK for Enter and IDCANCEL for Escape.
const ID_SET: u16 = 1;
const ID_CANCEL: u16 = 2;
const ID_REMOVE: u16 = 3;
const ID_KEY_BOX: u16 = 10;
const ID_CONTROL: u16 = 11;
const ID_ALT: u16 = 12;
const ID_SHIFT: u16 = 13;
const ID_DESCRIPTION: u16 = 14;
const ID_POSITION_LABEL: u16 = 15;
const ID_POSITION: u16 = 16;

const BUTTON_CHECKED: usize = 1;

#[derive(Clone, Copy)]
struct Controls {
    key_box: HWND,
    control: HWND,
    alt: HWND,
    shift: HWND,
    description: HWND,
    position_label: HWND,
    position: HWND,
    cancel: HWND,
    remove: HWND,
    set: HWND,
}

struct DialogState {
    controls: Controls,
    key: Option<u16>,
    font: OwnedFont,
}

pub struct HotkeyDialog {
    window: Cell<HWND>,
    state: RefCell<Option<DialogState>>,
}

impl HotkeyDialog {
    pub fn new() -> Self {
        Self { window: Cell::new(HWND::default()), state: RefCell::new(None) }
    }

    pub fn register_class(&self) -> AppResult<()> {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_procedure),
            hInstance: module_instance()?,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.context("LoadCursorW")?,
            // The system colors convention: the color index plus one.
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as usize as *mut c_void),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&class) } == 0 {
            return Err(format!("RegisterClassExW(hotkey dialog) failed: {}", Error::from_thread()));
        }
        Ok(())
    }

    /// Opens the dialog, or brings it forward when it's already open.
    pub fn open(&self) {
        let window = self.window.get();
        if !window.is_invalid() {
            unsafe {
                let _ = SetForegroundWindow(window);
            }
            return;
        }
        if let Err(error) = self.create() {
            log_error!("hotkey_dialog: {error}");
            show_error(&error);
        }
    }

    /// Gives the dialog Tab, Enter, Escape and mnemonics. Returns whether the
    /// message was handled. Keys pressed in the key box go to it instead, so
    /// they can become the hotkey.
    pub fn pre_translate(&self, message: &MSG) -> bool {
        let window = self.window.get();
        if window.is_invalid() {
            return false;
        }
        let key_box = self.state.borrow().as_ref().map(|state| state.controls.key_box);
        if key_box == Some(message.hwnd) && is_keyboard_message(message.message) && !is_dialog_navigation(message) {
            return false;
        }
        unsafe { IsDialogMessageW(window, message) }.as_bool()
    }

    fn create(&self) -> AppResult<()> {
        app().controller.set_hotkey(None)?;
        let instance = module_instance()?;
        let monitor = unsafe { MonitorFromPoint(cursor_position(), MONITOR_DEFAULTTONEAREST) };
        let dpi = monitor_dpi(monitor);
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let extended_style = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
        let window = unsafe {
            CreateWindowExW(
                extended_style,
                CLASS_NAME,
                w!("Global hotkey"),
                style,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .context("CreateWindowExW(hotkey dialog)")
        .inspect_err(|_| restore_saved_hotkey())?;
        self.window.set(window);
        let result = self.create_contents(window, monitor, dpi, style, extended_style);
        if result.is_err() {
            self.close();
        }
        result
    }

    fn create_contents(
        &self,
        window: HWND,
        monitor: HMONITOR,
        dpi: u32,
        style: WINDOW_STYLE,
        extended_style: WINDOW_EX_STYLE,
    ) -> AppResult<()> {
        let child = |class: PCWSTR, text: &str, child_style: i32, id: u16, child_extended: WINDOW_EX_STYLE| {
            create_child(window, class, text, WINDOW_STYLE(child_style as u32), child_extended, id)
        };
        let none = WINDOW_EX_STYLE::default();
        let tab_stop = WS_TABSTOP.0 as i32;
        let controls = Controls {
            key_box: child(
                w!("EDIT"),
                "",
                ES_CENTER | ES_AUTOHSCROLL | tab_stop,
                ID_KEY_BOX,
                WS_EX_CLIENTEDGE,
            )?,
            control: child(w!("BUTTON"), "&Ctrl", BS_AUTOCHECKBOX | tab_stop, ID_CONTROL, none)?,
            alt: child(w!("BUTTON"), "&Alt", BS_AUTOCHECKBOX | tab_stop, ID_ALT, none)?,
            shift: child(w!("BUTTON"), "&Shift", BS_AUTOCHECKBOX | tab_stop, ID_SHIFT, none)?,
            description: child(w!("STATIC"), "", (SS_LEFT.0 | SS_NOPREFIX.0) as i32, ID_DESCRIPTION, none)?,
            position_label: child(w!("STATIC"), "&Open position", SS_LEFT.0 as i32, ID_POSITION_LABEL, none)?,
            position: child(
                w!("COMBOBOX"),
                "",
                CBS_DROPDOWNLIST | tab_stop | WS_VSCROLL.0 as i32,
                ID_POSITION,
                none,
            )?,
            cancel: child(w!("BUTTON"), "Cancel", BS_PUSHBUTTON | tab_stop, ID_CANCEL, none)?,
            remove: child(w!("BUTTON"), "&Remove", BS_PUSHBUTTON | tab_stop, ID_REMOVE, none)?,
            set: child(w!("BUTTON"), "Set", BS_DEFPUSHBUTTON | tab_stop, ID_SET, none)?,
        };
        if !unsafe { SetWindowSubclass(controls.key_box, Some(key_box_procedure), KEY_BOX_SUBCLASS_ID, 0) }.as_bool() {
            return Err("SetWindowSubclass on the hotkey box failed.".to_string());
        }
        let cue = wide("Press a key");
        unsafe {
            SendMessageW(controls.key_box, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize)));
        }
        let mut labels = vec!["Default".to_string()];
        labels.extend(POSITION_ITEMS.iter().map(|(_, label)| label.to_string()));
        for label in &labels {
            let label = wide(label);
            unsafe {
                SendMessageW(controls.position, CB_ADDSTRING, None, Some(LPARAM(label.as_ptr() as isize)));
            }
        }

        let saved = app().settings.borrow().hotkey;
        let position_index = saved
            .and_then(|hotkey| hotkey.open_position)
            .map_or(0, |position| {
                1 + POSITION_ITEMS.iter().position(|(item, _)| *item == position).expect("every position is listed")
            });
        unsafe {
            SendMessageW(controls.position, CB_SETCURSEL, Some(WPARAM(position_index)), None);
            let _ = EnableWindow(controls.remove, saved.is_some());
        }
        if let Some(saved) = saved {
            set_checked(controls.control, saved.control);
            set_checked(controls.alt, saved.alt);
            set_checked(controls.shift, saved.shift);
        }
        *self.state.borrow_mut() =
            Some(DialogState { controls, key: saved.map(|hotkey| hotkey.key), font: create_font(dpi)? });
        self.apply_font();
        self.refresh();

        let (client_width, client_height) = self.layout(dpi);
        let mut frame = RECT { left: 0, top: 0, right: client_width, bottom: client_height };
        unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, extended_style, dpi) }
            .context("AdjustWindowRectExForDpi")?;
        let mut monitor_info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !unsafe { GetMonitorInfoW(monitor, &mut monitor_info) }.as_bool() {
            return Err("GetMonitorInfoW for the hotkey dialog failed.".to_string());
        }
        let work = monitor_info.rcWork;
        let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
        let x = (work.left + work.right - width) / 2;
        let y = (work.top + work.bottom - height) / 2;
        unsafe {
            SetWindowPos(window, None, x, y, width, height, SWP_NOZORDER).context("Placing the hotkey dialog")?;
            let _ = ShowWindow(window, SW_SHOW);
            if !SetForegroundWindow(window).as_bool() {
                log_warn!("hotkey_dialog: SetForegroundWindow failed");
            }
            let _ = SetFocus(Some(controls.key_box));
        }
        log_info!("hotkey_dialog: opened");
        Ok(())
    }

    fn controls(&self) -> Controls {
        self.state.borrow().as_ref().expect("the dialog is open").controls
    }

    fn apply_font(&self) {
        let (controls, font) = {
            let state = self.state.borrow();
            let state = state.as_ref().expect("the dialog is open");
            (state.controls, state.font.handle())
        };
        for control in all_controls(&controls) {
            unsafe { SendMessageW(control, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1))) };
        }
    }

    /// Positions the controls for `dpi` and returns the client size they need.
    fn layout(&self, dpi: u32) -> (i32, i32) {
        let controls = self.controls();
        let pixels = |value: i32| scale(value, dpi);
        let margin = pixels(12);
        let width = pixels(320);
        let content_width = width - 2 * margin;
        let place = |control: HWND, left: i32, top: i32, control_width: i32, control_height: i32| {
            let moved = unsafe {
                SetWindowPos(control, None, left, top, control_width, control_height, SWP_NOZORDER | SWP_NOACTIVATE)
            };
            if let Err(error) = moved {
                log_warn!("hotkey_dialog: SetWindowPos(control) failed: {error}");
            }
        };
        let mut top = margin;
        place(controls.key_box, margin, top, content_width, pixels(28));
        top += pixels(28) + pixels(10);
        let checkbox_width = pixels(80);
        for (index, checkbox) in [controls.control, controls.alt, controls.shift].into_iter().enumerate() {
            place(checkbox, margin + index as i32 * checkbox_width, top, checkbox_width, pixels(20));
        }
        top += pixels(20) + pixels(8);
        place(controls.description, margin, top, content_width, pixels(20));
        top += pixels(20) + pixels(12);
        let label_width = pixels(100);
        place(controls.position_label, margin, top + pixels(4), label_width, pixels(20));
        // A drop-down list's height includes its open list.
        place(controls.position, margin + label_width, top, content_width - label_width, pixels(160));
        top += pixels(28) + pixels(16);
        let (button_width, button_height, button_gap) = (pixels(84), pixels(28), pixels(8));
        let buttons = [controls.cancel, controls.remove, controls.set];
        let buttons_left = width - margin - 3 * button_width - 2 * button_gap;
        for (index, button) in buttons.into_iter().enumerate() {
            place(button, buttons_left + index as i32 * (button_width + button_gap), top, button_width, button_height);
        }
        (width, top + button_height + margin)
    }

    fn on_key_pressed(&self, key: VIRTUAL_KEY) {
        if hotkey::is_modifier(key) {
            return;
        }
        let controls = {
            let mut state = self.state.borrow_mut();
            let state = state.as_mut().expect("the dialog is open");
            state.key = Some(key.0);
            state.controls
        };
        set_checked(controls.control, is_key_down(VK_CONTROL));
        set_checked(controls.alt, is_key_down(VK_MENU));
        set_checked(controls.shift, is_key_down(VK_SHIFT));
        self.refresh();
    }

    /// Updates the key box, the description, and whether Set is enabled.
    fn refresh(&self) {
        let (controls, chosen) = {
            let state = self.state.borrow();
            let state = state.as_ref().expect("the dialog is open");
            (state.controls, self.chosen_hotkey(state))
        };
        let (key_text, description) = match chosen {
            Some(hotkey) => (hotkey::key_name(hotkey.key), hotkey::describe(hotkey)),
            None => (String::new(), String::new()),
        };
        unsafe {
            if let Err(error) = SetWindowTextW(controls.key_box, &HSTRING::from(key_text)) {
                log_warn!("hotkey_dialog: SetWindowTextW(key box) failed: {error}");
            }
            if let Err(error) = SetWindowTextW(controls.description, &HSTRING::from(description)) {
                log_warn!("hotkey_dialog: SetWindowTextW(description) failed: {error}");
            }
            let _ = EnableWindow(controls.set, chosen.is_some());
        }
    }

    fn chosen_hotkey(&self, state: &DialogState) -> Option<Hotkey> {
        let controls = &state.controls;
        let selected = unsafe { SendMessageW(controls.position, CB_GETCURSEL, None, None) }.0;
        let open_position = match selected {
            0 => None,
            index if index > 0 && (index as usize) <= POSITION_ITEMS.len() => Some(POSITION_ITEMS[index as usize - 1].0),
            index => panic!("The open position list has no item {index}."),
        };
        state.key.map(|key| Hotkey {
            key,
            control: is_checked(controls.control),
            alt: is_checked(controls.alt),
            shift: is_checked(controls.shift),
            open_position,
        })
    }

    fn on_set(&self) {
        let chosen = {
            let state = self.state.borrow();
            self.chosen_hotkey(state.as_ref().expect("the dialog is open"))
        };
        let Some(chosen) = chosen else { return };
        if let Err(error) = app().controller.set_hotkey(Some(chosen)) {
            log_error!("hotkey_dialog: {error}");
            unsafe {
                MessageBoxW(Some(self.window.get()), &HSTRING::from(error), w!("Global hotkey"), MB_OK | MB_ICONWARNING);
            }
            return;
        }
        app().settings.borrow_mut().hotkey = Some(chosen);
        save_settings();
        self.close();
    }

    fn on_remove(&self) {
        if let Err(error) = app().controller.set_hotkey(None) {
            log_error!("hotkey_dialog: {error}");
            show_error(&error);
            return;
        }
        app().settings.borrow_mut().hotkey = None;
        save_settings();
        self.close();
    }

    fn close(&self) {
        let window = self.window.get();
        if window.is_invalid() {
            return;
        }
        if let Err(error) = unsafe { DestroyWindow(window) } {
            log_warn!("hotkey_dialog: DestroyWindow failed: {error}");
        }
    }

    fn on_destroyed(&self) {
        self.window.set(HWND::default());
        // Dropped after the controls are gone, so none still uses the font.
        self.state.borrow_mut().take();
        log_info!("hotkey_dialog: closed");
        restore_saved_hotkey();
    }

    fn on_dpi_changed(&self, dpi: u32, suggested: &RECT) {
        let new_font = match create_font(dpi) {
            Ok(font) => font,
            Err(error) => {
                log_error!("hotkey_dialog: {error}");
                return;
            }
        };
        let old_font = {
            let mut state = self.state.borrow_mut();
            std::mem::replace(&mut state.as_mut().expect("the dialog is open").font, new_font)
        };
        self.apply_font();
        drop(old_font);
        self.layout(dpi);
        let (width, height) = (suggested.right - suggested.left, suggested.bottom - suggested.top);
        if let Err(error) = unsafe {
            SetWindowPos(self.window.get(), None, suggested.left, suggested.top, width, height, SWP_NOZORDER | SWP_NOACTIVATE)
        } {
            log_warn!("hotkey_dialog: SetWindowPos(dpi={dpi}) failed: {error}");
        }
    }

    fn on_command(&self, id: u16) {
        match id {
            ID_SET => self.on_set(),
            ID_CANCEL => self.close(),
            ID_REMOVE => self.on_remove(),
            ID_CONTROL | ID_ALT | ID_SHIFT | ID_POSITION => self.refresh(),
            _ => {}
        }
    }
}

/// Registers the saved hotkey again unless it's already registered.
fn restore_saved_hotkey() {
    let saved = app().settings.borrow().hotkey;
    if app().controller.registered_hotkey() != saved
        && let Err(error) = app().controller.set_hotkey(saved)
    {
        log_error!("hotkey_dialog: {error}");
        show_error(&error);
    }
}

fn create_child(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: WINDOW_STYLE,
    extended_style: WINDOW_EX_STYLE,
    id: u16,
) -> AppResult<HWND> {
    let text = wide(text);
    unsafe {
        CreateWindowExW(
            extended_style,
            class,
            PCWSTR(text.as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            Some(parent),
            Some(HMENU(usize::from(id) as *mut c_void)),
            Some(module_instance()?),
            None,
        )
    }
    .context(&format!("Creating hotkey dialog control {id}"))
}

fn create_font(dpi: u32) -> AppResult<OwnedFont> {
    OwnedFont::create(&theme::message_font(dpi)?)
}

fn all_controls(controls: &Controls) -> [HWND; 10] {
    [
        controls.key_box,
        controls.control,
        controls.alt,
        controls.shift,
        controls.description,
        controls.position_label,
        controls.position,
        controls.cancel,
        controls.remove,
        controls.set,
    ]
}

fn set_checked(checkbox: HWND, checked: bool) {
    let state = if checked { BUTTON_CHECKED } else { 0 };
    unsafe { SendMessageW(checkbox, BM_SETCHECK, Some(WPARAM(state)), None) };
}

fn is_checked(checkbox: HWND) -> bool {
    unsafe { SendMessageW(checkbox, BM_GETCHECK, None, None) }.0 as usize == BUTTON_CHECKED
}

fn is_key_down(key: VIRTUAL_KEY) -> bool {
    let state = unsafe { GetKeyState(i32::from(key.0)) };
    state < 0
}

fn is_keyboard_message(message: u32) -> bool {
    matches!(message, WM_KEYDOWN | WM_KEYUP | WM_CHAR | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCHAR)
}

/// Tab always moves between controls. Enter and Escape act on the dialog
/// unless Ctrl or Alt is held, in which case they can be the hotkey. For
/// WM_CHAR their character codes match their virtual-key codes.
fn is_dialog_navigation(message: &MSG) -> bool {
    if !matches!(message.message, WM_KEYDOWN | WM_KEYUP | WM_CHAR) {
        return false;
    }
    let key = message.wParam.0 as u16;
    if key == VK_TAB.0 {
        return true;
    }
    (key == VK_RETURN.0 || key == VK_ESCAPE.0) && !is_key_down(VK_CONTROL) && !is_key_down(VK_MENU)
}

unsafe extern "system" fn window_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let dialog = &app().hotkey_dialog;
    match message {
        WM_COMMAND => dialog.on_command(low_word(wparam.0)),
        WM_CLOSE => dialog.close(),
        WM_DESTROY => dialog.on_destroyed(),
        WM_DPICHANGED => {
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            dialog.on_dpi_changed(u32::from(high_word(wparam.0)), suggested);
        }
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// The key box shows the captured key; typing, pasting and its edit menu
/// would change that text, so they're swallowed.
unsafe extern "system" fn key_box_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    _reference_data: usize,
) -> LRESULT {
    match message {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            app().hotkey_dialog.on_key_pressed(VIRTUAL_KEY(wparam.0 as u16));
            LRESULT(0)
        }
        // It isn't a text field, so it shows no caret.
        WM_SETFOCUS => {
            let result = unsafe { DefSubclassProc(window, message, wparam, lparam) };
            if let Err(error) = unsafe { HideCaret(Some(window)) } {
                log_warn!("hotkey_dialog: HideCaret failed: {error}");
            }
            result
        }
        // WM_SYSKEYUP would otherwise let a lone Alt enter menu mode.
        WM_CHAR | WM_SYSCHAR | WM_SYSKEYUP | WM_PASTE | WM_CUT | WM_CLEAR | WM_UNDO | WM_CONTEXTMENU => LRESULT(0),
        _ => unsafe { DefSubclassProc(window, message, wparam, lparam) },
    }
}
