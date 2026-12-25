//! What a literal says, and where in the SQL each part of it is spelled.

use std::ops::Range;

use crate::split::pieces::{Piece, PieceKind, Quoting};

pub(super) struct Text {
    pub text: String,
    /// For every byte of `text`, and its end, where the character it is of starts in the SQL.
    sources: Vec<usize>,
}

impl Text {
    /// What `parts`, one piece or literals that the server reads as one, say together.
    pub fn of(sql: &str, parts: &[Piece]) -> Text {
        let mut whole = Text {
            text: String::new(),
            sources: Vec::new(),
        };
        for part in parts {
            let quoting = match part.kind {
                PieceKind::Literal(quoting) => quoting,
                PieceKind::Name if part.escape.is_some() => Quoting::Unicode,
                PieceKind::Name => Quoting::Doubled,
                _ => Quoting::Dollar,
            };
            let said = Text::decode(sql, part.content.clone(), quoting, part.escape.unwrap_or('\\'));
            whole.sources.pop();
            whole.text.push_str(&said.text);
            whole.sources.extend(said.sources);
        }
        whole
    }

    fn decode(sql: &str, content: Range<usize>, quoting: Quoting, escape: char) -> Text {
        let quote = sql[..content.start].chars().next_back();
        let mut text = String::with_capacity(content.len());
        let mut sources = Vec::with_capacity(content.len() + 1);
        let mut at = content.start;
        while let Some(rest) = sql.get(at..content.end)
            && let Some(first) = rest.chars().next()
        {
            let plain = (first, first.len_utf8());
            let (value, len) = match quoting {
                Quoting::Dollar => plain,
                _ if Some(first) == quote && rest[1..].starts_with(first) => (first, 2),
                Quoting::Backslash if first == '\\' => backslash(&rest[1..]).unwrap_or(plain),
                Quoting::Unicode if first == escape => unicode(&rest[first.len_utf8()..], escape).unwrap_or(plain),
                _ => plain,
            };
            text.push(value);
            sources.resize(text.len(), at);
            at += len;
        }
        sources.push(content.end);
        Text { text, sources }
    }

    /// Where the bytes `range` of the text are in the SQL.
    pub fn source(&self, range: &Range<usize>) -> Range<usize> {
        self.sources[range.start]..self.sources[range.end]
    }
}

/// The character an escape stands for and the escape's length, given what follows its `\`.
fn backslash(rest: &str) -> Option<(char, usize)> {
    let next = rest.chars().next()?;
    let number = match next {
        'x' => code(&rest[1..], 16, 2, 1).map(|(c, len)| (c, len + 2)),
        'u' => code(&rest[1..], 16, 4, 4).map(|(c, len)| (c, len + 2)),
        'U' => code(&rest[1..], 16, 8, 8).map(|(c, len)| (c, len + 2)),
        '0'..='7' => code(rest, 8, 3, 1).map(|(c, len)| (c, len + 1)),
        _ => None,
    };
    let value = match next {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        _ => next,
    };
    number.or(Some((value, 1 + next.len_utf8())))
}

/// The same for `U&'…'`, whose `escape` is one byte long.
fn unicode(rest: &str, escape: char) -> Option<(char, usize)> {
    if rest.starts_with(escape) {
        return Some((escape, 2));
    }
    match rest.strip_prefix('+') {
        Some(digits) => code(digits, 16, 6, 6).map(|(c, len)| (c, len + 2)),
        None => code(rest, 16, 4, 4).map(|(c, len)| (c, len + 1)),
    }
}

/// The character whose number the first digits of `text` are, `min` to `max` of them, and how
/// many it took.
fn code(text: &str, radix: u32, max: usize, min: usize) -> Option<(char, usize)> {
    let len = text.chars().take(max).take_while(|c| c.is_digit(radix)).count();
    if len < min {
        return None;
    }
    let value = u32::from_str_radix(&text[..len], radix).ok()?;
    Some((char::from_u32(value)?, len))
}
