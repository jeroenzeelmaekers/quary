//! How wide a grid's columns start out: room for what their cells and headers write.
//!
//! Text is estimated by an advance per character, as a real shaper needs the UI. ASCII and the
//! monospaced face get no less than the widest of the faces they are drawn in: SF Pro and SF Mono in
//! the app, Inter and IBM Plex Mono in the scenes, at 13 points (sans, regular and medium) and 12
//! points (monospaced). Other scripts get a little over the average of their words, so a word of
//! only wide letters can be cut.

use crate::display::{CellValue, Face, Shown};
use crate::type_class::TypeClass;

/// The narrowest a column can be made.
pub const NARROWEST: f32 = 48.0;
/// The widest a column gets when it is fitted to its content.
pub const FITTED_MAX: f32 = 1_200.0;
/// The narrowest a column starts out.
pub const MIN: f32 = 64.0;
/// The widest a column starts out, however long its values are.
pub const MAX: f32 = 360.0;
/// The width of a key's glyph in a header, with the gap after it.
pub const KEY_GLYPH: f32 = 16.0;

const MONO: f32 = 7.5;
/// The padding on both sides of a cell, and a little air.
const PADDING: f32 = 22.0;
/// The arrow of a sorted column.
const SORT_ARROW: f32 = 14.0;

/// About the width `text` is drawn at in `face`, rather more than less.
pub fn text(text: &str, face: Face) -> f32 {
    match face {
        Face::Mono => text.chars().count() as f32 * MONO,
        Face::Sans => text.chars().map(sans).sum(),
    }
}

/// The column width that shows `value`, of `class`, as a cell writes it.
pub fn whole_cell(value: CellValue<'_>, class: TypeClass) -> f32 {
    let shown = Shown::new(value, class);
    text(&shown.text, shown.face) + PADDING
}

/// The column width that shows the name `name` behind `keys` key glyphs.
pub fn whole_header(name: &str, keys: usize) -> f32 {
    text(name, Face::Sans) + keys as f32 * KEY_GLYPH + SORT_ARROW + PADDING
}

/// The column width that shows `value`, of `class`, whole, within [`MIN`] and [`MAX`].
pub fn cell(value: CellValue<'_>, class: TypeClass) -> f32 {
    whole_cell(value, class).clamp(MIN, MAX)
}

/// The column width that shows the name `name` behind `keys` key glyphs, within [`MIN`] and
/// [`MAX`].
pub fn header(name: &str, keys: usize) -> f32 {
    whole_header(name, keys).clamp(MIN, MAX)
}

fn sans(ch: char) -> f32 {
    match ch {
        'i' | 'j' | 'l' | 'I' | ' ' | '!' | '\'' | ',' | '.' | ':' | ';' | '|' | '/' | '\\' => 4.8,
        'f' | 'r' | 't' | '(' | ')' | '[' | ']' | '{' | '}' => 5.7,
        '-' | '"' | '*' | '?' | '`' => 6.9,
        '0'..='9' => 8.5,
        'w' | 'm' | 'M' => 11.9,
        'W' | '@' | '%' => 13.0,
        'A'..='Z' | '&' => 10.0,
        'a'..='z' | '_' | '^' => 8.1,
        ' '..='~' => 8.7,
        '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}' => 0.0,
        'Æ' | 'æ' | 'Œ' | 'œ' => 14.8,
        '\0'..='\u{2ff}' => 10.0,
        '\u{370}'..='\u{58f}' if ch.is_uppercase() => 10.5,
        '\u{600}'..='\u{97f}' | '\u{a00}'..='\u{aff}' | '\u{e00}'..='\u{eff}' => 6.8,
        '\u{370}'..='\u{10ff}' => 8.4,
        '\u{1200}'..='\u{1fff}' => 11.0,
        '\u{2600}'..='\u{27bf}' | '\u{2b00}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}' => 19.0,
        '\u{ff61}'..='\u{ff9f}' => 7.0,
        '…' => 11.1,
        _ => 13.5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "5f0c1c2e-9a41-4b7e-8f0e-0d6f3b1ce21a";
    /// The advance of a digit in SF Mono at 12 points, the wider of the monospaced faces.
    const SF_MONO: f32 = 7.418;
    /// The padding `rune_kit::TableStyle` puts on both sides of a cell.
    const CELL_PADDING: f32 = 20.0;

    fn width(value: &str, class: TypeClass) -> f32 {
        cell(CellValue::Text(value), class)
    }

    #[test]
    fn a_uuid_fits_in_the_app_s_monospaced_face() {
        assert!(width(UUID, TypeClass::Uuid) >= 36.0 * SF_MONO + CELL_PADDING);
    }

    #[test]
    fn a_binary_value_is_measured_by_the_size_and_bytes_it_shows() {
        for (value, shown) in [
            ("\\x89504e47", "4 bytes 89504e47"),
            ("\\x89504e470d0a1a0a", "8 bytes 89504e470d0a1a0a"),
            ("\\x89504e470d0a1a0a00", "9 bytes 89504e470d0a1a0a…"),
        ] {
            let needed = shown.chars().count() as f32 * SF_MONO + CELL_PADDING;
            assert!(width(value, TypeClass::Binary) >= needed, "{shown}");
        }
    }

    /// Widths drawn by SF Pro at 13 points, regular for values and medium for names.
    #[test]
    fn words_and_dates_have_the_room_the_app_s_face_takes() {
        for (value, drawn) in [
            (CellValue::Null, 33.7),
            (CellValue::Text(""), 43.7),
            (CellValue::Default, 56.2),
            (CellValue::Text("2026-03-14 09:26:53+01"), 156.3),
        ] {
            let width = cell(value, TypeClass::DateTime);
            assert!(width >= drawn + CELL_PADDING, "{value:?} has {width}");
        }
        assert!(text("customer_id", Face::Sans) >= 77.2);
    }

    /// Widths drawn by the wider of SF Pro and the scenes' Inter at 13 points, medium.
    #[test]
    fn other_scripts_and_emoji_have_room_without_much_to_spare() {
        for (value, drawn) in [
            ("Москва, улица Ленина", 146.6),
            ("МОСКВА", 58.1),
            ("Αθήνα Ελλάδα", 95.2),
            ("สวัสดีครับ", 53.7),
            ("مرحبا بالعالم", 67.6),
            ("שלום עולם", 60.9),
            ("नमस्ते दुनिया", 62.2),
            ("日本語テキスト", 88.0),
            ("😀🚀🎉🎁🌍🔥", 114.0),
            ("👍🏽", 19.0),
            ("œuvre Æsir", 71.4),
        ] {
            let width = text(value, Face::Sans);
            assert!((drawn..=drawn * 1.45).contains(&width), "{value} has {width}");
        }
    }

    #[test]
    fn a_header_has_room_for_the_glyph_of_each_key() {
        let drawn = 52.0;
        for keys in 0..=2 {
            let needed = drawn + keys as f32 * KEY_GLYPH + SORT_ARROW + CELL_PADDING;
            assert!(header("order_id", keys) >= needed, "{keys} keys");
        }
    }

    #[test]
    fn a_width_stays_within_its_bounds() {
        assert_eq!(width("1", TypeClass::Number), MIN);
        assert_eq!(width(&"x".repeat(1_000), TypeClass::Text), MAX);
        assert_eq!(header("n", 0), MIN);
    }
}
