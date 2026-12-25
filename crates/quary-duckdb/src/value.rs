//! Values as text that means the same value again, and the SQL that text is written back as.

use quary_core::dialect::{double_quoted, single_quoted};

/// The most bytes of one value that are kept. DuckDB holds values up to 4 GB, and a result holds many.
const LONGEST: usize = 16 * 1024 * 1024;

/// `text`, cut when it is too long to keep, which the end of it then says.
pub fn bounded(text: String) -> Box<str> {
    bounded_to(LONGEST, text)
}

fn bounded_to(limit: usize, mut text: String) -> Box<str> {
    let whole = text.len();
    if whole > limit {
        text.truncate(text.floor_char_boundary(limit));
        text.push_str(&format!("… (cut here, the whole value has {whole} bytes)"));
    }
    text.into_boxed_str()
}

/// A string literal. DuckDB has no way to write a NUL character in one.
pub fn text_literal(value: &str) -> String {
    if !value.contains('\0') {
        return single_quoted(value);
    }
    let parts: Vec<String> = value.split('\0').map(single_quoted).collect();
    format!("({})", parts.join(" || chr(0) || "))
}

/// The value of a union: which of its members it is, which its plain text does not say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnionValue {
    pub member: String,
    pub text: Option<String>,
}

const UNION_OPENS: &str = "union_value(";
const MEMBER_IS: &str = " := ";

impl UnionValue {
    /// The SQL that makes the value, which is also how a cell shows it.
    pub fn printed(&self) -> String {
        self.with(self.text.as_deref().map(single_quoted))
    }

    /// The SQL of the value where a NUL character is allowed for.
    pub fn sql(&self) -> String {
        self.with(self.text.as_deref().map(text_literal))
    }

    fn with(&self, literal: Option<String>) -> String {
        let literal = literal.unwrap_or_else(|| "NULL".to_owned());
        format!("{UNION_OPENS}{}{MEMBER_IS}{literal})", double_quoted(&self.member))
    }

    /// Reads what [`UnionValue::printed`] wrote and nothing else, so other text never becomes SQL.
    pub fn parse(text: &str) -> Option<UnionValue> {
        let inner = text.strip_prefix(UNION_OPENS)?.strip_suffix(')')?;
        let (member, rest) = unquoted(inner, '"')?;
        let literal = rest.strip_prefix(MEMBER_IS)?;
        let text = match literal {
            "NULL" => None,
            _ => match unquoted(literal, '\'')? {
                (text, "") => Some(text),
                _ => return None,
            },
        };
        Some(UnionValue { member, text })
    }
}

/// The text between the quotes that `sql` starts with, with the quotes inside it no longer doubled, and
/// what follows them.
pub fn unquoted(sql: &str, quote: char) -> Option<(String, &str)> {
    let mut rest = sql.strip_prefix(quote)?;
    let mut text = String::new();
    loop {
        let (before, after) = rest.split_once(quote)?;
        text.push_str(before);
        match after.strip_prefix(quote) {
            Some(more) => {
                text.push(quote);
                rest = more;
            }
            None => return Some((text, after)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn union(member: &str, text: Option<&str>) -> UnionValue {
        UnionValue {
            member: member.to_owned(),
            text: text.map(str::to_owned),
        }
    }

    #[test]
    fn a_value_that_is_too_long_ends_with_its_length() {
        assert_eq!(&*bounded_to(4, "abcd".to_owned()), "abcd");
        assert_eq!(
            &*bounded_to(4, "abcé…".to_owned()),
            "abc… (cut here, the whole value has 8 bytes)"
        );
        assert_eq!(&*bounded("short".to_owned()), "short");
    }

    #[test]
    fn a_nul_character_is_written_as_a_call() {
        assert_eq!(text_literal("O'Brien"), "'O''Brien'");
        assert_eq!(text_literal("a\0b'"), "('a' || chr(0) || 'b''')");
    }

    #[test]
    fn a_union_value_reads_back_as_its_member_and_text() {
        for (value, printed) in [
            (union("num", Some("1")), "union_value(\"num\" := '1')"),
            (
                union("a \"b\"", Some("it's")),
                "union_value(\"a \"\"b\"\"\" := 'it''s')",
            ),
            (union("str", Some("NULL")), "union_value(\"str\" := 'NULL')"),
            (union("str", None), "union_value(\"str\" := NULL)"),
            (union("str", Some("')")), "union_value(\"str\" := ''')')"),
        ] {
            assert_eq!(value.printed(), printed);
            assert_eq!(UnionValue::parse(printed), Some(value));
        }
        assert_eq!(
            union("s", Some("a\0")).sql(),
            "union_value(\"s\" := ('a' || chr(0) || ''))"
        );
    }

    #[test]
    fn nothing_but_a_union_value_is_read_as_one() {
        for text in [
            "",
            "union_value(\"a\" := 1)",
            "union_value(a := '1')",
            "union_value(\"a\" := '1'))",
            "union_value(\"a\" := '1' || version())",
            "union_value(\"a\" := '1', \"b\" := '2')",
            "union_value(\"a\" := (SELECT 1))",
            "union_value(\"a\" := '1'); DROP TABLE t; --')",
            "union_value(\"a := '1')",
            " union_value(\"a\" := '1')",
        ] {
            assert_eq!(UnionValue::parse(text), None, "{text}");
        }
    }
}
