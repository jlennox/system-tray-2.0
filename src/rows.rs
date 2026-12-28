//! Turns the icons into the list's rows: filtered, pinned programs first in
//! their saved order, then everything else sorted by the chosen column.

use std::cmp::Ordering;

use crate::icon_store::IconKey;
use crate::settings::{Settings, SortColumn, SortSetting};

#[derive(Clone, Debug)]
pub struct RowSource {
    pub key: IconKey,
    /// The .exe name without ".exe".
    pub program: String,
    /// The settings key; empty when the program couldn't be identified.
    pub exe_key: String,
    /// Shown when hovering the program name.
    pub path_text: String,
    pub tooltip: String,
    pub sequence: u64,
    /// False when we never learned where the icon's clicks go.
    pub clickable: bool,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub source: RowSource,
    pub pinned: bool,
    pub hidden: bool,
    pub tooltip_first_line: String,
}

impl Row {
    /// Pinning and hiding are saved per program, so they need its .exe name.
    pub fn can_customize(&self) -> bool {
        !self.source.exe_key.is_empty()
    }
}

/// Pinned rows, then the rest, then the hidden ones.
#[derive(Debug, Default)]
pub struct RowList {
    pub rows: Vec<Row>,
    /// The first `pinned_count` rows are the pinned ones.
    pub pinned_count: usize,
    /// Rows from here on are hidden.
    pub hidden_start: usize,
}

pub fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("")
}

pub fn build(sources: Vec<RowSource>, settings: &Settings, filter: &str) -> RowList {
    let filter = filter.trim().to_lowercase();
    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    let mut hidden = Vec::new();
    for source in sources {
        if !filter.is_empty() && !matches_filter(&source, &filter) {
            continue;
        }
        let pin_order = settings.pin_order(&source.exe_key);
        let is_hidden = settings.is_hidden(&source.exe_key);
        let row = Row {
            tooltip_first_line: first_line(&source.tooltip).to_string(),
            pinned: pin_order.is_some(),
            hidden: is_hidden,
            source,
        };
        match pin_order {
            Some(order) => pinned.push((order, row)),
            None if is_hidden => hidden.push(row),
            None => unpinned.push(row),
        }
    }
    pinned.sort_by(|(left_order, left), (right_order, right)| {
        left_order
            .cmp(right_order)
            .then_with(|| compare_ignoring_case(&left.tooltip_first_line, &right.tooltip_first_line))
            .then(left.source.sequence.cmp(&right.source.sequence))
    });
    unpinned.sort_by(|left, right| compare_unpinned(left, right, settings.sort));
    hidden.sort_by(|left, right| compare_unpinned(left, right, settings.sort));

    let pinned_count = pinned.len();
    let hidden_start = pinned_count + unpinned.len();
    let mut rows: Vec<Row> = pinned.into_iter().map(|(_, row)| row).collect();
    rows.extend(unpinned);
    rows.extend(hidden);
    RowList { rows, pinned_count, hidden_start }
}

fn matches_filter(source: &RowSource, lowercase_filter: &str) -> bool {
    source.program.to_lowercase().contains(lowercase_filter) || source.tooltip.to_lowercase().contains(lowercase_filter)
}

fn compare_ignoring_case(left: &str, right: &str) -> Ordering {
    left.to_lowercase().cmp(&right.to_lowercase())
}

/// Rows without a tooltip always sort after the rest when sorting by tooltip.
fn compare_unpinned(left: &Row, right: &Row, sort: SortSetting) -> Ordering {
    let program = compare_ignoring_case(&left.source.program, &right.source.program);
    let tooltip = compare_ignoring_case(&left.tooltip_first_line, &right.tooltip_first_line);
    let directional = |ordering: Ordering| if sort.descending { ordering.reverse() } else { ordering };
    let ordering = match sort.column {
        SortColumn::Program => directional(program.then(tooltip)),
        SortColumn::Tooltip => {
            let empty_last = left.tooltip_first_line.is_empty().cmp(&right.tooltip_first_line.is_empty());
            empty_last.then(directional(tooltip.then(program)))
        }
    };
    ordering.then(left.source.sequence.cmp(&right.source.sequence))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(sequence: u64, program: &str, tooltip: &str) -> RowSource {
        RowSource {
            key: IconKey::WindowAndId { window: sequence as isize, id: 1 },
            program: program.to_string(),
            exe_key: format!("{}.exe", program.to_lowercase()),
            path_text: format!("C:\\Apps\\{program}.exe"),
            tooltip: tooltip.to_string(),
            sequence,
            clickable: true,
        }
    }

    fn programs(list: &RowList) -> Vec<&str> {
        list.rows.iter().map(|row| row.source.program.as_str()).collect()
    }

    fn sample() -> Vec<RowSource> {
        vec![
            source(0, "steam", "Steam"),
            source(1, "Dropbox", ""),
            source(2, "Everything", "Everything"),
            source(3, "vlc", "VLC media player"),
            source(4, "Ditto", "Ditto\nclipboard"),
        ]
    }

    #[test]
    fn sorts_by_program_ignoring_case() {
        let list = build(sample(), &Settings::default(), "");
        assert_eq!(programs(&list), ["Ditto", "Dropbox", "Everything", "steam", "vlc"]);
        assert_eq!(list.pinned_count, 0);
    }

    #[test]
    fn sorts_descending() {
        let mut settings = Settings::default();
        settings.sort = SortSetting { column: SortColumn::Program, descending: true };
        let list = build(sample(), &settings, "");
        assert_eq!(programs(&list), ["vlc", "steam", "Everything", "Dropbox", "Ditto"]);
    }

    #[test]
    fn sorts_by_tooltip_with_empty_tooltips_last_both_ways() {
        let mut settings = Settings::default();
        settings.sort = SortSetting { column: SortColumn::Tooltip, descending: false };
        assert_eq!(programs(&build(sample(), &settings, "")), ["Ditto", "Everything", "steam", "vlc", "Dropbox"]);
        settings.sort.descending = true;
        assert_eq!(programs(&build(sample(), &settings, "")), ["vlc", "steam", "Everything", "Ditto", "Dropbox"]);
    }

    #[test]
    fn pinned_rows_come_first_in_pin_order_regardless_of_sort() {
        let mut settings = Settings::default();
        settings.set_pinned("vlc.exe", true);
        settings.set_pinned("ditto.exe", true);
        settings.sort = SortSetting { column: SortColumn::Program, descending: true };
        let list = build(sample(), &settings, "");
        assert_eq!(programs(&list), ["vlc", "Ditto", "steam", "Everything", "Dropbox"]);
        assert_eq!(list.pinned_count, 2);
        assert!(list.rows[0].pinned && list.rows[1].pinned && !list.rows[2].pinned);
    }

    #[test]
    fn pinned_programs_that_are_not_running_are_not_shown() {
        let mut settings = Settings::default();
        settings.set_pinned("notrunning.exe", true);
        let list = build(sample(), &settings, "");
        assert_eq!(list.pinned_count, 0);
        assert_eq!(list.rows.len(), 5);
    }

    #[test]
    fn filters_program_and_tooltip_ignoring_case() {
        let list = build(sample(), &Settings::default(), "  MEDIA ");
        assert_eq!(programs(&list), ["vlc"]);
        let list = build(sample(), &Settings::default(), "d");
        assert_eq!(programs(&list), ["Ditto", "Dropbox", "vlc"]);
        let list = build(sample(), &Settings::default(), "clipboard");
        assert_eq!(programs(&list), ["Ditto"]);
    }

    #[test]
    fn first_line_skips_blank_lines() {
        assert_eq!(first_line("\n  \nHello\nWorld"), "Hello");
        assert_eq!(first_line(""), "");
    }

    #[test]
    fn rows_without_a_program_key_cannot_be_customized() {
        let mut unknown = source(9, "(unknown)", "");
        unknown.exe_key.clear();
        let list = build(vec![unknown], &Settings::default(), "");
        assert!(!list.rows[0].can_customize());
    }

    #[test]
    fn hidden_rows_come_last_in_sort_order() {
        let mut settings = Settings::default();
        settings.set_hidden("steam.exe", true);
        settings.set_hidden("ditto.exe", true);
        settings.set_pinned("vlc.exe", true);
        let list = build(sample(), &settings, "");
        assert_eq!(programs(&list), ["vlc", "Dropbox", "Everything", "Ditto", "steam"]);
        assert_eq!(list.pinned_count, 1);
        assert_eq!(list.hidden_start, 3);
        assert!(list.rows[3].hidden && list.rows[4].hidden && !list.rows[2].hidden);
    }

    #[test]
    fn the_filter_applies_to_hidden_rows() {
        let mut settings = Settings::default();
        settings.set_hidden("ditto.exe", true);
        let list = build(sample(), &settings, "clipboard");
        assert_eq!(programs(&list), ["Ditto"]);
        assert_eq!(list.hidden_start, 0);
    }
}
