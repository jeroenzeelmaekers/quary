//! How a grid cell writes a value: on one line, cut short when it is long, and told apart from
//! `NULL`, empty text and a default the server will fill in. Only what is shown changes: copying,
//! editing and filtering use the value as the server sent it.

use std::ops::Range;

use crate::dialect::bool_value;
use crate::grid::{display, push_visible, thousands};
use crate::type_class::TypeClass;

/// The most characters of a value a cell shows.
const MAX: usize = 240;
/// The bytes of a value a cell reads: [`MAX`] characters of any script, and some JSON
/// indentation.
const HEAD: usize = 1024;
/// The bytes of a binary value a cell shows.
const BINARY_PREFIX: usize = 8;

/// What a cell holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellValue<'a> {
    Null,
    /// A new row's column that is left to its default.
    Default,
    /// The text the server sent, or the user typed.
    Text(&'a str),
}

impl<'a> From<Option<&'a str>> for CellValue<'a> {
    fn from(value: Option<&'a str>) -> Self {
        value.map_or(CellValue::Null, CellValue::Text)
    }
}

impl CellValue<'_> {
    /// All of the value that [`Shown::new`] depends on: its variant, its start and its length.
    /// Hashing it tells whether a drawn cell is still right, at the same cost for any length.
    pub fn fingerprint(&self) -> (u8, &str, usize) {
        match self {
            CellValue::Null => (0, "", 0),
            CellValue::Default => (1, "", 0),
            CellValue::Text(value) => (2, head(value), value.len()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Null,
    Default,
    Empty,
    Value,
}

/// The face a cell is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Sans,
    Mono,
}

/// A value as a cell shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub text: String,
    pub kind: Kind,
    pub face: Face,
    /// The byte ranges of `text` that are JSON punctuation, in order.
    pub punctuation: Vec<Range<usize>>,
}

impl Shown {
    pub fn new(value: CellValue<'_>, class: TypeClass) -> Shown {
        let word = |text: &str, kind| Shown {
            text: text.to_owned(),
            kind,
            face: Face::Sans,
            punctuation: Vec::new(),
        };
        let value = match value {
            CellValue::Null => return word("NULL", Kind::Null),
            CellValue::Default => return word("DEFAULT", Kind::Default),
            CellValue::Text("") => return word("EMPTY", Kind::Empty),
            CellValue::Text(value) => value,
        };
        let (text, punctuation) = match class {
            TypeClass::Json => json(value),
            TypeClass::Binary => (binary(value), Vec::new()),
            TypeClass::Bool => (
                bool_value(value).map_or_else(|| display(value), |on| on.to_string()),
                Vec::new(),
            ),
            _ => (display(value), Vec::new()),
        };
        Shown {
            text,
            kind: Kind::Value,
            face: match class {
                TypeClass::Number | TypeClass::Uuid | TypeClass::Binary => Face::Mono,
                _ => Face::Sans,
            },
            punctuation,
        }
    }
}

fn head(value: &str) -> &str {
    &value[..value.floor_char_boundary(HEAD)]
}

/// JSON on one line, with the space around its structure closed up, and where its punctuation
/// is. Text inside strings is kept.
fn json(value: &str) -> (String, Vec<Range<usize>>) {
    let read = head(value);
    let mut out = String::with_capacity(read.len().min(MAX + 4));
    let mut punctuation: Vec<Range<usize>> = Vec::new();
    let (mut in_string, mut escaped, mut space, mut opened) = (false, false, false, true);
    let mut written = 0;
    let mut cut = read.len() < value.len();
    let mut last = None;
    for ch in read.chars() {
        let before = last.replace(ch);
        if !in_string && ch.is_ascii_whitespace() {
            space = true;
            continue;
        }
        if written >= MAX {
            cut = true;
            break;
        }
        if in_string {
            in_string = escaped || ch != '"';
            escaped = !escaped && ch == '\\';
            push_visible(&mut out, before, ch);
            written += 1;
            continue;
        }
        if space && !opened && !matches!(ch, '}' | ']') {
            out.push(' ');
            written += 1;
        }
        space = false;
        opened = matches!(ch, '{' | '[');
        in_string = ch == '"';
        let start = out.len();
        push_visible(&mut out, before, ch);
        written += 1;
        if matches!(ch, '{' | '}' | '[' | ']' | ',' | ':') {
            match punctuation.last_mut() {
                Some(last) if last.end == start => last.end = out.len(),
                _ => punctuation.push(start..out.len()),
            }
        }
    }
    if cut {
        out.push('…');
    }
    (out, punctuation)
}

/// A binary value as its size and its first bytes. Only Postgres's hex form, `\x00ff`, says how
/// many bytes there are; any other is shown as it was sent.
fn binary(value: &str) -> String {
    let digits = value
        .strip_prefix("\\x")
        .filter(|hex| hex.bytes().take(BINARY_PREFIX * 2).all(|b| b.is_ascii_hexdigit()));
    let Some(digits) = digits else {
        return display(value);
    };
    let bytes = digits.len() / 2;
    let unit = if bytes == 1 { "byte" } else { "bytes" };
    let size = format!("{} {unit}", thousands(bytes as u64));
    match digits.get(..BINARY_PREFIX * 2) {
        Some(prefix) if prefix.len() < digits.len() => format!("{size} {prefix}…"),
        _ if digits.is_empty() => size,
        _ => format!("{size} {digits}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str, class: TypeClass) -> String {
        Shown::new(CellValue::Text(value), class).text
    }

    #[test]
    fn null_default_and_empty_text_are_told_apart_from_values_that_spell_them() {
        let shown = |value| {
            let shown = Shown::new(value, TypeClass::Text);
            (shown.text, shown.kind)
        };
        assert_eq!(shown(CellValue::Null), ("NULL".into(), Kind::Null));
        assert_eq!(shown(CellValue::Default), ("DEFAULT".into(), Kind::Default));
        assert_eq!(shown(CellValue::Text("")), ("EMPTY".into(), Kind::Empty));
        assert_eq!(shown(CellValue::Text("NULL")), ("NULL".into(), Kind::Value));
        assert_eq!(CellValue::from(None), CellValue::Null);
        assert_eq!(CellValue::from(Some("a")), CellValue::Text("a"));
    }

    #[test]
    fn only_values_that_line_up_by_character_are_monospaced() {
        let face = |value, class| Shown::new(value, class).face;
        for class in [TypeClass::Number, TypeClass::Uuid, TypeClass::Binary] {
            assert_eq!(face(CellValue::Text("1"), class), Face::Mono);
            assert_eq!(face(CellValue::Null, class), Face::Sans);
        }
        assert_eq!(face(CellValue::Text("1"), TypeClass::Text), Face::Sans);
    }

    #[test]
    fn json_marks_what_would_not_show_in_a_string() {
        assert_eq!(text("[\"a\u{200b}\"]", TypeClass::Json), "[\"a<U+200B>\"]");
    }

    #[test]
    fn dates_arrays_and_numbers_are_shown_as_sent() {
        for (value, class) in [
            ("2026-03-14 09:26:53.5+01", TypeClass::DateTime),
            ("{1,2,NULL}", TypeClass::Array),
            ("1024.50", TypeClass::Number),
            ("5f0c1c2e-9a41-4b7e-8f0e-0d6f3b1ce21a", TypeClass::Uuid),
        ] {
            assert_eq!(text(value, class), value);
        }
    }

    #[test]
    fn booleans_are_spelled_out() {
        assert_eq!(text("t", TypeClass::Bool), "true");
        assert_eq!(text("false", TypeClass::Bool), "false");
        assert_eq!(text("maybe", TypeClass::Bool), "maybe");
    }

    #[test]
    fn long_and_multi_line_text_is_one_short_line() {
        assert_eq!(text("a\nb\tc", TypeClass::Text), "a↵b⇥c");
        let long = text(&"é".repeat(5_000), TypeClass::Text);
        assert_eq!(long.chars().count(), MAX + 1);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn json_is_one_line_with_its_punctuation_marked() {
        let shown = Shown::new(
            CellValue::Text("{\n  \"a, b\": [1, 2],\n  \"c\": \"say \\\"hi\\\": {}\"\n}"),
            TypeClass::Json,
        );
        assert_eq!(shown.text, r#"{"a, b": [1, 2], "c": "say \"hi\": {}"}"#);
        let marked: Vec<&str> = shown.punctuation.iter().map(|r| &shown.text[r.clone()]).collect();
        assert_eq!(marked, ["{", ":", "[", ",", "],", ":", "}"]);
    }

    #[test]
    fn long_json_is_cut_and_its_marks_stay_inside_it() {
        let value = format!("[{}]", vec!["{\"ключ\": 1}"; 400].join(",\n        "));
        let shown = Shown::new(CellValue::Text(&value), TypeClass::Json);
        assert!(shown.text.ends_with('…'));
        assert!(shown.text.chars().count() <= MAX + 2);
        assert!(shown.punctuation.iter().all(|r| shown.text.get(r.clone()).is_some()));
    }

    #[test]
    fn binary_is_its_size_and_first_bytes() {
        assert_eq!(text("\\x89504e47", TypeClass::Binary), "4 bytes 89504e47");
        assert_eq!(text("\\xff", TypeClass::Binary), "1 byte ff");
        assert_eq!(text("\\x", TypeClass::Binary), "0 bytes");
        assert_eq!(
            text("\\x0001020304050607", TypeClass::Binary),
            "8 bytes 0001020304050607"
        );
        let long = format!("\\x{}", "0a".repeat(2_048));
        assert_eq!(text(&long, TypeClass::Binary), "2,048 bytes 0a0a0a0a0a0a0a0a…");
        assert_eq!(text("caf\\303\\251", TypeClass::Binary), "caf\\303\\251");
    }

    #[test]
    fn a_fingerprint_reads_no_more_than_the_start_and_the_length() {
        let long = "日".repeat(10_000);
        let value = CellValue::Text(&long);
        let (_, start, len) = value.fingerprint();
        assert!(start.len() <= HEAD && start.len() > MAX * 4);
        assert_eq!(len, long.len());
        assert_ne!(CellValue::Null.fingerprint(), CellValue::Text("").fingerprint());
        assert_ne!(CellValue::Null.fingerprint(), CellValue::Default.fingerprint());
    }
}
