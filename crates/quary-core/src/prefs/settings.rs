use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::document::{Document, Fields, Migration, Object};
use crate::format::KeywordCase;

/// How tall the grid's rows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    #[default]
    Regular,
}

impl Density {
    pub const ALL: [Density; 2] = [Density::Compact, Density::Regular];

    pub fn label(self) -> &'static str {
        match self {
            Density::Compact => "Compact",
            Density::Regular => "Regular",
        }
    }
}

/// Which colours the windows use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// Follows the system setting.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }
}

/// The colour of what is selected, focused or switched on: the system's, or one of the colours
/// macOS offers for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    /// Follows the system setting.
    #[default]
    System,
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Graphite,
}

impl Accent {
    pub const ALL: [Accent; 9] = [
        Accent::System,
        Accent::Blue,
        Accent::Purple,
        Accent::Pink,
        Accent::Red,
        Accent::Orange,
        Accent::Yellow,
        Accent::Green,
        Accent::Graphite,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Accent::System => "System",
            Accent::Blue => "Blue",
            Accent::Purple => "Purple",
            Accent::Pink => "Pink",
            Accent::Red => "Red",
            Accent::Orange => "Orange",
            Accent::Yellow => "Yellow",
            Accent::Green => "Green",
            Accent::Graphite => "Graphite",
        }
    }
}

/// What the user chooses in Settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Rows a table tab loads per page.
    pub table_page_size: u32,
    /// Rows a query tab keeps per result set before it stops reading.
    pub query_row_cap: u32,
    pub grid_density: Density,
    /// Whether every other row of a grid is shaded.
    pub grid_stripes: bool,
    /// In points, in steps of half a point.
    pub editor_font_size: f32,
    /// How formatting SQL writes keywords.
    pub keyword_case: KeywordCase,
    /// Spaces one press of Tab indents by.
    pub editor_tab_width: u32,
    /// Whether typing an opening bracket or quote also types the closing one.
    pub editor_auto_close: bool,
    pub appearance: Appearance,
    pub accent: Accent,
    /// Command id to shortcut, for the commands whose default shortcut the user replaced.
    pub keymap: BTreeMap<String, String>,
    unknown: Object,
}

impl Settings {
    pub const TABLE_PAGE_SIZE: u32 = 1_000;
    pub const TABLE_PAGE_SIZE_RANGE: (u32, u32) = (10, 100_000);
    pub const QUERY_ROW_CAP: u32 = 100_000;
    pub const QUERY_ROW_CAP_RANGE: (u32, u32) = (100, 10_000_000);
    pub const EDITOR_FONT_SIZE: f32 = 13.0;
    pub const EDITOR_FONT_SIZE_RANGE: (f32, f32) = (8.0, 32.0);
    pub const EDITOR_TAB_WIDTH: u32 = 4;
    pub const EDITOR_TAB_WIDTH_RANGE: (u32, u32) = (1, 8);

    /// Brings every value back into its range, after a change made in code.
    pub fn normalize(&mut self) {
        let (min, max) = Self::TABLE_PAGE_SIZE_RANGE;
        self.table_page_size = self.table_page_size.clamp(min, max);
        let (min, max) = Self::QUERY_ROW_CAP_RANGE;
        self.query_row_cap = self.query_row_cap.clamp(min, max);
        self.editor_font_size = font_size(f64::from(self.editor_font_size));
        let (min, max) = Self::EDITOR_TAB_WIDTH_RANGE;
        self.editor_tab_width = self.editor_tab_width.clamp(min, max);
    }
}

fn font_size(points: f64) -> f32 {
    if points.is_nan() {
        return Settings::EDITOR_FONT_SIZE;
    }
    let (min, max) = Settings::EDITOR_FONT_SIZE_RANGE;
    (((points * 2.0).round() / 2.0) as f32).clamp(min, max)
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            table_page_size: Self::TABLE_PAGE_SIZE,
            query_row_cap: Self::QUERY_ROW_CAP,
            grid_density: Density::default(),
            grid_stripes: true,
            editor_font_size: Self::EDITOR_FONT_SIZE,
            keyword_case: KeywordCase::default(),
            editor_tab_width: Self::EDITOR_TAB_WIDTH,
            editor_auto_close: false,
            appearance: Appearance::default(),
            accent: Accent::default(),
            keymap: BTreeMap::new(),
            unknown: Object::new(),
        }
    }
}

const TABLE_PAGE_SIZE: &str = "table_page_size";
const QUERY_ROW_CAP: &str = "query_row_cap";
const GRID_DENSITY: &str = "grid_density";
const GRID_STRIPES: &str = "grid_stripes";
const EDITOR_FONT_SIZE: &str = "editor_font_size";
const KEYWORD_CASE: &str = "keyword_case";
const EDITOR_TAB_WIDTH: &str = "editor_tab_width";
const EDITOR_AUTO_CLOSE: &str = "editor_auto_close";
const APPEARANCE: &str = "appearance";
const ACCENT: &str = "accent";
const KEYMAP: &str = "keymap";

impl Document for Settings {
    const MIGRATIONS: &'static [Migration] = &[];

    fn from_object(object: Object) -> Self {
        let mut fields = Fields::new(object);
        let (page_min, page_max) = Self::TABLE_PAGE_SIZE_RANGE;
        let (cap_min, cap_max) = Self::QUERY_ROW_CAP_RANGE;
        let (tab_min, tab_max) = Self::EDITOR_TAB_WIDTH_RANGE;
        let defaults = Settings::default();
        Settings {
            table_page_size: fields
                .take_whole(TABLE_PAGE_SIZE, page_min, page_max)
                .unwrap_or(Self::TABLE_PAGE_SIZE),
            query_row_cap: fields
                .take_whole(QUERY_ROW_CAP, cap_min, cap_max)
                .unwrap_or(Self::QUERY_ROW_CAP),
            grid_density: fields.take(GRID_DENSITY).unwrap_or_default(),
            grid_stripes: fields.take(GRID_STRIPES).unwrap_or(defaults.grid_stripes),
            editor_font_size: fields
                .take::<f64>(EDITOR_FONT_SIZE)
                .map_or(Self::EDITOR_FONT_SIZE, font_size),
            keyword_case: fields.take(KEYWORD_CASE).unwrap_or_default(),
            editor_tab_width: fields
                .take_whole(EDITOR_TAB_WIDTH, tab_min, tab_max)
                .unwrap_or(Self::EDITOR_TAB_WIDTH),
            editor_auto_close: fields.take(EDITOR_AUTO_CLOSE).unwrap_or(defaults.editor_auto_close),
            appearance: fields.take(APPEARANCE).unwrap_or_default(),
            accent: fields.take(ACCENT).unwrap_or_default(),
            keymap: fields
                .take_object(KEYMAP)
                .into_iter()
                .filter_map(|(command, shortcut)| match shortcut {
                    Value::String(shortcut) => Some((command, shortcut)),
                    _ => None,
                })
                .collect(),
            unknown: fields.rest(),
        }
    }

    fn to_object(&self) -> Object {
        let mut object = self.unknown.clone();
        let mut put = |key: &str, value: Value| object.insert(key.to_owned(), value);
        put(TABLE_PAGE_SIZE, Value::from(self.table_page_size));
        put(QUERY_ROW_CAP, Value::from(self.query_row_cap));
        put(GRID_DENSITY, name(&self.grid_density));
        put(GRID_STRIPES, Value::from(self.grid_stripes));
        put(EDITOR_FONT_SIZE, Value::from(f64::from(self.editor_font_size)));
        put(KEYWORD_CASE, name(&self.keyword_case));
        put(EDITOR_TAB_WIDTH, Value::from(self.editor_tab_width));
        put(EDITOR_AUTO_CLOSE, Value::from(self.editor_auto_close));
        put(APPEARANCE, name(&self.appearance));
        put(ACCENT, name(&self.accent));
        put(
            KEYMAP,
            Value::Object(
                self.keymap
                    .iter()
                    .map(|(command, shortcut)| (command.clone(), Value::from(shortcut.clone())))
                    .collect(),
            ),
        );
        object
    }
}

fn name(choice: &impl Serialize) -> Value {
    serde_json::to_value(choice).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::document::{decode, encode, encode_onto};
    use super::*;

    fn read(value: Value) -> Settings {
        decode::<Settings>(value.to_string().as_bytes()).unwrap().value
    }

    fn written(settings: &Settings) -> Value {
        serde_json::from_slice(&encode(settings)).unwrap()
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let settings = Settings::default();
        assert_eq!(settings.table_page_size, 1_000);
        assert_eq!(settings.query_row_cap, 100_000);
        assert_eq!(settings.grid_density, Density::Regular);
        assert_eq!(settings.editor_font_size, 13.0);
        assert_eq!(settings.keyword_case, KeywordCase::Upper);
        assert!(settings.grid_stripes);
        assert_eq!(settings.editor_tab_width, 4);
        assert!(!settings.editor_auto_close);
        assert_eq!(settings.appearance, Appearance::System);
        assert_eq!(settings.accent, Accent::System);
        assert!(settings.keymap.is_empty());
    }

    #[test]
    fn the_defaults_are_written_in_full() {
        assert_eq!(
            written(&Settings::default()),
            json!({
                "version": 1,
                "table_page_size": 1000,
                "query_row_cap": 100000,
                "grid_density": "regular",
                "grid_stripes": true,
                "editor_font_size": 13.0,
                "keyword_case": "upper",
                "editor_tab_width": 4,
                "editor_auto_close": false,
                "appearance": "system",
                "accent": "system",
                "keymap": {}
            })
        );
    }

    #[test]
    fn an_empty_document_is_the_defaults() {
        assert_eq!(read(json!({})), Settings::default());
    }

    #[test]
    fn every_setting_round_trips() {
        let mut settings = Settings {
            table_page_size: 250,
            query_row_cap: 5_000,
            grid_density: Density::Compact,
            grid_stripes: false,
            editor_font_size: 15.5,
            keyword_case: KeywordCase::Lower,
            editor_tab_width: 2,
            editor_auto_close: true,
            appearance: Appearance::Dark,
            accent: Accent::Graphite,
            ..Settings::default()
        };
        settings.keymap.insert("query.run".to_owned(), "cmd+enter".to_owned());
        settings.keymap.insert("tab.close".to_owned(), String::new());

        let bytes = encode(&settings);
        let decoded = decode::<Settings>(&bytes).unwrap();

        assert_eq!(decoded.value, settings);
        assert_eq!(decoded.migrated_from, None);
        assert_eq!(encode(&decoded.value), bytes);
    }

    #[test]
    fn unknown_keys_survive_a_round_trip() {
        let stored = json!({
            "version": 1,
            "table_page_size": 500,
            "query_row_cap": 100000,
            "grid_density": "regular",
            "grid_stripes": true,
            "editor_font_size": 13.0,
            "keyword_case": "upper",
            "editor_tab_width": 4,
            "editor_auto_close": false,
            "appearance": "system",
            "accent": "system",
            "keymap": {},
            "telemetry": {"enabled": false, "sample": [1, 2, 3]},
            "added_later": "kept"
        });
        let mut settings = read(stored.clone());
        assert_eq!(settings.table_page_size, 500);
        assert_eq!(written(&settings), stored);

        settings.appearance = Appearance::Light;
        let changed = written(&settings);
        assert_eq!(changed["appearance"], json!("light"));
        assert_eq!(changed["telemetry"], stored["telemetry"]);
        assert_eq!(changed["added_later"], json!("kept"));
    }

    #[test]
    fn a_value_of_the_wrong_type_falls_back_alone() {
        let settings = read(json!({
            "table_page_size": "lots",
            "query_row_cap": 2500,
            "grid_density": 3,
            "grid_stripes": "yes",
            "editor_font_size": "big",
            "editor_tab_width": [],
            "editor_auto_close": 1,
            "accent": 4,
            "appearance": "dark",
            "keymap": ["query.run"]
        }));
        assert_eq!(settings.table_page_size, Settings::TABLE_PAGE_SIZE);
        assert_eq!(settings.query_row_cap, 2_500);
        assert_eq!(settings.grid_density, Density::Regular);
        assert_eq!(settings.editor_font_size, Settings::EDITOR_FONT_SIZE);
        assert!(settings.grid_stripes);
        assert_eq!(settings.editor_tab_width, Settings::EDITOR_TAB_WIDTH);
        assert!(!settings.editor_auto_close);
        assert_eq!(settings.appearance, Appearance::Dark);
        assert_eq!(settings.accent, Accent::System);
        assert!(settings.keymap.is_empty());
    }

    #[test]
    fn an_unknown_choice_falls_back_alone() {
        let settings = read(
            json!({"grid_density": "roomy", "keyword_case": "title", "appearance": "sepia", "table_page_size": 50}),
        );
        assert_eq!(settings.grid_density, Density::Regular);
        assert_eq!(settings.keyword_case, KeywordCase::Upper);
        assert_eq!(settings.appearance, Appearance::System);
        assert_eq!(settings.table_page_size, 50);
    }

    #[test]
    fn every_choice_is_read_back_from_its_own_name() {
        for accent in Accent::ALL {
            assert_eq!(read(json!({"accent": accent.label().to_lowercase()})).accent, accent);
        }
        for appearance in Appearance::ALL {
            let stored = json!({"appearance": appearance.label().to_lowercase()});
            assert_eq!(read(stored).appearance, appearance);
        }
        for density in Density::ALL {
            let stored = json!({"grid_density": density.label().to_lowercase()});
            assert_eq!(read(stored).grid_density, density);
        }
        for (name, case) in ["upper", "lower", "keep"].into_iter().zip(KeywordCase::ALL) {
            assert_eq!(read(json!({"keyword_case": name})).keyword_case, case);
        }
    }

    #[test]
    fn a_value_from_a_newer_version_stays_until_the_setting_changes() {
        let newer = json!({
            "version": 7,
            "table_page_size": {"rows": 500, "adaptive": true},
            "appearance": "sepia",
            "keymap": {"query.run": "cmd+r", "tab.close": ["cmd+w", "ctrl+w"]}
        });
        let decoded = decode::<Settings>(newer.to_string().as_bytes()).unwrap();
        let mut settings = decoded.value;
        assert_eq!(settings.appearance, Appearance::System);

        settings.query_row_cap = 5_000;
        settings.keymap.insert("query.run".to_owned(), "cmd+e".to_owned());
        let (bytes, stored) = encode_onto(&settings, &decoded.stored);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({
                "version": 7,
                "table_page_size": {"rows": 500, "adaptive": true},
                "query_row_cap": 5000,
                "appearance": "sepia",
                "keymap": {"query.run": "cmd+e", "tab.close": ["cmd+w", "ctrl+w"]}
            })
        );

        settings.appearance = Appearance::Dark;
        let (bytes, stored) = encode_onto(&settings, &stored);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["appearance"],
            json!("dark")
        );

        settings.appearance = Appearance::System;
        let (bytes, _) = encode_onto(&settings, &stored);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["appearance"],
            json!("system")
        );
    }

    #[test]
    fn a_keymap_entry_that_is_not_text_is_dropped_alone() {
        let settings = read(json!({"keymap": {"query.run": "cmd+r", "tab.close": 7, "tab.new": null}}));
        assert_eq!(
            settings.keymap,
            BTreeMap::from([("query.run".to_owned(), "cmd+r".to_owned())])
        );
    }

    #[test]
    fn numbers_out_of_range_are_clamped() {
        let low =
            read(json!({"table_page_size": 0, "query_row_cap": -20, "editor_font_size": 1, "editor_tab_width": 0}));
        assert_eq!(low.editor_tab_width, 1);
        assert_eq!(low.table_page_size, 10);
        assert_eq!(low.query_row_cap, 100);
        assert_eq!(low.editor_font_size, 8.0);

        let high = read(
            json!({"table_page_size": 5e9, "query_row_cap": 99999999999u64, "editor_font_size": 400, "editor_tab_width": 40}),
        );
        assert_eq!(high.editor_tab_width, 8);
        assert_eq!(high.table_page_size, 100_000);
        assert_eq!(high.query_row_cap, 10_000_000);
        assert_eq!(high.editor_font_size, 32.0);
    }

    #[test]
    fn fractions_are_rounded() {
        let settings = read(json!({"table_page_size": 250.4, "editor_font_size": 13.3}));
        assert_eq!(settings.table_page_size, 250);
        assert_eq!(settings.editor_font_size, 13.5);
    }

    #[test]
    fn normalize_clamps_values_set_in_code() {
        let mut settings = Settings {
            table_page_size: 1,
            query_row_cap: u32::MAX,
            editor_font_size: f32::NAN,
            editor_tab_width: 99,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.table_page_size, 10);
        assert_eq!(settings.query_row_cap, 10_000_000);
        assert_eq!(settings.editor_font_size, Settings::EDITOR_FONT_SIZE);
        assert_eq!(settings.editor_tab_width, 8);

        settings.editor_font_size = 99.0;
        settings.normalize();
        assert_eq!(settings.editor_font_size, 32.0);
    }
}
