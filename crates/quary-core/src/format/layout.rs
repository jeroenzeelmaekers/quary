//! Writes the pieces of one statement back out, over several lines or on one.

use std::borrow::Cow;

use crate::split::Syntax;

use super::KeywordCase;
use super::piece::{Comment, Piece, closes_up, continues_string, gap, pieces};
use super::reader::{Break, Mark, read};

const INDENT: &str = "  ";

/// `sql` with one clause per line. Every line after the first starts with `margin`.
pub(super) fn format(sql: &str, syntax: Syntax, case: KeywordCase, margin: &str) -> String {
    let pieces = pieces(sql, syntax);
    if holds_a_client_command(&pieces) {
        return sql.to_owned();
    }
    if pieces.iter().any(|piece| piece.is_symbol(";")) {
        return with_case(sql, &pieces, case);
    }
    let marks = read(&pieces);
    let mut lines = Lines {
        out: String::with_capacity(sql.len() + sql.len() / 4),
        margin,
        indent: 0,
        queries: vec![0],
    };
    for (at, (piece, mark)) in pieces.iter().zip(&marks).enumerate() {
        if let Some(before) = at.checked_sub(1).map(|before| &pieces[before]) {
            lines.space(before, piece, *mark);
        }
        lines.out.push_str(&cased(piece, *mark, case));
        lines.nest(piece, *mark);
    }
    lines.out
}

/// `sql` with its keywords in `case` and everything else as it was.
pub(super) fn change_case(sql: &str, syntax: Syntax, case: KeywordCase) -> String {
    let pieces = pieces(sql, syntax);
    if holds_a_client_command(&pieces) {
        return sql.to_owned();
    }
    with_case(sql, &pieces, case)
}

fn with_case(sql: &str, pieces: &[Piece], case: KeywordCase) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut end = 0;
    for (piece, mark) in pieces.iter().zip(read(pieces)) {
        out.push_str(&sql[end..piece.start]);
        out.push_str(&cased(piece, mark, case));
        end = piece.end;
    }
    out.push_str(&sql[end..]);
    out
}

/// `sql` on one line, but for the lines inside a string or a block comment and the line end that
/// makes two strings one.
pub(super) fn minify(sql: &str, syntax: Syntax) -> String {
    let pieces = pieces(sql, syntax);
    if holds_a_client_command(&pieces) {
        return sql.to_owned();
    }
    let mut out = String::with_capacity(sql.len());
    for (at, piece) in pieces.iter().enumerate() {
        for comment in &piece.comments {
            out.push(' ');
            out.push_str(&on_one_line(comment.text));
        }
        if let Some(before) = at.checked_sub(1).map(|before| &pieces[before]) {
            out.push_str(match gap(before, piece) {
                _ if continues_string(before, piece) => "\n",
                _ if !piece.comments.is_empty() && !closes_up(piece) => " ",
                gap => gap,
            });
        }
        out.push_str(piece.text);
    }
    out
}

/// A `--` or `#` comment as a block comment, and any other as it is.
pub(super) fn on_one_line(comment: &str) -> Cow<'_, str> {
    if comment.starts_with("/*") {
        return Cow::Borrowed(comment);
    }
    let text = comment
        .strip_prefix("--")
        .or_else(|| comment.strip_prefix('#'))
        .unwrap_or(comment)
        .trim()
        .replace("*/", "* /")
        .replace("/*", "/ *");
    Cow::Owned(format!("/* {text} */"))
}

/// A backslash starts a command of psql, which ends with its line.
fn holds_a_client_command(pieces: &[Piece]) -> bool {
    pieces.iter().any(|piece| piece.is_symbol("\\"))
}

fn cased<'a>(piece: &Piece<'a>, mark: Mark, case: KeywordCase) -> Cow<'a, str> {
    match case {
        KeywordCase::Upper if mark.keyword => Cow::Owned(piece.text.to_ascii_uppercase()),
        KeywordCase::Lower if mark.keyword => Cow::Owned(piece.text.to_ascii_lowercase()),
        _ => Cow::Borrowed(piece.text),
    }
}

enum Space {
    Line(usize),
    Within(&'static str),
}

struct Lines<'a> {
    out: String,
    margin: &'a str,
    indent: usize,
    /// How deep the query of each open parenthesis is, the statement's own first.
    queries: Vec<usize>,
}

impl Lines<'_> {
    fn query(&self) -> usize {
        self.queries.last().copied().unwrap_or_default()
    }

    fn put(&mut self, space: &Space) {
        match space {
            Space::Within(space) => self.out.push_str(space),
            Space::Line(indent) => {
                self.out.push('\n');
                self.out.push_str(self.margin);
                for _ in 0..*indent {
                    self.out.push_str(INDENT);
                }
            }
        }
    }

    fn space(&mut self, before: &Piece, piece: &Piece, mark: Mark) {
        let line = mark.line.map(|line| match line {
            Break::Clause => self.query(),
            Break::Item => self.query() + 1,
            Break::Close => self.query().saturating_sub(1),
        });
        let space = if piece.comments.is_empty() {
            match line {
                Some(indent) => Space::Line(indent),
                None if continues_string(before, piece) => Space::Line(self.indent + 1),
                None => Space::Within(gap(before, piece)),
            }
        } else {
            self.comments(before, piece, mark, line)
        };
        self.put(&space);
        if let Some(indent) = line {
            self.indent = indent;
        }
    }

    /// Writes the comments before `piece` and returns the space after them. A comment keeps its own
    /// line or its place at the end of one; between two items on one line it goes with the second.
    fn comments(&mut self, before: &Piece, piece: &Piece, mark: Mark, line: Option<usize>) -> Space {
        let indent = match (line, mark.line) {
            (Some(indent), Some(Break::Close)) => indent + 1,
            (Some(indent), _) => indent,
            (None, _) => self.indent + 1,
        };
        let goes_with_piece =
            line.is_some() && (before.is_symbol(",") || before.is_symbol("(")) && !piece.is_on_a_later_line();
        let mut has_own_line = false;
        let mut previous: Option<&Comment> = None;
        for comment in &piece.comments {
            has_own_line = comment.after_newline
                || match previous {
                    None => goes_with_piece,
                    Some(previous) => previous.is_line(),
                };
            self.put(&if has_own_line {
                Space::Line(indent)
            } else {
                Space::Within(" ")
            });
            self.out.push_str(comment.text.trim_end());
            previous = Some(comment);
        }
        if previous.is_some_and(Comment::is_line) {
            return Space::Line(line.unwrap_or(indent));
        }
        let keeps_newline = has_own_line || continues_string(before, piece);
        match line {
            Some(_) if has_own_line && !piece.after_newline && mark.line != Some(Break::Close) => Space::Within(" "),
            Some(line) => Space::Line(line),
            None if piece.after_newline && keeps_newline => Space::Line(indent),
            None if closes_up(piece) => Space::Within(""),
            None => Space::Within(" "),
        }
    }

    fn nest(&mut self, piece: &Piece, mark: Mark) {
        if piece.is_symbol("(") {
            self.queries
                .push(if mark.opens { self.indent + 1 } else { self.query() });
        } else if piece.is_symbol(")") && self.queries.len() > 1 {
            self.queries.pop();
        }
    }
}
