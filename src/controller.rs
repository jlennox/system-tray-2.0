//! Our own notification icon: clicking it opens the list, right-clicking it
//! offers "Start with Windows" and "Exit". Also owns the global hotkey.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, FindWindowW, MF_CHECKED, MF_SEPARATOR, MF_STRING, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_CONTEXTMENU, WM_DISPLAYCHANGE, WM_HOTKEY, WM_NULL,
    WM_SETTINGCHANGE, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{Error, GUID, PCWSTR, w};

use crate::app::app;
use crate::app_icon;
use crate::chevron::CHEVRON_CLICKED_MESSAGE;
use crate::gdi::OwnedIcon;
use crate::hotkey::{self, HOTKEY_ID};
use crate::icon_events::NIN_KEYSELECT;
use crate::process_info::process_id_of_window;
use crate::settings::Hotkey;
use crate::startup;
use crate::theme;
use crate::win::{
    AppResult, Context, copy_to_wide_buffer, cursor_position, describe_point, low_word, module_instance,
    point_from_packed, rect_contains, show_error,
};

const CLASS_NAME: PCWSTR = w!("SystemTray2.Controller");
const CALLBACK_MESSAGE: u32 = WM_APP + 1;
/// Posted by a second launch so the running instance opens its list.
const SHOW_LIST_MESSAGE_NAME: PCWSTR = w!("SystemTray2.ShowList");
const ICON_ID: u32 = 1;
const MENU_START_WITH_WINDOWS: usize = 1;
const MENU_EXIT: usize = 2;
/// How long after the list closed because our icon was clicked that the
/// click's NIN_SELECT is ignored, so that click closes the list instead of
/// reopening it.
const REOPEN_SUPPRESSION: Duration = Duration::from_millis(1_000);

pub struct Controller {
    window: Cell<HWND>,
    icon: RefCell<Option<OwnedIcon>>,
    suppress_select_until: Cell<Option<Instant>>,
    show_list_message: Cell<u32>,
    /// The hotkey registered with Windows right now.
    registered_hotkey: Cell<Option<Hotkey>>,
}

/// Asks the already running instance to open its list.
pub fn show_list_in_running_instance() -> AppResult<()> {
    let window = unsafe { FindWindowW(CLASS_NAME, PCWSTR::null()) }
        .map_err(|_| "System Tray 2.0 is already running, but its window wasn't found.".to_string())?;
    let message = register_show_list_message()?;
    // We were just launched by the user, so we may pass the foreground on.
    if let Err(error) = unsafe { AllowSetForegroundWindow(process_id_of_window(window)) } {
        log_warn!("instance: AllowSetForegroundWindow failed: {error}");
    }
    unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) }
        .context("Couldn't ask the running System Tray 2.0 to open its list")
}

fn register_show_list_message() -> AppResult<u32> {
    match unsafe { RegisterWindowMessageW(SHOW_LIST_MESSAGE_NAME) } {
        0 => Err(format!("RegisterWindowMessageW(SystemTray2.ShowList) failed: {}", Error::from_thread())),
        message => Ok(message),
    }
}

impl Controller {
    pub fn new() -> Self {
        Self {
            window: Cell::new(HWND::default()),
            icon: RefCell::new(None),
            suppress_select_until: Cell::new(None),
            show_list_message: Cell::new(0),
            registered_hotkey: Cell::new(None),
        }
    }

    pub fn create(&self) -> AppResult<()> {
        self.show_list_message.set(register_show_list_message()?);
        let instance = module_instance()?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_procedure),
            hInstance: instance,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&class) } == 0 {
            return Err(format!("RegisterClassExW(controller) failed: {}", Error::from_thread()));
        }
        // A real (hidden) top-level window: message-only windows don't get
        // the TaskbarCreated broadcast or settings changes.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS_NAME,
                w!("System Tray 2.0"),
                WS_POPUP,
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
        .context("CreateWindowExW(controller)")?;
        self.window.set(window);
        self.add_icon()?;
        let saved_hotkey = app().settings.borrow().hotkey;
        if let Err(error) = self.set_hotkey(saved_hotkey) {
            // The list still opens from the tray, so this isn't fatal.
            log_error!("hotkey: {error}");
            show_error(&error);
        }
        Ok(())
    }

    pub fn registered_hotkey(&self) -> Option<Hotkey> {
        self.registered_hotkey.get()
    }

    /// Registers `hotkey` in place of the current one. On failure the
    /// current one stays registered.
    pub fn set_hotkey(&self, hotkey: Option<Hotkey>) -> AppResult<()> {
        let window = self.window.get();
        let previous = self.registered_hotkey.get();
        if previous.is_some() {
            hotkey::unregister(window);
        }
        if let Some(new_hotkey) = hotkey
            && let Err(error) = hotkey::register(window, new_hotkey)
        {
            if let Some(previous) = previous {
                hotkey::register(window, previous)
                    .map_err(|restore_error| format!("{error}

The previous hotkey was lost too: {restore_error}"))?;
            }
            return Err(error);
        }
        self.registered_hotkey.set(hotkey);
        log_info!("hotkey: registered={}", hotkey.map_or("none".to_string(), hotkey::describe));
        Ok(())
    }

    pub fn shutdown(&self) {
        let window = self.window.get();
        if window.is_invalid() {
            return;
        }
        if self.registered_hotkey.take().is_some() {
            hotkey::unregister(window);
        }
        let data = self.icon_data();
        if !unsafe { Shell_NotifyIconW(NIM_DELETE, &data) }.as_bool() {
            log_warn!("own_icon: NIM_DELETE failed");
        }
        if let Err(error) = unsafe { DestroyWindow(window) } {
            log_warn!("controller: DestroyWindow failed: {error}");
        }
        self.window.set(HWND::default());
    }

    pub fn window(&self) -> HWND {
        self.window.get()
    }

    /// Opens the list without a click on our icon (a second launch does this).
    pub fn show_list(&self) {
        app().flyout.show(self.list_anchor());
    }

    fn on_hotkey(&self) {
        let Some(hotkey) = self.registered_hotkey.get() else {
            log_warn!("hotkey: WM_HOTKEY ignored, registered=none");
            return;
        };
        log_info!("hotkey: pressed={}", hotkey::describe(hotkey));
        let position = hotkey.open_position.unwrap_or(app().settings.borrow().open_position);
        app().flyout.toggle_at(self.list_anchor(), position);
    }

    /// Where the list opens without a click: on our icon when Windows can
    /// locate it.
    fn list_anchor(&self) -> POINT {
        match self.own_icon_rect() {
            Some(rect) => POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 },
            None => primary_work_area_corner(),
        }
    }

    /// Explorer restarted, so our icon is gone.
    pub fn on_taskbar_created(&self) {
        if self.window.get().is_invalid() {
            return;
        }
        if let Err(error) = self.add_icon() {
            log_error!("own_icon: {error}");
            show_error(&error);
        }
    }

    /// The list just closed because it lost focus. Remember whether that
    /// happened because our icon was clicked.
    pub fn on_flyout_dismissed(&self) {
        let Some(rect) = self.own_icon_rect() else { return };
        if rect_contains(&rect, cursor_position()) {
            self.suppress_select_until.set(Some(Instant::now() + REOPEN_SUPPRESSION));
        }
    }

    fn icon_data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window.get(),
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK_MESSAGE,
            ..Default::default()
        };
        if let Some(icon) = self.icon.borrow().as_ref() {
            data.hIcon = icon.handle();
        }
        copy_to_wide_buffer("System Tray 2.0", &mut data.szTip);
        data
    }

    fn refresh_icon_image(&self) -> AppResult<()> {
        let dpi = app()
            .observer
            .explorer_tray_window()
            .map(|taskbar| unsafe { GetDpiForWindow(taskbar) })
            .filter(|dpi| *dpi != 0)
            .unwrap_or(96);
        let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) };
        let icon = app_icon::create_list_icon(size, theme::system_uses_light_theme())?;
        *self.icon.borrow_mut() = Some(icon);
        Ok(())
    }

    fn add_icon(&self) -> AppResult<()> {
        self.refresh_icon_image()?;
        let mut data = self.icon_data();
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool()
            || unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool();
        if !added {
            return Err("Couldn't add the System Tray 2.0 icon to the notification area.".to_string());
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if !unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) }.as_bool() {
            return Err("Couldn't set the System Tray 2.0 icon to version 4.".to_string());
        }
        Ok(())
    }

    fn update_icon_image(&self) {
        if let Err(error) = self.refresh_icon_image() {
            log_error!("own_icon: {error}");
            return;
        }
        let data = self.icon_data();
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            log_warn!("own_icon: NIM_MODIFY failed");
        }
    }

    fn own_icon_rect(&self) -> Option<RECT> {
        let identifier = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.window.get(),
            uID: ICON_ID,
            guidItem: GUID::zeroed(),
        };
        match unsafe { Shell_NotifyIconGetRect(&identifier) } {
            Ok(rect) => Some(rect),
            Err(error) => {
                log_warn!("own_icon: Shell_NotifyIconGetRect failed: {error}");
                None
            }
        }
    }

    fn on_icon_message(&self, wparam: WPARAM, lparam: LPARAM) {
        let event = u32::from(low_word(lparam.0 as usize));
        let anchor = point_from_packed(wparam.0);
        match event {
            NIN_SELECT | NIN_KEYSELECT => {
                log_info!("own_icon: selected event={event:#x} anchor={}", describe_point(anchor));
                if let Some(until) = self.suppress_select_until.take()
                    && Instant::now() < until
                {
                    log_info!("own_icon: selection ignored reason=same_click_closed_list");
                    return;
                }
                app().flyout.toggle(anchor);
            }
            WM_CONTEXTMENU => {
                log_info!("own_icon: menu anchor={}", describe_point(anchor));
                self.suppress_select_until.set(None);
                self.show_menu(anchor);
            }
            _ => {}
        }
    }

    fn show_menu(&self, anchor: POINT) {
        let window = self.window.get();
        let menu = match unsafe { CreatePopupMenu() } {
            Ok(menu) => menu,
            Err(error) => {
                log_error!("own_icon: CreatePopupMenu failed: {error}");
                return;
            }
        };
        let start_flags = if startup::is_enabled() { MF_STRING | MF_CHECKED } else { MF_STRING };
        let appended = unsafe {
            AppendMenuW(menu, start_flags, MENU_START_WITH_WINDOWS, w!("Start with Windows"))
                .and_then(|()| AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()))
                .and_then(|()| AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("Exit")))
        };
        let command = match appended {
            Ok(()) => unsafe {
                // Documented requirement for tray menus: be foreground while
                // the menu is up, and post a message afterwards.
                if !SetForegroundWindow(window).as_bool() {
                    log_warn!("own_icon: SetForegroundWindow failed");
                }
                let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN;
                let command = TrackPopupMenuEx(menu, flags.0, anchor.x, anchor.y, window, None).0 as usize;
                if let Err(error) = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0)) {
                    log_warn!("own_icon: PostMessageW(WM_NULL) failed: {error}");
                }
                command
            },
            Err(error) => {
                log_error!("own_icon: AppendMenuW failed: {error}");
                0
            }
        };
        if let Err(error) = unsafe { DestroyMenu(menu) } {
            log_warn!("own_icon: DestroyMenu failed: {error}");
        }
        match command {
            MENU_START_WITH_WINDOWS => startup::toggle(),
            MENU_EXIT => unsafe { PostQuitMessage(0) },
            _ => {}
        }
    }
}

fn primary_work_area_corner() -> POINT {
    let monitor = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    let mut monitor_info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(monitor, &mut monitor_info) }.as_bool() {
        log_warn!("controller: GetMonitorInfoW(primary) failed");
    }
    POINT { x: monitor_info.rcWork.right - 1, y: monitor_info.rcWork.bottom - 1 }
}

unsafe extern "system" fn window_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let controller = &app().controller;
    let show_list_message = controller.show_list_message.get();
    match message {
        CALLBACK_MESSAGE => {
            controller.on_icon_message(wparam, lparam);
            LRESULT(0)
        }
        CHEVRON_CLICKED_MESSAGE => {
            let anchor = point_from_packed(lparam.0 as usize);
            log_info!("chevron: clicked anchor={}", describe_point(anchor));
            app().flyout.toggle(anchor);
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 == HOTKEY_ID as usize {
                controller.on_hotkey();
            }
            LRESULT(0)
        }
        _ if show_list_message != 0 && message == show_list_message => {
            log_info!("instance: second launch, opening list");
            controller.show_list();
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if lparam.0 != 0 {
                let setting = unsafe { PCWSTR(lparam.0 as *const u16).to_string() }.unwrap_or_default();
                if setting == "ImmersiveColorSet" {
                    controller.update_icon_image();
                    app().flyout.on_theme_changed();
                }
            }
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }
        WM_DISPLAYCHANGE => {
            controller.update_icon_image();
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}
