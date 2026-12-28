//! Saved settings. Per-program settings are keyed by the lowercase .exe file
//! name, not the full path, because updates often change the path.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::win::{AppResult, Context};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortColumn {
    #[default]
    Program,
    Tooltip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SortSetting {
    pub column: SortColumn,
    #[serde(default)]
    pub descending: bool,
}

/// The list's colors. Automatic follows the Windows mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThemeSetting {
    Light,
    Dark,
    #[default]
    Automatic,
}

/// Where the list opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpenPosition {
    /// Centered on the clicked icon (or ours), against the taskbar.
    #[default]
    Tray,
    Cursor,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Hotkey {
    /// The virtual-key code.
    pub key: u16,
    #[serde(default, skip_serializing_if = "is_false")]
    pub control: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub alt: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shift: bool,
    /// Where the hotkey opens the list; None uses the general setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_position: Option<OpenPosition>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProgramSettings {
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// Position among the pinned programs. Present exactly when pinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_order: Option<u32>,
    /// Listed under the fold at the bottom. Never together with pinned.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl ProgramSettings {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub sort: SortSetting,
    #[serde(default, skip_serializing_if = "is_default")]
    pub theme: ThemeSetting,
    #[serde(default, skip_serializing_if = "is_default")]
    pub open_position: OpenPosition,
    /// Gives the list's border a color that stands out from what's behind it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub higher_border_contrast: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<Hotkey>,
    #[serde(default, rename = "settings")]
    programs: BTreeMap<String, ProgramSettings>,
}

/// The settings key for a program: its .exe file name, lowercase.
pub fn program_key(file_name: &str) -> String {
    file_name.to_lowercase()
}

pub fn default_path() -> AppResult<PathBuf> {
    let app_data = std::env::var_os("APPDATA").ok_or("The APPDATA environment variable isn't set.")?;
    Ok(PathBuf::from(app_data).join("system-tray-2").join("settings.json"))
}

impl Settings {
    /// A missing file means defaults; a file we can't understand is an error.
    pub fn load(path: &Path) -> AppResult<Self> {
        match fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text).map_err(|error| format!("{}: {error}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("Couldn't read {}: {error}", path.display())),
        }
    }

    pub fn from_json(text: &str) -> AppResult<Self> {
        let mut settings: Self = serde_json::from_str(text).context("Invalid settings JSON")?;
        let mut programs = BTreeMap::new();
        for (key, program) in std::mem::take(&mut settings.programs) {
            let normalized = program_key(&key);
            if programs.insert(normalized.clone(), program).is_some() {
                return Err(format!("\"{key}\" appears more than once (keys ignore case)."));
            }
        }
        settings.programs = programs;
        settings.validate()?;
        Ok(settings)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("settings always serialize")
    }

    /// Writes to a temporary file first so a crash can't leave half a file.
    pub fn save(&self, path: &Path) -> AppResult<()> {
        let directory = path.parent().ok_or_else(|| format!("{} has no parent directory.", path.display()))?;
        fs::create_dir_all(directory).context(&format!("Couldn't create {}", directory.display()))?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, self.to_json()).context(&format!("Couldn't write {}", temporary.display()))?;
        fs::rename(&temporary, path).context(&format!("Couldn't replace {}", path.display()))
    }

    fn validate(&self) -> AppResult<()> {
        if self.hotkey.is_some_and(|hotkey| hotkey.key == 0) {
            return Err("\"hotkey\": \"key\" must be a virtual-key code, not 0.".to_string());
        }
        let mut orders = HashSet::new();
        for (key, program) in &self.programs {
            if program.pinned != program.pin_order.is_some() {
                return Err(format!("\"{key}\": \"pinned\" and \"pinOrder\" must be set together."));
            }
            if program.pinned && program.hidden {
                return Err(format!("\"{key}\": a program can't be both pinned and hidden."));
            }
            if let Some(order) = program.pin_order
                && !orders.insert(order)
            {
                return Err(format!("\"{key}\": pinOrder {order} is used more than once."));
            }
        }
        Ok(())
    }

    pub fn pin_order(&self, key: &str) -> Option<u32> {
        self.programs.get(key).and_then(|program| program.pin_order)
    }

    pub fn is_hidden(&self, key: &str) -> bool {
        self.programs.get(key).is_some_and(|program| program.hidden)
    }

    /// Pinning a hidden program unhides it.
    pub fn set_pinned(&mut self, key: &str, pinned: bool) {
        assert!(!key.is_empty(), "a program needs a key to be pinned");
        if pinned && let Some(program) = self.programs.get_mut(key) {
            program.hidden = false;
        }
        let mut order = self.pinned_in_order();
        let position = order.iter().position(|pinned_key| pinned_key == key);
        match (pinned, position) {
            (true, None) => order.push(key.to_string()),
            (false, Some(index)) => {
                order.remove(index);
                let program = self.programs.get_mut(key).expect("a pinned program has settings");
                program.pinned = false;
                program.pin_order = None;
            }
            _ => {}
        }
        self.renumber(&order);
    }

    /// Hiding a pinned program unpins it.
    pub fn set_hidden(&mut self, key: &str, hidden: bool) {
        assert!(!key.is_empty(), "a program needs a key to be hidden");
        if hidden {
            self.set_pinned(key, false);
            self.programs.entry(key.to_string()).or_default().hidden = true;
        } else if let Some(program) = self.programs.get_mut(key) {
            program.hidden = false;
        }
        self.programs.retain(|_, program| !program.is_default());
    }

    /// Moves a pinned program so it sits just before `before`, or last when
    /// `before` is None. Pinned programs that aren't running keep their place
    /// relative to the others.
    pub fn move_pin(&mut self, key: &str, before: Option<&str>) {
        let mut order = self.pinned_in_order();
        let from = order.iter().position(|pinned_key| pinned_key == key).expect("only pinned programs move");
        let moved = order.remove(from);
        let to = match before {
            Some(before) => order.iter().position(|pinned_key| pinned_key == before).expect("the target is pinned"),
            None => order.len(),
        };
        order.insert(to, moved);
        self.renumber(&order);
    }

    fn pinned_in_order(&self) -> Vec<String> {
        let mut pinned: Vec<(u32, &String)> = self
            .programs
            .iter()
            .filter_map(|(key, program)| program.pin_order.map(|order| (order, key)))
            .collect();
        pinned.sort();
        pinned.into_iter().map(|(_, key)| key.clone()).collect()
    }

    fn renumber(&mut self, order: &[String]) {
        for (index, key) in order.iter().enumerate() {
            let program = self.programs.entry(key.clone()).or_default();
            program.pinned = true;
            program.pin_order = Some(index as u32);
        }
        self.programs.retain(|_, program| !program.is_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pinned_keys(settings: &Settings) -> Vec<String> {
        settings.pinned_in_order()
    }

    #[test]
    fn pins_append_in_order() {
        let mut settings = Settings::default();
        settings.set_pinned("a.exe", true);
        settings.set_pinned("b.exe", true);
        settings.set_pinned("c.exe", true);
        assert_eq!(pinned_keys(&settings), ["a.exe", "b.exe", "c.exe"]);
        assert_eq!(settings.pin_order("b.exe"), Some(1));
    }

    #[test]
    fn pinning_twice_keeps_the_position() {
        let mut settings = Settings::default();
        settings.set_pinned("a.exe", true);
        settings.set_pinned("b.exe", true);
        settings.set_pinned("a.exe", true);
        assert_eq!(pinned_keys(&settings), ["a.exe", "b.exe"]);
    }

    #[test]
    fn unpinning_removes_the_entry_and_renumbers() {
        let mut settings = Settings::default();
        settings.set_pinned("a.exe", true);
        settings.set_pinned("b.exe", true);
        settings.set_pinned("a.exe", false);
        assert_eq!(pinned_keys(&settings), ["b.exe"]);
        assert_eq!(settings.pin_order("b.exe"), Some(0));
        assert!(!settings.programs.contains_key("a.exe"));
    }

    #[test]
    fn move_pin_before_and_to_the_end() {
        let mut settings = Settings::default();
        for key in ["a.exe", "b.exe", "c.exe", "d.exe"] {
            settings.set_pinned(key, true);
        }
        settings.move_pin("d.exe", Some("b.exe"));
        assert_eq!(pinned_keys(&settings), ["a.exe", "d.exe", "b.exe", "c.exe"]);
        settings.move_pin("a.exe", None);
        assert_eq!(pinned_keys(&settings), ["d.exe", "b.exe", "c.exe", "a.exe"]);
        settings.move_pin("c.exe", Some("d.exe"));
        assert_eq!(pinned_keys(&settings), ["c.exe", "d.exe", "b.exe", "a.exe"]);
    }

    #[test]
    fn json_uses_the_documented_shape() {
        let mut settings = Settings::default();
        settings.set_pinned("foo.exe", true);
        settings.sort = SortSetting { column: SortColumn::Tooltip, descending: true };
        let value: serde_json::Value = serde_json::from_str(&settings.to_json()).expect("valid JSON");
        assert_eq!(
            value,
            serde_json::json!({
                "sort": { "column": "tooltip", "descending": true },
                "settings": { "foo.exe": { "pinned": true, "pinOrder": 0 } }
            })
        );
        assert_eq!(Settings::from_json(&settings.to_json()).expect("round trips"), settings);
    }

    #[test]
    fn keys_are_case_insensitive() {
        let settings =
            Settings::from_json(r#"{ "settings": { "Foo.EXE": { "pinned": true, "pinOrder": 0 } } }"#).expect("valid");
        assert_eq!(settings.pin_order("foo.exe"), Some(0));
        let duplicate = r#"{ "settings": { "a.exe": { "pinned": true, "pinOrder": 0 }, "A.exe": { "pinned": true, "pinOrder": 1 } } }"#;
        assert!(Settings::from_json(duplicate).is_err());
    }

    #[test]
    fn invalid_files_fail_loudly() {
        assert!(Settings::from_json(r#"{ "settings": { "a.exe": { "pinned": true } } }"#).is_err());
        assert!(Settings::from_json(r#"{ "settings": { "a.exe": { "pinOrder": 0 } } }"#).is_err());
        let reused = r#"{ "settings": { "a.exe": { "pinned": true, "pinOrder": 0 }, "b.exe": { "pinned": true, "pinOrder": 0 } } }"#;
        assert!(Settings::from_json(reused).is_err());
        assert!(Settings::from_json(r#"{ "sortt": {} }"#).is_err());
        let both = r#"{ "settings": { "a.exe": { "pinned": true, "pinOrder": 0, "hidden": true } } }"#;
        assert!(Settings::from_json(both).is_err());
    }

    #[test]
    fn hiding_unpins_and_renumbers_the_rest() {
        let mut settings = Settings::default();
        for key in ["a.exe", "b.exe", "c.exe"] {
            settings.set_pinned(key, true);
        }
        settings.set_hidden("a.exe", true);
        assert!(settings.is_hidden("a.exe"));
        assert_eq!(settings.pin_order("a.exe"), None);
        assert_eq!(pinned_keys(&settings), ["b.exe", "c.exe"]);
        assert_eq!(settings.pin_order("b.exe"), Some(0));
    }

    #[test]
    fn pinning_unhides() {
        let mut settings = Settings::default();
        settings.set_hidden("a.exe", true);
        settings.set_pinned("a.exe", true);
        assert!(!settings.is_hidden("a.exe"));
        assert_eq!(settings.pin_order("a.exe"), Some(0));
    }

    #[test]
    fn unhiding_removes_the_entry() {
        let mut settings = Settings::default();
        settings.set_hidden("a.exe", true);
        let value: serde_json::Value = serde_json::from_str(&settings.to_json()).expect("valid JSON");
        assert_eq!(value["settings"], serde_json::json!({ "a.exe": { "hidden": true } }));
        settings.set_hidden("a.exe", false);
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn appearance_and_hotkey_round_trip() {
        let mut settings = Settings::default();
        settings.theme = ThemeSetting::Dark;
        settings.open_position = OpenPosition::Center;
        settings.higher_border_contrast = true;
        settings.hotkey =
            Some(Hotkey { key: 0x54, control: true, alt: false, shift: true, open_position: Some(OpenPosition::Cursor) });
        let value: serde_json::Value = serde_json::from_str(&settings.to_json()).expect("valid JSON");
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["openPosition"], "center");
        assert_eq!(value["higherBorderContrast"], true);
        assert_eq!(
            value["hotkey"],
            serde_json::json!({ "key": 0x54, "control": true, "shift": true, "openPosition": "cursor" })
        );
        assert_eq!(Settings::from_json(&settings.to_json()).expect("round trips"), settings);
        assert!(Settings::from_json(r#"{ "hotkey": { "key": 0 } }"#).is_err());
    }

    #[test]
    fn empty_file_object_means_defaults() {
        assert_eq!(Settings::from_json("{}").expect("valid"), Settings::default());
    }
}
