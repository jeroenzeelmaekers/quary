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

#[cfg(test)]
mod tests;

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::split::{Flavor, Statement, Syntax, TokenKind, split, tokens};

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

/// The text to put in place of `selection`, bytes of `sql`, or `None` when nothing would change or
/// the script would no longer read the same.
pub fn rewrite(sql: &str, syntax: impl Into<Syntax>, selection: Range<usize>, how: Rewrite) -> Option<String> {
    let syntax = syntax.into();
    let selected = sql.get(selection.clone())?;
    let statements = split(sql, syntax);
    let mut script = Script {
        sql,
        syntax,
        how,
        out: String::with_capacity(selected.len()),
        end: selection.start,
        follows: None,
    };
    for statement in &statements {
        let extent = statement.extent();
        let part = extent.start.max(selection.start)..extent.end.min(selection.end);
        if part.start < part.end {
            script.gap(part.start, true);
            script.statement(statement, part);
        }
    }
    script.gap(selection.end, false);
    let new = script.out;
    if new == selected {
        return None;
    }
    let whole = [&sql[..selection.start], new.as_str(), &sql[selection.end..]].concat();
    says_the_same(sql, &statements, &whole, syntax, how).then_some(new)
}

fn says_the_same(sql: &str, statements: &[Statement], new: &str, syntax: Syntax, how: Rewrite) -> bool {
    let after = split(new, syntax);
    statements.len() == after.len()
        && statements.iter().zip(&after).all(|(a, b)| {
            let data = |statement: &Statement, text: &str| {
                let range = statement.copy_data.clone()?;
                text.get(range).map(str::to_owned)
            };
            a.unterminated == b.unterminated
                && data(a, sql) == data(b, new)
                && piece::reads_the_same(a.text(sql), b.text(new), syntax, how != Rewrite::Minify)
        })
}

/// Where the caret at byte `at` of `before` belongs in `after`, a [`rewrite`] of it: at the same
/// character, counted without whitespace.
pub fn caret_after(before: &str, after: &str, at: usize) -> usize {
    let at = before.floor_char_boundary(at);
    let (left, right) = before.split_at(at);
    let is_solid = |c: &char| !c.is_whitespace();
    let count = left.chars().filter(is_solid).count();
    let starts_word =
        right.chars().next().is_some_and(|c| is_solid(&c)) && left.chars().next_back().is_none_or(char::is_whitespace);
    let mut solid = after.char_indices().filter(|(_, c)| is_solid(c));
    if starts_word {
        return solid.nth(count).map_or(after.len(), |(start, _)| start);
    }
    match count.checked_sub(1) {
        None => 0,
        Some(last) => solid.nth(last).map_or(after.len(), |(start, c)| start + c.len_utf8()),
    }
}

struct Script<'a> {
    sql: &'a str,
    syntax: Syntax,
    how: Rewrite,
    out: String,
    end: usize,
    /// Whether the statement before ended in `COPY` data, or `None` before the first.
    follows: Option<bool>,
}

impl Script<'_> {
    /// Writes what stands between two statements: terminators, comments and client lines.
    fn gap(&mut self, to: usize, leads: bool) {
        let gap = &self.sql[self.end..to];
        self.end = to;
        match self.how {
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
                self.out.push_str(&layout::on_one_line(text));
            } else {
                self.out.push_str(text);
            }
        }
        if leads && !self.out.is_empty() {
            self.out.push(' ');
        }
    }

    /// Writes `part` of `statement`: all of it, or as much as is selected.
    fn statement(&mut self, statement: &Statement, part: Range<usize>) {
        let part_end = part.end;
        let sql_end = part_end.min(statement.range.end).max(part.start);
        let part_sql = &self.sql[part.start..sql_end];
        let mut own = tokens(part_sql, self.syntax).filter(|token| token.kind != TokenKind::Comment);
        let first = own.next();
        let last = own.last().or_else(|| first.clone());
        if let (Some(first), Some(last), false) = (first, last, statement.unterminated) {
            let start = part.start + first.range.start;
            let core = &self.sql[start..part.start + last.range.end];
            let new = self.rewritten(core, start, statement);
            self.out.push_str(&part_sql[..first.range.start]);
            if piece::reads_the_same(core, &new, self.syntax, self.how != Rewrite::Minify) {
                self.out.push_str(&new);
            } else {
                self.out.push_str(core);
            }
            self.out.push_str(&part_sql[last.range.end..]);
        } else {
            self.out.push_str(part_sql);
        }
        self.out.push_str(&self.sql[sql_end..part_end]);
        self.end = part_end;
        self.follows = Some(statement.copy_data.is_some());
    }

    fn rewritten(&self, core: &str, start: usize, statement: &Statement) -> String {
        match self.how {
            Rewrite::UppercaseKeywords => layout::change_case(core, self.syntax, KeywordCase::Upper),
            Rewrite::Minify => layout::minify(core, self.syntax),
            Rewrite::Format(case) => {
                let margin = if start > statement.range.start {
                    self.margin(start)
                } else {
                    ""
                };
                layout::format(core, self.syntax, case, margin)
            }
        }
    }

    /// The whitespace the line of byte `at` starts with.
    fn margin(&self, at: usize) -> &str {
        let line = self.sql[..at].rfind('\n').map_or(0, |newline| newline + 1);
        let text = &self.sql[line..at];
        &text[..text.len() - text.trim_start_matches([' ', '\t']).len()]
    }
}
