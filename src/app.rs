//! Startup, shared state and the message loop. Everything runs on one UI
//! thread; each component keeps its own RefCell so a re-entrant message
//! (Win32 sends many synchronously) only conflicts if code holds a borrow
//! across a call that dispatches messages, which then fails loudly.

use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::{
    ICC_STANDARD_CLASSES, ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx,
};
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, MSG, TranslateMessage};
use windows::core::{Error, w};

use crate::chevron;
use crate::controller::Controller;
use crate::flyout::Flyout;
use crate::hotkey_dialog::HotkeyDialog;
use crate::icon_store::IconStore;
use crate::settings::{self, Settings};
use crate::snapshot;
use crate::tray_observer::TrayObserver;
use crate::win::{AppResult, Context, show_error};

pub enum Mode {
    Normal,
    Snapshot { directory: PathBuf },
}

pub struct Options {
    pub mode: Mode,
    pub settings_path: Option<PathBuf>,
}

pub struct App {
    pub mode: Mode,
    pub settings_path: PathBuf,
    pub store: RefCell<IconStore>,
    pub settings: RefCell<Settings>,
    pub observer: TrayObserver,
    pub flyout: Flyout,
    pub controller: Controller,
    pub hotkey_dialog: HotkeyDialog,
}

thread_local! {
    static APP: OnceCell<&'static App> = const { OnceCell::new() };
}

pub fn app() -> &'static App {
    APP.with(|cell| *cell.get().expect("the app is initialized before any window exists"))
}

/// Saves the settings, telling the user when that fails.
pub fn save_settings() {
    let app = app();
    if let Err(error) = app.settings.borrow().save(&app.settings_path) {
        log_error!("settings: save failed: {error}");
        show_error(&format!("Couldn't save settings: {error}"));
    }
}

pub fn notify_store_changed() {
    app().flyout.on_store_changed();
    let icon_count = app().store.borrow().records().len();
    chevron::on_icons_changed(icon_count);
}

pub fn run(options: Options) -> AppResult<()> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().context("CoInitializeEx")?;
    let controls = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_WIN95_CLASSES | ICC_STANDARD_CLASSES,
    };
    if !unsafe { InitCommonControlsEx(&controls) }.as_bool() {
        return Err("InitCommonControlsEx failed.".to_string());
    }
    let awareness = unsafe { GetThreadDpiAwarenessContext() };
    if !unsafe { AreDpiAwarenessContextsEqual(awareness, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.as_bool() {
        return Err("The embedded manifest didn't make the process per-monitor (v2) DPI aware.".to_string());
    }

    let settings_path = match options.settings_path {
        Some(path) => path,
        None => settings::default_path()?,
    };
    let settings = Settings::load(&settings_path)?;
    log_info!(
        "settings: loaded path=\"{}\" theme={:?} open_position={:?} higher_border_contrast={}",
        settings_path.display(),
        settings.theme,
        settings.open_position,
        settings.higher_border_contrast
    );

    let app: &'static App = Box::leak(Box::new(App {
        mode: options.mode,
        settings_path,
        store: RefCell::new(IconStore::default()),
        settings: RefCell::new(settings),
        observer: TrayObserver::new(),
        flyout: Flyout::new(),
        controller: Controller::new(),
        hotkey_dialog: HotkeyDialog::new(),
    }));
    APP.with(|cell| cell.set(app)).map_err(|_| "The app was initialized twice.".to_string())?;

    app.observer.start()?;
    app.flyout.create()?;
    match &app.mode {
        Mode::Normal => {
            app.hotkey_dialog.register_class()?;
            app.controller.create()?;
            chevron::start(app.controller.window(), app.flyout.window(), true)?;
        }
        Mode::Snapshot { .. } => {
            chevron::start(HWND::default(), app.flyout.window(), false)?;
            snapshot::schedule()?;
        }
    }
    app.observer.broadcast_taskbar_created();

    let result = run_message_loop();
    chevron::stop();
    app.controller.shutdown();
    app.observer.shutdown();
    result
}

fn run_message_loop() -> AppResult<()> {
    let mut message = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
            0 => return Ok(()),
            -1 => return Err(format!("GetMessageW failed: {}", Error::from_thread())),
            _ => unsafe {
                if app().hotkey_dialog.pre_translate(&message) {
                    continue;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            },
        }
    }
}

/// Two instances would both hook Explorer's taskbar and share the hook's
/// listener window name, so only one may run.
pub struct SingleInstance(HANDLE);

impl SingleInstance {
    /// None when another instance already holds it.
    pub fn acquire() -> AppResult<Option<Self>> {
        let handle =
            unsafe { CreateMutexW(None, true, w!("Local\\SystemTray2.SingleInstance")) }.context("CreateMutexW")?;
        let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let instance = Self(handle);
        Ok((!already_running).then_some(instance))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        if let Err(error) = unsafe { CloseHandle(self.0) } {
            log_warn!("instance: CloseHandle(mutex) failed: {error}");
        }
    }
}
