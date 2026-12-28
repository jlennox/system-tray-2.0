//! Watches the `Shell_NotifyIcon` calls Explorer's taskbar receives. A
//! WH_CALLWNDPROCRET hook (tray_hook.dll) on Explorer's taskbar thread copies
//! each call, and Explorer's answer, to our listener window.
//!
//! This used to be a decoy `Shell_TrayWnd` kept in front of Explorer's, the
//! way RetroBar and Cairo work. But everything that looks the taskbar up with
//! FindWindow then found the decoy, and since it isn't the real taskbar, that
//! broke taskbar features such as closing a window from its taskbar button
//! and apps' thumbnail toolbar buttons. With the hook, Explorer stays the only
//! taskbar and handles every message itself.
//!
//! The listener runs on its own thread, so Explorer's taskbar never waits on
//! our UI thread. It queues each report and wakes the UI thread, which applies
//! the reports to the icon store.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tray_hook::{
    LISTENER_CLASS_NAME, NOTIFY_ICON_DATA_KIND, PONG_DATA_KIND, REPORT_DATA_KIND, ReportHeader, decode_report,
    ping_message,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GetMessageW, GetShellWindow,
    GetWindowThreadProcessId, HHOOK, HICON, HWND_BROADCAST, HWND_MESSAGE, IsWindow, KillTimer, MSG, PostMessageW,
    PostThreadMessageW, RegisterClassExW, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW,
    SendNotifyMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_CALLWNDPROCRET, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_COPYDATA, WM_QUIT, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{Error, PCWSTR, w};

use crate::app::{self, app};
use crate::chevron;
use crate::gdi::OwnedIcon;
use crate::hook_library::HookLibrary;
use crate::icon_store::copy_icon;
use crate::process_info::process_id_of_window;
use crate::tray_protocol::{self, FLAG_ICON, NOTIFY_ADD, NOTIFY_MODIFY, TrayNotifyData};
use crate::win::{AppResult, Context, module_instance, show_error};

const TASKBAR_CLASS_NAME: PCWSTR = w!("Shell_TrayWnd");
const CLASS_NAME: PCWSTR = w!("SystemTray2.TrayObserver");
/// Posted by the listener thread when reports are waiting.
const REPORTS_AVAILABLE_MESSAGE: u32 = WM_APP + 1;
const SEND_TIMEOUT_MILLISECONDS: u32 = 4_000;
const PONG_TIMEOUT: Duration = Duration::from_secs(4);
/// After Explorer restarts, its new taskbar may not be ready to hook yet.
const REHOOK_TIMER_ID: usize = 1;
const REHOOK_INTERVAL_MILLISECONDS: u32 = 1_000;
const REHOOK_ATTEMPTS: u32 = 30;

struct Report {
    /// The window that received the call, as isize since HWND isn't Send.
    window: isize,
    header: ReportHeader,
    /// The raw `Shell_NotifyIcon` data, and `tray_data` parsed from it.
    payload: Vec<u8>,
    tray_data: TrayNotifyData,
    /// A copy of the call's icon, when it passed one.
    icon: Option<OwnedIcon>,
}

/// What the listener thread shares with the UI thread.
struct Shared {
    reports: Mutex<VecDeque<Report>>,
    pongs: Mutex<u64>,
    pong_arrived: Condvar,
    /// Our UI thread's window that the listener wakes.
    observer_window: AtomicIsize,
}

static SHARED: Shared = Shared {
    reports: Mutex::new(VecDeque::new()),
    pongs: Mutex::new(0),
    pong_arrived: Condvar::new(),
    observer_window: AtomicIsize::new(0),
};

struct Listener {
    thread_id: u32,
    thread: JoinHandle<()>,
}

pub struct TrayObserver {
    window: Cell<HWND>,
    taskbar_created_message: Cell<u32>,
    library: Cell<Option<HookLibrary>>,
    hook: Cell<Option<HHOOK>>,
    /// Explorer's Shell_TrayWnd whose thread is hooked.
    hooked_taskbar: Cell<HWND>,
    rehook_attempts_left: Cell<u32>,
    listener: RefCell<Option<Listener>>,
}

impl TrayObserver {
    pub fn new() -> Self {
        Self {
            window: Cell::new(HWND::default()),
            taskbar_created_message: Cell::new(0),
            library: Cell::new(None),
            hook: Cell::new(None),
            hooked_taskbar: Cell::new(HWND::default()),
            rehook_attempts_left: Cell::new(0),
            listener: RefCell::new(None),
        }
    }

    pub fn start(&self) -> AppResult<()> {
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if taskbar_created == 0 {
            return Err(format!("RegisterWindowMessageW(TaskbarCreated) failed: {}", Error::from_thread()));
        }
        self.taskbar_created_message.set(taskbar_created);
        self.create_window()?;
        self.start_listener()?;
        self.library.set(Some(HookLibrary::load()?));
        self.hook_explorer()
    }

    /// Asks every running app to register its icons again, so we see them.
    pub fn broadcast_taskbar_created(&self) {
        let result = unsafe {
            SendNotifyMessageW(HWND_BROADCAST, self.taskbar_created_message.get(), WPARAM(0), LPARAM(0))
        };
        match result {
            Ok(()) => log_info!("Broadcast TaskbarCreated."),
            Err(error) => log_error!("Broadcasting TaskbarCreated failed: {error}"),
        }
    }

    pub fn shutdown(&self) {
        let window = self.window.get();
        if window.is_invalid() {
            return;
        }
        self.unhook();
        self.stop_listener();
        SHARED.observer_window.store(0, Ordering::Release);
        if let Err(error) = unsafe { DestroyWindow(window) } {
            log_warn!("Destroying the tray observer window failed: {error}");
        }
        self.window.set(HWND::default());
        log_info!("Stopped watching Explorer's taskbar.");
    }

    /// Explorer's live Shell_TrayWnd.
    pub fn explorer_tray_window(&self) -> Option<HWND> {
        let hooked = self.hooked_taskbar.get();
        if !hooked.is_invalid() && unsafe { IsWindow(Some(hooked)) }.as_bool() {
            return Some(hooked);
        }
        find_explorer_tray()
    }

    fn create_window(&self) -> AppResult<()> {
        let instance = module_instance()?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_procedure),
            hInstance: instance,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&class) } == 0 {
            return Err(format!("RegisterClassExW(tray observer) failed: {}", Error::from_thread()));
        }
        // A real (hidden) top-level window: message-only windows don't get
        // the TaskbarCreated broadcast.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS_NAME,
                w!("System Tray 2.0 tray observer"),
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
        .context("CreateWindowExW(tray observer)")?;
        self.window.set(window);
        SHARED.observer_window.store(window.0 as isize, Ordering::Release);
        Ok(())
    }

    fn start_listener(&self) -> AppResult<()> {
        let (ready_sender, ready_receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("tray-hook-listener".to_string())
            .spawn(move || run_listener(ready_sender))
            .context("Couldn't start the tray hook listener thread")?;
        let thread_id = ready_receiver.recv().context("The tray hook listener thread exited before it was ready")??;
        *self.listener.borrow_mut() = Some(Listener { thread_id, thread });
        Ok(())
    }

    fn stop_listener(&self) {
        let Some(listener) = self.listener.borrow_mut().take() else { return };
        if let Err(error) = unsafe { PostThreadMessageW(listener.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) } {
            log_error!("Asking the tray hook listener thread to stop failed: {error}");
            return;
        }
        if listener.thread.join().is_err() {
            log_error!("The tray hook listener thread panicked.");
        }
    }

    /// Hooks the thread of Explorer's current taskbar, replacing any earlier hook.
    fn hook_explorer(&self) -> AppResult<()> {
        self.unhook();
        let library = self.library.get().expect("the hook library is loaded before hooking");
        let taskbar = find_explorer_tray().ok_or("Explorer's taskbar (Shell_TrayWnd) wasn't found.")?;
        let thread_id = unsafe { GetWindowThreadProcessId(taskbar, None) };
        if thread_id == 0 {
            return Err(format!("GetWindowThreadProcessId on Explorer's taskbar failed: {}", Error::from_thread()));
        }
        let hook = unsafe { SetWindowsHookExW(WH_CALLWNDPROCRET, library.procedure, Some(library.instance), thread_id) }
            .context("SetWindowsHookExW(WH_CALLWNDPROCRET) on Explorer's taskbar thread")?;
        self.hook.set(Some(hook));
        self.hooked_taskbar.set(taskbar);
        if let Err(error) = wait_for_pong(taskbar) {
            self.unhook();
            return Err(error);
        }
        log_info!("Watching Shell_NotifyIcon calls to Explorer's taskbar {taskbar:?} (thread {thread_id}).");
        Ok(())
    }

    fn unhook(&self) {
        self.hooked_taskbar.set(HWND::default());
        let Some(hook) = self.hook.take() else { return };
        if let Err(error) = unsafe { UnhookWindowsHookEx(hook) } {
            log_warn!("Removing the tray hook failed: {error}");
        }
    }

    fn is_watching_current_taskbar(&self) -> bool {
        let hooked = self.hooked_taskbar.get();
        !hooked.is_invalid() && find_explorer_tray() == Some(hooked)
    }

    fn on_taskbar_created(&self) {
        // Our own broadcast, or Explorer announcing the taskbar we already watch.
        if self.is_watching_current_taskbar() {
            return;
        }
        log_info!("Explorer broadcast TaskbarCreated for a new taskbar; it restarted.");
        self.rehook_attempts_left.set(REHOOK_ATTEMPTS);
        self.rehook();
    }

    fn rehook(&self) {
        let error = match self.hook_explorer() {
            Ok(()) => {
                app().controller.on_taskbar_created();
                chevron::search_now();
                // Apps answered Explorer's broadcast before the hook was in
                // place; ask again so their icons come past it.
                self.broadcast_taskbar_created();
                return;
            }
            Err(error) => error,
        };
        let attempts_left = self.rehook_attempts_left.get();
        if attempts_left == 0 {
            let message = format!("Couldn't watch Explorer's new taskbar, so the list won't update: {error}");
            log_error!("{message}");
            show_error(&message);
            return;
        }
        self.rehook_attempts_left.set(attempts_left - 1);
        log_warn!("Explorer's new taskbar isn't ready to watch yet ({error}); retrying.");
        if unsafe { SetTimer(Some(self.window.get()), REHOOK_TIMER_ID, REHOOK_INTERVAL_MILLISECONDS, None) } == 0 {
            log_error!("SetTimer for hooking Explorer's new taskbar failed: {}", Error::from_thread());
        }
    }

    fn on_rehook_timer(&self) {
        if let Err(error) = unsafe { KillTimer(Some(self.window.get()), REHOOK_TIMER_ID) } {
            log_warn!("KillTimer failed: {error}");
        }
        // A later TaskbarCreated may have hooked the new taskbar already.
        if self.is_watching_current_taskbar() {
            return;
        }
        self.rehook();
    }

    fn apply_reports(&self) {
        let reports = std::mem::take(&mut *SHARED.reports.lock().expect("the report queue lock isn't poisoned"));
        let mut changed = false;
        for report in reports {
            changed |= self.apply_report(report);
        }
        if changed {
            app::notify_store_changed();
        }
    }

    /// Returns whether the icon store changed.
    fn apply_report(&self, report: Report) -> bool {
        let window = HWND(report.window as *mut c_void);
        if window != self.hooked_taskbar.get() {
            log_info!("Ignoring a Shell_NotifyIcon report for {window:?}, which isn't the taskbar being watched.");
            return false;
        }
        let message = report.tray_data.message;
        if message == NOTIFY_ADD && report.header.explorer_result == 0 {
            let icon_data = &report.tray_data.icon_data;
            log_info!(
                "Explorer refused an add for window {:#x} ID {}; passing it on as a modify.",
                icon_data.window,
                icon_data.id
            );
            let icon_copy = report.icon.as_ref().map(OwnedIcon::handle);
            resend_as_modify(window, report.header, report.payload, icon_copy);
        }
        app().store.borrow_mut().apply(message, &report.tray_data.icon_data, report.icon)
    }
}

/// After our TaskbarCreated broadcast, apps re-add icons Explorer already
/// has, and Explorer refuses the duplicate. Some apps then treat the icon as
/// missing and keep re-adding instead of updating it, so pass the refused add
/// on as a modify; that only succeeds if Explorer does have the icon.
///
/// The app's call has returned by now and it may have destroyed the icon it
/// passed, so the modify carries our copy (`icon_copy`) instead.
fn resend_as_modify(taskbar: HWND, header: ReportHeader, mut payload: Vec<u8>, icon_copy: Option<HICON>) {
    tray_protocol::set_message(&mut payload, NOTIFY_MODIFY);
    if let Some(icon) = icon_copy {
        // USER handles fit in 32 bits; that's how they travel in this payload.
        tray_protocol::set_icon(&mut payload, icon.0 as usize as u32);
    }
    let copy_data = COPYDATASTRUCT {
        dwData: NOTIFY_ICON_DATA_KIND,
        cbData: payload.len() as u32,
        lpData: payload.as_mut_ptr().cast(),
    };
    let status = unsafe {
        SendMessageTimeoutW(
            taskbar,
            WM_COPYDATA,
            WPARAM(header.caller_wparam),
            LPARAM((&raw const copy_data) as isize),
            SMTO_NORMAL | SMTO_ABORTIFHUNG,
            SEND_TIMEOUT_MILLISECONDS,
            None,
        )
    };
    if status.0 == 0 {
        log_warn!("Passing a refused add on to Explorer as a modify failed or timed out: {}", Error::from_thread());
    }
}

/// The Shell_TrayWnd that belongs to the shell (Explorer), skipping any
/// other process's look-alike.
pub fn find_explorer_tray() -> Option<HWND> {
    let shell_window = unsafe { GetShellWindow() };
    if shell_window.is_invalid() {
        return None;
    }
    let shell_process = process_id_of_window(shell_window);
    let mut after: Option<HWND> = None;
    loop {
        let candidate = unsafe { FindWindowExW(None, after, TASKBAR_CLASS_NAME, PCWSTR::null()) }.ok()?;
        if process_id_of_window(candidate) == shell_process {
            return Some(candidate);
        }
        after = Some(candidate);
    }
}

/// Pings the hooked taskbar and waits for the hook to answer, so a hook that
/// didn't load, or can't reach the listener, fails loudly instead of leaving
/// the list quietly empty.
fn wait_for_pong(taskbar: HWND) -> AppResult<()> {
    let ping = ping_message().context("RegisterWindowMessageW(SystemTray2.HookPing)")?;
    let before = *SHARED.pongs.lock().expect("the pong lock isn't poisoned");
    let status = unsafe {
        SendMessageTimeoutW(
            taskbar,
            ping,
            WPARAM(0),
            LPARAM(0),
            SMTO_NORMAL | SMTO_ABORTIFHUNG,
            SEND_TIMEOUT_MILLISECONDS,
            None,
        )
    };
    if status.0 == 0 {
        return Err(format!("Pinging Explorer's taskbar failed or timed out: {}", Error::from_thread()));
    }
    let pongs = SHARED.pongs.lock().expect("the pong lock isn't poisoned");
    let (_pongs, wait) = SHARED
        .pong_arrived
        .wait_timeout_while(pongs, PONG_TIMEOUT, |pongs| *pongs == before)
        .expect("the pong lock isn't poisoned");
    if wait.timed_out() {
        return Err("tray_hook.dll didn't answer from Explorer's taskbar thread. \
            DebugView shows its errors, prefixed [tray-hook]."
            .to_string());
    }
    Ok(())
}

fn run_listener(ready: Sender<AppResult<u32>>) {
    let window = match create_listener_window() {
        Ok(window) => window,
        Err(error) => {
            send_ready(&ready, Err(error));
            return;
        }
    };
    send_ready(&ready, Ok(unsafe { GetCurrentThreadId() }));
    let mut message = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
            0 => break,
            -1 => {
                log_error!("GetMessageW on the tray hook listener thread failed: {}", Error::from_thread());
                break;
            }
            _ => unsafe {
                DispatchMessageW(&message);
            },
        }
    }
    if let Err(error) = unsafe { DestroyWindow(window) } {
        log_warn!("Destroying the tray hook listener window failed: {error}");
    }
}

fn send_ready(ready: &Sender<AppResult<u32>>, result: AppResult<u32>) {
    if ready.send(result).is_err() {
        log_error!("Nobody was waiting for the tray hook listener thread.");
    }
}

/// Message-only, so it doesn't get broadcasts; the hook finds it by class.
fn create_listener_window() -> AppResult<HWND> {
    let instance = module_instance()?;
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(listener_procedure),
        hInstance: instance,
        lpszClassName: LISTENER_CLASS_NAME,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&class) } == 0 {
        return Err(format!("RegisterClassExW(tray hook listener) failed: {}", Error::from_thread()));
    }
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            LISTENER_CLASS_NAME,
            PCWSTR::null(),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
    }
    .context("CreateWindowExW(tray hook listener)")
}

/// Runs on the listener thread, so it must not touch `app()` (UI thread only).
unsafe extern "system" fn listener_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message != WM_COPYDATA {
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    }
    let copy_data = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
    let bytes: &[u8] = if copy_data.lpData.is_null() || copy_data.cbData == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(copy_data.lpData as *const u8, copy_data.cbData as usize) }
    };
    match copy_data.dwData {
        REPORT_DATA_KIND => queue_report(wparam.0 as isize, bytes),
        PONG_DATA_KIND => record_pong(),
        other => {
            log_warn!("The tray hook listener ignored copy data of kind {other:#x}.");
            return LRESULT(0);
        }
    }
    LRESULT(1)
}

/// Runs while the hook waits inside Explorer, before the app's
/// `Shell_NotifyIcon` call returns, so the app's icon is still alive to copy.
fn queue_report(window: isize, bytes: &[u8]) {
    let (header, payload) = match decode_report(bytes) {
        Ok(decoded) => decoded,
        Err(error) => {
            log_error!("Ignoring an unreadable report from the tray hook: {error}");
            return;
        }
    };
    let tray_data = match tray_protocol::parse_bytes(payload) {
        Ok(tray_data) => tray_data,
        Err(error) => {
            log_error!("Ignoring an unreadable Shell_NotifyIcon payload: {error}");
            return;
        }
    };
    let icon_data = &tray_data.icon_data;
    let icon = if icon_data.flags & FLAG_ICON != 0 { copy_icon(icon_data.icon) } else { None };
    let report = Report { window, header, payload: payload.to_vec(), tray_data, icon };
    let mut reports = SHARED.reports.lock().expect("the report queue lock isn't poisoned");
    let was_empty = reports.is_empty();
    reports.push_back(report);
    // A non-empty queue already has a wake-up on the way.
    if !was_empty {
        return;
    }
    let observer = HWND(SHARED.observer_window.load(Ordering::Acquire) as *mut c_void);
    if let Err(error) = unsafe { PostMessageW(Some(observer), REPORTS_AVAILABLE_MESSAGE, WPARAM(0), LPARAM(0)) } {
        log_error!("Waking the UI thread for tray reports failed: {error}");
    }
}

fn record_pong() {
    *SHARED.pongs.lock().expect("the pong lock isn't poisoned") += 1;
    SHARED.pong_arrived.notify_all();
}

unsafe extern "system" fn window_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let observer = &app().observer;
    let taskbar_created = observer.taskbar_created_message.get();
    match message {
        REPORTS_AVAILABLE_MESSAGE => {
            observer.apply_reports();
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == REHOOK_TIMER_ID => {
            observer.on_rehook_timer();
            LRESULT(0)
        }
        _ if taskbar_created != 0 && message == taskbar_created => {
            observer.on_taskbar_created();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}
