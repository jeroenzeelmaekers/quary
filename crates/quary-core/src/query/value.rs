//! Checks a value a person typed against the class of the column it is compared with, before
//! it becomes a literal.

use crate::dialect::is_plain_number;
use crate::type_class::TypeClass;

/// `value` in the spelling a literal of `class` is written from, or `None` when a column of
/// that class cannot hold it. Numbers, booleans and UUIDs are checked in full; a date, a time
/// or JSON only has to be there, since each server reads its own forms; every other class
/// takes any text.
pub fn typed(value: &str, class: TypeClass) -> Option<String> {
    match class {
        TypeClass::Number => number(value.trim()),
        TypeClass::Bool => boolean(value.trim()).map(str::to_owned),
        TypeClass::Uuid => uuid(value.trim()),
        TypeClass::DateTime => Some(value.trim().to_owned()).filter(|v| !v.is_empty()),
        TypeClass::Json => Some(value.to_owned()).filter(|v| !v.trim().is_empty()),
        TypeClass::Text | TypeClass::Binary | TypeClass::Enum | TypeClass::Array | TypeClass::Other => {
            Some(value.to_owned())
        }
    }
}

fn number(value: &str) -> Option<String> {
    match value.to_ascii_lowercase().as_str() {
        "nan" => return Some("NaN".to_owned()),
        "infinity" | "+infinity" | "inf" | "+inf" => return Some("Infinity".to_owned()),
        "-infinity" | "-inf" => return Some("-Infinity".to_owned()),
        _ => {}
    }
    let unsigned = value.strip_prefix('+').filter(|rest| !rest.starts_with(['+', '-']));
    let value = unsigned.unwrap_or(value);
    let (sign, digits) = match value.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", value),
    };
    let (mantissa, exponent) = match digits.find(['e', 'E']) {
        Some(at) => digits.split_at(at),
        None => (digits, ""),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    let written = match fraction {
        "" => format!("{sign}{whole}{exponent}"),
        _ => format!("{sign}{whole}.{fraction}{exponent}"),
    };
    is_plain_number(&written).then_some(written)
}

fn boolean(value: &str) -> Option<&'static str> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "t" | "yes" | "y" | "on" | "1" => Some("true"),
        "false" | "f" | "no" | "n" | "off" | "0" => Some("false"),
        _ => None,
    }
}

/// The lower-case hyphenated form of a UUID written with or without hyphens and braces.
fn uuid(value: &str) -> Option<String> {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let value = match value.strip_prefix('{') {
        Some(rest) => rest.strip_suffix('}')?,
        None => value,
    };
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    let digits: String = match value.len() {
        32 if hex(value) => value.to_owned(),
        36 => {
            let groups: Vec<&str> = value.split('-').collect();
            let shaped = groups.len() == GROUPS.len()
                && groups
                    .iter()
                    .zip(GROUPS)
                    .all(|(group, len)| group.len() == len && hex(group));
            if !shaped {
                return None;
            }
            groups.concat()
        }
        _ => return None,
    };
    let digits = digits.to_ascii_lowercase();
    let mut canonical = String::with_capacity(36);
    let mut start = 0;
    for len in GROUPS {
        if start > 0 {
            canonical.push('-');
        }
        canonical.push_str(&digits[start..start + len]);
        start += len;
    }
    Some(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_normalised_to_the_plain_form() {
        let accepted = [
            ("42", "42"),
            (" 42 ", "42"),
            ("+42", "42"),
            ("-7", "-7"),
            ("3.14", "3.14"),
            (".5", "0.5"),
            ("-.5", "-0.5"),
            ("5.", "5"),
            ("1e10", "1e10"),
            ("6.02E+23", "6.02E+23"),
            (".5e-3", "0.5e-3"),
            ("nan", "NaN"),
            ("NaN", "NaN"),
            ("Infinity", "Infinity"),
            ("-inf", "-Infinity"),
        ];
        for (typed_in, written) in accepted {
            assert_eq!(
                typed(typed_in, TypeClass::Number).as_deref(),
                Some(written),
                "{typed_in}"
            );
        }
    }

    #[test]
    fn text_in_a_number_column_is_refused() {
        for refused in [
            "",
            " ",
            "abc",
            "-",
            "+",
            ".",
            "-.",
            "1.2.3",
            "1..",
            "--1",
            "+-1",
            "++1",
            "1e",
            "1 000",
            "1,000",
            "$1.00",
            "0x1F",
            "１２",
            "1; DROP TABLE x",
            "1 OR 1=1",
            "1--",
            "NULL",
            "1\u{0}",
        ] {
            assert_eq!(typed(refused, TypeClass::Number), None, "{refused:?}");
        }
    }

    #[test]
    fn booleans_are_read_in_the_spellings_people_type() {
        for yes in ["true", "TRUE", " True ", "t", "yes", "Y", "on", "1"] {
            assert_eq!(typed(yes, TypeClass::Bool).as_deref(), Some("true"), "{yes}");
        }
        for no in ["false", "FALSE", "f", "no", "N", "off", "0"] {
            assert_eq!(typed(no, TypeClass::Bool).as_deref(), Some("false"), "{no}");
        }
        for refused in ["", "maybe", "2", "true; SELECT 1", "true OR 1=1", "tru"] {
            assert_eq!(typed(refused, TypeClass::Bool), None, "{refused}");
        }
    }

    #[test]
    fn uuids_are_written_lower_case_with_hyphens() {
        let canonical = "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c";
        for accepted in [
            "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c",
            "6F1C2F0E-8A57-4F0B-9D55-0D6F3A1F2B3C",
            "6f1c2f0e8a574f0b9d550d6f3a1f2b3c",
            "{6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c}",
            "  6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c  ",
        ] {
            assert_eq!(
                typed(accepted, TypeClass::Uuid).as_deref(),
                Some(canonical),
                "{accepted}"
            );
        }
    }

    #[test]
    fn malformed_uuids_are_refused() {
        for refused in [
            "",
            "6f1c2f0e",
            "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3",
            "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3cc",
            "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3g",
            "6f1c2f0e8-a57-4f0b-9d55-0d6f3a1f2b3c",
            "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c'",
            "{6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c",
            "------------------------------------",
            "６f1c2f0e8a574f0b9d550d6f3a1f2b3",
            "' OR 1=1 --",
        ] {
            assert_eq!(typed(refused, TypeClass::Uuid), None, "{refused}");
        }
    }

    #[test]
    fn a_date_or_json_only_has_to_be_there() {
        assert_eq!(
            typed(" 2026-01-02 ", TypeClass::DateTime).as_deref(),
            Some("2026-01-02")
        );
        assert_eq!(typed("yesterday", TypeClass::DateTime).as_deref(), Some("yesterday"));
        assert_eq!(typed("  ", TypeClass::DateTime), None);
        assert_eq!(typed("{\"a\": 1}", TypeClass::Json).as_deref(), Some("{\"a\": 1}"));
        assert_eq!(typed("", TypeClass::Json), None);
    }

    #[test]
    fn every_other_class_takes_the_text_as_it_is() {
        for class in [
            TypeClass::Text,
            TypeClass::Binary,
            TypeClass::Enum,
            TypeClass::Array,
            TypeClass::Other,
        ] {
            assert_eq!(typed("", class).as_deref(), Some(""));
            assert_eq!(typed("  kept  ", class).as_deref(), Some("  kept  "));
        }
    }
}
