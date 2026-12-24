//! One line of a cell, with a mark for every character that would show as nothing or as a plain
//! space, so that two values that differ in one do not look the same.

use std::ops::Range;

const ZERO_WIDTH_NON_JOINER: char = '\u{200c}';
const ZERO_WIDTH_JOINER: char = '\u{200d}';
const EMOJI_VARIATION: char = '\u{fe0f}';
const KEYCAP: char = '\u{20e3}';

/// The text of a cell while it is written.
#[derive(Debug, Default)]
pub(crate) struct Line {
    pub text: String,
    /// The byte ranges of `text` to draw dimmed, in order.
    pub dimmed: Vec<Range<usize>>,
    /// Whether a mark stands for a character of the value.
    pub marked: bool,
}

impl From<String> for Line {
    fn from(text: String) -> Line {
        Line {
            text,
            ..Line::default()
        }
    }
}

impl Line {
    /// Text that starts out empty, with room for `bytes`.
    pub fn with_capacity(bytes: usize) -> Line {
        String::with_capacity(bytes).into()
    }

    /// `value` on one line, cut short with `…` after `max` characters.
    pub fn of(value: &str, max: usize) -> Line {
        let mut line = Line::with_capacity(value.len().min(max + 4));
        let mut chars = value.chars().peekable();
        let mut before = None;
        for _ in 0..max {
            let Some(ch) = chars.next() else {
                return line;
            };
            line.push(before.replace(ch), ch, chars.peek().copied());
        }
        if chars.peek().is_some() {
            line.push_dimmed("…");
        }
        line
    }

    /// Writes `ch`, which stands between `before` and `after` in the value: a line break as `↵`,
    /// a tab as `⇥`, a carriage return as `␍`, and any other character that would not show by its
    /// code, as in `<U+200B>`. One that a script or an emoji uses where it stands is kept.
    pub fn push(&mut self, before: Option<char>, ch: char, after: Option<char>) {
        match ch {
            '\n' => self.push_mark("↵"),
            '\t' => self.push_mark("⇥"),
            '\r' => self.push_mark("␍"),
            _ if is_hidden(ch) && !is_in_use(before, ch, after) => {
                self.push_mark(&format!("<U+{:04X}>", u32::from(ch)));
            }
            _ => self.text.push(ch),
        }
    }

    fn push_mark(&mut self, mark: &str) {
        self.marked = true;
        self.push_dimmed(mark);
    }

    /// Writes `text` dimmed, as a mark, a cut or a value's punctuation is.
    pub fn push_dimmed(&mut self, text: &str) {
        let start = self.text.len();
        self.text.push_str(text);
        match self.dimmed.last_mut() {
            Some(last) if last.end == start => last.end = self.text.len(),
            _ => self.dimmed.push(start..self.text.len()),
        }
    }
}

/// Whether `ch` shows as nothing or as a space that is not the plain one: control characters,
/// Unicode's other spaces, its default-ignorable characters and its blank letters.
fn is_hidden(ch: char) -> bool {
    ch.is_control()
        || (ch != ' ' && ch.is_whitespace())
        || is_variation(ch)
        || matches!(
            ch,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{17b4}'
                | '\u{17b5}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

fn is_variation(ch: char) -> bool {
    matches!(
        ch,
        '\u{180b}'..='\u{180d}' | '\u{180f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}'
    )
}

/// Whether the hidden `ch` shapes the text it stands in: a joiner between two letters of a script
/// that joins them or between two emoji, or a variation selector after what it can vary.
fn is_in_use(before: Option<char>, ch: char, after: Option<char>) -> bool {
    let Some(before) = before else {
        return false;
    };
    let joins_letters = joins(before) && after.is_some_and(joins);
    match ch {
        ZERO_WIDTH_NON_JOINER => joins_letters,
        ZERO_WIDTH_JOINER => {
            joins_letters || ((is_picture(before) || before == EMOJI_VARIATION) && after.is_some_and(is_picture))
        }
        '\u{fe00}'..='\u{fe0f}' => is_picture(before) || is_ideograph(before) || after == Some(KEYCAP),
        '\u{e0100}'..='\u{e01ef}' => is_ideograph(before),
        _ if is_variation(ch) => matches!(before, '\u{1820}'..='\u{18aa}'),
        _ => false,
    }
}

/// Whether `ch` is of a script whose letters a joiner shapes: Arabic and its relatives, the
/// scripts of India, Burmese, Khmer and Mongolian.
fn joins(ch: char) -> bool {
    matches!(
        ch,
        '\u{620}'..='\u{dff}'
            | '\u{1000}'..='\u{109f}'
            | '\u{1780}'..='\u{18aa}'
            | '\u{fb50}'..='\u{fdff}'
            | '\u{fe70}'..='\u{fefc}'
            | '\u{11000}'..='\u{11fff}'
            | '\u{1e900}'..='\u{1e95f}'
    )
}

fn is_picture(ch: char) -> bool {
    matches!(
        ch,
        '©' | '®'
            | '\u{203c}'
            | '\u{2049}'
            | '\u{2122}'
            | '\u{2139}'
            | '\u{2190}'..='\u{27ff}'
            | '\u{2900}'..='\u{2bff}'
            | '\u{3030}'
            | '\u{303d}'
            | '\u{3297}'
            | '\u{3299}'
            | '\u{1f000}'..='\u{1faff}'
    )
}

fn is_ideograph(ch: char) -> bool {
    matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> String {
        Line::of(value, 240).text
    }

    fn dimmed(line: &Line) -> Vec<&str> {
        line.dimmed.iter().map(|r| &line.text[r.clone()]).collect()
    }

    #[test]
    fn a_line_is_cut_after_its_longest() {
        assert_eq!(Line::of("abc", 3).text, "abc");
        let cut = Line::of("abcd", 3);
        assert_eq!((cut.text.as_str(), cut.marked), ("abc…", false));
        assert_eq!(dimmed(&cut), ["…"]);
    }

    #[test]
    fn line_breaks_and_tabs_have_a_sign() {
        assert_eq!(text("a\r\nb\tc"), "a␍↵b⇥c");
    }

    #[test]
    fn what_would_not_show_is_marked_by_its_code() {
        for ch in [
            '\u{7}',
            '\u{85}',
            '\u{ad}',
            '\u{34f}',
            '\u{115f}',
            '\u{200b}',
            '\u{200d}',
            '\u{202e}',
            '\u{2060}',
            '\u{2800}',
            '\u{3164}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{ffa0}',
            '\u{e0041}',
            '\u{e0100}',
        ] {
            let code = format!("<U+{:04X}>", u32::from(ch));
            assert_eq!(text(&format!("a{ch}b")), format!("a{code}b"));
            assert_eq!(text(&format!("José{ch}")), format!("José{code}"));
            assert_eq!(text(&ch.to_string()), code);
        }
    }

    #[test]
    fn only_the_plain_space_is_left_as_it_is() {
        assert_eq!(text("a b"), "a b");
        for ch in ['\u{a0}', '\u{2003}', '\u{200a}', '\u{202f}', '\u{205f}', '\u{3000}'] {
            let shown = text(&format!("a{ch}b"));
            assert_eq!(shown, format!("a<U+{:04X}>b", u32::from(ch)));
        }
    }

    #[test]
    fn what_shapes_a_script_or_an_emoji_is_kept() {
        for value in [
            "👩\u{200d}🔬",
            "👩🏽\u{200d}🔬",
            "❤\u{fe0f}\u{200d}🔥",
            "1\u{fe0f}\u{20e3}",
            "می\u{200c}خواهم",
            "क्\u{200d}ष",
            "葛\u{e0100}",
        ] {
            assert_eq!(text(value), value);
        }
    }

    #[test]
    fn a_joiner_is_marked_where_nothing_needs_it() {
        for (value, shown) in [
            ("José\u{200d}", "José<U+200D>"),
            ("é\u{200d}é", "é<U+200D>é"),
            ("👩\u{200d}", "👩<U+200D>"),
            ("👩\u{200c}🔬", "👩<U+200C>🔬"),
            ("م\u{200d}a", "م<U+200D>a"),
        ] {
            assert_eq!(text(value), shown);
        }
    }

    #[test]
    fn a_mark_is_dimmed_and_the_same_text_typed_out_is_not() {
        for (hidden, typed) in [("a\tb", "a⇥b"), ("a\u{200b}b", "a<U+200B>b")] {
            let (hidden, typed) = (Line::of(hidden, 240), Line::of(typed, 240));
            assert_eq!(hidden.text, typed.text);
            assert_eq!(dimmed(&hidden).concat(), hidden.text[1..hidden.text.len() - 1]);
            assert!(hidden.marked);
            assert!(typed.dimmed.is_empty() && !typed.marked);
        }
    }
}
