use std::ops::Range;

use super::Syntax;
use super::delimiter::Delimiter;
use super::rules::Rules;
use super::scan::{self, Scan};

/// What a [`Token`] is, by its spelling alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// A keyword or an unquoted name.
    Word,
    /// A name in double quotes, backticks or brackets.
    QuotedIdentifier,
    /// A string constant with its quotes: `'…'`, `E'…'`, `$tag$…$tag$`, and MySQL's `"…"`.
    String,
    /// Digits and the letters that follow them. The point of `1.5` is a symbol of its own.
    Number,
    /// A Postgres `$1`.
    Parameter,
    Comment,
    /// A MySQL `/*! … */` or MariaDB `/*M! … */`, which the server may run.
    ExecutableComment,
    /// One other character, or `::` or `:=`, so a `:` right before a word is neither a cast nor
    /// an assignment.
    Symbol,
}

/// One token of a script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    /// Its bytes in the script; both ends are char boundaries.
    pub range: Range<usize>,
    /// Whether a string, quoted identifier or comment is closed before the script ends.
    pub closed: bool,
}

impl Token {
    pub fn text<'a>(&self, sql: &'a str) -> &'a str {
        sql.get(self.range.clone()).unwrap_or_default()
    }
}

/// The tokens of a statement; see [`tokens`].
pub struct Tokens<'a> {
    sql: &'a str,
    rules: Rules,
    at: usize,
    escapes: Escapes,
}

/// The tokens of `sql` in order, comments included and whitespace left out: what the splitter
/// reads. It takes one statement's text: `DELIMITER` lines and the data after a `COPY … FROM
/// stdin` are not SQL and come out as whatever tokens they resemble.
pub fn tokens(sql: &str, syntax: impl Into<Syntax>) -> Tokens<'_> {
    Tokens {
        sql,
        rules: Rules::of(syntax.into()),
        at: 0,
        escapes: Escapes::default(),
    }
}

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        let bytes = self.sql.as_bytes();
        let start = scan::skip_space(bytes, self.at);
        self.escapes.skip(&bytes[self.at..start]);
        self.at = start;
        let first = *bytes.get(start)?;
        let lexeme = lex(bytes, start, first, &self.rules, None, self.escapes);
        self.escapes.pass(first, lexeme.kind);
        self.at = lexeme.end;
        Some(Token {
            kind: lexeme.kind,
            range: start..lexeme.end,
            closed: lexeme.closed,
        })
    }
}

/// Whether the next string goes on where an `E'…'` ended. Postgres joins strings with only
/// whitespace, a line end and `--` comments between them, and reads backslashes in each part the
/// way the first one does.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Escapes {
    follows_escape_string: bool,
    line_ended: bool,
}

impl Escapes {
    pub fn skip(&mut self, space: &[u8]) {
        if self.follows_escape_string {
            self.line_ended |= space.iter().any(|byte| matches!(byte, b'\n' | b'\r'));
        }
    }

    pub fn pass(&mut self, first: u8, kind: TokenKind) {
        if kind == TokenKind::Comment && first == b'-' {
            return;
        }
        *self = Escapes {
            follows_escape_string: kind == TokenKind::String && (matches!(first, b'e' | b'E') || self.go_on_in(first)),
            line_ended: false,
        };
    }

    pub fn go_on_in(self, first: u8) -> bool {
        self.follows_escape_string && self.line_ended && first == b'\''
    }
}

pub(super) struct Lexeme {
    pub kind: TokenKind,
    pub end: usize,
    pub closed: bool,
    pub read: usize,
}

impl Lexeme {
    fn plain(kind: TokenKind, end: usize) -> Lexeme {
        Lexeme {
            kind,
            end,
            closed: true,
            read: end,
        }
    }

    fn scanned(kind: TokenKind, scan: Scan) -> Lexeme {
        Lexeme {
            closed: scan.closed,
            ..Lexeme::plain(kind, scan.end)
        }
    }
}

fn is_executable_comment(bytes: &[u8], start: usize) -> bool {
    let body = &bytes[start + 2..];
    body.starts_with(b"!") || body.starts_with(b"M!")
}

pub(super) fn lex(
    bytes: &[u8],
    at: usize,
    first: u8,
    rules: &Rules,
    delimiter: Option<&Delimiter>,
    escapes: Escapes,
) -> Lexeme {
    let next = bytes.get(at + 1).copied();
    match first {
        b'\'' => Lexeme::scanned(
            TokenKind::String,
            scan::quoted(bytes, at, b'\'', rules.backslash_escapes || escapes.go_on_in(first)),
        ),
        b'"' if rules.double_quoted_strings => Lexeme::scanned(
            TokenKind::String,
            scan::quoted(bytes, at, b'"', rules.backslash_escapes),
        ),
        b'"' => Lexeme::scanned(TokenKind::QuotedIdentifier, scan::quoted(bytes, at, b'"', false)),
        b'`' if rules.backticks => Lexeme::scanned(TokenKind::QuotedIdentifier, scan::quoted(bytes, at, b'`', false)),
        b'[' if rules.brackets => Lexeme::scanned(TokenKind::QuotedIdentifier, scan::bracketed(bytes, at)),
        b'$' if rules.dollar_quotes => dollar(bytes, at),
        b'-' if next == Some(b'-')
            && (!rules.dashes_need_space || bytes.get(at + 2).is_none_or(|&after| after <= b' ')) =>
        {
            let end = scan::line_comment(bytes, at, rules.comments_end_at_return);
            Lexeme::plain(TokenKind::Comment, end)
        }
        b'#' if rules.hash_comments => Lexeme::plain(TokenKind::Comment, scan::line_end(bytes, at)),
        b'/' if next == Some(b'*') => {
            let kind = if rules.executable_comments && is_executable_comment(bytes, at) {
                TokenKind::ExecutableComment
            } else {
                TokenKind::Comment
            };
            Lexeme::scanned(kind, scan::block_comment(bytes, at, rules.nested_comments))
        }
        b':' if matches!(next, Some(b':' | b'=')) => Lexeme::plain(TokenKind::Symbol, at + 2),
        _ if scan::starts_word(first) => {
            let end = scan::word_end(bytes, at, delimiter);
            if rules.escape_prefix && matches!(&bytes[at..end], b"e" | b"E") && bytes.get(end) == Some(&b'\'') {
                Lexeme::scanned(TokenKind::String, scan::quoted(bytes, end, b'\'', true))
            } else {
                Lexeme::plain(TokenKind::Word, end)
            }
        }
        _ if first.is_ascii_digit() => Lexeme::plain(TokenKind::Number, scan::word_end(bytes, at, delimiter)),
        _ => Lexeme::plain(TokenKind::Symbol, at + 1),
    }
}

fn dollar(bytes: &[u8], at: usize) -> Lexeme {
    let digits = bytes[at + 1..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    if digits > 0 {
        return Lexeme::plain(TokenKind::Parameter, at + 1 + digits);
    }
    match scan::dollar_quote(bytes, at) {
        Ok(string) => Lexeme::scanned(TokenKind::String, string),
        Err(read) => Lexeme {
            read,
            ..Lexeme::plain(TokenKind::Symbol, at + 1)
        },
    }
}
