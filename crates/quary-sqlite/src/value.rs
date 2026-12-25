//! How a stored value prints. The text tells an integer from a real and a blob from text, so that a
//! value is written back as the one that was read: `5`, `5.0`, `X'00FF'`. Only text that itself looks
//! like one of these is the same as it, and [`Printed::readings`] gives both.

use std::fmt::Write;

use rusqlite::types::ValueRef;

use quary_core::dialect::single_quoted;
use quary_core::grid::Value;

const BLOB: &str = "X'";
/// Text that is not UTF-8, which only its bytes can write down.
const RAW_TEXT: (&str, &str) = ("CAST(", " AS TEXT)");

pub fn print(value: ValueRef<'_>) -> Value {
    let text = match value {
        ValueRef::Null => return None,
        ValueRef::Integer(integer) => integer.to_string(),
        ValueRef::Real(real) => print_real(real),
        ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => format!("{}{}{}", RAW_TEXT.0, hex(bytes), RAW_TEXT.1),
        },
        ValueRef::Blob(bytes) => hex(bytes),
    };
    Some(text.into_boxed_str())
}

/// The fewest digits that read back as the same number, with a point or an exponent so that it is not
/// taken for an integer.
fn print_real(real: f64) -> String {
    if real.is_infinite() {
        let sign = if real < 0.0 { "-" } else { "" };
        return format!("{sign}Infinity");
    }
    format!("{real:?}")
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2 + 3);
    text.push_str(BLOB);
    for byte in bytes {
        let _ = write!(text, "{byte:02X}");
    }
    text.push('\'');
    text
}

/// One value a printed text can stand for, as SQL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Printed {
    Integer(String),
    Real(String),
    Blob(String),
    /// Text, or an expression that gives it.
    Text(String),
}

impl Printed {
    /// The number or blob that prints as `text`, `None` when only text does.
    pub fn other_than_text(text: &str) -> Option<Printed> {
        if text.parse::<i64>().is_ok_and(|integer| integer.to_string() == text) {
            return Some(Printed::Integer(text.to_owned()));
        }
        match text {
            "Infinity" => return Some(Printed::Real("9e999".to_owned())),
            "-Infinity" => return Some(Printed::Real("-9e999".to_owned())),
            _ => {}
        }
        let is_real = |real: f64| real.is_finite() && print_real(real) == text;
        if text.parse::<f64>().is_ok_and(is_real) {
            return Some(Printed::Real(text.to_owned()));
        }
        is_blob(text).then(|| Printed::Blob(text.to_owned()))
    }

    /// The blob, or the text that is not UTF-8, that prints as `text`.
    pub fn bytes(text: &str) -> Option<Printed> {
        if is_blob(text) {
            return Some(Printed::Blob(text.to_owned()));
        }
        text.strip_prefix(RAW_TEXT.0)
            .and_then(|rest| rest.strip_suffix(RAW_TEXT.1))
            .is_some_and(is_blob)
            .then(|| Printed::Text(text.to_owned()))
    }

    /// Every value that prints as `text`, the likeliest first.
    pub fn readings(text: &str) -> Vec<Printed> {
        Printed::other_than_text(text)
            .or_else(|| Printed::bytes(text))
            .into_iter()
            .chain([Printed::Text(text_literal(text))])
            .collect()
    }

    pub fn sql(&self) -> &str {
        match self {
            Printed::Integer(sql) | Printed::Real(sql) | Printed::Blob(sql) | Printed::Text(sql) => sql,
        }
    }
}

fn is_blob(text: &str) -> bool {
    text.strip_prefix(BLOB)
        .and_then(|rest| rest.strip_suffix('\''))
        .is_some_and(|digits| {
            digits.len().is_multiple_of(2) && digits.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
        })
}

/// `text` as a string literal. SQLite stops reading a statement at a NUL character, so one is put in by
/// `char(0)`.
pub fn text_literal(text: &str) -> String {
    if !text.contains('\0') {
        return single_quoted(text);
    }
    let parts: Vec<String> = text.split('\0').map(single_quoted).collect();
    format!("({})", parts.join(" || char(0) || "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_prints_as_what_it_is() {
        for (value, printed) in [
            (ValueRef::Integer(5), "5"),
            (ValueRef::Integer(i64::MIN), "-9223372036854775808"),
            (ValueRef::Real(5.0), "5.0"),
            (ValueRef::Real(0.1 + 0.2), "0.30000000000000004"),
            (ValueRef::Real(1e300), "1e300"),
            (ValueRef::Real(f64::NEG_INFINITY), "-Infinity"),
            (ValueRef::Text(b"it's"), "it's"),
            (ValueRef::Text(b""), ""),
            (ValueRef::Text(b"a\xff"), "CAST(X'61FF' AS TEXT)"),
            (ValueRef::Blob(b""), "X''"),
            (ValueRef::Blob(b"\x00\xff"), "X'00FF'"),
        ] {
            assert_eq!(print(value).as_deref(), Some(printed));
        }
        assert_eq!(print(ValueRef::Null), None);
    }

    #[test]
    fn a_printed_value_is_read_as_every_value_that_prints_so() {
        let sql = |text: &str| -> Vec<String> { Printed::readings(text).iter().map(|p| p.sql().to_owned()).collect() };
        assert_eq!(sql("5"), ["5", "'5'"]);
        assert_eq!(sql("5.0"), ["5.0", "'5.0'"]);
        assert_eq!(sql("Infinity"), ["9e999", "'Infinity'"]);
        assert_eq!(sql("X'00FF'"), ["X'00FF'", "'X''00FF'''"]);
        assert_eq!(
            sql("CAST(X'FF' AS TEXT)"),
            ["CAST(X'FF' AS TEXT)", "'CAST(X''FF'' AS TEXT)'"]
        );
        for only_text in [
            "",
            "05",
            "+5",
            "5.00",
            "1e5",
            " 5",
            "inf",
            "NaN",
            "0x1F",
            "X'0'",
            "x'00'",
            "X'zz'",
            "9223372036854775808",
        ] {
            assert_eq!(sql(only_text), [single_quoted(only_text)], "{only_text}");
        }
    }

    #[test]
    fn a_nul_character_never_reaches_the_statement() {
        assert_eq!(text_literal("a\0b'c"), "('a' || char(0) || 'b''c')");
        assert_eq!(text_literal("\0"), "('' || char(0) || '')");
    }
}
