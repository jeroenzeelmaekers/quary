//! Writes the pieces of one statement back out, over several lines or on one.

use std::borrow::Cow;
use std::ops::Range;

use super::KeywordCase;
use super::piece::{Comment, Piece, closes_up, continues_string, gap, on_one_line};
use super::reader::{Break, Mark, read};
use super::wrap::wrap;

const INDENT: &str = "  ";

/// The `selected` pieces of a statement, with one clause per line. Every line after the first
/// starts with `margin`.
pub(super) fn format(sql: &str, pieces: &[Piece], selected: Range<usize>, case: KeywordCase, margin: &str) -> String {
    if pieces[selected.clone()].iter().any(|piece| piece.is_symbol(";")) {
        return change_case(sql, pieces, selected, case);
    }
    let mut marks = marks(pieces, selected.clone());
    let pieces = &pieces[selected];
    wrap(pieces, &mut marks);
    let mut lines = Lines {
        out: String::new(),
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

/// The lines of the selected pieces on their own, with the keywords the whole statement has: a
/// name that comes first in a selection is still a name.
fn marks(pieces: &[Piece], selected: Range<usize>) -> Vec<Mark> {
    let whole = read(pieces);
    if selected.len() == pieces.len() {
        return whole;
    }
    let mut marks = read(&pieces[selected.clone()]);
    for (mark, whole) in marks.iter_mut().zip(&whole[selected]) {
        mark.keyword = whole.keyword;
    }
    marks
}

/// The text of the `selected` pieces with its keywords in `case` and everything else as it was.
pub(super) fn change_case(sql: &str, pieces: &[Piece], selected: Range<usize>, case: KeywordCase) -> String {
    let marks = read(pieces);
    let mut out = String::new();
    let mut end = pieces.get(selected.start).map_or(0, |piece| piece.start);
    for (piece, mark) in pieces[selected.clone()].iter().zip(&marks[selected]) {
        out.push_str(&sql[end..piece.start]);
        out.push_str(&cased(piece, *mark, case));
        end = piece.end;
    }
    out
}

/// The pieces on one line, but for the lines inside a string or a block comment and the line ends
/// that make two strings one.
pub(super) fn minify(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for (at, piece) in pieces.iter().enumerate() {
        let before = at.checked_sub(1).map(|before| &pieces[before]);
        if before.is_some_and(|before| continues_string(before, piece)) {
            for comment in &piece.comments {
                out.push(' ');
                out.push_str(comment.text.trim_end());
                out.push('\n');
            }
            if piece.comments.is_empty() {
                out.push('\n');
            }
        } else if let Some(before) = before {
            for comment in &piece.comments {
                out.push(' ');
                out.push_str(&on_one_line(comment.text));
            }
            out.push_str(match gap(before, piece) {
                _ if !piece.comments.is_empty() && !closes_up(piece) => " ",
                gap => gap,
            });
        }
        out.push_str(piece.text);
    }
    out
}

/// Whether a statement holds text that is not SQL: a psql command, which starts with a backslash
/// and ends with its line, or a `$$ … $$` body in a flavor that has no such strings. MySQL takes
/// one for a routine in another language.
pub(super) fn holds_other_text(pieces: &[Piece]) -> bool {
    pieces.iter().any(|piece| piece.is_symbol("\\")) || dollar_tags(pieces) > 0
}

pub(super) fn dollar_tags(pieces: &[Piece]) -> usize {
    let is_tag = |pair: &&[Piece]| pair[0].is_symbol("$") && pair[1].touches && pair[1].text.contains('$');
    pieces.windows(2).filter(is_tag).count()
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
        if mark.opens || piece.is_symbol("(") {
            self.queries
                .push(if mark.opens { self.indent + 1 } else { self.query() });
        } else if (mark.closes || piece.is_symbol(")")) && self.queries.len() > 1 {
            self.queries.pop();
        }
    }
}
