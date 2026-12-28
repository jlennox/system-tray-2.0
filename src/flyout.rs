//! The list that replaces the "Show hidden icons" flyout: a filter box, a
//! sortable header, and one row per notification icon.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, DRAW_TEXT_FORMAT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, EndPaint, GdiFlush, GetMonitorInfoW, HDC, IntersectClipRect,
    InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, RestoreDC, SRCCOPY,
    SaveDC, ScreenToClient, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Controls::{
    EM_GETSEL, EM_REPLACESEL, EM_SETCUEBANNER, EM_SETSEL, NMHDR, NMTTDISPINFOW, TOOLTIPS_CLASSW, TTF_SUBCLASS, TTM_ADDTOOLW,
    TTM_NEWTOOLRECTW, TTM_POP, TTM_SETMAXTIPWIDTH, TTN_GETDISPINFOW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW, WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetFocus, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY,
    VK_DOWN, VK_ESCAPE, VK_NEXT, VK_PRIOR, VK_RETURN, VK_UP,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_DBLCLKS, CheckMenuRadioItem, HMENU, MF_BYCOMMAND, MF_POPUP, MF_SEPARATOR, CW_USEDEFAULT, CreatePopupMenu, CreateWindowExW, DI_NORMAL, DefWindowProcW, DestroyMenu,
    DrawIconEx, EN_CHANGE, ES_AUTOHSCROLL, GetClassNameW, GetForegroundWindow, GetSystemMetrics, GetWindowRect,
    HWND_TOPMOST, IDC_ARROW, KillTimer, LoadCursorW, MF_CHECKED, MF_GRAYED, MF_STRING, PostQuitMessage, RegisterClassExW,
    SM_CXDRAG, SM_CXSMICON, SM_CYDRAG, SPI_GETWHEELSCROLLLINES, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos,
    SetWindowTextW, ShowWindow, SystemParametersInfoW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_TOPALIGN,
    TPM_VERTICAL, TPMPARAMS, TrackPopupMenuEx, WA_INACTIVE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CAPTURECHANGED,
    WM_CHAR, WM_COMMAND, WM_CONTEXTMENU, WM_CTLCOLOREDIT, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NOTIFY, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETFONT, WM_TIMER, WNDCLASSEXW, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WindowFromPoint, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::{BOOL, Error, PCWSTR, PWSTR, w};

use crate::app::{app, notify_store_changed, save_settings};
use crate::chevron::{self, CLICKED_OUTSIDE_MESSAGE};
use crate::gdi::{MemoryCanvas, OwnedBrush, OwnedFont, draw_text, fill_rect, fill_round_rect, font_height, text_width};
use crate::icon_events::{self, IconEvent};
use crate::icon_store::{IconKey, IconStore};
use crate::hotkey;
use crate::process_info;
use crate::promotion;
use crate::rows::{self, Row, RowSource};
use crate::settings::{self, OpenPosition, SortColumn, SortSetting, ThemeSetting};
use crate::startup;
use crate::theme::{self, Palette};
use crate::win::{
    AppResult, Context, cursor_position, describe_point, describe_rect, high_word, low_word, module_instance,
    monitor_dpi, point_from_packed, rect_contains, scale, show_error, utf16, wide, window_text,
};

const CLASS_NAME: PCWSTR = w!("SystemTray2.Flyout");
const TOOL_ID: usize = 1;
const EDIT_SUBCLASS_ID: usize = 1;
const PRUNE_TIMER_ID: usize = 1;
/// Windows doesn't report an app that exits without removing its icon, so
/// the open list checks for those this often.
const PRUNE_INTERVAL_MILLISECONDS: u32 = 250;
const WHEEL_DELTA: i32 = 120;
const WHEEL_PAGE_SCROLL: u32 = u32::MAX;
/// LPSTR_TEXTCALLBACKW: the tooltip asks for its text with TTN_GETDISPINFOW.
const TEXT_CALLBACK: PWSTR = PWSTR(usize::MAX as *mut u16);

const GLYPH_SEARCH: &str = "\u{E721}";
const GLYPH_CHEVRON_UP: &str = "\u{E70E}";
const GLYPH_CHEVRON_DOWN: &str = "\u{E70D}";
const GLYPH_SETTINGS: &str = "\u{E713}";

const MENU_PIN: usize = 1;
const MENU_HIDE: usize = 2;
const MENU_HOTKEY: usize = 3;
const MENU_BORDER_CONTRAST: usize = 4;
const MENU_START_WITH_WINDOWS: usize = 5;
const MENU_EXIT: usize = 6;
/// Theme items are MENU_THEME_FIRST + their index in THEME_ITEMS; the same
/// goes for the open position items.
const MENU_THEME_FIRST: usize = 100;
const MENU_POSITION_FIRST: usize = 200;
const THEME_ITEMS: [(ThemeSetting, &str); 3] =
    [(ThemeSetting::Light, "Light"), (ThemeSetting::Dark, "Dark"), (ThemeSetting::Automatic, "Automatic")];
pub const POSITION_ITEMS: [(OpenPosition, &str); 3] = [
    (OpenPosition::Tray, "Near the tray"),
    (OpenPosition::Cursor, "At the mouse pointer"),
    (OpenPosition::Center, "Center of the screen"),
];
/// The click that closes a menu arrives right after the menu returns; this
/// only needs to cover that, not a deliberate second click.
const MENU_CLOSING_CLICK_WINDOW: Duration = Duration::from_millis(500);
/// How long after a right-click the app may take focus for its menu
/// without closing the list. Apps take it as soon as they handle the click.
const MENU_FOCUS_WINDOW: Duration = Duration::from_millis(2_000);

const TEXT_LEFT: DRAW_TEXT_FORMAT =
    DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0);
const TEXT_CENTER: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_NOPREFIX.0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Column {
    Program,
    Icon,
    Tooltip,
    /// The "⋮" button with Pin and Hide; in the header, the settings gear.
    More,
}

/// A button that opens one of our menus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MenuButton {
    Row(IconKey),
    Settings,
}

const COLUMNS: [Column; 4] = [Column::Program, Column::Icon, Column::Tooltip, Column::More];

impl Column {
    fn sort_column(self) -> Option<SortColumn> {
        match self {
            Column::Program => Some(SortColumn::Program),
            Column::Tooltip => Some(SortColumn::Tooltip),
            Column::Icon | Column::More => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Hit {
    #[default]
    Nothing,
    Header(Column),
    Row { index: usize, column: Column },
    /// The button that opens and closes the hidden programs.
    Fold,
}

/// Sizes in physical pixels for one DPI.
#[derive(Clone, Copy, Debug, Default)]
struct Metrics {
    width: i32,
    padding: i32,
    filter_height: i32,
    filter_text_inset: i32,
    filter_glyph_width: i32,
    gap: i32,
    header_height: i32,
    row_height: i32,
    group_gap: i32,
    program_column: i32,
    icon_column: i32,
    more_column: i32,
    more_button: i32,
    dot_size: i32,
    dot_gap: i32,
    fold_height: i32,
    fold_margin: i32,
    scroll_gutter: i32,
    cell_padding: i32,
    program_text_inset: i32,
    icon_size: i32,
    corner_radius: i32,
    row_inset_x: i32,
    row_inset_y: i32,
    pill_width: i32,
    pill_height: i32,
    line: i32,
    accent_line: i32,
    thumb_width: i32,
    thumb_inset: i32,
    minimum_thumb: i32,
    screen_margin: i32,
    sort_glyph_gap: i32,
    sort_glyph_width: i32,
    tooltip_max_width: i32,
    text_height: i32,
}

impl Metrics {
    fn for_dpi(dpi: u32, text_height: i32) -> Self {
        let pixels = |value: i32| scale(value, dpi);
        Self {
            width: pixels(560),
            padding: pixels(8),
            filter_height: pixels(32),
            filter_text_inset: pixels(10),
            filter_glyph_width: pixels(32),
            gap: pixels(8),
            header_height: pixels(28),
            row_height: pixels(32),
            group_gap: pixels(9),
            program_column: pixels(190),
            icon_column: pixels(36),
            more_column: pixels(36),
            more_button: pixels(28),
            dot_size: pixels(3).max(2),
            dot_gap: pixels(2).max(1),
            fold_height: pixels(28),
            fold_margin: pixels(4),
            scroll_gutter: pixels(8),
            cell_padding: pixels(8),
            program_text_inset: pixels(12),
            icon_size: unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) },
            corner_radius: pixels(4),
            row_inset_x: pixels(2),
            row_inset_y: pixels(2),
            pill_width: pixels(3),
            pill_height: pixels(16),
            line: pixels(1).max(1),
            accent_line: pixels(2).max(1),
            thumb_width: pixels(3).max(2),
            thumb_inset: pixels(2),
            minimum_thumb: pixels(24),
            screen_margin: pixels(12),
            sort_glyph_gap: pixels(6),
            sort_glyph_width: pixels(16),
            tooltip_max_width: pixels(600),
            text_height,
        }
    }
}

struct Layout {
    client: RECT,
    filter: RECT,
    edit: RECT,
    header: RECT,
    list: RECT,
    /// The button that opens and closes the hidden programs, fixed below the
    /// scrolling list so it doesn't move when they're shown or folded away.
    fold: Option<RECT>,
    /// Left edge of each column, plus the right edge of the last one.
    edges: [i32; 5],
}

impl Layout {
    fn column_at(&self, x: i32) -> Option<Column> {
        COLUMNS.into_iter().enumerate().find(|(index, _)| x >= self.edges[*index] && x < self.edges[index + 1]).map(
            |(_, column)| column,
        )
    }

    fn column_span(&self, column: Column) -> (i32, i32) {
        let index = column as usize;
        (self.edges[index], self.edges[index + 1])
    }
}

/// Fonts and brushes for one DPI and theme.
struct Resources {
    dpi: u32,
    light: bool,
    palette: Palette,
    text_font: OwnedFont,
    glyph_font: OwnedFont,
    small_glyph_font: OwnedFont,
    filter_brush: OwnedBrush,
}

impl Resources {
    fn create(dpi: u32, light: bool) -> AppResult<Self> {
        let palette = theme::palette(light);
        let mut text_description = theme::message_font(dpi)?;
        // The message font is 9pt; Windows 11 flyouts use the 10.5pt body size.
        text_description.lfHeight = text_description.lfHeight * 7 / 6;
        Ok(Self {
            dpi,
            light,
            palette,
            text_font: OwnedFont::create(&text_description)?,
            glyph_font: OwnedFont::create(&theme::glyph_font(scale(12, dpi)))?,
            small_glyph_font: OwnedFont::create(&theme::glyph_font(scale(10, dpi)))?,
            filter_brush: OwnedBrush::solid(palette.filter_background)?,
        })
    }
}

enum PressTarget {
    Row { key: IconKey, exe_key: String, draggable: bool, double_click: bool },
    More(IconKey),
    Fold,
    Header(Column),
    Settings,
}

struct Press {
    target: PressTarget,
    start: POINT,
    dragging: bool,
}

#[derive(Default)]
struct FlyoutState {
    visible: bool,
    metrics: Metrics,
    resources: Option<Resources>,
    client_size: (i32, i32),
    /// Pinned rows, then the rest, then the hidden ones (from `hidden_start`).
    rows: Vec<Row>,
    pinned_count: usize,
    hidden_start: usize,
    /// Kept while the app runs, across opening and closing the list.
    fold_open: bool,
    /// Icons that aren't in Windows' overflow (on the taskbar, or not
    /// displayed at all); worked out when the list opens and left out of it.
    outside_overflow: HashSet<IconKey>,
    /// Where the list was opened: it's sized and placed against these.
    work_area: RECT,
    anchor: POINT,
    open_position: OpenPosition,
    filter: String,
    scroll: i32,
    /// The keyboard selection.
    highlighted: Option<usize>,
    hover: Hit,
    tracking_mouse: bool,
    press: Option<Press>,
    drop_slot: Option<usize>,
    right_press: Option<IconKey>,
    middle_press: Option<IconKey>,
    tooltip_cell: Option<(IconKey, Column)>,
    tooltip_text: Vec<u16>,
}

impl FlyoutState {
    fn layout(&self) -> Layout {
        let metrics = &self.metrics;
        let (width, height) = self.client_size;
        let filter = RECT {
            left: metrics.padding,
            top: metrics.padding,
            right: width - metrics.padding,
            bottom: metrics.padding + metrics.filter_height,
        };
        let edit_top = filter.top + (metrics.filter_height - metrics.text_height) / 2;
        let edit = RECT {
            left: filter.left + metrics.filter_text_inset,
            top: edit_top,
            right: filter.right - metrics.filter_glyph_width,
            bottom: edit_top + metrics.text_height,
        };
        let header = RECT {
            left: metrics.padding,
            top: filter.bottom + metrics.gap,
            right: width - metrics.padding,
            bottom: filter.bottom + metrics.gap + metrics.header_height,
        };
        let list = RECT {
            left: metrics.padding,
            top: header.bottom,
            right: width - metrics.padding,
            bottom: height - metrics.padding - self.footer_height(),
        };
        let program = list.left;
        let icon = program + metrics.program_column;
        let tooltip = icon + metrics.icon_column;
        let right = list.right - metrics.scroll_gutter;
        let edges = [program, icon, tooltip, right - metrics.more_column, right];
        let fold = self.has_fold().then(|| {
            let top = list.bottom + metrics.fold_margin;
            RECT { left: program, top, right, bottom: top + metrics.fold_height }
        });
        Layout { client: RECT { left: 0, top: 0, right: width, bottom: height }, filter, edit, header, list, fold, edges }
    }

    /// Rows currently laid out: the hidden ones only while the fold is open.
    fn displayed_count(&self) -> usize {
        if self.fold_open { self.rows.len() } else { self.hidden_start }
    }

    fn has_fold(&self) -> bool {
        self.hidden_start < self.rows.len()
    }

    fn footer_height(&self) -> i32 {
        if self.has_fold() { self.metrics.fold_margin + self.metrics.fold_height } else { 0 }
    }

    /// Where a group starts below another (pinned, then the rest, then the
    /// hidden ones); each gets a gap with a separator line.
    fn group_boundaries(&self) -> Vec<usize> {
        let displayed = self.displayed_count();
        let mut boundaries = Vec::with_capacity(2);
        if self.pinned_count > 0 && self.pinned_count < displayed {
            boundaries.push(self.pinned_count);
        }
        let hidden_shown = self.fold_open && self.has_fold();
        if hidden_shown && self.hidden_start > self.pinned_count {
            boundaries.push(self.hidden_start);
        }
        boundaries
    }

    /// Top of a row in content coordinates (before scrolling).
    fn row_top(&self, index: usize) -> i32 {
        let gaps = self.group_boundaries().into_iter().filter(|boundary| *boundary <= index).count() as i32;
        index as i32 * self.metrics.row_height + gaps * self.metrics.group_gap
    }

    /// With every row folded away the list area is empty; with no rows at all
    /// it holds a one-line message.
    fn content_height(&self) -> i32 {
        if self.rows.is_empty() {
            return self.metrics.row_height;
        }
        match self.displayed_count() {
            0 => 0,
            count => self.row_top(count - 1) + self.metrics.row_height,
        }
    }

    /// Sizes the list to its content and returns where the window goes:
    /// centered on the anchor, against the taskbar's edge of the work area.
    fn place(&mut self) -> RECT {
        let work = self.work_area;
        let size = self.compute_client_size((work.bottom - work.top) * 7 / 10);
        self.client_size = size;
        self.clamp_scroll();
        let margin = self.metrics.screen_margin;
        let anchor = self.anchor;
        let (x, y) = match self.open_position {
            OpenPosition::Tray => {
                let taskbar_at_bottom = anchor.y > (work.top + work.bottom) / 2;
                let y = if taskbar_at_bottom { work.bottom - margin - size.1 } else { work.top + margin };
                (anchor.x - size.0 / 2, y)
            }
            OpenPosition::Cursor => {
                let fits_below = anchor.y + size.1 <= work.bottom - margin;
                (anchor.x - size.0 / 2, if fits_below { anchor.y } else { anchor.y - size.1 })
            }
            OpenPosition::Center => ((work.left + work.right - size.0) / 2, (work.top + work.bottom - size.1) / 2),
        };
        let x = clamp_into(x, size.0, work.left + margin, work.right - margin);
        let y = clamp_into(y, size.1, work.top + margin, work.bottom - margin);
        RECT { left: x, top: y, right: x + size.0, bottom: y + size.1 }
    }

    fn viewport_height(&self) -> i32 {
        let list = self.layout().list;
        list.bottom - list.top
    }

    fn clamp_scroll(&mut self) {
        let maximum = (self.content_height() - self.viewport_height()).max(0);
        self.scroll = self.scroll.clamp(0, maximum);
    }

    fn ensure_visible(&mut self, index: usize) {
        let top = self.row_top(index);
        let bottom = top + self.metrics.row_height;
        let viewport = self.viewport_height();
        if top < self.scroll {
            self.scroll = top;
        } else if bottom > self.scroll + viewport {
            self.scroll = bottom - viewport;
        }
    }

    fn row_rect(&self, layout: &Layout, index: usize) -> RECT {
        let top = layout.list.top + self.row_top(index) - self.scroll;
        RECT { left: layout.edges[0], top, right: layout.edges[4], bottom: top + self.metrics.row_height }
    }

    fn cell_rect(&self, layout: &Layout, index: usize, column: Column) -> RECT {
        let row = self.row_rect(layout, index);
        let (left, right) = layout.column_span(column);
        RECT { left, right, ..row }
    }

    fn hit_test(&self, point: POINT) -> Hit {
        let layout = self.layout();
        if rect_contains(&layout.header, point) {
            return layout.column_at(point.x).map_or(Hit::Nothing, Hit::Header);
        }
        if layout.fold.is_some_and(|fold| rect_contains(&fold, point)) {
            return Hit::Fold;
        }
        if !rect_contains(&layout.list, point) {
            return Hit::Nothing;
        }
        let Some(column) = layout.column_at(point.x) else { return Hit::Nothing };
        (0..self.displayed_count())
            .find(|index| rect_contains(&self.row_rect(&layout, *index), point))
            .map_or(Hit::Nothing, |index| Hit::Row { index, column })
    }

    fn row_key(&self, hit: Hit) -> Option<IconKey> {
        match hit {
            Hit::Row { index, .. } => self.rows.get(index).map(|row| row.source.key),
            _ => None,
        }
    }

    /// Where a dragged pinned program would land: before pinned row N, or
    /// after the last pinned row when N == pinned_count.
    fn drop_slot_at(&self, y: i32) -> usize {
        let layout = self.layout();
        (0..self.pinned_count)
            .find(|index| {
                let rect = self.row_rect(&layout, *index);
                y < (rect.top + rect.bottom) / 2
            })
            .unwrap_or(self.pinned_count)
    }

    fn compute_client_size(&self, maximum_height: i32) -> (i32, i32) {
        let metrics = &self.metrics;
        let chrome =
            metrics.padding * 2 + metrics.filter_height + metrics.gap + metrics.header_height + self.footer_height();
        let list = self.content_height().min((maximum_height - chrome).max(0));
        (metrics.width, chrome + list)
    }

    /// The hover text for a cell: the full path over the program name, the
    /// whole tooltip over the tooltip.
    fn hover_text(&self, hit: Hit) -> Option<(IconKey, Column, String)> {
        let Hit::Row { index, column } = hit else { return None };
        let row = self.rows.get(index)?;
        match column {
            Column::Program if row.source.clickable => Some((row.source.key, column, row.source.path_text.clone())),
            Column::Program => Some((
                row.source.key,
                column,
                format!(
                    "{}\n\nClicking does nothing: this app registered its icon before System Tray 2.0 started and \
                     didn't register it again. Restarting the app fixes it.",
                    row.source.path_text
                ),
            )),
            Column::Tooltip if !row.tooltip_first_line.is_empty() => {
                Some((row.source.key, column, row.source.tooltip.trim().replace("\r\n", "\n")))
            }
            _ => None,
        }
    }

    fn reset_interaction(&mut self) {
        self.press = None;
        self.drop_slot = None;
        self.right_press = None;
        self.middle_press = None;
        self.hover = Hit::Nothing;
        self.tracking_mouse = false;
        self.tooltip_cell = None;
    }

    fn dragged_exe_key(&self) -> Option<&str> {
        match &self.press {
            Some(Press { target: PressTarget::Row { exe_key, .. }, dragging: true, .. }) => Some(exe_key),
            _ => None,
        }
    }
}

pub struct Flyout {
    window: Cell<HWND>,
    edit: Cell<HWND>,
    tooltip: Cell<HWND>,
    ignore_filter_change: Cell<bool>,
    /// The button that was clicked to close its menu, and when.
    menu_closed_on: Cell<Option<(MenuButton, Instant)>>,
    /// The process just asked to show its icon's menu (by a right-click or
    /// the context menu key), and when.
    menu_requested_from: Cell<Option<(u32, Instant)>>,
    state: RefCell<FlyoutState>,
}

impl Flyout {
    pub fn new() -> Self {
        Self {
            window: Cell::new(HWND::default()),
            edit: Cell::new(HWND::default()),
            tooltip: Cell::new(HWND::default()),
            ignore_filter_change: Cell::new(false),
            menu_closed_on: Cell::new(None),
            menu_requested_from: Cell::new(None),
            state: RefCell::new(FlyoutState::default()),
        }
    }

    pub fn create(&self) -> AppResult<()> {
        let instance = module_instance()?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(window_procedure),
            hInstance: instance,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.context("LoadCursorW")?,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&class) } == 0 {
            return Err(format!("RegisterClassExW(flyout) failed: {}", Error::from_thread()));
        }
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                CLASS_NAME,
                w!("System Tray 2.0"),
                WS_POPUP | WS_CLIPCHILDREN,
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
        .context("CreateWindowExW(flyout)")?;
        self.window.set(window);
        let corners = DWMWCP_ROUND;
        unsafe {
            DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corners).cast::<c_void>(),
                size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            )
        }
        .context("DwmSetWindowAttribute(corner preference)")?;

        let edit = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
                0,
                0,
                0,
                Some(window),
                None,
                Some(instance),
                None,
            )
        }
        .context("CreateWindowExW(filter edit)")?;
        self.edit.set(edit);
        if !unsafe { SetWindowSubclass(edit, Some(edit_subclass_procedure), EDIT_SUBCLASS_ID, 0) }.as_bool() {
            return Err("SetWindowSubclass on the filter box failed.".to_string());
        }
        let cue = wide("Filter");
        unsafe { SendMessageW(edit, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize))) };

        let tooltip = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                PCWSTR::null(),
                WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                Some(window),
                None,
                Some(instance),
                None,
            )
        }
        .context("CreateWindowExW(tooltip)")?;
        self.tooltip.set(tooltip);
        let tool = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_SUBCLASS,
            hwnd: window,
            uId: TOOL_ID,
            lpszText: TEXT_CALLBACK,
            ..Default::default()
        };
        if unsafe { SendMessageW(tooltip, TTM_ADDTOOLW, None, Some(LPARAM((&raw const tool) as isize))) }.0 == 0 {
            return Err("Adding the list's tooltip failed.".to_string());
        }
        Ok(())
    }

    pub fn window(&self) -> HWND {
        self.window.get()
    }

    pub fn is_visible(&self) -> bool {
        self.state.borrow().visible
    }

    /// Opens or closes the list where the settings say it opens.
    pub fn toggle(&self, anchor: POINT) {
        let position = app().settings.borrow().open_position;
        self.toggle_at(anchor, position);
    }

    pub fn toggle_at(&self, anchor: POINT, position: OpenPosition) {
        if self.is_visible() {
            self.hide("toggled");
        } else {
            self.show_at(anchor, position);
        }
    }

    pub fn show(&self, anchor: POINT) {
        let position = app().settings.borrow().open_position;
        self.show_at(anchor, position);
    }

    /// Opens the list. `anchor` is the icon it belongs to, used by the tray
    /// position; the other positions go by the mouse pointer.
    pub fn show_at(&self, anchor: POINT, position: OpenPosition) {
        let window = self.window.get();
        let edit = self.edit.get();
        app().store.borrow_mut().prune_dead_windows();
        let anchor = match position {
            OpenPosition::Tray => anchor,
            OpenPosition::Cursor | OpenPosition::Center => cursor_position(),
        };
        let monitor = unsafe { MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST) };
        let mut monitor_info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !unsafe { GetMonitorInfoW(monitor, &mut monitor_info) }.as_bool() {
            log_error!("flyout: not shown, GetMonitorInfoW failed");
            return;
        }
        let work = monitor_info.rcWork;
        if let Err(error) = self.ensure_resources(monitor_dpi(monitor), false) {
            log_error!("flyout: {error}");
            show_error(&error);
            return;
        }
        self.set_filter_text_silently("");
        {
            let mut state = self.state.borrow_mut();
            state.reset_interaction();
            state.filter.clear();
            state.scroll = 0;
            state.highlighted = None;
        }
        self.refresh_overflow_icons();
        self.rebuild_rows();

        let (bounds, edit_rect) = {
            let mut state = self.state.borrow_mut();
            state.work_area = work;
            state.anchor = anchor;
            state.open_position = position;
            state.visible = true;
            let bounds = state.place();
            (bounds, state.layout().edit)
        };
        unsafe {
            if let Err(error) = SetWindowPos(
                edit,
                None,
                edit_rect.left,
                edit_rect.top,
                edit_rect.right - edit_rect.left,
                edit_rect.bottom - edit_rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            ) {
                log_error!("flyout: SetWindowPos(filter) failed: {error}");
            }
            if let Err(error) = SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                SWP_SHOWWINDOW,
            ) {
                log_error!("flyout: SetWindowPos(show) failed: {error}");
            }
            let _ = InvalidateRect(Some(window), None, false);
            // Windows may refuse. The list then closes on the next click outside
            // it, and typing works once it's clicked.
            let _ = SetForegroundWindow(window);
        }
        if unsafe { SetTimer(Some(window), PRUNE_TIMER_ID, PRUNE_INTERVAL_MILLISECONDS, None) } == 0 {
            log_error!("flyout: SetTimer(prune) failed: {}", Error::from_thread());
        }
        self.focus_filter();
        chevron::set_flyout_bounds(Some(bounds));
        chevron::search_now();
        let row_count = self.state.borrow().rows.len();
        let foreground = unsafe { GetForegroundWindow() } == window;
        log_info!(
            "flyout: shown rect={} position={position:?} anchor={} work_area={} dpi={} rows={row_count} \
             foreground={foreground}",
            describe_rect(&bounds),
            describe_point(anchor),
            describe_rect(&work),
            monitor_dpi(monitor)
        );
    }

    pub fn hide(&self, reason: &str) {
        let window = self.window.get();
        {
            let mut state = self.state.borrow_mut();
            if !state.visible {
                return;
            }
            state.visible = false;
            state.reset_interaction();
        }
        chevron::set_flyout_bounds(None);
        log_info!("flyout: hidden reason={reason}");
        unsafe {
            if let Err(error) = KillTimer(Some(window), PRUNE_TIMER_ID) {
                log_warn!("flyout: KillTimer(prune) failed: {error}");
            }
            if GetCapture() == window
                && let Err(error) = ReleaseCapture()
            {
                log_warn!("flyout: ReleaseCapture failed: {error}");
            }
            SendMessageW(self.tooltip.get(), TTM_POP, None, None);
            let _ = ShowWindow(window, SW_HIDE);
        }
    }

    fn on_prune_timer(&self) {
        let pruned = app().store.borrow_mut().prune_dead_windows();
        if pruned {
            notify_store_changed();
        }
    }

    pub fn on_store_changed(&self) {
        if !self.is_visible() {
            return;
        }
        self.rebuild_rows();
        self.invalidate();
    }

    pub fn on_theme_changed(&self) {
        let dpi = self.state.borrow().resources.as_ref().map(|resources| resources.dpi);
        let Some(dpi) = dpi else { return };
        if let Err(error) = self.ensure_resources(dpi, true) {
            log_error!("flyout: {error}");
        }
        self.invalidate();
    }

    /// Paints the list offscreen for `--snapshot`, without showing anything.
    pub fn render_preview(&self, dpi: u32, highlight_first: bool, open_fold: bool) -> AppResult<MemoryCanvas> {
        self.ensure_resources(dpi, false)?;
        self.state.borrow_mut().fold_open = open_fold;
        self.refresh_overflow_icons();
        self.rebuild_rows();
        let (width, height) = {
            let mut state = self.state.borrow_mut();
            state.highlighted = if highlight_first && !state.rows.is_empty() { Some(0) } else { None };
            let size = state.compute_client_size(scale(1000, dpi));
            state.client_size = size;
            size
        };
        let canvas = MemoryCanvas::new(width, height)?;
        {
            let state = self.state.borrow();
            let store = app().store.borrow();
            let sort = app().settings.borrow().sort;
            paint(&state, &store, sort, canvas.dc());
        }
        if !unsafe { GdiFlush() }.as_bool() {
            log_warn!("flyout: GdiFlush failed");
        }
        Ok(canvas)
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.window.get()), None, false);
        }
    }

    fn ensure_resources(&self, dpi: u32, force: bool) -> AppResult<()> {
        let light = theme::uses_light_theme(app().settings.borrow().theme);
        let current = self.state.borrow().resources.as_ref().map(|resources| (resources.dpi, resources.light));
        if !force && current == Some((dpi, light)) {
            return Ok(());
        }
        let resources = Resources::create(dpi, light)?;
        let font = resources.text_font.handle();
        let text_height = font_height(font)?;
        let tooltip_width = Metrics::for_dpi(dpi, text_height).tooltip_max_width;
        let previous = {
            let mut state = self.state.borrow_mut();
            state.metrics = Metrics::for_dpi(dpi, text_height);
            state.resources.replace(resources)
        };
        let dark = BOOL::from(!light);
        unsafe {
            SendMessageW(self.edit.get(), WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            SendMessageW(self.tooltip.get(), TTM_SETMAXTIPWIDTH, None, Some(LPARAM(tooltip_width as isize)));
            if let Err(error) = DwmSetWindowAttribute(
                self.window.get(),
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast::<c_void>(),
                size_of::<BOOL>() as u32,
            ) {
                log_warn!("flyout: DwmSetWindowAttribute(dark mode) failed: {error}");
            }
        }
        // The edit control used the old font until WM_SETFONT above.
        drop(previous);
        self.apply_border_color()
    }

    /// Colors the border Windows draws around the list: Windows' own choice,
    /// or the palette's under the "Higher border contrast" setting.
    fn apply_border_color(&self) -> AppResult<()> {
        let color = if app().settings.borrow().higher_border_contrast {
            let state = self.state.borrow();
            state.resources.as_ref().expect("resources exist before the border is colored").palette.contrast_border
        } else {
            COLORREF(DWMWA_COLOR_DEFAULT)
        };
        unsafe {
            DwmSetWindowAttribute(
                self.window.get(),
                DWMWA_BORDER_COLOR,
                (&raw const color).cast::<c_void>(),
                size_of::<COLORREF>() as u32,
            )
        }
        .context("DwmSetWindowAttribute(border color)")
    }

    fn refresh_overflow_icons(&self) {
        // Collected before asking Explorer: icon updates that arrive while
        // we wait need the store.
        let icons: Vec<_> =
            app().store.borrow().records().iter().map(|record| (record.key, record.identifier())).collect();
        let outside_overflow = promotion::icons_outside_overflow(&icons);
        self.state.borrow_mut().outside_overflow = outside_overflow;
    }

    fn rebuild_rows(&self) {
        let sources = {
            let outside_overflow = self.state.borrow().outside_overflow.clone();
            row_sources(&app().store.borrow(), &outside_overflow)
        };
        let cursor = self.cursor_in_client();
        let settings = app().settings.borrow();
        let mut state = self.state.borrow_mut();
        let highlighted_key = state.highlighted.and_then(|index| state.rows.get(index)).map(|row| row.source.key);
        let list = rows::build(sources, &settings, &state.filter);
        state.rows = list.rows;
        state.pinned_count = list.pinned_count;
        state.hidden_start = list.hidden_start;
        let displayed = state.displayed_count();
        state.highlighted = highlighted_key
            .and_then(|key| state.rows.iter().position(|row| row.source.key == key))
            .filter(|index| *index < displayed);
        state.clamp_scroll();
        state.hover = cursor.map_or(Hit::Nothing, |point| state.hit_test(point));
    }

    fn cursor_in_client(&self) -> Option<POINT> {
        let window = self.window.get();
        if window.is_invalid() {
            return None;
        }
        let mut point = cursor_position();
        unsafe { ScreenToClient(window, &mut point) }.as_bool().then_some(point)
    }

    fn set_filter_text_silently(&self, text: &str) {
        self.ignore_filter_change.set(true);
        let text = wide(text);
        if let Err(error) = unsafe { SetWindowTextW(self.edit.get(), PCWSTR(text.as_ptr())) } {
            log_warn!("flyout: SetWindowTextW(filter) failed: {error}");
        }
        self.ignore_filter_change.set(false);
    }

    fn on_paint(&self) {
        let window = self.window.get();
        let mut paint_struct = PAINTSTRUCT::default();
        let dc = unsafe { BeginPaint(window, &mut paint_struct) };
        let result = (|| -> AppResult<()> {
            let state = self.state.borrow();
            let (width, height) = state.client_size;
            if width == 0 || height == 0 {
                return Ok(());
            }
            let canvas = MemoryCanvas::new(width, height)?;
            let store = app().store.borrow();
            let sort = app().settings.borrow().sort;
            paint(&state, &store, sort, canvas.dc());
            unsafe { BitBlt(dc, 0, 0, width, height, Some(canvas.dc()), 0, 0, SRCCOPY) }.context("BitBlt")
        })();
        if let Err(error) = result {
            log_error!("flyout: paint failed: {error}");
        }
        unsafe {
            let _ = EndPaint(window, &paint_struct);
        }
    }

    fn on_click_outside(&self, point: POINT) {
        if !self.is_visible() {
            return;
        }
        app().controller.on_flyout_dismissed();
        let under = unsafe { WindowFromPoint(point) };
        let reason = format!(
            "outside_click point={} on={} rect={}",
            describe_point(point),
            describe_window(under),
            describe_rect(&window_rect(self.window.get()))
        );
        self.hide(&reason);
    }

    fn on_deactivated(&self, activated: HWND) {
        if !self.is_visible() {
            return;
        }
        let foreground = unsafe { GetForegroundWindow() };
        // An app has to take focus to show its icon's menu; the list stays
        // open behind it, as Explorer's flyout does, and closes on the next
        // click outside it instead.
        if let Some((process_id, at)) = self.menu_requested_from.take()
            && at.elapsed() < MENU_FOCUS_WINDOW
            && [activated, foreground]
                .into_iter()
                .any(|window| !window.is_invalid() && process_info::process_id_of_window(window) == process_id)
        {
            log_info!("flyout: kept open reason=icon_menu focus={}", describe_window(foreground));
            return;
        }
        app().controller.on_flyout_dismissed();
        let reason = format!("focus_lost to={} foreground={}", describe_window(activated), describe_window(foreground));
        self.hide(&reason);
    }

    fn focus_filter(&self) {
        let edit = self.edit.get();
        // SetFocus returns the previously focused window, and "none" reads
        // as an error, so check the outcome instead.
        unsafe {
            let _ = SetFocus(Some(edit));
        }
        if unsafe { GetFocus() } != edit && self.window.get() == unsafe { GetForegroundWindow() } {
            log_warn!("flyout: SetFocus(filter) failed");
        }
    }

    fn on_filter_changed(&self) {
        if self.ignore_filter_change.get() {
            return;
        }
        let text = window_text(self.edit.get());
        {
            let mut state = self.state.borrow_mut();
            state.filter = text;
            state.scroll = 0;
            state.highlighted = None;
        }
        self.rebuild_rows();
        {
            // While filtering, Enter acts on the first match.
            let mut state = self.state.borrow_mut();
            if !state.filter.trim().is_empty() && state.displayed_count() > 0 {
                state.highlighted = Some(0);
            }
        }
        self.invalidate();
    }

    /// Returns whether the key was handled.
    fn on_filter_key(&self, key: VIRTUAL_KEY) -> bool {
        match key {
            VK_DOWN => self.move_highlight(1),
            VK_UP => self.move_highlight(-1),
            VK_NEXT | VK_PRIOR => {
                let page = {
                    let state = self.state.borrow();
                    (state.viewport_height() / state.metrics.row_height).max(1)
                };
                self.move_highlight(if key == VK_NEXT { page } else { -page });
            }
            VK_RETURN => self.activate_highlighted(IconEvent::KeySelect),
            VK_ESCAPE => {
                if !self.cancel_drag() {
                    self.hide("escape");
                }
            }
            _ => return false,
        }
        true
    }

    fn move_highlight(&self, delta: i32) {
        {
            let mut state = self.state.borrow_mut();
            let count = state.displayed_count() as i32;
            if count == 0 {
                return;
            }
            let next = match state.highlighted {
                None if delta > 0 => 0,
                None => count - 1,
                Some(index) => (index as i32 + delta).clamp(0, count - 1),
            };
            state.highlighted = Some(next as usize);
            state.ensure_visible(next as usize);
        }
        self.invalidate();
    }

    fn activate_highlighted(&self, event: IconEvent) {
        let target = {
            let state = self.state.borrow();
            state.highlighted.and_then(|index| {
                let row = state.rows.get(index)?;
                Some((row.source.key, state.row_rect(&state.layout(), index)))
            })
        };
        let Some((key, rect)) = target else { return };
        let mut anchor = POINT { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 };
        unsafe {
            let _ = ClientToScreen(self.window.get(), &mut anchor);
        }
        self.send_icon_event(key, event, anchor);
    }

    fn send_icon_event(&self, key: IconKey, event: IconEvent, anchor: POINT) {
        let target = app().store.borrow().find(key).map(|record| record.target());
        let Some(target) = target else {
            log_warn!("icon: {event:?} dropped reason=icon_gone {key}");
            return;
        };
        // Chromium-based apps (Discord, for one) show their menu on the button down.
        if matches!(event, IconEvent::RightDown | IconEvent::RightUp | IconEvent::ContextMenuKey) {
            self.menu_requested_from.set(Some((target.process_id, Instant::now())));
        }
        icon_events::send(&target, event, anchor);
    }

    fn cancel_drag(&self) -> bool {
        let cancelled = {
            let mut state = self.state.borrow_mut();
            let dragging = state.dragged_exe_key().is_some();
            if dragging {
                state.press = None;
                state.drop_slot = None;
            }
            dragging
        };
        if cancelled {
            unsafe {
                if let Err(error) = ReleaseCapture() {
                    log_warn!("flyout: ReleaseCapture failed: {error}");
                }
            }
            self.invalidate();
        }
        cancelled
    }

    fn on_mouse_move(&self, point: POINT) {
        let window = self.window.get();
        let mut tooltip_rect: Option<RECT> = None;
        let mut hovered_icon: Option<IconKey> = None;
        {
            let mut state = self.state.borrow_mut();
            if !state.tracking_mouse {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: window,
                    dwHoverTime: 0,
                };
                match unsafe { TrackMouseEvent(&mut track) } {
                    Ok(()) => state.tracking_mouse = true,
                    Err(error) => log_warn!("flyout: TrackMouseEvent failed: {error}"),
                }
            }
            let dragging = match state.press.as_mut() {
                Some(press) => {
                    if !press.dragging
                        && matches!(press.target, PressTarget::Row { draggable: true, double_click: false, .. })
                        && beyond_drag_threshold(press.start, point)
                    {
                        press.dragging = true;
                    }
                    press.dragging
                }
                None => false,
            };
            if dragging {
                let slot = state.drop_slot_at(point.y);
                if state.drop_slot != Some(slot) {
                    state.drop_slot = Some(slot);
                    self.invalidate();
                }
                return;
            }
            let hit = state.hit_test(point);
            if hit != state.hover {
                state.hover = hit;
                self.invalidate();
            }
            let hover_text = state.hover_text(hit);
            let cell = hover_text.as_ref().map(|(key, column, _)| (*key, *column));
            if cell != state.tooltip_cell {
                state.tooltip_cell = cell;
                let layout = state.layout();
                tooltip_rect = Some(match (&hover_text, hit) {
                    (Some((_, column, text)), Hit::Row { index, .. }) => {
                        state.tooltip_text = wide(text);
                        state.cell_rect(&layout, index, *column)
                    }
                    _ => {
                        state.tooltip_text = wide("");
                        RECT::default()
                    }
                });
            }
            if let Hit::Row { index, column } = hit
                && column != Column::More
            {
                hovered_icon = state.rows.get(index).map(|row| row.source.key);
            }
        }
        if let Some(rect) = tooltip_rect {
            self.set_tooltip_rect(rect);
        }
        if let Some(key) = hovered_icon {
            let mut screen_point = point;
            unsafe {
                let _ = ClientToScreen(window, &mut screen_point);
            }
            self.send_icon_event(key, IconEvent::MouseMove, screen_point);
        }
    }

    fn set_tooltip_rect(&self, rect: RECT) {
        let tooltip = self.tooltip.get();
        let tool = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            hwnd: self.window.get(),
            uId: TOOL_ID,
            rect,
            ..Default::default()
        };
        unsafe {
            SendMessageW(tooltip, TTM_POP, None, None);
            SendMessageW(tooltip, TTM_NEWTOOLRECTW, None, Some(LPARAM((&raw const tool) as isize)));
        }
    }

    fn on_mouse_leave(&self) {
        let changed = {
            let mut state = self.state.borrow_mut();
            state.tracking_mouse = false;
            let changed = state.hover != Hit::Nothing;
            state.hover = Hit::Nothing;
            changed
        };
        if changed {
            self.invalidate();
        }
    }

    fn on_left_button_down(&self, point: POINT, double_click: bool) {
        let menu_closed_on = self.menu_closed_on.take();
        let captured = {
            let mut state = self.state.borrow_mut();
            let hit = state.hit_test(point);
            let target = match hit {
                Hit::Row { index, column: Column::More } => {
                    let key = state.rows[index].source.key;
                    let closes_menu = menu_closed_on.is_some_and(|(closed_on, at)| {
                        closed_on == MenuButton::Row(key) && at.elapsed() < MENU_CLOSING_CLICK_WINDOW
                    });
                    (!closes_menu).then_some(PressTarget::More(key))
                }
                Hit::Fold => Some(PressTarget::Fold),
                Hit::Header(Column::More) => {
                    let closes_menu = menu_closed_on.is_some_and(|(closed_on, at)| {
                        closed_on == MenuButton::Settings && at.elapsed() < MENU_CLOSING_CLICK_WINDOW
                    });
                    (!closes_menu).then_some(PressTarget::Settings)
                }
                Hit::Row { index, .. } => {
                    let row = &state.rows[index];
                    Some(PressTarget::Row {
                        key: row.source.key,
                        exe_key: row.source.exe_key.clone(),
                        draggable: row.pinned,
                        double_click,
                    })
                }
                Hit::Header(column) if column.sort_column().is_some() => Some(PressTarget::Header(column)),
                _ => None,
            };
            state.press = target.map(|target| Press { target, start: point, dragging: false });
            state.press.is_some()
        };
        if captured {
            unsafe { SetCapture(self.window.get()) };
        }
    }

    /// Clicks reach the icon on button up, once we know the press wasn't a
    /// drag. That's when Explorer's own up/select messages go out too.
    fn on_left_button_up(&self, point: POINT) {
        let (press, drop_slot, hit) = {
            let mut state = self.state.borrow_mut();
            let hit = state.hit_test(point);
            (state.press.take(), state.drop_slot.take(), hit)
        };
        if unsafe { GetCapture() } == self.window.get()
            && let Err(error) = unsafe { ReleaseCapture() }
        {
            log_warn!("flyout: ReleaseCapture failed: {error}");
        }
        let Some(press) = press else { return };
        let released_on = self.state.borrow().row_key(hit);
        match press.target {
            PressTarget::More(key) => {
                if matches!(hit, Hit::Row { column: Column::More, .. }) && released_on == Some(key) {
                    self.invalidate();
                    self.show_row_menu(key);
                }
            }
            PressTarget::Fold => {
                if hit == Hit::Fold {
                    self.toggle_fold();
                }
            }
            PressTarget::Row { key, exe_key, double_click, .. } => {
                if press.dragging {
                    if let Some(slot) = drop_slot {
                        self.drop_pinned(&exe_key, slot);
                    }
                } else if released_on == Some(key) {
                    let event = if double_click { IconEvent::LeftDoubleClick } else { IconEvent::LeftClick };
                    self.send_icon_event(key, event, client_to_screen(self.window.get(), point));
                }
            }
            PressTarget::Header(column) => {
                if hit == Hit::Header(column) {
                    self.toggle_sort(column);
                }
            }
            PressTarget::Settings => {
                if hit == Hit::Header(Column::More) {
                    self.invalidate();
                    self.show_settings_menu();
                }
            }
        }
        self.invalidate();
    }

    fn on_other_button(&self, point: POINT, right: bool, down: bool) {
        let screen_point = client_to_screen(self.window.get(), point);
        let key = {
            let mut state = self.state.borrow_mut();
            // The "⋮" button is ours, so its clicks don't reach the app.
            let key = match state.hit_test(point) {
                hit @ Hit::Row { column, .. } if column != Column::More => state.row_key(hit),
                _ => None,
            };
            let pressed = if right { &mut state.right_press } else { &mut state.middle_press };
            if down {
                *pressed = key;
                key
            } else {
                // Only finish a click that started on the same row.
                let started = pressed.take();
                if started.is_some() && started == key { key } else { None }
            }
        };
        let Some(key) = key else { return };
        let event = match (right, down) {
            (true, true) => IconEvent::RightDown,
            (true, false) => IconEvent::RightUp,
            (false, true) => IconEvent::MiddleDown,
            (false, false) => IconEvent::MiddleUp,
        };
        self.send_icon_event(key, event, screen_point);
    }

    fn on_capture_changed(&self, new_owner: HWND) {
        if new_owner == self.window.get() {
            return;
        }
        let cancelled = {
            let mut state = self.state.borrow_mut();
            let had_press = state.press.take().is_some();
            state.drop_slot = None;
            had_press
        };
        if cancelled {
            self.invalidate();
        }
    }

    fn on_mouse_wheel(&self, delta: i32) {
        let mut lines = 3u32;
        if let Err(error) = unsafe {
            SystemParametersInfoW(
                SPI_GETWHEELSCROLLLINES,
                0,
                Some((&raw mut lines).cast::<c_void>()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        } {
            log_warn!("flyout: SystemParametersInfoW(wheel lines) failed: {error}");
        }
        let cursor = self.cursor_in_client();
        {
            let mut state = self.state.borrow_mut();
            let step = if lines == WHEEL_PAGE_SCROLL {
                state.viewport_height()
            } else {
                lines as i32 * state.metrics.row_height
            };
            state.scroll -= delta * step / WHEEL_DELTA;
            state.clamp_scroll();
            state.hover = cursor.map_or(Hit::Nothing, |point| state.hit_test(point));
        }
        self.invalidate();
    }

    /// The "⋮" menu: Pin and Hide, each checked when set. Setting one clears
    /// the other.
    fn show_row_menu(&self, key: IconKey) {
        let found = {
            let state = self.state.borrow();
            let layout = state.layout();
            state.rows.iter().position(|row| row.source.key == key).map(|index| {
                let row = &state.rows[index];
                let button = state.cell_rect(&layout, index, Column::More);
                (row.source.exe_key.clone(), row.pinned, row.hidden, row.can_customize(), button)
            })
        };
        let Some((exe_key, pinned, hidden, can_customize, button)) = found else { return };
        let flags = |checked: bool| {
            let mut flags = MF_STRING;
            if checked {
                flags |= MF_CHECKED;
            }
            if !can_customize {
                flags |= MF_GRAYED;
            }
            flags
        };
        let command = self.track_menu(MenuButton::Row(key), button, |menu| unsafe {
            AppendMenuW(menu, flags(pinned), MENU_PIN, w!("Pin"))?;
            AppendMenuW(menu, flags(hidden), MENU_HIDE, w!("Hide"))
        });
        let (setting, value) = {
            let mut settings = app().settings.borrow_mut();
            match command {
                MENU_PIN => {
                    settings.set_pinned(&exe_key, !pinned);
                    ("pinned", !pinned)
                }
                MENU_HIDE => {
                    settings.set_hidden(&exe_key, !hidden);
                    ("hidden", !hidden)
                }
                _ => return,
            }
        };
        log_info!("settings: program={exe_key} {setting}={value}");
        self.after_settings_change();
        self.resize_to_content();
    }

    /// The gear's menu: Theme, Open position, Higher border contrast, Global
    /// hotkey, Start with Windows, and Exit. The last two are also on our tray
    /// icon's menu, but that icon is in Windows' overflow until the user moves
    /// it, and the list leaves it out.
    fn show_settings_menu(&self) {
        let button = {
            let state = self.state.borrow();
            let layout = state.layout();
            let (left, right) = layout.column_span(Column::More);
            RECT { left, right, ..layout.header }
        };
        let (theme, position, higher_border_contrast, hotkey) = {
            let settings = app().settings.borrow();
            (settings.theme, settings.open_position, settings.higher_border_contrast, settings.hotkey)
        };
        let hotkey_label = match hotkey {
            Some(hotkey) => format!("Global hotkey ({})...", hotkey::describe(hotkey)),
            None => "Global hotkey...".to_string(),
        };
        let command = self.track_menu(MenuButton::Settings, button, |menu| {
            append_radio_submenu(menu, "Theme", MENU_THEME_FIRST, &THEME_ITEMS, &theme)?;
            append_radio_submenu(menu, "Open position", MENU_POSITION_FIRST, &POSITION_ITEMS, &position)?;
            let contrast_flags = if higher_border_contrast { MF_STRING | MF_CHECKED } else { MF_STRING };
            let start_flags = if startup::is_enabled() { MF_STRING | MF_CHECKED } else { MF_STRING };
            let hotkey_label = wide(&hotkey_label);
            unsafe {
                AppendMenuW(menu, contrast_flags, MENU_BORDER_CONTRAST, w!("Higher border contrast"))?;
                AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                AppendMenuW(menu, MF_STRING, MENU_HOTKEY, PCWSTR(hotkey_label.as_ptr()))?;
                AppendMenuW(menu, start_flags, MENU_START_WITH_WINDOWS, w!("Start with Windows"))?;
                AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("Exit"))
            }
        });
        match command {
            0 => {}
            MENU_HOTKEY => {
                self.hide("hotkey_dialog");
                app().hotkey_dialog.open();
            }
            MENU_START_WITH_WINDOWS => startup::toggle(),
            MENU_EXIT => {
                self.hide("exit");
                unsafe { PostQuitMessage(0) };
            }
            MENU_BORDER_CONTRAST => {
                let enabled = !higher_border_contrast;
                app().settings.borrow_mut().higher_border_contrast = enabled;
                log_info!("settings: higher_border_contrast={enabled}");
                save_settings();
                if let Err(error) = self.apply_border_color() {
                    log_error!("flyout: {error}");
                    show_error(&error);
                }
            }
            _ if (MENU_THEME_FIRST..MENU_THEME_FIRST + THEME_ITEMS.len()).contains(&command) => {
                let chosen = THEME_ITEMS[command - MENU_THEME_FIRST].0;
                app().settings.borrow_mut().theme = chosen;
                log_info!("settings: theme={chosen:?}");
                save_settings();
                self.on_theme_changed();
            }
            _ if (MENU_POSITION_FIRST..MENU_POSITION_FIRST + POSITION_ITEMS.len()).contains(&command) => {
                let chosen = POSITION_ITEMS[command - MENU_POSITION_FIRST].0;
                app().settings.borrow_mut().open_position = chosen;
                log_info!("settings: open_position={chosen:?}");
                save_settings();
            }
            _ => panic!("Unexpected settings menu command {command}."),
        }
    }

    /// Shows a menu below `button` (in client coordinates), right-aligned
    /// with it, and returns the chosen command, or 0.
    fn track_menu(
        &self,
        owner: MenuButton,
        button: RECT,
        build: impl FnOnce(HMENU) -> windows::core::Result<()>,
    ) -> usize {
        let window = self.window.get();
        let menu = match unsafe { CreatePopupMenu() } {
            Ok(menu) => menu,
            Err(error) => {
                log_error!("flyout: CreatePopupMenu failed: {error}");
                return 0;
            }
        };
        let built = build(menu);
        let top_left = client_to_screen(window, POINT { x: button.left, y: button.top });
        let bottom_right = client_to_screen(window, POINT { x: button.right, y: button.bottom });
        let parameters = TPMPARAMS {
            cbSize: size_of::<TPMPARAMS>() as u32,
            rcExclude: RECT { left: top_left.x, top: top_left.y, right: bottom_right.x, bottom: bottom_right.y },
        };
        // The menu can extend past the list; clicks on it aren't clicks outside.
        chevron::set_flyout_bounds(None);
        let command = match built {
            Ok(()) => unsafe {
                let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTALIGN | TPM_TOPALIGN | TPM_VERTICAL;
                TrackPopupMenuEx(menu, flags.0, bottom_right.x, bottom_right.y, window, Some(&parameters)).0 as usize
            },
            Err(error) => {
                log_error!("flyout: AppendMenuW({owner:?} menu) failed: {error}");
                0
            }
        };
        // Destroying a menu destroys its submenus too.
        if let Err(error) = unsafe { DestroyMenu(menu) } {
            log_warn!("flyout: DestroyMenu failed: {error}");
        }
        if self.is_visible() {
            chevron::set_flyout_bounds(Some(window_rect(window)));
        }
        // A click outside the menu closes it and is then delivered to the
        // list too. If that click was on this button, it's closing the menu,
        // not asking for it again.
        if command == 0 && rect_contains(&parameters.rcExclude, cursor_position()) {
            self.menu_closed_on.set(Some((owner, Instant::now())));
        }
        command
    }

    fn toggle_fold(&self) {
        let open = {
            let mut state = self.state.borrow_mut();
            state.fold_open = !state.fold_open;
            let displayed = state.displayed_count();
            if state.highlighted.is_some_and(|index| index >= displayed) {
                state.highlighted = None;
            }
            state.fold_open
        };
        self.resize_to_content();
        if open {
            // The hidden rows are at the end, right above the button; when
            // the list is at its maximum height, scroll down to them.
            let mut state = self.state.borrow_mut();
            let last = state.rows.len() - 1;
            state.ensure_visible(last);
        }
        self.refresh_hover();
        self.invalidate();
    }

    /// Grows or shrinks the open list to fit its rows, keeping it against the taskbar.
    fn resize_to_content(&self) {
        let bounds = {
            let mut state = self.state.borrow_mut();
            if !state.visible {
                return;
            }
            state.place()
        };
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        let (width, height) = (bounds.right - bounds.left, bounds.bottom - bounds.top);
        if let Err(error) = unsafe { SetWindowPos(self.window.get(), None, bounds.left, bounds.top, width, height, flags) } {
            log_error!("flyout: SetWindowPos(resize) failed: {error}");
        }
        chevron::set_flyout_bounds(Some(bounds));
        self.refresh_hover();
        self.invalidate();
    }

    fn refresh_hover(&self) {
        let cursor = self.cursor_in_client();
        let mut state = self.state.borrow_mut();
        state.hover = cursor.map_or(Hit::Nothing, |point| state.hit_test(point));
    }

    fn drop_pinned(&self, exe_key: &str, slot: usize) {
        let before = {
            let state = self.state.borrow();
            state.rows.get(slot).filter(|_| slot < state.pinned_count).map(|row| row.source.exe_key.clone())
        };
        if before.as_deref() == Some(exe_key) {
            return;
        }
        app().settings.borrow_mut().move_pin(exe_key, before.as_deref());
        self.after_settings_change();
    }

    fn toggle_sort(&self, column: Column) {
        let sort_column = column.sort_column().expect("only sortable headers are clickable");
        {
            let mut settings = app().settings.borrow_mut();
            let descending = settings.sort.column == sort_column && !settings.sort.descending;
            settings.sort = SortSetting { column: sort_column, descending };
        }
        self.after_settings_change();
    }

    fn after_settings_change(&self) {
        save_settings();
        self.rebuild_rows();
        self.invalidate();
    }

    fn on_control_color(&self, dc: HDC) -> LRESULT {
        let state = self.state.borrow();
        let resources = state.resources.as_ref().expect("resources exist once the list is shown");
        unsafe {
            SetTextColor(dc, resources.palette.text);
            SetBkColor(dc, resources.palette.filter_background);
        }
        LRESULT(resources.filter_brush.handle().0 as isize)
    }

    fn on_notify(&self, lparam: LPARAM) -> LRESULT {
        let header = unsafe { &*(lparam.0 as *const NMHDR) };
        if header.hwndFrom == self.tooltip.get() && header.code == TTN_GETDISPINFOW {
            let information = unsafe { &mut *(lparam.0 as *mut NMTTDISPINFOW) };
            let mut state = self.state.borrow_mut();
            information.lpszText = PWSTR(state.tooltip_text.as_mut_ptr());
        }
        LRESULT(0)
    }
}

fn beyond_drag_threshold(start: POINT, point: POINT) -> bool {
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
    (point.x - start.x).abs() > width || (point.y - start.y).abs() > height
}

/// "Class (program.exe)", for logging which window took focus.
fn describe_window(window: HWND) -> String {
    if window.is_invalid() {
        return "none".to_string();
    }
    let mut class_name = [0u16; 256];
    let length = unsafe { GetClassNameW(window, &mut class_name) };
    let class_name = String::from_utf16_lossy(&class_name[..length.max(0) as usize]);
    let program = process_info::executable_path(process_info::process_id_of_window(window))
        .map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default())
        .unwrap_or_else(|error| format!("<{error}>"));
    format!("{program}/{class_name}")
}

fn window_rect(window: HWND) -> RECT {
    let mut rect = RECT::default();
    if let Err(error) = unsafe { GetWindowRect(window, &mut rect) } {
        log_warn!("flyout: GetWindowRect failed: {error}");
    }
    rect
}

fn client_to_screen(window: HWND, point: POINT) -> POINT {
    let mut screen_point = point;
    unsafe {
        let _ = ClientToScreen(window, &mut screen_point);
    }
    screen_point
}

/// Puts a span of `size` between `minimum` and `maximum`, keeping its start
/// on screen when it doesn't fit.
fn clamp_into(start: i32, size: i32, minimum: i32, maximum: i32) -> i32 {
    start.min(maximum - size).max(minimum)
}

/// Appends a submenu whose items are radio choices, with `checked` marked.
fn append_radio_submenu<T: PartialEq>(
    menu: HMENU,
    title: &str,
    first_command: usize,
    items: &[(T, &str)],
    checked: &T,
) -> windows::core::Result<()> {
    let submenu = unsafe { CreatePopupMenu() }?;
    for (index, (_, label)) in items.iter().enumerate() {
        let label = wide(label);
        unsafe { AppendMenuW(submenu, MF_STRING, first_command + index, PCWSTR(label.as_ptr())) }?;
    }
    let checked_index = items.iter().position(|(item, _)| item == checked).expect("every choice is listed");
    let last = first_command + items.len() - 1;
    unsafe {
        CheckMenuRadioItem(submenu, first_command as u32, last as u32, (first_command + checked_index) as u32, MF_BYCOMMAND.0)
    }?;
    let title = wide(title);
    unsafe { AppendMenuW(menu, MF_POPUP, submenu.0 as usize, PCWSTR(title.as_ptr())) }
}

/// The icons the list shows: what's in Windows' overflow, which leaves out
/// icons an app has hidden, ours, those on the taskbar, and those Explorer
/// doesn't display.
fn row_sources(store: &IconStore, outside_overflow: &HashSet<IconKey>) -> Vec<RowSource> {
    let own_process = unsafe { GetCurrentProcessId() };
    store
        .records()
        .iter()
        .filter(|record| {
            !record.hidden && record.process_id != own_process && !outside_overflow.contains(&record.key)
        })
        .map(|record| {
            let (program, exe_key, path_text) = match &record.executable {
                Ok(path) => {
                    let file_name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                    let stem = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
                    (stem, settings::program_key(&file_name), path.display().to_string())
                }
                Err(error) => ("(unknown)".to_string(), String::new(), format!("Couldn't identify the program: {error}")),
            };
            RowSource {
                key: record.key,
                program,
                exe_key,
                path_text,
                tooltip: record.tooltip.clone(),
                sequence: record.sequence,
                clickable: record.callback_message != 0,
            }
        })
        .collect()
}

fn inset(rect: &RECT, x: i32, y: i32) -> RECT {
    RECT { left: rect.left + x, top: rect.top + y, right: rect.right - x, bottom: rect.bottom - y }
}

fn centered(rect: &RECT, width: i32, height: i32) -> RECT {
    let left = rect.left + (rect.right - rect.left - width) / 2;
    let top = rect.top + (rect.bottom - rect.top - height) / 2;
    RECT { left, top, right: left + width, bottom: top + height }
}

fn paint(state: &FlyoutState, store: &IconStore, sort: SortSetting, dc: HDC) {
    let resources = state.resources.as_ref().expect("resources exist while painting");
    let palette = &resources.palette;
    let metrics = &state.metrics;
    let layout = state.layout();
    unsafe { SetBkMode(dc, TRANSPARENT) };
    fill_rect(dc, &layout.client, palette.background);

    // Filter box, drawn as a focused Windows 11 text box.
    fill_round_rect(dc, &layout.filter, metrics.corner_radius, palette.filter_background, Some(palette.filter_border));
    let accent_line = RECT {
        left: layout.filter.left + metrics.corner_radius / 2,
        top: layout.filter.bottom - metrics.accent_line,
        right: layout.filter.right - metrics.corner_radius / 2,
        bottom: layout.filter.bottom,
    };
    fill_rect(dc, &accent_line, palette.accent);
    let search_glyph = RECT { left: layout.filter.right - metrics.filter_glyph_width, ..layout.filter };
    draw_text(dc, GLYPH_SEARCH, &search_glyph, palette.secondary_text, resources.glyph_font.handle(), TEXT_CENTER);

    paint_header(state, resources, &layout, sort, dc);
    paint_rows(state, store, resources, &layout, dc);
    paint_scroll_thumb(state, resources, &layout, dc);
}

fn paint_header(state: &FlyoutState, resources: &Resources, layout: &Layout, sort: SortSetting, dc: HDC) {
    let palette = &resources.palette;
    let metrics = &state.metrics;
    for column in COLUMNS {
        let (left, right) = layout.column_span(column);
        let cell = RECT { left, right, ..layout.header };
        if state.hover == Hit::Header(column) && column.sort_column().is_some() {
            fill_round_rect(dc, &inset(&cell, 0, metrics.row_inset_y), metrics.corner_radius, palette.hover, None);
        }
        let (label, inset) = match column {
            Column::More => {
                let button = centered(&cell, metrics.more_button, metrics.more_button);
                if state.hover == Hit::Header(Column::More) {
                    fill_round_rect(dc, &button, metrics.corner_radius, palette.hover, None);
                }
                draw_text(dc, GLYPH_SETTINGS, &button, palette.secondary_text, resources.glyph_font.handle(), TEXT_CENTER);
                continue;
            }
            Column::Icon => continue,
            Column::Program => ("Program", metrics.program_text_inset),
            Column::Tooltip => ("Tooltip", metrics.cell_padding),
        };
        let text_rect = RECT { left: cell.left + inset, ..cell };
        let font = resources.text_font.handle();
        draw_text(dc, label, &text_rect, palette.secondary_text, font, TEXT_LEFT);
        if column.sort_column() == Some(sort.column) {
            let glyph_left = text_rect.left + text_width(dc, label, font) + metrics.sort_glyph_gap;
            let glyph_rect = RECT { left: glyph_left, right: glyph_left + metrics.sort_glyph_width, ..cell };
            let glyph = if sort.descending { GLYPH_CHEVRON_DOWN } else { GLYPH_CHEVRON_UP };
            draw_text(dc, glyph, &glyph_rect, palette.secondary_text, resources.small_glyph_font.handle(), TEXT_CENTER);
        }
    }
    let separator = RECT {
        left: layout.header.left,
        top: layout.header.bottom - metrics.line,
        right: layout.header.right,
        bottom: layout.header.bottom,
    };
    fill_rect(dc, &separator, palette.separator);
}

fn paint_rows(state: &FlyoutState, store: &IconStore, resources: &Resources, layout: &Layout, dc: HDC) {
    let palette = &resources.palette;
    let metrics = &state.metrics;
    let saved = unsafe { SaveDC(dc) };
    unsafe { IntersectClipRect(dc, layout.list.left, layout.list.top, layout.list.right, layout.list.bottom) };

    if state.rows.is_empty() {
        let message = if state.filter.trim().is_empty() { "No notification icons" } else { "No matches" };
        let rect = RECT { bottom: layout.list.top + metrics.row_height, ..layout.list };
        draw_text(dc, message, &rect, palette.tertiary_text, resources.text_font.handle(), TEXT_CENTER);
    }

    let dragged = state.dragged_exe_key();
    for (index, row) in state.rows.iter().enumerate().take(state.displayed_count()) {
        let rect = state.row_rect(layout, index);
        if rect.bottom <= layout.list.top || rect.top >= layout.list.bottom {
            continue;
        }
        let hovered = matches!(state.hover, Hit::Row { index: hovered, .. } if hovered == index);
        let highlighted = state.highlighted == Some(index);
        let being_dragged = dragged == Some(row.source.exe_key.as_str());
        if hovered || highlighted || being_dragged {
            let background = inset(&rect, metrics.row_inset_x, metrics.row_inset_y);
            fill_round_rect(dc, &background, metrics.corner_radius, palette.hover, None);
        }
        if highlighted {
            let middle = (rect.top + rect.bottom) / 2;
            let pill = RECT {
                left: rect.left + metrics.row_inset_x,
                top: middle - metrics.pill_height / 2,
                right: rect.left + metrics.row_inset_x + metrics.pill_width,
                bottom: middle + metrics.pill_height / 2,
            };
            fill_round_rect(dc, &pill, metrics.pill_width / 2, palette.accent, None);
        }

        let program = state.cell_rect(layout, index, Column::Program);
        let program_text =
            RECT { left: program.left + metrics.program_text_inset, right: program.right - metrics.cell_padding, ..program };
        let (program_color, tooltip_color) = if row.source.clickable {
            (palette.text, palette.secondary_text)
        } else {
            (palette.tertiary_text, palette.tertiary_text)
        };
        draw_text(dc, &row.source.program, &program_text, program_color, resources.text_font.handle(), TEXT_LEFT);

        if let Some(icon) = store.find(row.source.key).and_then(|record| record.icon.as_ref()) {
            let cell = centered(&state.cell_rect(layout, index, Column::Icon), metrics.icon_size, metrics.icon_size);
            if let Err(error) = unsafe {
                DrawIconEx(dc, cell.left, cell.top, icon.handle(), metrics.icon_size, metrics.icon_size, 0, None, DI_NORMAL)
            } {
                log_warn!("flyout: DrawIconEx failed: {error} {}", row.source.key);
            }
        }

        let tooltip = state.cell_rect(layout, index, Column::Tooltip);
        let tooltip_text = RECT { left: tooltip.left + metrics.cell_padding, right: tooltip.right - metrics.cell_padding, ..tooltip };
        draw_text(dc, &row.tooltip_first_line, &tooltip_text, tooltip_color, resources.text_font.handle(), TEXT_LEFT);

        let more_hovered = state.hover == Hit::Row { index, column: Column::More };
        paint_more_button(dc, &state.cell_rect(layout, index, Column::More), more_hovered, metrics, palette);
    }

    for boundary in state.group_boundaries() {
        let y = state.row_rect(layout, boundary).top - metrics.group_gap / 2;
        let separator = RECT {
            left: layout.list.left + metrics.cell_padding,
            top: y,
            right: layout.edges[4] - metrics.cell_padding,
            bottom: y + metrics.line,
        };
        fill_rect(dc, &separator, palette.separator);
    }

    if let Some(slot) = state.drop_slot {
        let y = if slot < state.pinned_count {
            state.row_rect(layout, slot).top
        } else {
            state.row_rect(layout, state.pinned_count - 1).bottom
        };
        let indicator = RECT {
            left: layout.list.left,
            top: y - metrics.accent_line / 2,
            right: layout.edges[4],
            bottom: y - metrics.accent_line / 2 + metrics.accent_line,
        };
        fill_rect(dc, &indicator, palette.accent);
    }

    unsafe {
        let _ = RestoreDC(dc, saved);
    }

    if let Some(fold) = layout.fold {
        let button = inset(&fold, metrics.row_inset_x, 0);
        let fill = if state.hover == Hit::Fold { palette.hover } else { palette.subtle_fill };
        fill_round_rect(dc, &button, metrics.corner_radius, fill, None);
        let glyph = if state.fold_open { GLYPH_CHEVRON_UP } else { GLYPH_CHEVRON_DOWN };
        draw_text(dc, glyph, &button, palette.secondary_text, resources.small_glyph_font.handle(), TEXT_CENTER);
    }
}

/// A vertical "⋮", drawn as three dots so it stays crisp at any DPI.
fn paint_more_button(dc: HDC, cell: &RECT, hovered: bool, metrics: &Metrics, palette: &Palette) {
    if hovered {
        let button = centered(cell, metrics.more_button, metrics.more_button);
        fill_round_rect(dc, &button, metrics.corner_radius, palette.button_hover, None);
    }
    let dot = metrics.dot_size;
    let column_height = 3 * dot + 2 * metrics.dot_gap;
    let dots = centered(cell, dot, column_height);
    for position in 0..3 {
        let top = dots.top + position * (dot + metrics.dot_gap);
        let rect = RECT { left: dots.left, top, right: dots.left + dot, bottom: top + dot };
        fill_round_rect(dc, &rect, dot / 2, palette.secondary_text, None);
    }
}

fn paint_scroll_thumb(state: &FlyoutState, resources: &Resources, layout: &Layout, dc: HDC) {
    let metrics = &state.metrics;
    let content = state.content_height();
    let viewport = layout.list.bottom - layout.list.top;
    if content <= viewport {
        return;
    }
    let thumb_height = (viewport * viewport / content).max(metrics.minimum_thumb);
    let offset = state.scroll * (viewport - thumb_height) / (content - viewport);
    let right = layout.list.right - metrics.thumb_inset;
    let thumb = RECT {
        left: right - metrics.thumb_width,
        top: layout.list.top + offset,
        right,
        bottom: layout.list.top + offset + thumb_height,
    };
    fill_round_rect(dc, &thumb, metrics.thumb_width / 2, resources.palette.scroll_thumb, None);
}

unsafe extern "system" fn window_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let flyout = &app().flyout;
    let point = || point_from_packed(lparam.0 as usize);
    match message {
        WM_PAINT => flyout.on_paint(),
        WM_ERASEBKGND => return LRESULT(1),
        WM_ACTIVATE => {
            if u32::from(low_word(wparam.0)) == WA_INACTIVE {
                flyout.on_deactivated(HWND(lparam.0 as *mut c_void));
            } else {
                flyout.focus_filter();
            }
        }
        WM_MOUSEMOVE => flyout.on_mouse_move(point()),
        WM_MOUSELEAVE => flyout.on_mouse_leave(),
        WM_LBUTTONDOWN => flyout.on_left_button_down(point(), false),
        WM_LBUTTONDBLCLK => flyout.on_left_button_down(point(), true),
        WM_LBUTTONUP => flyout.on_left_button_up(point()),
        WM_RBUTTONDOWN => flyout.on_other_button(point(), true, true),
        WM_RBUTTONUP => flyout.on_other_button(point(), true, false),
        WM_MBUTTONDOWN => flyout.on_other_button(point(), false, true),
        WM_MBUTTONUP => flyout.on_other_button(point(), false, false),
        WM_MOUSEWHEEL => flyout.on_mouse_wheel(i32::from(high_word(wparam.0) as i16)),
        WM_CAPTURECHANGED => flyout.on_capture_changed(HWND(lparam.0 as *mut c_void)),
        WM_COMMAND => {
            if HWND(lparam.0 as *mut c_void) == flyout.edit.get() && u32::from(high_word(wparam.0)) == EN_CHANGE {
                flyout.on_filter_changed();
            }
        }
        WM_CTLCOLOREDIT => return flyout.on_control_color(HDC(wparam.0 as *mut c_void)),
        WM_NOTIFY => return flyout.on_notify(lparam),
        WM_TIMER if wparam.0 == PRUNE_TIMER_ID => flyout.on_prune_timer(),
        // The list is sized explicitly for its monitor whenever it opens.
        WM_DPICHANGED => {}
        CLICKED_OUTSIDE_MESSAGE => flyout.on_click_outside(point()),
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

unsafe extern "system" fn edit_subclass_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    _reference_data: usize,
) -> LRESULT {
    let flyout = &app().flyout;
    match message {
        WM_KEYDOWN if flyout.on_filter_key(VIRTUAL_KEY(wparam.0 as u16)) => return LRESULT(0),
        // Enter and Escape act on key down; swallowing their characters stops the beep.
        WM_CHAR if wparam.0 == 0x0D || wparam.0 == 0x1B => return LRESULT(0),
        // Ctrl+Backspace arrives as DEL; edit controls would insert a box character.
        WM_CHAR if wparam.0 == 0x7F => {
            delete_previous_word(window);
            return LRESULT(0);
        }
        // The context menu key (lParam -1) opens the selected icon's menu, not the edit menu.
        WM_CONTEXTMENU if lparam.0 == -1 => {
            flyout.activate_highlighted(IconEvent::ContextMenuKey);
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

fn delete_previous_word(edit: HWND) {
    let text = utf16(&window_text(edit));
    let (mut start, mut end) = (0u32, 0u32);
    unsafe {
        SendMessageW(
            edit,
            EM_GETSEL,
            Some(WPARAM((&raw mut start) as usize)),
            Some(LPARAM((&raw mut end) as isize)),
        );
    }
    let caret = (end as usize).min(text.len());
    let mut word_start = if start != end { start as usize } else { caret };
    if start == end {
        let is_space = |unit: u16| char::from_u32(u32::from(unit)).is_some_and(char::is_whitespace);
        while word_start > 0 && is_space(text[word_start - 1]) {
            word_start -= 1;
        }
        while word_start > 0 && !is_space(text[word_start - 1]) {
            word_start -= 1;
        }
    }
    let empty = wide("");
    unsafe {
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(word_start)), Some(LPARAM(caret as isize)));
        SendMessageW(edit, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(empty.as_ptr() as isize)));
    }
}
