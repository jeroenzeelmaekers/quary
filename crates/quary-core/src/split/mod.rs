//! A lexer-level SQL statement splitter: where each statement of a script starts and ends, its
//! first keyword, and whether it returns rows.
//!
//! It reads quoting, comments and routine bodies well enough to tell a terminator from a `;` inside
//! them, and nothing more: there is no syntax tree and invalid SQL is split as written. One pass
//! over the bytes, no allocation besides the returned `Vec`.

mod pieces;
mod rows;
mod rules;
mod run;
mod scan;
mod splitter;
mod word;

#[cfg(test)]
mod tests;

use std::ops::Range;

pub(crate) use pieces::{Piece, PieceKind, Quoting, pieces};
pub use run::{RunScope, run_range};

/// The lexical family a script is written in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Flavor {
    /// ANSI quoting plus backticks, `BEGIN … END` routine bodies, no backslash escapes.
    #[default]
    Generic,
    Postgres,
    /// MySQL and MariaDB.
    MySql,
    Sqlite,
}

/// One statement of a script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    /// Bytes of the statement in the script, from its first token to its last: without the
    /// terminator, surrounding whitespace, or comments before and after it. Both ends are char
    /// boundaries.
    pub range: Range<usize>,
    /// Bytes of the first keyword, after any leading comments and opening parentheses. Empty when
    /// the statement does not start with a word.
    pub keyword: Range<usize>,
    /// Whether running the statement produces a result set, judged from its text alone.
    pub returns_rows: bool,
    /// Whether the statement inserts, updates, deletes or merges rows, judged from its text
    /// alone: by its verb, or by a data-modifying query in its `WITH` clause.
    pub modifies_data: bool,
    /// The script ended inside a string, quoted identifier, block comment, dollar quote or routine
    /// body that this statement opened.
    pub unterminated: bool,
}

impl Statement {
    pub fn text<'a>(&self, sql: &'a str) -> &'a str {
        sql.get(self.range.clone()).unwrap_or_default()
    }

    pub fn first_keyword<'a>(&self, sql: &'a str) -> Option<&'a str> {
        sql.get(self.keyword.clone()).filter(|word| !word.is_empty())
    }
}

/// The statements of `sql` in order, skipping empty ones and MySQL `DELIMITER` lines. A delimiter
/// is at most 15 bytes, as in the mysql client; a longer one leaves the line ordinary SQL.
pub fn split(sql: &str, flavor: Flavor) -> Vec<Statement> {
    splitter::split(sql, flavor)
}

/// The statement a cursor at byte `offset` belongs to, or `None` when `sql` holds no statement.
///
/// Between two statements the cursor belongs to the one before it while they share a line, and
/// to the one after it otherwise. Before the first statement it belongs to the first, and after
/// the last terminator to the last.
pub fn statement_at(sql: &str, flavor: Flavor, offset: usize) -> Option<Statement> {
    let mut statements = split(sql, flavor);
    let index = index_at(&statements, sql, offset)?;
    Some(statements.swap_remove(index))
}

/// [`statement_at`] over statements already split from `sql`: the index of the cursor's statement.
pub fn index_at(statements: &[Statement], sql: &str, offset: usize) -> Option<usize> {
    let last = statements.len().checked_sub(1)?;
    let offset = offset.min(sql.len());
    let next = statements.partition_point(|statement| statement.range.end < offset);
    if next > last {
        return Some(last);
    }
    if next == 0 || statements[next].range.start <= offset {
        return Some(next);
    }
    let gap = sql
        .as_bytes()
        .get(statements[next - 1].range.end..offset)
        .unwrap_or_default();
    Some(if gap.contains(&b'\n') { next } else { next - 1 })
}
