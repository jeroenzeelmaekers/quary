//! The words, literals, comments and symbols of a statement, read by the splitter's own scanners.

use std::ops::Range;

use super::Flavor;
use super::rules::Rules;
use super::scan::{self, Scan};

/// How a literal's content spells the characters that need it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quoting {
    /// Only its quote, by doubling it.
    Doubled,
    /// Its quote doubled, and backslash escapes: `E'…'`, and every string in MySQL.
    Backslash,
    /// `U&'…'`.
    Unicode,
    /// `$tag$…$tag$`, as it is.
    Dollar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PieceKind {
    Word,
    /// A quoted identifier.
    Name,
    Literal(Quoting),
    Comment,
    /// A number or any other character.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    pub kind: PieceKind,
    /// All of it, with the quotes and prefix of a literal.
    pub range: Range<usize>,
    /// What is between its quotes, or after a comment's opening; the whole of anything else.
    pub content: Range<usize>,
    pub closed: bool,
}

impl Piece {
    fn plain(kind: PieceKind, range: Range<usize>) -> Piece {
        Piece {
            kind,
            content: range.clone(),
            range,
            closed: true,
        }
    }

    fn enclosed(kind: PieceKind, start: usize, content: usize, scan: &Scan, closing: usize) -> Piece {
        let end = if scan.closed { scan.end - closing } else { scan.end };
        Piece {
            kind,
            range: start..scan.end,
            content: content.min(end)..end,
            closed: scan.closed,
        }
    }
}

/// Everything in `sql` but whitespace, in order. The statements in a comment that MySQL runs,
/// `/*! … */`, are read like the rest.
pub(crate) fn pieces(sql: &str, flavor: Flavor) -> Vec<Piece> {
    let bytes = sql.as_bytes();
    let rules = Rules::of(flavor.into());
    let mut pieces = Vec::new();
    let mut at = 0;
    while let Some(first) = sql.get(at..).and_then(|rest| rest.chars().next()) {
        if is_blank(first) {
            at += first.len_utf8();
            continue;
        }
        if rules.executable_comments
            && let Some(inside) = executable_comment(bytes, at)
        {
            at = inside;
            continue;
        }
        let piece = piece(sql, at, &rules);
        at = piece.range.end;
        pieces.push(piece);
    }
    pieces
}

/// Whether `c` is a space, or looks like one: SQL pasted from a page or a chat holds those too.
pub(crate) fn is_blank(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}')
}

fn piece(sql: &str, at: usize, rules: &Rules) -> Piece {
    let bytes = sql.as_bytes();
    let byte = bytes[at];
    let next = bytes.get(at + 1).copied();
    match byte {
        b'\'' => literal(bytes, at, at, plain_quoting(rules)),
        b'"' if rules.double_quoted_strings => literal(bytes, at, at, plain_quoting(rules)),
        b'"' => name(at, &scan::quoted(bytes, at, b'"', false)),
        b'`' if rules.backticks => name(at, &scan::quoted(bytes, at, b'`', false)),
        b'[' if rules.brackets => name(at, &scan::bracketed(bytes, at)),
        b'$' if rules.dollar_quotes => match scan::dollar_quote(bytes, at) {
            Ok(body) => {
                let tag = 2 + bytes[at + 1..].iter().take_while(|&&byte| byte != b'$').count();
                Piece::enclosed(PieceKind::Literal(Quoting::Dollar), at, at + tag, &body, tag)
            }
            Err(_) => Piece::plain(PieceKind::Other, at..at + 1),
        },
        b'-' if next == Some(b'-')
            && (!rules.dashes_need_space || bytes.get(at + 2).is_none_or(|&after| after <= b' ')) =>
        {
            line_comment(bytes, at, 2)
        }
        b'#' if rules.hash_comments => line_comment(bytes, at, 1),
        b'/' if next == Some(b'*') => {
            let comment = scan::block_comment(bytes, at, rules.nested_comments);
            Piece::enclosed(PieceKind::Comment, at, at + 2, &comment, 2)
        }
        _ if scan::starts_word(byte) => word(sql, at, rules),
        _ if byte.is_ascii_digit() => Piece::plain(PieceKind::Other, at..word_end(sql, at)),
        _ => Piece::plain(PieceKind::Other, at..at + 1),
    }
}

fn plain_quoting(rules: &Rules) -> Quoting {
    match rules.backslash_escapes {
        true => Quoting::Backslash,
        false => Quoting::Doubled,
    }
}

fn literal(bytes: &[u8], start: usize, open: usize, quoting: Quoting) -> Piece {
    let scan = scan::quoted(bytes, open, bytes[open], quoting == Quoting::Backslash);
    Piece::enclosed(PieceKind::Literal(quoting), start, open + 1, &scan, 1)
}

fn name(start: usize, scan: &Scan) -> Piece {
    Piece::enclosed(PieceKind::Name, start, start + 1, scan, 1)
}

fn line_comment(bytes: &[u8], start: usize, opening: usize) -> Piece {
    let end = scan::line_end(bytes, start);
    Piece {
        content: start + opening..end,
        ..Piece::plain(PieceKind::Comment, start..end)
    }
}

fn word_end(sql: &str, start: usize) -> usize {
    let end = scan::word_end(sql.as_bytes(), start, None);
    sql[start..end].find(is_blank).map_or(end, |blank| start + blank)
}

/// A word, or the literal it is the prefix of.
fn word(sql: &str, start: usize, rules: &Rules) -> Piece {
    let bytes = sql.as_bytes();
    let end = word_end(sql, start);
    let word = &bytes[start..end];
    let charset = rules.flavor == Flavor::MySql && word.starts_with(b"_");
    match (word, &bytes[end..]) {
        (b"e" | b"E", [b'\'', ..]) if rules.escape_prefix => literal(bytes, start, end, Quoting::Backslash),
        (b"u" | b"U", [b'&', b'\'', ..]) => literal(bytes, start, end + 1, Quoting::Unicode),
        (b"n" | b"N" | b"x" | b"X" | b"b" | b"B", [b'\'', ..]) => literal(bytes, start, end, plain_quoting(rules)),
        (_, [b'\'' | b'"', ..]) if charset => literal(bytes, start, end, plain_quoting(rules)),
        _ => Piece::plain(PieceKind::Word, start..end),
    }
}

/// Where the statements in a comment that MySQL or MariaDB runs begin, after its version.
fn executable_comment(bytes: &[u8], at: usize) -> Option<usize> {
    let opening = [&b"/*!"[..], b"/*M!"]
        .into_iter()
        .find(|opening| bytes[at..].starts_with(opening))?;
    let start = at + opening.len();
    let version = bytes[start..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    Some(start + version)
}
