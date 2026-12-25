//! Lays SQL out again without changing what it says: one clause per line, the keywords in one
//! case, or everything on one line.
//!
//! It works on the statements [`split`] finds and the tokens the server would read, never on a
//! parsed query, so SQL it does not know keeps its words and only its spacing changes. A statement
//! whose new text would not read the same is left as it was. So are its strings, comments, quoted
//! names, `COPY` data and `DELIMITER` lines, whichever way it is laid out.

mod keywords;
mod layout;
mod piece;
mod reader;
mod wrap;

#[cfg(test)]
mod tests;

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::split::{Flavor, Statement, Syntax, TokenKind, split, tokens};

use self::piece::{Piece, pieces};

/// How [`Rewrite::Format`] writes keywords.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeywordCase {
    #[default]
    Upper,
    Lower,
    /// As they were typed.
    Keep,
}

impl KeywordCase {
    pub const ALL: [KeywordCase; 3] = [KeywordCase::Upper, KeywordCase::Lower, KeywordCase::Keep];

    pub fn label(self) -> &'static str {
        match self {
            KeywordCase::Upper => "Uppercase",
            KeywordCase::Lower => "Lowercase",
            KeywordCase::Keep => "As typed",
        }
    }
}

/// A way to lay SQL out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rewrite {
    /// One clause per line, with the items of a longer list and the content of a subquery
    /// indented. A routine or trigger body with statements of its own keeps its lines.
    Format(KeywordCase),
    /// Keywords in capitals, and every space as it was. A word that may be a name is a keyword
    /// only where its neighbours say so.
    UppercaseKeywords,
    /// One line, with each `--` comment as a block comment. A string or a comment of several
    /// lines keeps them, and so do client lines such as `DELIMITER`.
    Minify,
}

/// The text to put in place of `selection`, bytes of `sql`, or `None` when nothing would change,
/// the selection starts inside a word, a string or a comment, or the script would no longer read
/// the same.
pub fn rewrite(sql: &str, syntax: impl Into<Syntax>, selection: Range<usize>, how: Rewrite) -> Option<String> {
    let syntax = syntax.into();
    let selected = sql.get(selection.clone())?;
    let statements = split(sql, syntax);
    if starts_inside_a_token(sql, &statements, syntax, selection.start, how) {
        return None;
    }
    let mut script = Script {
        sql,
        syntax,
        how,
        out: String::with_capacity(selected.len()),
        end: selection.start,
        follows: None,
        in_body: false,
        texts: Vec::with_capacity(statements.len()),
    };
    for statement in &statements {
        let extent = statement.extent();
        let part = extent.start.max(selection.start)..extent.end.min(selection.end);
        let text = if part.start < part.end {
            script.gap(part.start, true);
            script.statement(statement, part)
        } else {
            script.pass(statement);
            None
        };
        script.texts.push(text);
    }
    script.gap(selection.end, false);
    let (new, texts) = (script.out, script.texts);
    if new == selected {
        return None;
    }
    let whole = [&sql[..selection.start], new.as_str(), &sql[selection.end..]].concat();
    says_the_same(sql, &statements, &texts, &whole, syntax).then_some(new)
}

/// Whether byte `at` stands between two bytes of one token, or of a comment. Minifying drops line
/// ends, so there the one that ends a line comment is part of it.
fn starts_inside_a_token(sql: &str, statements: &[Statement], syntax: Syntax, at: usize, how: Rewrite) -> bool {
    let next = statements.partition_point(|statement| statement.range.end <= at);
    let part = match statements.get(next) {
        Some(statement) if statement.range.start < at => statement.range.clone(),
        found => {
            let start = next.checked_sub(1).map_or(0, |before| statements[before].extent().end);
            start..found.map_or(sql.len(), |statement| statement.range.start)
        }
    };
    let text = sql.get(part.clone()).unwrap_or_default();
    tokens(text, syntax)
        .take_while(|token| part.start + token.range.start < at)
        .any(|token| {
            let end = part.start + token.range.end;
            let needs_line_end = token.kind == TokenKind::Comment && !token.text(text).starts_with("/*");
            at < end || (at == end && needs_line_end && how == Rewrite::Minify)
        })
}

/// Whether the script still splits into the same statements. `texts` holds the new text of each
/// one that changed, already compared with the old.
fn says_the_same(sql: &str, statements: &[Statement], texts: &[Option<String>], new: &str, syntax: Syntax) -> bool {
    let after = split(new, syntax);
    statements.len() == after.len()
        && statements.iter().zip(texts).zip(&after).all(|((a, text), b)| {
            a.unterminated == b.unterminated
                && copied_rows(a, sql) == copied_rows(b, new)
                && text.as_deref().unwrap_or_else(|| a.text(sql)) == b.text(new)
        })
}

fn copied_rows<'a>(statement: &Statement, sql: &'a str) -> Option<&'a str> {
    sql.get(statement.copy_data.clone()?)
}

/// Where the caret at byte `at` of `before` belongs in `after`, a [`rewrite`] of it: in the same
/// word, string or comment, or behind the same one.
pub fn caret_after(before: &str, after: &str, syntax: impl Into<Syntax>, at: usize) -> usize {
    let syntax = syntax.into();
    let mut place = None;
    for (index, token) in tokens(before, syntax).enumerate() {
        if token.range.start > at {
            break;
        }
        let offset = (at < token.range.end).then(|| at - token.range.start);
        place = Some((index, offset));
        if at <= token.range.end {
            break;
        }
    }
    let Some((index, offset)) = place else { return 0 };
    let Some(token) = tokens(after, syntax).nth(index) else {
        return after.len();
    };
    let within = offset.map_or(token.range.end, |offset| token.range.start + offset);
    after.floor_char_boundary(within.min(token.range.end))
}

struct Script<'a> {
    sql: &'a str,
    syntax: Syntax,
    how: Rewrite,
    out: String,
    end: usize,
    /// Whether the statement before ended in `COPY` data, or `None` before the first.
    follows: Option<bool>,
    /// Inside a `$$ … $$` body that the splitter took for statements.
    in_body: bool,
    texts: Vec<Option<String>>,
}

impl Script<'_> {
    /// Writes what stands between two statements: terminators, comments and client lines.
    fn gap(&mut self, to: usize, leads: bool) {
        let gap = &self.sql[self.end..to];
        self.end = to;
        match self.how {
            _ if self.in_body => self.out.push_str(gap),
            Rewrite::Minify => self.minified_gap(gap, leads),
            Rewrite::Format(_) if leads => self.formatted_gap(gap),
            _ => self.out.push_str(gap),
        }
    }

    fn formatted_gap(&mut self, gap: &str) {
        let blank = |text: &str| text.trim_matches([' ', '\t']).is_empty();
        match gap.rfind('\n') {
            Some(line) if blank(&gap[line + 1..]) => self.out.push_str(&gap[..=line]),
            None if self.follows.is_some() && !gap.contains("*/") && !blank(gap) => {
                self.out.push_str(gap.trim_end());
                self.out.push('\n');
            }
            _ => self.out.push_str(gap),
        }
    }

    fn minified_gap(&mut self, gap: &str, leads: bool) {
        let has_client_line = gap.contains('\\')
            || (self.syntax.flavor == Flavor::MySql && gap.to_ascii_lowercase().contains("delimiter"));
        if has_client_line || self.follows == Some(true) {
            self.out.push_str(gap);
            return;
        }
        let mut end = 0;
        for token in tokens(gap, self.syntax) {
            let text = token.text(gap);
            let touches = token.range.start == end;
            end = token.range.end;
            if !self.out.is_empty() && text != ";" && (!touches || token.kind == TokenKind::Comment) {
                self.out.push(' ');
            }
            if token.kind == TokenKind::Comment {
                self.out.push_str(&piece::on_one_line(text));
            } else {
                self.out.push_str(text);
            }
        }
        if leads && !self.out.is_empty() {
            self.out.push(' ');
        }
    }

    /// Reads past a statement that is not selected.
    fn pass(&mut self, statement: &Statement) {
        let text = statement.text(self.sql);
        if !matches!(self.syntax.flavor, Flavor::Postgres | Flavor::DuckDb) && text.contains('$') {
            self.follow_body(&pieces(text, self.syntax));
        }
    }

    fn follow_body(&mut self, pieces: &[Piece]) {
        self.in_body ^= layout::dollar_tags(pieces) % 2 == 1;
    }

    /// Writes `part` of `statement`: all of it, or as much as is selected. Returns the text of the
    /// whole statement when it changed.
    fn statement(&mut self, statement: &Statement, part: Range<usize>) -> Option<String> {
        self.end = part.end;
        self.follows = Some(statement.copy_data.is_some());
        let text = statement.text(self.sql);
        let pieces = pieces(text, self.syntax);
        let was_in_body = self.in_body;
        self.follow_body(&pieces);
        let new = if was_in_body || statement.unterminated || layout::holds_other_text(&pieces) {
            None
        } else {
            self.rewritten(statement, &pieces, &part)
        };
        let Some((old, new)) = new else {
            self.out.push_str(&self.sql[part]);
            return None;
        };
        let start = statement.range.start;
        self.out.push_str(&self.sql[part.start..start + old.start]);
        self.out.push_str(&new);
        self.out.push_str(&self.sql[start + old.end..part.end]);
        Some([&text[..old.start], new.as_str(), &text[old.end..]].concat())
    }

    /// The bytes of the statement that `part` covers in whole pieces, with their new text, or
    /// `None` when that is the old one or would not read the same.
    fn rewritten(
        &self,
        statement: &Statement,
        pieces: &[Piece],
        part: &Range<usize>,
    ) -> Option<(Range<usize>, String)> {
        let start = statement.range.start;
        let from = pieces.partition_point(|piece| start + piece.start < part.start);
        let to = pieces.partition_point(|piece| start + piece.end <= part.end);
        let selected = pieces.get(from..to)?;
        let old = selected.first()?.start..selected.last()?.end;
        let text = statement.text(self.sql);
        let new = match self.how {
            Rewrite::UppercaseKeywords => layout::change_case(text, pieces, from..to, KeywordCase::Upper),
            Rewrite::Minify => layout::minify(selected),
            Rewrite::Format(case) => {
                let margin = if old.start > 0 {
                    self.margin(start + old.start)
                } else {
                    ""
                };
                layout::format(text, pieces, from..to, case, margin)
            }
        };
        if new == text[old.clone()] {
            return None;
        }
        let whole = [&text[..old.start], new.as_str(), &text[old.end..]].concat();
        let is_safe = piece::reads_the_same(pieces, &whole, self.syntax, self.how == Rewrite::Minify);
        is_safe.then_some((old, new))
    }

    /// The whitespace the line of byte `at` starts with.
    fn margin(&self, at: usize) -> &str {
        let line = self.sql[..at].rfind('\n').map_or(0, |newline| newline + 1);
        let text = &self.sql[line..at];
        &text[..text.len() - text.trim_start_matches([' ', '\t']).len()]
    }
}
