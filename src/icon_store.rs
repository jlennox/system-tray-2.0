//! Every notification icon we've seen go past, rebuilt from the
//! `Shell_NotifyIcon` calls the tray observer reports.

use std::fmt;
use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::NOTIFYICONIDENTIFIER;
use windows::Win32::UI::WindowsAndMessaging::{HICON, IsWindow};
use windows::core::GUID;

use crate::gdi::OwnedIcon;
use crate::icon_events::IconTarget;
use crate::process_info;
use crate::tray_protocol::{
    FLAG_GUID, FLAG_ICON, FLAG_MESSAGE, FLAG_STATE, FLAG_TIP, NOTIFY_ADD, NOTIFY_DELETE, NOTIFY_MODIFY,
    NOTIFY_SET_FOCUS, NOTIFY_SET_VERSION, NotifyIconData32, STATE_HIDDEN,
};
use crate::win::{handle_from_u32, string_from_wide};

/// How Windows identifies an icon: by GUID when the app supplies one,
/// otherwise by its window and ID.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IconKey {
    Guid(u128),
    WindowAndId { window: isize, id: u32 },
}

impl IconKey {
    fn of(data: &NotifyIconData32) -> Self {
        if data.flags & FLAG_GUID != 0 {
            Self::Guid(data.guid_item.to_u128())
        } else {
            Self::WindowAndId { window: handle_from_u32(data.window) as isize, id: data.id }
        }
    }
}

impl fmt::Display for IconKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Guid(guid) => write!(formatter, "guid={:?}", GUID::from_u128(*guid)),
            Self::WindowAndId { window, id } => write!(formatter, "window={window:#x} id={id}"),
        }
    }
}

pub struct TrayIconRecord {
    pub key: IconKey,
    pub window: HWND,
    pub id: u32,
    pub callback_message: u32,
    pub icon: Option<OwnedIcon>,
    pub tooltip: String,
    pub version: u32,
    pub hidden: bool,
    pub process_id: u32,
    pub executable: Result<PathBuf, String>,
    /// When the icon was first seen; the last tie-breaker so ordering is stable.
    pub sequence: u64,
}

impl TrayIconRecord {
    fn new(key: IconKey, sequence: u64) -> Self {
        Self {
            key,
            window: HWND::default(),
            id: 0,
            callback_message: 0,
            icon: None,
            tooltip: String::new(),
            version: 0,
            hidden: false,
            process_id: 0,
            executable: Err("the icon's window isn't known yet".to_string()),
            sequence,
        }
    }

    pub fn target(&self) -> IconTarget {
        IconTarget {
            window: self.window,
            id: self.id,
            callback_message: self.callback_message,
            version: self.version,
            process_id: self.process_id,
        }
    }

    /// How Shell_NotifyIconGetRect and friends identify this icon.
    pub fn identifier(&self) -> NOTIFYICONIDENTIFIER {
        let guid = match self.key {
            IconKey::Guid(value) => GUID::from_u128(value),
            IconKey::WindowAndId { .. } => GUID::zeroed(),
        };
        NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.window,
            uID: self.id,
            guidItem: guid,
        }
    }

    pub fn describe(&self) -> String {
        let program = match &self.executable {
            Ok(path) => format!("\"{}\"", path.display()),
            Err(error) => format!("<{error}>"),
        };
        format!(
            "{} process={} exe={program} callback={:#x} version={} hidden={} tooltip={:?}",
            self.key, self.process_id, self.callback_message, self.version, self.hidden, self.tooltip
        )
    }

    fn update(&mut self, data: &NotifyIconData32, icon: Option<OwnedIcon>) {
        let window = HWND(handle_from_u32(data.window));
        if !window.is_invalid() && window != self.window {
            self.window = window;
            self.process_id = process_info::process_id_of_window(window);
            self.executable = process_info::executable_path(self.process_id);
        }
        self.id = data.id;
        if data.flags & FLAG_MESSAGE != 0 {
            self.callback_message = data.callback_message;
        }
        if data.flags & FLAG_ICON != 0 {
            self.icon = icon;
        }
        if data.flags & FLAG_TIP != 0 {
            self.tooltip = string_from_wide(&data.tip);
        }
        if data.flags & FLAG_STATE != 0 && data.state_mask & STATE_HIDDEN != 0 {
            self.hidden = data.state & STATE_HIDDEN != 0;
        }
    }
}

/// Copies the icon a `Shell_NotifyIcon` call passed. This has to happen
/// before the call returns: apps often destroy the icon right after.
pub fn copy_icon(handle: u32) -> Option<OwnedIcon> {
    let icon = HICON(handle_from_u32(handle));
    if icon.is_invalid() {
        return None;
    }
    match OwnedIcon::copy_of(icon) {
        Ok(copy) => Some(copy),
        Err(error) => {
            log_warn!("icon: image copy failed: {error}");
            None
        }
    }
}

#[derive(Default)]
pub struct IconStore {
    records: Vec<TrayIconRecord>,
    next_sequence: u64,
}

impl IconStore {
    pub fn records(&self) -> &[TrayIconRecord] {
        &self.records
    }

    pub fn find(&self, key: IconKey) -> Option<&TrayIconRecord> {
        self.records.iter().find(|record| record.key == key)
    }

    fn index_of(&self, key: IconKey) -> Option<usize> {
        self.records.iter().position(|record| record.key == key)
    }

    /// Applies one NIM_* message. `icon` is the [`copy_icon`] of `data.icon`
    /// when `data` has FLAG_ICON. Returns whether anything visible changed.
    pub fn apply(&mut self, message: u32, data: &NotifyIconData32, icon: Option<OwnedIcon>) -> bool {
        let key = IconKey::of(data);
        match message {
            NOTIFY_ADD => {
                let sequence = match self.index_of(key) {
                    Some(index) => self.records.remove(index).sequence,
                    None => self.take_sequence(),
                };
                let record = self.insert(key, sequence, data, icon);
                log_info!("icon: added {}", record.describe());
                true
            }
            NOTIFY_MODIFY => {
                match self.index_of(key) {
                    Some(index) => self.records[index].update(data, icon),
                    None => {
                        // We missed the add (the app ignored TaskbarCreated, or
                        // added it before Explorer's taskbar was hooked). Track it from here.
                        let sequence = self.take_sequence();
                        let record = self.insert(key, sequence, data, icon);
                        log_warn!("icon: added by modify {}", record.describe());
                    }
                }
                true
            }
            NOTIFY_DELETE => match self.index_of(key) {
                Some(index) => {
                    let record = self.records.remove(index);
                    log_info!("icon: removed {}", record.describe());
                    true
                }
                None => false,
            },
            NOTIFY_SET_VERSION => {
                match self.index_of(key) {
                    Some(index) => self.records[index].version = data.timeout_or_version,
                    None => log_warn!("icon: NIM_SETVERSION ignored reason=unknown_icon {key}"),
                }
                false
            }
            NOTIFY_SET_FOCUS => false,
            other => {
                log_warn!("icon: message ignored reason=unknown message={other} {key}");
                false
            }
        }
    }

    /// Drops icons whose window is gone, such as when an app crashed
    /// without removing its icon.
    pub fn prune_dead_windows(&mut self) -> bool {
        let before = self.records.len();
        self.records.retain(|record| {
            let alive = unsafe { IsWindow(Some(record.window)) }.as_bool();
            if !alive {
                log_info!("icon: pruned reason=window_gone {}", record.describe());
            }
            alive
        });
        self.records.len() != before
    }

    fn take_sequence(&mut self) -> u64 {
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        sequence
    }

    fn insert(
        &mut self,
        key: IconKey,
        sequence: u64,
        data: &NotifyIconData32,
        icon: Option<OwnedIcon>,
    ) -> &TrayIconRecord {
        let mut record = TrayIconRecord::new(key, sequence);
        record.update(data, icon);
        self.records.push(record);
        self.records.last().expect("a record was just pushed")
    }
}
