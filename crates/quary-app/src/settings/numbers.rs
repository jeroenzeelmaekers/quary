//! The settings that are numbers: what each is called, what it allows, and how a typed one is
//! read.

use std::borrow::Cow;

use quary_core::prefs::Settings;
use rune_kit::{CodecDraft, FixedDecimalCodec, NumberFieldCodec, NumberFieldState};

use super::SettingsWindow;

/// What people write between the thousands.
const SEPARATORS: [char; 7] = [',', '.', ' ', '\u{a0}', '\u{202f}', '\'', '’'];

/// A setting that is a number.
pub struct Number {
    pub key: &'static str,
    pub label: &'static str,
    pub hint: Option<&'static str>,
    pub unit: &'static str,
    /// The unit in full, for VoiceOver.
    pub unit_name: &'static str,
    pub typed: Typed,
    pub get: fn(&Settings) -> f64,
    pub set: fn(&mut Settings, f64),
    pub state: fn(&SettingsWindow) -> &NumberFieldState,
    pub state_mut: fn(&mut SettingsWindow) -> &mut NumberFieldState,
}

pub static FONT_SIZE: Number = Number {
    key: "settings-font-size",
    label: "Font size",
    hint: None,
    unit: "pt",
    unit_name: "points",
    typed: Typed::tenths(Settings::EDITOR_FONT_SIZE_RANGE, 0.5),
    get: |settings| f64::from(settings.editor_font_size),
    set: |settings, points| settings.editor_font_size = points as f32,
    state: |window| &window.font_size,
    state_mut: |window| &mut window.font_size,
};

pub static TAB_WIDTH: Number = Number {
    key: "settings-tab-width",
    label: "Tab width",
    hint: Some("How far one press of Tab indents."),
    unit: "spaces",
    unit_name: "spaces",
    typed: Typed::whole(Settings::EDITOR_TAB_WIDTH_RANGE, 1),
    get: |settings| f64::from(settings.editor_tab_width),
    set: |settings, spaces| settings.editor_tab_width = spaces as u32,
    state: |window| &window.tab_width,
    state_mut: |window| &mut window.tab_width,
};

pub static PAGE_SIZE: Number = Number {
    key: "settings-page-size",
    label: "Rows per page",
    hint: Some("For tables opened from now on. A table tab's own choice is in its bottom bar."),
    unit: "rows",
    unit_name: "rows",
    typed: Typed::whole(Settings::TABLE_PAGE_SIZE_RANGE, 100),
    get: |settings| f64::from(settings.table_page_size),
    set: |settings, rows| settings.table_page_size = rows as u32,
    state: |window| &window.page_size,
    state_mut: |window| &mut window.page_size,
};

pub static ROW_CAP: Number = Number {
    key: "settings-row-cap",
    label: "Rows per query result",
    hint: Some("A query stops reading a result set after this many rows, from its next run."),
    unit: "rows",
    unit_name: "rows",
    typed: Typed::whole(Settings::QUERY_ROW_CAP_RANGE, 10_000),
    get: |settings| f64::from(settings.query_row_cap),
    set: |settings, rows| settings.query_row_cap = rows as u32,
    state: |window| &window.row_cap,
    state_mut: |window| &mut window.row_cap,
};

pub static ALL: [&Number; 4] = [&FONT_SIZE, &TAB_WIDTH, &PAGE_SIZE, &ROW_CAP];

/// Reads a typed number. In a whole number a comma, a point, a space or an apostrophe before each
/// three digits groups them; where there are decimals a comma and a point both start those.
///
/// A number counts once it is committed, not while it is typed, so a draft is never more than
/// [`CodecDraft::Intermediate`] and what turns out to be no number gives way to the stored one
/// instead of to the part of it that read as a number.
#[derive(Clone, Copy)]
pub struct Typed(FixedDecimalCodec);

impl Typed {
    const fn whole((min, max): (u32, u32), step: u32) -> Typed {
        Typed(
            FixedDecimalCodec::new(0)
                .min_scaled(min as i128)
                .max_scaled(max as i128)
                .step_scaled(step as i128)
                .allow_empty(false),
        )
    }

    const fn tenths((min, max): (f32, f32), step: f32) -> Typed {
        Typed(
            FixedDecimalCodec::new(1)
                .min_scaled((min * 10.0) as i128)
                .max_scaled((max * 10.0) as i128)
                .step_scaled((step * 10.0) as i128)
                .allow_empty(false)
                .alternate_decimal_separator(','),
        )
    }

    fn read<'a>(&self, text: &'a str) -> Option<Cow<'a, str>> {
        if self.0.scale() == 0 {
            ungrouped(text)
        } else {
            Some(Cow::Borrowed(text))
        }
    }
}

/// `text` without what groups its digits, or none when they are not in groups of three.
fn ungrouped(text: &str) -> Option<Cow<'_, str>> {
    let text = text.trim();
    let Some(separator) = text.chars().find(|c| SEPARATORS.contains(c)) else {
        return Some(Cow::Borrowed(text));
    };
    let mut groups = text.split(separator);
    let mut number = groups.next()?.to_owned();
    if !(1..=3).contains(&number.trim_start_matches(['+', '-']).len()) {
        return None;
    }
    for group in groups {
        if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        number.push_str(group);
    }
    Some(Cow::Owned(number))
}

/// Whether more typing can make `text` a grouped number.
fn may_become_a_number(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-') || SEPARATORS.contains(&c))
}

impl NumberFieldCodec for Typed {
    fn parse_draft(&self, text: &str) -> CodecDraft {
        match self.read(text).map(|number| self.0.parse_draft(&number)) {
            Some(CodecDraft::Valid(_)) => CodecDraft::Intermediate,
            Some(draft) => draft,
            None if may_become_a_number(text) => CodecDraft::Intermediate,
            None => CodecDraft::Invalid,
        }
    }

    fn commit(&self, text: &str, previous: Option<&str>) -> Option<String> {
        match self.read(text) {
            Some(number) => self.0.commit(&number, previous),
            None => previous.map(str::to_owned),
        }
    }

    fn step(&self, current: Option<&str>, steps: i64) -> Option<String> {
        self.0.step(current, steps)
    }

    fn allow_empty(&self) -> bool {
        NumberFieldCodec::allow_empty(&self.0)
    }

    fn page_steps(&self) -> i64 {
        NumberFieldCodec::page_steps(&self.0)
    }

    fn at_min(&self, current: Option<&str>) -> bool {
        self.0.at_min(current)
    }

    fn at_max(&self, current: Option<&str>) -> bool {
        self.0.at_max(current)
    }

    fn to_f64(&self, text: &str) -> Option<f64> {
        self.0.to_f64(text)
    }

    fn range_f64(&self) -> Option<(f64, f64)> {
        self.0.range_f64()
    }

    fn step_f64(&self) -> Option<f64> {
        self.0.step_f64()
    }

    fn from_f64(&self, value: f64) -> Option<String> {
        self.0.from_f64(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn committed(number: &Number, text: &str) -> Option<String> {
        number.typed.commit(text, Some("250"))
    }

    #[test]
    fn whole_numbers_are_read_with_their_thousands_grouped_in_any_way() {
        for (text, expected) in [
            ("2000", "2000"),
            ("10,000", "10000"),
            ("100,000", "100000"),
            ("2.000", "2000"),
            ("50.000", "50000"),
            ("50 000", "50000"),
            ("50\u{202f}000", "50000"),
            ("50'000", "50000"),
            (" 2,000 ", "2000"),
        ] {
            assert_eq!(committed(&PAGE_SIZE, text).as_deref(), Some(expected), "{text}");
        }
        assert_eq!(committed(&ROW_CAP, "1,000,000").as_deref(), Some("1000000"));
    }

    #[test]
    fn a_number_outside_the_range_becomes_the_nearest_one_in_it() {
        assert_eq!(committed(&PAGE_SIZE, "1,000,000").as_deref(), Some("100000"));
        assert_eq!(committed(&PAGE_SIZE, "5").as_deref(), Some("10"));
        assert_eq!(committed(&PAGE_SIZE, "-2,000").as_deref(), Some("10"));
        assert_eq!(FONT_SIZE.typed.commit("99", Some("13")).as_deref(), Some("32"));
    }

    #[test]
    fn what_is_no_number_leaves_the_one_before() {
        for text in [
            "", "abc", "1.5", "10,00", "1,0000", "1000,000", "2,000.5", ",000", "2,", "12 rows",
        ] {
            assert_eq!(committed(&PAGE_SIZE, text).as_deref(), Some("250"), "{text:?}");
        }
    }

    #[test]
    fn a_comma_and_a_point_both_start_the_decimals_of_a_font_size() {
        for text in ["14,5", "14.5"] {
            assert_eq!(FONT_SIZE.typed.commit(text, Some("13")).as_deref(), Some("14.5"));
        }
    }

    #[test]
    fn a_draft_never_counts_and_shows_as_wrong_only_when_it_is() {
        for text in ["250", "10,", "10,0", "10,000"] {
            assert_eq!(PAGE_SIZE.typed.parse_draft(text), CodecDraft::Intermediate, "{text}");
        }
        for text in ["5", "abc", "1,000,000", "12 rows"] {
            assert_eq!(PAGE_SIZE.typed.parse_draft(text), CodecDraft::Invalid, "{text}");
        }
        assert_eq!(FONT_SIZE.typed.parse_draft("18"), CodecDraft::Intermediate);
    }
}
