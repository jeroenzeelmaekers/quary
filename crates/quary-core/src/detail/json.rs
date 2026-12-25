//! JSON laid out over lines, with what each part of it is.

use std::ops::Range;

use serde::de::IgnoredAny;

const INDENT: &str = "  ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Key,
    String,
    Number,
    /// `true`, `false` and `null`.
    Literal,
    Punctuation,
    /// Not part of the JSON, or of any other value: it stands for a character that would not show,
    /// or says that a line goes on.
    Mark,
}

/// Why a value is not laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NotLaidOut {
    NotJson,
    /// It takes too much room, by its size or by how deep it is nested.
    TooLarge,
}

/// The text of a document, with its parts in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Json {
    pub(super) text: String,
    tokens: Vec<(Range<usize>, Token)>,
}

impl Json {
    /// `value` with a member or an item to a line. Everything but the space between its parts stays
    /// as it was sent: the order of the keys, a key that comes twice, every digit of a number.
    /// It may take `most` bytes laid out.
    pub(super) fn new(value: &str, most: usize) -> Result<Json, NotLaidOut> {
        serde_json::from_str::<IgnoredAny>(value).map_err(|_| NotLaidOut::NotJson)?;
        let bytes = value.as_bytes();
        let mut json = Json::default();
        let mut depth = 0_usize;
        let mut at = 0;
        while let Some(&byte) = bytes.get(at) {
            if json.text.len() > most {
                return Err(NotLaidOut::TooLarge);
            }
            let start = at;
            at += 1;
            match byte {
                b' ' | b'\t' | b'\n' | b'\r' => {}
                b'{' | b'[' => {
                    let next = at + space(&bytes[at..]);
                    if matches!(bytes.get(next), Some(b'}' | b']')) {
                        json.push(if byte == b'{' { "{}" } else { "[]" }, Token::Punctuation);
                        at = next + 1;
                    } else {
                        json.push(&value[start..at], Token::Punctuation);
                        depth += 1;
                        json.line(depth);
                    }
                }
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    json.line(depth);
                    json.push(&value[start..at], Token::Punctuation);
                }
                b',' => {
                    json.push(",", Token::Punctuation);
                    json.line(depth);
                }
                b':' => {
                    if let Some((_, token)) = json.tokens.last_mut() {
                        *token = Token::Key;
                    }
                    json.push(":", Token::Punctuation);
                    json.text.push(' ');
                }
                b'"' => {
                    at = string_end(bytes, at);
                    json.push(&value[start..at], Token::String);
                }
                _ => {
                    let ends = |b: &u8| matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r');
                    at = bytes[start..].iter().position(ends).map_or(bytes.len(), |n| start + n);
                    let number = byte == b'-' || byte.is_ascii_digit();
                    json.push(&value[start..at], if number { Token::Number } else { Token::Literal });
                }
            }
        }
        if json.text.len() > most {
            return Err(NotLaidOut::TooLarge);
        }
        Ok(json)
    }

    fn push(&mut self, part: &str, token: Token) {
        let start = self.text.len();
        self.text.push_str(part);
        self.tokens.push((start..self.text.len(), token));
    }

    fn line(&mut self, depth: usize) {
        self.text.push('\n');
        for _ in 0..depth {
            self.text.push_str(INDENT);
        }
    }

    /// The parts of `range` of the text, by where they are in it.
    pub(super) fn tokens(&self, range: &Range<usize>) -> Vec<(Range<usize>, Token)> {
        let first = self.tokens.partition_point(|(token, _)| token.end <= range.start);
        self.tokens[first..]
            .iter()
            .take_while(|(token, _)| token.start < range.end)
            .map(|(token, kind)| {
                let (start, end) = (token.start.max(range.start), token.end.min(range.end));
                (start - range.start..end - range.start, *kind)
            })
            .collect()
    }
}

/// How many bytes of white space `bytes` starts with.
fn space(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .unwrap_or(bytes.len())
}

/// Where the string whose text starts at `at` ends, with its closing quote.
fn string_end(bytes: &[u8], mut at: usize) -> usize {
    while let Some(byte) = bytes.get(at) {
        at += match byte {
            b'"' => return at + 1,
            b'\\' => 2,
            _ => 1,
        };
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOST: usize = 1 << 16;

    fn text(value: &str) -> Option<String> {
        Json::new(value, MOST).ok().map(|json| json.text)
    }

    #[test]
    fn a_document_takes_a_line_for_each_member_and_item() {
        assert_eq!(
            text(r#"{"a":[1,{"b":null}],"c":"x"}"#).as_deref(),
            Some("{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    }\n  ],\n  \"c\": \"x\"\n}")
        );
        assert_eq!(text("  42 ").as_deref(), Some("42"));
        assert_eq!(
            text(r#"{"a": { }, "b": [ ]}"#).as_deref(),
            Some("{\n  \"a\": {},\n  \"b\": []\n}")
        );
    }

    #[test]
    fn what_the_server_sent_is_kept() {
        assert_eq!(
            text(r#"{"b":1.50,"a":12345678901234567890123,"b":"é \" , : {\\"}"#).as_deref(),
            Some("{\n  \"b\": 1.50,\n  \"a\": 12345678901234567890123,\n  \"b\": \"é \\\" , : {\\\\\"\n}")
        );
    }

    #[test]
    fn text_that_is_not_json_or_takes_too_much_room_is_not_laid_out() {
        for value in ["", "{", "{'a': 1}", "[1,]", "1 2", "nul"] {
            assert_eq!(Json::new(value, MOST), Err(NotLaidOut::NotJson), "{value}");
        }
        assert_eq!(Json::new("[1,2,3]", 8), Err(NotLaidOut::TooLarge));
        let deep = format!("{}1{}", "[1,".repeat(5_000), "]".repeat(5_000));
        assert_eq!(Json::new(&deep, MOST), Err(NotLaidOut::TooLarge));
    }

    #[test]
    fn a_part_is_told_by_what_it_is_also_where_the_text_is_cut_through_it() {
        let json = Json::new(r#"{"key":"value","n":-1,"t":true}"#, MOST).expect("it is JSON");
        let all = json.tokens(&(0..json.text.len()));
        let kinds: Vec<(&str, Token)> = all
            .iter()
            .filter(|(_, token)| *token != Token::Punctuation)
            .map(|(range, token)| (&json.text[range.clone()], *token))
            .collect();
        assert_eq!(
            kinds,
            [
                ("\"key\"", Token::Key),
                ("\"value\"", Token::String),
                ("\"n\"", Token::Key),
                ("-1", Token::Number),
                ("\"t\"", Token::Key),
                ("true", Token::Literal),
            ]
        );
        let value = json.text.find("value").expect("the value is written");
        assert_eq!(json.tokens(&(value..value + 3)), [(0..3, Token::String)]);
    }
}
