//! One value in full, in pieces that are each quick to read and draw, so that what a value costs
//! does not grow with its size.

use std::fmt::Write;
use std::ops::Range;

use crate::dialect::bool_value;
use crate::grid::thousands;
use crate::marks;
use crate::type_class::TypeClass;

use super::json::{Json, NotLaidOut, Token};

/// About how many bytes of text a piece holds.
const PIECE: usize = 2048;
/// How far before its place a piece may end, to end with a line or a word.
const LOOK_BACK: usize = 1024;
/// The bytes on a line of a binary value, and the lines in a piece.
const LINE_BYTES: usize = 8;
const LINES: usize = 64;
/// How many hexadecimal digits are looked at to tell a binary value.
const DIGITS_READ: usize = 32;
/// How many times longer JSON may get by laying it out.
const JSON_GROWTH: usize = 16;
/// What a piece starts with when the one before it does not end with a line of the value.
const GOES_ON: &str = "↳";

/// How a value is laid out. It holds the text of laid out JSON; any other value stays where it is
/// and is handed to each call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    form: Form,
    too_large: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Form {
    Text,
    Json(Json),
    Hex,
}

/// Part of a value, as it is shown: with a mark for each character that would not show, as in a
/// grid, but with its line breaks as they are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Piece {
    pub text: String,
    /// The marks, and what the parts of JSON are, in order.
    pub tokens: Vec<(Range<usize>, Token)>,
}

/// A place in a value as it is shown: a piece, and a byte of its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub piece: usize,
    pub at: usize,
}

/// What a search in a value came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Found {
    Yes,
    No,
    /// Not in what was read of it, which was not all.
    NotAllRead,
}

impl Layout {
    /// Lays `value` out. JSON takes what it reads from `budget`, and is shown as it was sent once
    /// that is used up.
    pub fn new(value: &str, class: TypeClass, budget: &mut usize) -> Layout {
        let mut too_large = false;
        let form = match class {
            TypeClass::Binary if hex_digits(value).is_some() => Form::Hex,
            TypeClass::Json => match budget.checked_sub(value.len()) {
                Some(left) => {
                    *budget = left;
                    let most = value.len().saturating_mul(JSON_GROWTH).max(PIECE);
                    match Json::new(value, most) {
                        Ok(json) => Form::Json(json),
                        Err(why) => {
                            too_large = why == NotLaidOut::TooLarge;
                            Form::Text
                        }
                    }
                }
                None => {
                    too_large = true;
                    Form::Text
                }
            },
            _ => Form::Text,
        };
        Layout { form, too_large }
    }

    /// Whether it is JSON shown as it was sent, because it is too large, or nested too deep, to
    /// lay out.
    pub fn is_too_large(&self) -> bool {
        self.too_large
    }

    /// How many pieces `value` has, at least one.
    pub fn pieces(&self, value: &str) -> usize {
        let (all, each) = match &self.form {
            Form::Text => (value.len(), PIECE),
            Form::Json(json) => (json.text.len(), PIECE),
            Form::Hex => (byte_count(value), LINE_BYTES * LINES),
        };
        all.div_ceil(each).max(1)
    }

    /// How many lines the pieces `wanted` of `value` take before any of them wraps; `None` for text,
    /// which is not read through to know.
    pub fn lines(&self, value: &str, wanted: Range<usize>) -> Option<usize> {
        match &self.form {
            Form::Text => None,
            Form::Json(json) => {
                let part = &json.text[edge(&json.text, wanted.start)..edge(&json.text, wanted.end)];
                let ends = part.bytes().filter(|byte| *byte == b'\n').count();
                Some(ends + usize::from(wanted.end >= self.pieces(value)))
            }
            Form::Hex => {
                let all = byte_count(value).div_ceil(LINE_BYTES).max(1);
                Some(all.min(wanted.end * LINES).saturating_sub(wanted.start * LINES))
            }
        }
    }

    /// The text the pieces are cut from; `None` for bytes.
    fn text<'a>(&'a self, value: &'a str, class: TypeClass) -> Option<&'a str> {
        match &self.form {
            Form::Text => Some(written(value, class)),
            Form::Json(json) => Some(&json.text),
            Form::Hex => None,
        }
    }

    /// The piece `index` of `value`, whose type is of `class`.
    pub fn piece(&self, value: &str, class: TypeClass, index: usize) -> Piece {
        let Some(text) = self.text(value, class) else {
            return Piece {
                text: hex_lines(value, index),
                tokens: Vec::new(),
            };
        };
        let range = cut(text, index);
        let tokens = match &self.form {
            Form::Json(json) => json.tokens(&range),
            _ => Vec::new(),
        };
        marked(text, &range, &tokens)
    }

    /// What `value` holds from one place of what is shown to another. All of it is the value as it
    /// was sent. Part of it is that part of the text without the marks, or of the lines that show
    /// bytes. A character is in it when any part of its mark is.
    pub(super) fn copied(&self, value: &str, class: TypeClass, from: Place, to: Place) -> String {
        if let Some(text) = self.text(value, class) {
            let start = place(text, from, false);
            let end = place(text, to, true);
            return match (start, end) {
                (0, end) if end == text.len() => value.to_owned(),
                _ => text.get(start..end).unwrap_or_default().to_owned(),
            };
        }
        let last = self.pieces(value) - 1;
        let is_end = to.piece == last && to.at >= hex_lines(value, last).len();
        if is_end && from == (Place { piece: 0, at: 0 }) {
            return value.to_owned();
        }
        let mut copy = String::new();
        for index in from.piece..=to.piece.min(last) {
            let lines = hex_lines(value, index);
            let start = if index == from.piece { from.at } else { 0 };
            let end = if index == to.piece { to.at } else { lines.len() };
            if index > from.piece {
                copy.push('\n');
            }
            copy.push_str(lines.get(start..end.min(lines.len())).unwrap_or_default());
        }
        copy
    }

    /// Looks for `query`, in lower case, in `value` as it is shown, reading no more than `left`
    /// bytes and taking what it reads from them. Bytes are found by their digits, however these are
    /// spaced, and by their characters.
    pub(super) fn find(&self, value: &str, class: TypeClass, query: &str, left: &mut usize) -> Found {
        let (found, read, all) = match self.text(value, class) {
            Some(text) => {
                let read = &text[..text.floor_char_boundary(*left)];
                (read.to_lowercase().contains(query), read.len(), text.len())
            }
            None => {
                let digits = hex_digits(value).unwrap_or_default().as_bytes();
                let read = &digits[..digits.len().min(*left) & !1];
                (holds_bytes(read, query), read.len(), digits.len())
            }
        };
        *left -= read;
        if found {
            Found::Yes
        } else if read < all {
            Found::NotAllRead
        } else {
            Found::No
        }
    }
}

/// The word that stands for `value`: `true` or `false` for a boolean, however the server spells it.
fn word(value: &str, class: TypeClass) -> Option<&'static str> {
    let on = bool_value(value).filter(|_| class == TypeClass::Bool)?;
    Some(if on { "true" } else { "false" })
}

/// `value` as it is written out, before it is cut in pieces.
fn written(value: &str, class: TypeClass) -> &str {
    word(value, class).unwrap_or(value)
}

/// How many bytes `value` holds, as words.
pub fn size(value: &str, class: TypeClass) -> String {
    let bytes = match class {
        TypeClass::Binary if hex_digits(value).is_some() => byte_count(value),
        _ => value.len(),
    };
    let unit = if bytes == 1 { "byte" } else { "bytes" };
    format!("{} {unit}", thousands(bytes as u64))
}

/// Whether `value` is long enough for its size to be worth saying.
pub fn is_long(value: &str) -> bool {
    value.len() > PIECE
}

/// Where the piece `index` of `text` is.
fn cut(text: &str, index: usize) -> Range<usize> {
    edge(text, index)..edge(text, index + 1)
}

/// Where the piece `index` starts: after the last line or word that ends shortly before its place.
fn edge(text: &str, index: usize) -> usize {
    let place = index.saturating_mul(PIECE);
    if index == 0 || place >= text.len() {
        return place.min(text.len());
    }
    let place = text.floor_char_boundary(place);
    let from = text.floor_char_boundary(place - LOOK_BACK);
    let before = &text[from..place];
    let line = before.rfind('\n').map(|at| at + 1);
    let word = || before.char_indices().rfind(|(_, c)| c.is_whitespace());
    line.or_else(|| word().map(|(at, c)| at + c.len_utf8()))
        .map_or(place, |at| from + at)
}

/// The piece of `text` at `range` without the line end it shares with the piece after it, which
/// starts on its own line.
fn drawn<'a>(text: &'a str, range: &Range<usize>) -> &'a str {
    let piece = &text[range.clone()];
    match piece.strip_suffix('\n') {
        Some(line) if range.end < text.len() => line,
        _ => piece,
    }
}

/// Each character of the piece of `text` at `range` with where it is in the piece, and the ones
/// before and after it.
fn characters<'a>(
    text: &'a str,
    range: &Range<usize>,
) -> impl Iterator<Item = (usize, Option<char>, char, Option<char>)> + use<'a> {
    let piece = drawn(text, range);
    let mut before = text[..range.start].chars().next_back();
    let next = text[range.start + piece.len()..].chars().next();
    let mut chars = piece.char_indices().peekable();
    std::iter::from_fn(move || {
        let (at, ch) = chars.next()?;
        let after = chars.peek().map(|(_, ch)| *ch).or(next);
        Some((at, before.replace(ch), ch, after))
    })
}

/// The start of the piece of `text` at `range`: a mark when it is in the middle of a line.
fn opening(text: &str, range: &Range<usize>) -> marks::Line {
    let mut line = marks::Line::with_capacity(range.len() + GOES_ON.len());
    if range.start > 0 && !text[..range.start].ends_with('\n') {
        line.push_dimmed(GOES_ON);
    }
    line
}

/// Writes `ch` as a grid does, but a line break as it is.
fn write_shown(line: &mut marks::Line, before: Option<char>, ch: char, after: Option<char>) {
    match ch {
        '\n' => line.text.push('\n'),
        _ => line.push(before, ch, after),
    }
}

/// The piece of `text` at `range` with its marks, and its `parts` moved along with them.
fn marked(text: &str, range: &Range<usize>, parts: &[(Range<usize>, Token)]) -> Piece {
    let mut line = opening(text, range);
    let mut tokens: Vec<(Range<usize>, Token)> = Vec::new();
    if !line.text.is_empty() {
        tokens.push((0..line.text.len(), Token::Mark));
    }
    let mut parts = parts.iter().peekable();
    for (at, before, ch, after) in characters(text, range) {
        let start = line.text.len();
        write_shown(&mut line, before, ch, after);
        let end = line.text.len();
        while parts.next_if(|part| part.0.end <= at).is_some() {}
        let is_mark = line.dimmed.last().is_some_and(|mark| mark.end == end);
        let token = match parts.peek() {
            _ if is_mark => Token::Mark,
            Some(part) if part.0.start <= at => part.1,
            _ => continue,
        };
        match tokens.last_mut() {
            Some((last, kind)) if *kind == token && last.end == start => last.end = end,
            _ => tokens.push((start..end, token)),
        }
    }
    Piece {
        text: line.text,
        tokens,
    }
}

/// Where in `text` the place `shown` is. Inside a mark that is before the character it stands for,
/// or after it when `past`.
fn place(text: &str, shown: Place, past: bool) -> usize {
    let range = cut(text, shown.piece);
    let mut line = opening(text, &range);
    for (at, before, ch, after) in characters(text, &range) {
        if line.text.len() >= shown.at {
            return range.start + at;
        }
        write_shown(&mut line, before, ch, after);
        if line.text.len() > shown.at {
            return range.start + if past { at + ch.len_utf8() } else { at };
        }
    }
    range.start + drawn(text, &range).len()
}

/// The digits of a binary value in Postgres's hexadecimal form, `\x00ff`.
fn hex_digits(value: &str) -> Option<&str> {
    value.strip_prefix("\\x").filter(|digits| {
        digits.len().is_multiple_of(2) && digits.bytes().take(DIGITS_READ).all(|b| b.is_ascii_hexdigit())
    })
}

fn byte_count(value: &str) -> usize {
    hex_digits(value).map_or(0, |digits| digits.len() / 2)
}

/// Whether the bytes written as `digits` hold `query`, as digits or as the characters they are.
fn holds_bytes(digits: &[u8], query: &str) -> bool {
    let spaced: String = query.split_whitespace().collect();
    let wanted = spaced.strip_prefix("\\x").unwrap_or(&spaced).as_bytes();
    let is_digits = !wanted.is_empty() && wanted.iter().all(u8::is_ascii_hexdigit);
    let starts_at = |at: usize| {
        let there = digits.get(at..at + wanted.len());
        there.is_some_and(|there| there.eq_ignore_ascii_case(wanted))
    };
    if is_digits && (0..digits.len()).step_by(2).any(starts_at) {
        return true;
    }
    let (bytes, _) = digits.as_chunks::<2>();
    let ascii: String = bytes.iter().map(|[high, low]| character(*high, *low)).collect();
    ascii.to_ascii_lowercase().contains(query)
}

/// Lines of a binary value: where each starts, its bytes, and the characters they are in ASCII. A
/// value of no bytes says so.
fn hex_lines(value: &str, index: usize) -> String {
    let digits = hex_digits(value).unwrap_or_default().as_bytes();
    let last = digits.len() / 2;
    if last == 0 {
        return size(value, TypeClass::Binary);
    }
    let places = match last {
        0..=0xffff => 4,
        0x1_0000..=0xff_ffff => 6,
        _ => 8,
    };
    let first = index * LINES * LINE_BYTES;
    let lines = (first..last.min(first + LINES * LINE_BYTES)).step_by(LINE_BYTES);
    let mut out = String::new();
    for start in lines {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = write!(out, "{start:0places$x} ");
        let mut ascii = String::with_capacity(LINE_BYTES);
        for at in start..start + LINE_BYTES {
            let Some(&[high, low]) = digits.get(at * 2..at * 2 + 2) else {
                out.push_str("   ");
                continue;
            };
            let _ = write!(out, " {}{}", high as char, low as char);
            ascii.push(character(high, low));
        }
        let _ = write!(out, "  {ascii}");
    }
    out
}

/// The character the byte written as `high` and `low` is in ASCII, or a dot for one that has none.
fn character(high: u8, low: u8) -> char {
    let digit = |b: u8| (b as char).to_digit(16);
    let byte = || u8::try_from(digit(high)? * 16 + digit(low)?).ok();
    byte()
        .filter(|byte| matches!(byte, b' '..=b'~'))
        .map_or('.', char::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: usize = 1 << 18;
    const START: Place = Place { piece: 0, at: 0 };

    fn pieces(value: &str, class: TypeClass) -> Vec<String> {
        let layout = Layout::new(value, class, &mut { BUDGET });
        (0..layout.pieces(value))
            .map(|i| layout.piece(value, class, i).text)
            .collect()
    }

    fn copied(value: &str, class: TypeClass, from: Place, to: Place) -> String {
        Layout::new(value, class, &mut { BUDGET }).copied(value, class, from, to)
    }

    /// The end of what is shown of `value`.
    fn end(value: &str, class: TypeClass) -> Place {
        let pieces = pieces(value, class);
        Place {
            piece: pieces.len() - 1,
            at: pieces.last().map_or(0, String::len),
        }
    }

    fn marks(piece: &Piece) -> Vec<&str> {
        let marks = piece.tokens.iter().filter(|(_, token)| *token == Token::Mark);
        marks.map(|(range, _)| &piece.text[range.clone()]).collect()
    }

    #[test]
    fn a_short_value_is_one_piece_as_it_was_sent() {
        for value in ["", "one", "two\nlines\n", " spaced "] {
            assert_eq!(pieces(value, TypeClass::Text), [value]);
        }
        assert_eq!(pieces("t", TypeClass::Bool), ["true"]);
        assert_eq!(pieces("t", TypeClass::Text), ["t"]);
        assert_eq!(pieces("maybe", TypeClass::Bool), ["maybe"]);
    }

    #[test]
    fn a_character_that_would_not_show_has_the_mark_a_grid_gives_it() {
        let value = "a\tb\r\nc\u{200b}d\u{202e}\re";
        let layout = Layout::new(value, TypeClass::Text, &mut { BUDGET });
        let piece = layout.piece(value, TypeClass::Text, 0);
        assert_eq!(piece.text, "a⇥b␍\nc<U+200B>d<U+202E>␍e");
        assert_eq!(marks(&piece), ["⇥", "␍", "<U+200B>", "<U+202E>␍"]);
        for typed in ["a⇥b", "a<U+200B>b"] {
            let layout = Layout::new(typed, TypeClass::Text, &mut { BUDGET });
            assert!(layout.piece(typed, TypeClass::Text, 0).tokens.is_empty());
        }
    }

    #[test]
    fn the_parts_of_json_stay_with_their_text_beside_a_mark() {
        let value = "[\"a\u{200b}b\",1]";
        let layout = Layout::new(value, TypeClass::Json, &mut { BUDGET });
        let piece = layout.piece(value, TypeClass::Json, 0);
        assert_eq!(piece.text, "[\n  \"a<U+200B>b\",\n  1\n]");
        let parts: Vec<(&str, Token)> = piece
            .tokens
            .iter()
            .map(|(range, token)| (&piece.text[range.clone()], *token))
            .collect();
        assert_eq!(
            parts,
            [
                ("[", Token::Punctuation),
                ("\"a", Token::String),
                ("<U+200B>", Token::Mark),
                ("b\"", Token::String),
                (",", Token::Punctuation),
                ("1", Token::Number),
                ("]", Token::Punctuation),
            ]
        );
    }

    #[test]
    fn the_lines_of_a_value_are_those_of_its_pieces() {
        let bytes = format!("\\x{}", "00".repeat(LINES * LINE_BYTES * 2 + 9));
        let json = format!("[{}1]", "{\"a\": [1, 2]},".repeat(400));
        for (value, class) in [
            (bytes.as_str(), TypeClass::Binary),
            ("\\x", TypeClass::Binary),
            (json.as_str(), TypeClass::Json),
            ("{}", TypeClass::Json),
        ] {
            let layout = Layout::new(value, class, &mut { BUDGET });
            let pieces = pieces(value, class);
            let shown: Vec<usize> = pieces.iter().map(|piece| piece.split('\n').count()).collect();
            let each: Vec<usize> = (0..pieces.len())
                .filter_map(|i| layout.lines(value, i..i + 1))
                .collect();
            assert_eq!(each, shown);
            assert_eq!(layout.lines(value, 0..pieces.len()), Some(shown.iter().sum::<usize>()));
        }
        let layout = Layout::new("a\nb", TypeClass::Text, &mut { BUDGET });
        assert_eq!(layout.lines("a\nb", 0..1), None);
    }

    #[test]
    fn the_pieces_of_a_long_text_hold_all_of_it_and_end_with_a_line() {
        let text: String = (0..2_000).map(|i| format!("line {i} é\n")).collect();
        let pieces = pieces(&text, TypeClass::Text);
        assert!(pieces.len() > 5);
        assert!(pieces.iter().all(|piece| piece.len() <= PIECE + LOOK_BACK));
        assert!(pieces.iter().all(|piece| piece.starts_with("line ")));
        assert_eq!(pieces.join("\n"), text);
    }

    #[test]
    fn a_piece_that_goes_on_in_a_line_says_so() {
        let words = "word ".repeat(1_000);
        for text in [words, "é".repeat(5_000), "a".repeat(PIECE * 2)] {
            let cut = pieces(&text, TypeClass::Text);
            assert!(!cut[0].starts_with(GOES_ON));
            let mut whole = cut[0].clone();
            for piece in &cut[1..] {
                whole.push_str(piece.strip_prefix(GOES_ON).expect("it goes on"));
            }
            assert_eq!(whole, text);
        }
    }

    #[test]
    fn a_carriage_return_at_a_cut_is_not_lost() {
        let text = format!("{}\r{}", "a".repeat(PIECE - 1), "b".repeat(PIECE));
        let cut = pieces(&text, TypeClass::Text);
        assert!(cut[0].ends_with("a␍"));
        assert!(cut[1].starts_with("↳b"));
    }

    #[test]
    fn all_of_a_value_is_copied_as_it_was_sent() {
        let long = "no line ends\there ".repeat(1_000);
        let bytes = format!("\\x{}", "0a".repeat(2_000));
        for (value, class) in [
            ("t", TypeClass::Bool),
            ("a\tb\r\n", TypeClass::Text),
            (r#"{"a":1}"#, TypeClass::Json),
            ("\\x", TypeClass::Binary),
            (bytes.as_str(), TypeClass::Binary),
            (long.as_str(), TypeClass::Text),
        ] {
            assert_eq!(copied(value, class, START, end(value, class)), value);
        }
    }

    #[test]
    fn part_of_a_value_is_copied_without_its_marks() {
        let part = |value: &str, class, from, to| {
            copied(value, class, Place { piece: 0, at: from }, Place { piece: 0, at: to })
        };
        let value = "a\tb\u{200b}c";
        assert_eq!(part(value, TypeClass::Text, 0, 4), "a\t");
        assert_eq!(
            part(value, TypeClass::Text, 4, 6),
            "b\u{200b}",
            "a mark counts when part of it is taken"
        );
        assert_eq!(part(value, TypeClass::Text, 7, 14), "\u{200b}c");
        assert_eq!(part("[1,2]", TypeClass::Json, 2, 6), "  1,");
        assert_eq!(part("\\x4142", TypeClass::Binary, 6, 11), "41 42");
    }

    #[test]
    fn a_copy_over_a_cut_has_what_the_value_has_there() {
        let lines = "a line of text\n".repeat(1_000);
        let words = "word ".repeat(1_000);
        for value in [&lines, &words] {
            let first = cut(value, 0);
            let to = Place { piece: 1, at: 10 };
            let copy = copied(value, TypeClass::Text, Place { piece: 0, at: 5 }, to);
            assert!(copy.len() > first.len());
            assert_eq!(copy, value[5..5 + copy.len()]);
        }
        let bytes = format!("\\x{}", "41".repeat(LINES * LINE_BYTES * 2));
        let from = Place {
            piece: 0,
            at: pieces(&bytes, TypeClass::Binary)[0].len() - 2,
        };
        let copy = copied(&bytes, TypeClass::Binary, from, Place { piece: 1, at: 4 });
        assert_eq!(copy, "AA\n0200");
    }

    #[test]
    fn json_is_laid_out_and_anything_else_in_its_column_is_not() {
        assert_eq!(pieces(r#"{"a":1}"#, TypeClass::Json), ["{\n  \"a\": 1\n}"]);
        assert_eq!(pieces("{broken", TypeClass::Json), ["{broken"]);
        let layout = |value| Layout::new(value, TypeClass::Json, &mut { BUDGET });
        let piece = layout("[1]").piece("[1]", TypeClass::Json, 0);
        assert!(piece.tokens.contains(&(4..5, Token::Number)));
        assert!(!layout("[1]").is_too_large() && !layout("{broken").is_too_large());
    }

    #[test]
    fn json_over_the_budget_is_shown_as_sent_and_says_so() {
        let mut budget = 10;
        let first = Layout::new("[1,2,3]", TypeClass::Json, &mut budget);
        let second = Layout::new("[1,2,3]", TypeClass::Json, &mut budget);
        assert!(!first.is_too_large() && second.is_too_large());
        assert_eq!(second.piece("[1,2,3]", TypeClass::Json, 0).text, "[1,2,3]");
        assert_eq!(budget, 3);
    }

    #[test]
    fn json_nested_too_deep_is_shown_as_sent_and_says_so() {
        let deep = format!("{}1{}", "[1,".repeat(500), "]".repeat(500));
        let layout = Layout::new(&deep, TypeClass::Json, &mut { BUDGET });
        assert!(layout.is_too_large());
        assert_eq!(layout.piece(&deep, TypeClass::Json, 0).text, deep);
    }

    #[test]
    fn bytes_are_listed_with_where_they_are_and_their_characters() {
        let second = format!("0008  41{}A", " ".repeat(23));
        assert_eq!(
            pieces("\\x89504e470d0a1a0a41", TypeClass::Binary),
            [format!("0000  89 50 4e 47 0d 0a 1a 0a  .PNG....\n{second}")]
        );
        let long = format!("\\x{}", "00".repeat(LINES * LINE_BYTES + 1));
        let pieces = pieces(&long, TypeClass::Binary);
        assert_eq!(pieces.len(), 2);
        assert!(pieces[1].starts_with("0200  00 "));
        assert_eq!(size(&long, TypeClass::Binary), "513 bytes");
    }

    #[test]
    fn binary_in_another_form_is_shown_as_text() {
        for value in ["abc", "\\x0", "\\xzz"] {
            assert_eq!(pieces(value, TypeClass::Binary), [value]);
        }
        assert_eq!(pieces("\\x", TypeClass::Binary), ["0 bytes"]);
        assert_eq!(size("\\xff", TypeClass::Binary), "1 byte");
        assert_eq!(size("\\xff", TypeClass::Text), "4 bytes");
    }

    #[test]
    fn a_very_large_value_is_reached_in_the_middle() {
        let text = "0123456789abcde\n".repeat(1 << 20);
        let layout = Layout::new(&text, TypeClass::Text, &mut { BUDGET });
        let piece = layout.piece(&text, TypeClass::Text, layout.pieces(&text) / 2);
        assert!(!piece.text.is_empty() && piece.text.len() <= PIECE + LOOK_BACK);
    }

    #[test]
    fn bytes_are_found_by_their_digits_and_their_characters() {
        let value = "\\x89504E470d0a1a0a41";
        let layout = Layout::new(value, TypeClass::Binary, &mut { BUDGET });
        let find = |query: &str| layout.find(value, TypeClass::Binary, query, &mut { BUDGET });
        for query in ["89 50", "504e", "\\x8950", "0a 41", "png", "9"] {
            let wanted = if query == "9" { Found::No } else { Found::Yes };
            assert_eq!(find(query), wanted, "{query}");
        }
        assert_eq!(find("95 04"), Found::No, "it is not where a byte starts");
        assert_eq!(layout.find(value, TypeClass::Binary, "png", &mut 3), Found::NotAllRead);
    }
}
