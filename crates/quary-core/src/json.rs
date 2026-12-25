//! Finds the first thing that keeps a text from being JSON, without changing the text. It follows the
//! standard to the letter, as servers do. What only some servers refuse, such as a number out of range
//! or half of a surrogate pair, is left to them.

/// What a piece of JSON text is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    /// The name of an object's member.
    Name,
    /// A text, a number, `true`, `false` or `null`.
    Value,
    /// A bracket, a comma or a colon.
    Mark,
}

/// Why a text is not JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The byte it is at, the length of the text when it ends too early.
    pub at: usize,
    pub why: &'static str,
}

impl Fault {
    /// Its line and its character in that line, both counted from 1.
    pub fn place(&self, text: &str) -> (usize, usize) {
        let before = text.get(..self.at).unwrap_or(text);
        let line = before.rsplit_once('\n').map_or(before, |(_, line)| line);
        (before.matches('\n').count() + 1, line.chars().count() + 1)
    }
}

/// What may come next.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expected {
    Value,
    /// After `[`.
    ValueOrEnd,
    /// After `{`.
    NameOrEnd,
    Name,
    Colon,
    /// After a value in a list or an object.
    CommaOrEnd,
    /// After the whole value.
    Nothing,
}

const NOT_JSON: &str = "this is not JSON";
const BAD_TEXT: &str = "a text cannot hold a line break or another control character: write it as an escape";
const BAD_ESCAPE: &str = "there is no such escape in JSON";
const OPEN_TEXT: &str = "the text has no closing quote";
const BAD_NUMBER: &str = "this is not a number as JSON writes it";
const BAD_WORD: &str = "a value without quotes is a number, true, false or null";

impl Expected {
    fn why(self, in_object: bool) -> &'static str {
        match self {
            Expected::Value => "a value is missing",
            Expected::ValueOrEnd => "a value or ] is missing",
            Expected::NameOrEnd => "a name in double quotes or } is missing",
            Expected::Name => "a name in double quotes is missing",
            Expected::Colon => "a colon is missing after the name",
            Expected::CommaOrEnd if in_object => "a comma or } is missing",
            Expected::CommaOrEnd => "a comma or ] is missing",
            Expected::Nothing => "there is more after the end of the value",
        }
    }
}

/// The first fault of `text`, `None` when it is JSON.
pub fn fault(text: &str) -> Option<Fault> {
    let mut reader = Reader {
        text,
        expected: Expected::Value,
        open: Vec::new(),
    };
    reader.read().err()
}

struct Reader<'a> {
    text: &'a str,
    expected: Expected,
    /// The lists and objects that are open, `true` for an object.
    open: Vec<bool>,
}

impl Reader<'_> {
    fn read(&mut self) -> Result<(), Fault> {
        let mut at = 0;
        while let Some(c) = self.text[at..].chars().next() {
            at = if matches!(c, ' ' | '\t' | '\n' | '\r') {
                at + 1
            } else {
                self.piece(at, c)?
            };
        }
        if self.expected == Expected::Nothing {
            Ok(())
        } else {
            Err(self.missing(at))
        }
    }

    fn missing(&self, at: usize) -> Fault {
        let in_object = self.open.last().copied().unwrap_or(false);
        Fault {
            at,
            why: self.expected.why(in_object),
        }
    }

    /// Reads the piece that starts at `at` with `c`, and returns where it ends.
    fn piece(&mut self, at: usize, c: char) -> Result<usize, Fault> {
        let rest = &self.text[at..];
        let end_of = |is_part: fn(char) -> bool| at + rest.find(|c: char| !is_part(c)).unwrap_or(rest.len());
        let fault = |why| Fault { at, why };
        let (end, token) = match c {
            '"' if matches!(self.expected, Expected::Name | Expected::NameOrEnd) => (self.quoted(at)?, Token::Name),
            '"' => (self.quoted(at)?, Token::Value),
            '{' | '}' | '[' | ']' | ',' | ':' => (at + 1, Token::Mark),
            '-' | '0'..='9' => {
                let end = end_of(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'));
                if !is_number(&self.text[at..end]) {
                    return Err(fault(BAD_NUMBER));
                }
                (end, Token::Value)
            }
            c if c.is_alphabetic() => {
                let end = end_of(|c| c.is_alphanumeric() || c == '_');
                if !matches!(&self.text[at..end], "true" | "false" | "null") {
                    return Err(fault(BAD_WORD));
                }
                (end, Token::Value)
            }
            _ => return Err(fault(NOT_JSON)),
        };
        self.expected = self.after(token, c).ok_or_else(|| self.missing(at))?;
        Ok(end)
    }

    /// The end of the text in quotes that starts at `at`.
    fn quoted(&self, at: usize) -> Result<usize, Fault> {
        let bytes = self.text.as_bytes();
        let mut next = at + 1;
        while let Some(&byte) = bytes.get(next) {
            next += match byte {
                b'"' => return Ok(next + 1),
                b'\\' => {
                    let hex = bytes.get(next + 2..next + 6);
                    match bytes.get(next + 1) {
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => 2,
                        Some(b'u') if hex.is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit)) => 6,
                        _ => {
                            return Err(Fault {
                                at: next,
                                why: BAD_ESCAPE,
                            });
                        }
                    }
                }
                0..=0x1f => {
                    return Err(Fault {
                        at: next,
                        why: BAD_TEXT,
                    });
                }
                _ => 1,
            };
        }
        Err(Fault { at, why: OPEN_TEXT })
    }

    /// What may come after `token`, which starts with `c`; `None` when it may not stand here.
    fn after(&mut self, token: Token, c: char) -> Option<Expected> {
        let in_object = self.open.last().copied();
        let wants_value = matches!(self.expected, Expected::Value | Expected::ValueOrEnd);
        match (token, c) {
            (Token::Name, _) => Some(Expected::Colon),
            (Token::Value, _) if wants_value => Some(self.after_value()),
            (Token::Mark, '[') if wants_value => {
                self.open.push(false);
                Some(Expected::ValueOrEnd)
            }
            (Token::Mark, '{') if wants_value => {
                self.open.push(true);
                Some(Expected::NameOrEnd)
            }
            (Token::Mark, ':') if self.expected == Expected::Colon => Some(Expected::Value),
            (Token::Mark, ',') if self.expected == Expected::CommaOrEnd => Some(if in_object == Some(true) {
                Expected::Name
            } else {
                Expected::Value
            }),
            (Token::Mark, ']')
                if in_object == Some(false) && matches!(self.expected, Expected::CommaOrEnd | Expected::ValueOrEnd) =>
            {
                self.open.pop();
                Some(self.after_value())
            }
            (Token::Mark, '}')
                if in_object == Some(true) && matches!(self.expected, Expected::CommaOrEnd | Expected::NameOrEnd) =>
            {
                self.open.pop();
                Some(self.after_value())
            }
            _ => None,
        }
    }

    fn after_value(&self) -> Expected {
        if self.open.is_empty() {
            Expected::Nothing
        } else {
            Expected::CommaOrEnd
        }
    }
}

/// Whether `text` is a number of JSON, which has no leading zero, plus sign or bare point.
fn is_number(text: &str) -> bool {
    let is_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let text = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (text, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    is_digits(whole)
        && (whole == "0" || !whole.starts_with('0'))
        && fraction.is_none_or(is_digits)
        && exponent.is_none_or(|exponent| is_digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Option<(usize, &'static str)> {
        fault(text).map(|fault| (fault.at, fault.why))
    }

    #[test]
    fn json_has_no_fault() {
        for text in [
            "1",
            " \"é \\u00e9 \\ud800 \\n\" ",
            "[]",
            "{}",
            "[[], {}, [1, 2]]",
            "{\"a\": {\"b\": [true, false, null]}, \"a\": 0}",
            "-0",
            "0.10",
            "1E+400",
            "\"\u{7f}\"",
            "\r\n\t[\n1\n]\n",
        ] {
            assert_eq!(found(text), None, "{text}");
        }
        let deep = "[".repeat(5_000) + &"]".repeat(5_000);
        assert_eq!(found(&deep), None);
    }

    #[test]
    fn a_number_is_written_as_json_does() {
        for text in ["01", "+1", ".5", "1.", "1e", "1.2.3", "0x10", "--1", "1a", "-"] {
            assert!(fault(text).is_some(), "{text}");
        }
    }

    #[test]
    fn the_first_fault_says_where_and_why() {
        let in_list = Expected::CommaOrEnd.why(false);
        let in_object = Expected::CommaOrEnd.why(true);
        let value = Expected::Value.why(false);
        for (text, at, why) in [
            ("", 0, value),
            ("  ", 2, value),
            ("[1 2]", 3, in_list),
            ("[1,]", 3, value),
            ("[1", 2, in_list),
            ("[1}", 2, in_list),
            ("{\"a\" 1}", 5, Expected::Colon.why(true)),
            ("{\"a\": 1,}", 8, Expected::Name.why(true)),
            ("{\"a\": 1 \"b\": 2}", 8, in_object),
            ("{1: 1}", 1, Expected::NameOrEnd.why(true)),
            ("{a: 1}", 1, BAD_WORD),
            ("{'a': 1}", 1, NOT_JSON),
            ("{} {}", 3, Expected::Nothing.why(false)),
            ("True", 0, BAD_WORD),
            ("\"a", 0, OPEN_TEXT),
            ("\"a\\x\"", 2, BAD_ESCAPE),
            ("\"\\u12g4\"", 1, BAD_ESCAPE),
            ("\"a\nb\"", 2, BAD_TEXT),
            ("\u{a0}1", 0, NOT_JSON),
        ] {
            assert_eq!(found(text), Some((at, why)), "{text:?}");
        }
    }

    #[test]
    fn a_fault_is_placed_by_line_and_character() {
        for (text, place) in [("{\n  \"é\": x\n}", (2, 8)), ("[1,\n", (2, 1))] {
            assert_eq!(fault(text).map(|fault| fault.place(text)), Some(place), "{text}");
        }
    }
}
