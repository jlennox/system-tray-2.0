//! Opens our list when Explorer's "Show hidden icons" button (the chevron) is
//! clicked; Shift+click still opens Explorer's own flyout.
//!
//! Windows has no API for this. A low-level mouse hook swallows unshifted left
//! clicks on the chevron, whose position a UI Automation thread keeps current
//! (it moves as icons come and go). The hook runs on its own thread so mouse
//! input never waits on the UI thread. It also closes the list on clicks
//! outside it, which matters when Windows doesn't let the list take focus.

use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, TreeScope_Children, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId, UIA_NamePropertyId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetClassNameW, GetMessageW, HC_ACTION, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
    PeekMessageW, PostMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_APP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_QUIT, WM_RBUTTONDOWN, WM_USER, WindowFromPoint,
};
use windows::core::Error;

use crate::tray_observer;
use crate::win::{AppResult, Context, make_long, module_instance, rect_contains};

/// Posted to the controller window; lParam is the chevron's center.
pub const CHEVRON_CLICKED_MESSAGE: u32 = WM_APP + 2;
/// Posted to the list's window when a mouse button goes down outside it.
pub const CLICKED_OUTSIDE_MESSAGE: u32 = WM_APP + 3;

const REFRESH_INTERVAL: Duration = Duration::from_millis(1_000);
/// Explorer lays the tray out again shortly after an icon changes.
const LAYOUT_SETTLE_DELAY: Duration = Duration::from_millis(200);
/// The window class of standard popup menus.
const MENU_CLASS_NAME: &str = "#32768";
const CHEVRON_AUTOMATION_ID: &str = "SystemTrayIcon";
const CHEVRON_CLASS_NAME: &str = "SystemTray.NormalButton";
/// Segoe Fluent Icons' ChevronUpMed, ChevronDownMed, ChevronLeftMed and
/// ChevronRightMed. Explorer uses the first on a taskbar at the bottom.
const CHEVRON_GLYPHS: [&str; 4] = ["\u{E971}", "\u{E972}", "\u{E973}", "\u{E974}"];

struct HookState {
    chevron: Option<RECT>,
    flyout_bounds: Option<RECT>,
    controller_window: isize,
    flyout_window: isize,
    swallowing_up: bool,
}

static HOOK_STATE: Mutex<HookState> = Mutex::new(HookState {
    chevron: None,
    flyout_bounds: None,
    controller_window: 0,
    flyout_window: 0,
    swallowing_up: false,
});
static REFRESH_REQUESTS: Mutex<Option<Sender<()>>> = Mutex::new(None);
static THREADS: Mutex<Option<Threads>> = Mutex::new(None);

struct Threads {
    /// The mouse hook thread's ID and handle, when clicks are intercepted.
    hook: Option<(u32, JoinHandle<()>)>,
    locator: JoinHandle<()>,
}

/// Starts locating the chevron, and with `intercept_clicks` also takes over
/// its clicks (snapshot mode only needs its position).
pub fn start(controller_window: HWND, flyout_window: HWND, intercept_clicks: bool) -> AppResult<()> {
    {
        let mut state = HOOK_STATE.lock().expect("the hook state lock isn't poisoned");
        state.controller_window = controller_window.0 as isize;
        state.flyout_window = flyout_window.0 as isize;
    }
    let (refresh_sender, refresh_receiver) = mpsc::channel();
    *REFRESH_REQUESTS.lock().expect("the refresh lock isn't poisoned") = Some(refresh_sender);
    let locator = thread::Builder::new()
        .name("chevron-locator".to_string())
        .spawn(move || run_locator(refresh_receiver))
        .context("Couldn't start the chevron locator thread")?;

    let hook = if intercept_clicks {
        let (ready_sender, ready_receiver) = mpsc::channel();
        let hook = thread::Builder::new()
            .name("mouse-hook".to_string())
            .spawn(move || run_hook_thread(ready_sender))
            .context("Couldn't start the mouse hook thread")?;
        let hook_thread_id = ready_receiver.recv().context("The mouse hook thread exited before it was ready")??;
        Some((hook_thread_id, hook))
    } else {
        None
    };

    *THREADS.lock().expect("the threads lock isn't poisoned") = Some(Threads { hook, locator });
    Ok(())
}

pub fn stop() {
    let Some(threads) = THREADS.lock().expect("the threads lock isn't poisoned").take() else { return };
    if let Some((hook_thread_id, hook)) = threads.hook {
        if let Err(error) = unsafe { PostThreadMessageW(hook_thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) } {
            log_error!("Asking the mouse hook thread to stop failed: {error}");
        }
        if hook.join().is_err() {
            log_error!("The mouse hook thread panicked.");
        }
    }
    // Dropping the sender ends the locator's wait.
    *REFRESH_REQUESTS.lock().expect("the refresh lock isn't poisoned") = None;
    if threads.locator.join().is_err() {
        log_error!("The chevron locator thread panicked.");
    }
}

/// Icons changed, so the chevron may have moved.
pub fn request_refresh() {
    if let Some(sender) = REFRESH_REQUESTS.lock().expect("the refresh lock isn't poisoned").as_ref()
        && sender.send(()).is_err()
    {
        log_warn!("The chevron locator thread has stopped.");
    }
}

/// Where the chevron is, if it's showing and has been located.
pub fn current_rect() -> Option<RECT> {
    HOOK_STATE.lock().expect("the hook state lock isn't poisoned").chevron
}

pub fn set_flyout_bounds(bounds: Option<RECT>) {
    HOOK_STATE.lock().expect("the hook state lock isn't poisoned").flyout_bounds = bounds;
}

fn run_hook_thread(ready: Sender<AppResult<u32>>) {
    let hook = module_instance().and_then(|instance| {
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), Some(instance), 0) }
            .context("SetWindowsHookExW(WH_MOUSE_LL)")
    });
    let hook = match hook {
        Ok(hook) => hook,
        Err(error) => {
            send_ready(&ready, Err(error));
            return;
        }
    };
    // PostThreadMessage needs this thread to have a message queue.
    let mut message = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut message, None, WM_USER, WM_USER, PM_NOREMOVE);
    }
    send_ready(&ready, Ok(unsafe { GetCurrentThreadId() }));
    loop {
        match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
            0 => break,
            -1 => {
                log_error!("GetMessageW on the mouse hook thread failed: {}", Error::from_thread());
                break;
            }
            _ => unsafe {
                DispatchMessageW(&message);
            },
        }
    }
    if let Err(error) = unsafe { UnhookWindowsHookEx(hook) } {
        log_error!("UnhookWindowsHookEx failed: {error}");
    }
}

fn send_ready(ready: &Sender<AppResult<u32>>, result: AppResult<u32>) {
    if ready.send(result).is_err() {
        log_error!("Nobody was waiting for the mouse hook thread.");
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let information = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if handle_mouse(wparam.0 as u32, information) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Returns true to swallow the event.
fn handle_mouse(message: u32, information: &MSLLHOOKSTRUCT) -> bool {
    let mut state = HOOK_STATE.lock().expect("the hook state lock isn't poisoned");
    match message {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let injected = information.flags & LLMHF_INJECTED != 0;
            let chevron = state.chevron.filter(|chevron| rect_contains(chevron, information.pt));
            if let Some(chevron) = chevron
                && message == WM_LBUTTONDOWN
                && !injected
            {
                if unsafe { GetAsyncKeyState(i32::from(VK_SHIFT.0)) } < 0 {
                    log_info!("Shift+click on the chevron; letting Explorer open its own flyout.");
                    return false;
                }
                state.swallowing_up = true;
                let center = make_long(
                    ((chevron.left + chevron.right) / 2) as i16 as u16,
                    ((chevron.top + chevron.bottom) / 2) as i16 as u16,
                );
                post(state.controller_window, CHEVRON_CLICKED_MESSAGE, LPARAM(center as isize));
                return true;
            }
            // Clicks in a menu (such as the one an icon's app shows from the
            // list) aren't clicks away from the list.
            if state.flyout_bounds.is_some_and(|bounds| !rect_contains(&bounds, information.pt))
                && !is_menu(information.pt)
            {
                let point = make_long(information.pt.x as i16 as u16, information.pt.y as i16 as u16);
                post(state.flyout_window, CLICKED_OUTSIDE_MESSAGE, LPARAM(point as isize));
            }
            false
        }
        WM_LBUTTONUP if state.swallowing_up => {
            state.swallowing_up = false;
            true
        }
        _ => false,
    }
}

/// Whether the window under the point is a standard popup menu.
fn is_menu(point: POINT) -> bool {
    let window = unsafe { WindowFromPoint(point) };
    if window.is_invalid() {
        return false;
    }
    let mut class_name = [0u16; 16];
    let length = unsafe { GetClassNameW(window, &mut class_name) };
    String::from_utf16_lossy(&class_name[..length.max(0) as usize]) == MENU_CLASS_NAME
}

fn post(window: isize, message: u32, lparam: LPARAM) {
    let window = HWND(window as *mut std::ffi::c_void);
    if let Err(error) = unsafe { PostMessageW(Some(window), message, WPARAM(0), lparam) } {
        log_error!("Posting {message:#x} from the mouse hook failed: {error}");
    }
}

fn run_locator(requests: Receiver<()>) {
    if let Err(error) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        log_error!("CoInitializeEx on the chevron locator thread failed: {error}");
        return;
    }
    match unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) } {
        Ok(automation) => {
            let mut locator = Locator { automation, element: None, published: None, problem: None };
            locator.refresh();
            loop {
                match requests.recv_timeout(REFRESH_INTERVAL) {
                    Ok(()) => {
                        thread::sleep(LAYOUT_SETTLE_DELAY);
                        while requests.try_recv().is_ok() {}
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                locator.refresh();
            }
        }
        Err(error) => log_error!("Creating the UI Automation client failed: {error}"),
    }
    unsafe { CoUninitialize() };
}

struct Locator {
    automation: IUIAutomation,
    element: Option<IUIAutomationElement>,
    published: Option<RECT>,
    /// Why the last search failed, to log it once rather than every second.
    problem: Option<String>,
}

/// A tray button with the chevron's automation ID and class.
struct Candidate {
    element: IUIAutomationElement,
    /// The non-empty texts drawn in the button.
    texts: Vec<String>,
}

impl Candidate {
    fn is_chevron(&self) -> bool {
        has_chevron_glyph(&self.texts)
    }

    fn describe(&self) -> windows::core::Result<String> {
        let (name, bounds) = unsafe { (self.element.CurrentName()?, self.element.CurrentBoundingRectangle()?) };
        Ok(format!("{:?} showing {:?} at {bounds:?}", name.to_string(), self.texts))
    }
}

fn has_chevron_glyph(texts: &[String]) -> bool {
    texts.iter().any(|text| CHEVRON_GLYPHS.contains(&text.as_str()))
}

impl Locator {
    fn refresh(&mut self) {
        let mut bounds = self.current_bounds();
        if bounds.is_none() {
            self.element = self.find_chevron();
            bounds = self.current_bounds();
        }
        if bounds == self.published {
            return;
        }
        match bounds {
            Some(rect) => log_info!("Chevron is at {rect:?}."),
            None => log_info!("The chevron isn't showing; clicks go to Explorer as usual."),
        }
        self.published = bounds;
        HOOK_STATE.lock().expect("the hook state lock isn't poisoned").chevron = bounds;
    }

    fn current_bounds(&mut self) -> Option<RECT> {
        let element = self.element.as_ref()?;
        match unsafe { element.CurrentBoundingRectangle() } {
            Ok(rect) if rect.right > rect.left && rect.bottom > rect.top => Some(rect),
            _ => {
                self.element = None;
                None
            }
        }
    }

    fn find_chevron(&mut self) -> Option<IUIAutomationElement> {
        let (chevron, problem) = match self.search() {
            Ok(chevron) => (chevron, None),
            Err(error) => (None, Some(error)),
        };
        if problem != self.problem {
            if let Some(problem) = &problem {
                log_warn!("{problem}");
            }
            self.problem = problem;
        }
        chevron
    }

    /// The chevron is told apart from the buttons that share its automation ID
    /// and class, such as the input language button, by the glyph it shows.
    /// Its name would do too, but that's translated.
    fn search(&self) -> AppResult<Option<IUIAutomationElement>> {
        let Some(taskbar) = tray_observer::find_explorer_tray() else { return Ok(None) };
        let mut candidates =
            self.find_candidates(taskbar).context("Looking for the chevron with UI Automation failed")?;
        let chevron_count = candidates.iter().filter(|candidate| candidate.is_chevron()).count();
        if chevron_count == 1 {
            candidates.retain(Candidate::is_chevron);
            return Ok(candidates.pop().map(|candidate| candidate.element));
        }
        if candidates.is_empty() {
            return Ok(None);
        }
        let descriptions = candidates
            .iter()
            .map(Candidate::describe)
            .collect::<windows::core::Result<Vec<_>>>()
            .context("Describing the tray buttons failed")?;
        Err(format!(
            "{chevron_count} of these tray buttons show the chevron's glyph, not 1; not intercepting: {}.",
            descriptions.join("; ")
        ))
    }

    /// The tray buttons with automation ID "SystemTrayIcon" and class
    /// "SystemTray.NormalButton" (the clock, volume and network buttons share
    /// the ID but not the class; pinned icons have "NotifyItemIcon").
    fn find_candidates(&self, taskbar: HWND) -> windows::core::Result<Vec<Candidate>> {
        let automation = &self.automation;
        unsafe {
            let condition = automation.CreateAndCondition(
                &automation.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(CHEVRON_AUTOMATION_ID))?,
                &automation.CreatePropertyCondition(UIA_ClassNamePropertyId, &VARIANT::from(CHEVRON_CLASS_NAME))?,
            )?;
            let matches = automation.ElementFromHandle(taskbar)?.FindAll(TreeScope_Descendants, &condition)?;
            (0..matches.Length()?)
                .map(|index| {
                    let element = matches.GetElement(index)?;
                    let texts = self.button_texts(&element)?;
                    Ok(Candidate { element, texts })
                })
                .collect()
        }
    }

    fn button_texts(&self, button: &IUIAutomationElement) -> windows::core::Result<Vec<String>> {
        let automation = &self.automation;
        let mut texts = Vec::new();
        unsafe {
            // The texts in a button are only in the raw view.
            let request = automation.CreateCacheRequest()?;
            request.SetTreeFilter(&automation.RawViewCondition()?)?;
            request.AddProperty(UIA_NamePropertyId)?;
            let children =
                button.FindAllBuildCache(TreeScope_Children, &automation.CreateTrueCondition()?, &request)?;
            for index in 0..children.Length()? {
                let text = children.GetElement(index)?.CachedName()?.to_string();
                if !text.is_empty() {
                    texts.push(text);
                }
            }
        }
        Ok(texts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn only_the_chevron_glyph_identifies_the_chevron() {
        assert!(has_chevron_glyph(&texts(&["\u{E971}"])));
        assert!(!has_chevron_glyph(&texts(&["ENG", "US"])));
        assert!(!has_chevron_glyph(&texts(&["DEU"])));
        assert!(!has_chevron_glyph(&texts(&["\u{E839}"])));
        assert!(!has_chevron_glyph(&[]));
    }
}
