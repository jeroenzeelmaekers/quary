//! Breaks a `CASE`, or a list in parentheses, that would make a long line. The width is that of
//! its text on one line, never of the lines it was typed on, so a second pass breaks it the same.

use std::ops::Range;

use super::piece::{Piece, closes_up, continues_string, gap};
use super::reader::{Break, Mark};

const WIDTH: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Case,
    List,
    Other,
}

struct Group {
    kind: Kind,
    start: usize,
    /// Where a branch of the `CASE`, or an item of the list after the first, starts.
    parts: Vec<usize>,
    /// Holds a subquery, which has lines of its own already.
    has_lines: bool,
}

pub(super) fn wrap(pieces: &[Piece], marks: &mut [Mark]) {
    let ruler = Ruler::new(pieces, marks);
    let mut groups: Vec<Group> = Vec::new();
    for (at, piece) in pieces.iter().enumerate() {
        let keyword = if marks[at].keyword { &*piece.word } else { "" };
        let innermost = groups.last().map(|group| group.kind);
        if piece.is_symbol("(") {
            let kind = if marks[at].is_list { Kind::List } else { Kind::Other };
            groups.push(Group::new(kind, at, marks[at].opens));
        } else if piece.is_symbol(")") {
            close_parenthesis(&mut groups, at, &ruler, marks);
        } else if keyword == "case" {
            groups.push(Group::new(Kind::Case, at, false));
        } else if keyword == "end" && innermost == Some(Kind::Case) {
            close_case(&mut groups, at, &ruler, marks);
        } else if let Some(group) = groups.last_mut() {
            let has_next = pieces.get(at + 1).is_some_and(|next| !next.is_symbol(")"));
            match group.kind {
                Kind::Case if matches!(keyword, "when" | "else") => group.parts.push(at),
                Kind::List if piece.is_symbol(",") && has_next => group.parts.push(at + 1),
                _ => {}
            }
        }
    }
    wrap_actions(pieces, &ruler, marks);
}

fn close_case(groups: &mut Vec<Group>, end: usize, ruler: &Ruler, marks: &mut [Mark]) {
    let Some(case) = groups.pop() else { return };
    if let Some(outer) = groups.last_mut() {
        outer.has_lines |= case.has_lines;
    }
    if ruler.width(case.start..end + 1) <= WIDTH {
        return;
    }
    marks[case.start].opens = true;
    marks[end].closes = true;
    marks[end].line = Some(Break::Close);
    for part in case.parts {
        marks[part].line = Some(Break::Clause);
    }
}

fn close_parenthesis(groups: &mut Vec<Group>, end: usize, ruler: &Ruler, marks: &mut [Mark]) {
    let mut has_lines = false;
    while let Some(case) = groups.pop_if(|group| group.kind == Kind::Case) {
        has_lines |= case.has_lines;
    }
    let Some(list) = groups.pop() else { return };
    has_lines |= list.has_lines;
    if let Some(outer) = groups.last_mut() {
        outer.has_lines |= has_lines;
    }
    let fits = ruler.width(list.start..end + 1) <= WIDTH;
    if list.kind != Kind::List || list.parts.is_empty() || has_lines || fits {
        return;
    }
    marks[list.start].opens = true;
    marks[end].line = Some(Break::Close);
    fill_lines(&list, end, ruler, marks);
}

/// Puts as many items on each line as fit.
fn fill_lines(list: &Group, end: usize, ruler: &Ruler, marks: &mut [Mark]) {
    let mut start = list.start + 1;
    let mut line = 0;
    marks[start].line = Some(Break::Clause);
    for &next in list.parts.iter().chain([&end]) {
        let width = ruler.width(start..next);
        if line > 0 && line + 1 + width > WIDTH {
            marks[start].line = Some(Break::Clause);
            line = width;
        } else {
            line += width + usize::from(line > 0);
        }
        start = next;
    }
}

/// Gives each action of a long `ALTER TABLE` after the first a line.
fn wrap_actions(pieces: &[Piece], ruler: &Ruler, marks: &mut [Mark]) {
    if pieces.first().is_none_or(|piece| piece.word != "alter") || ruler.width(0..pieces.len()) <= WIDTH {
        return;
    }
    let mut depth = 0usize;
    for (at, piece) in pieces.iter().enumerate() {
        if piece.is_symbol("(") {
            depth += 1;
        } else if piece.is_symbol(")") {
            depth = depth.saturating_sub(1);
        } else if piece.is_symbol(",")
            && depth == 0
            && let Some(next) = marks.get_mut(at + 1)
        {
            next.line = Some(Break::Item);
        }
    }
}

impl Group {
    fn new(kind: Kind, start: usize, has_lines: bool) -> Group {
        Group {
            kind,
            start,
            parts: Vec::new(),
            has_lines,
        }
    }
}

/// Where each piece starts and ends when all of them stand on one line without comments.
struct Ruler {
    columns: Vec<Range<usize>>,
}

impl Ruler {
    fn new(pieces: &[Piece], marks: &[Mark]) -> Ruler {
        let mut columns: Vec<Range<usize>> = Vec::with_capacity(pieces.len());
        let mut end = 0;
        for (at, (piece, mark)) in pieces.iter().zip(marks).enumerate() {
            let space = match at.checked_sub(1).map(|before| &pieces[before]) {
                None => 0,
                Some(before) if closes_up(piece) || before.is_symbol("(") => 0,
                Some(before) => {
                    let may_break = mark.keyword && matches!(&*piece.word, "when" | "else" | "end");
                    if mark.line.is_some() || may_break || continues_string(before, piece) {
                        1
                    } else {
                        gap(before, piece).len()
                    }
                }
            };
            let start = end + space;
            end = start + piece.text.chars().count();
            columns.push(start..end);
        }
        Ruler { columns }
    }

    fn width(&self, part: Range<usize>) -> usize {
        match self.columns.get(part) {
            Some([first, .., last]) => last.end - first.start,
            Some([only]) => only.len(),
            _ => 0,
        }
    }
}
