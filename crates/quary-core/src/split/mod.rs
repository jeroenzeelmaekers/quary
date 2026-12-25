//! A lexer-level SQL statement splitter: where each statement of a script starts and ends, its
//! first keyword, and whether it returns rows.
//!
//! It reads quoting, comments and routine bodies well enough to tell a terminator from a `;` inside
//! them, and nothing more: there is no syntax tree and invalid SQL is split as written. It takes
//! one pass over the bytes.
//!
//! [`split`] reads a script that is in memory, [`StatementReader`] one that is streamed, and
//! [`tokens`] gives the tokens of a single statement.

mod delimiter;
mod draft;
pub(crate) mod pieces;
mod reader;
mod rows;
mod rules;
mod run;
mod scan;
mod splitter;
mod token;
mod word;

#[cfg(test)]
mod tests;

use std::ops::Range;

pub(crate) use reader::newlines;
pub use reader::{CopyRows, Piece, ScriptStatement, StatementReader};
pub(crate) use run::run_statements;
pub use run::{RunScope, run_range};
pub use token::{Token, TokenKind, Tokens, tokens};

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
    DuckDb,
}

/// How a script's text is read: its [`Flavor`], and the server settings that change what a quote
/// or a backslash means. A plain [`Flavor`] converts into its defaults.
///
/// A script that changes one of these settings itself is still read as given here;
/// [`StatementReader::set_syntax`] and [`split_in_turns`] change it between two statements.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Syntax {
    pub flavor: Flavor,
    /// Whether `\` escapes the next character of a quoted string. On in MySQL unless its
    /// `sql_mode` holds `NO_BACKSLASH_ESCAPES`; off elsewhere, and on in Postgres with
    /// `standard_conforming_strings = off`. Postgres's `E'…'` has escapes either way.
    pub backslash_escapes: bool,
    /// Whether `"…"` is a name instead of a string. Off in MySQL unless its `sql_mode` holds
    /// `ANSI_QUOTES`, on elsewhere.
    pub ansi_quotes: bool,
}

impl From<Flavor> for Syntax {
    fn from(flavor: Flavor) -> Syntax {
        let mysql = flavor == Flavor::MySql;
        Syntax {
            flavor,
            backslash_escapes: mysql,
            ansi_quotes: !mysql,
        }
    }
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
    /// Whether running the statement can produce a result set, judged from its text alone. A
    /// `CALL` or `EXECUTE` in Postgres or MySQL counts, since only the server knows what it
    /// returns.
    pub returns_rows: bool,
    /// Whether the statement inserts, updates, deletes or merges rows, judged from its text
    /// alone: by its verb, by a data-modifying query in its `WITH` clause, or by a verb that
    /// another statement runs, as in `EXPLAIN ANALYZE INSERT` or `COPY (INSERT … RETURNING …) TO`.
    /// `REPLACE` counts in MySQL and SQLite only: the others have no such statement and refuse it.
    pub modifies_data: bool,
    /// Whether the statement may update or delete every row of a table: `false` only when each
    /// `UPDATE` and `DELETE` it runs, wherever it stands, has a `WHERE` of its own. When unsure it
    /// is `true`, so an unquoted column named `update`, or either word in a MySQL `/*! … */`,
    /// also marks a statement. A plain `EXPLAIN` and the definition of a routine, trigger, rule or
    /// policy do not.
    ///
    /// Two things that can still touch every row are not marked, so a caller that guards against
    /// them has to look for them itself: the `UPDATE` and `DELETE` branches of a `MERGE` and an
    /// `INSERT … ON CONFLICT DO UPDATE` or `ON DUPLICATE KEY UPDATE`; and whatever the text does
    /// not show, such as the body of a `DO` block, SQL in a string, a called routine or a
    /// prepared statement.
    pub writes_every_row: bool,
    /// The rows after a Postgres `COPY … FROM stdin;`: the bytes from the next line up to the
    /// line that holds only `\.`, or the end of the script. Empty when no line follows, and
    /// `None` for every other statement.
    pub copy_data: Option<Range<usize>>,
    /// The script ended inside a string, quoted identifier, block comment, dollar quote or routine
    /// body that this statement opened.
    pub unterminated: bool,
}

impl Statement {
    pub fn text<'a>(&self, sql: &'a str) -> &'a str {
        sql.get(self.range.clone()).unwrap_or_default()
    }

    /// Bytes of the statement together with its [`copy_data`](Statement::copy_data).
    pub fn extent(&self) -> Range<usize> {
        let end = self.copy_data.as_ref().map_or(self.range.end, |data| data.end);
        self.range.start..end
    }

    pub fn first_keyword<'a>(&self, sql: &'a str) -> Option<&'a str> {
        sql.get(self.keyword.clone()).filter(|word| !word.is_empty())
    }
}

/// The statements of `sql` in order, skipping empty ones and MySQL `DELIMITER` lines. A delimiter
/// is at most 15 bytes, as in the mysql client; a longer one leaves the line ordinary SQL. One that
/// starts or ends with a letter, a digit or `_` does not match inside a longer word, where the
/// mysql client would.
///
/// In Postgres scripts the rows after `COPY … FROM stdin` belong to that statement, and the
/// `\restrict` and `\unrestrict` lines `pg_dump` writes are skipped. Any other psql command is left
/// in the text, so the server refuses it.
pub fn split(sql: &str, syntax: impl Into<Syntax>) -> Vec<Statement> {
    splitter::split(sql, syntax.into())
}

/// [`split`] for a script that changes how it is read on the way: `first` holds from its start, and each
/// of `turns` from the statement with that index on, in order.
pub fn split_in_turns(sql: &str, first: impl Into<Syntax>, turns: &[(usize, Syntax)]) -> Vec<Statement> {
    splitter::split_in_turns(sql, first.into(), turns)
}

/// The statement a cursor at byte `offset` belongs to, or `None` when `sql` holds no statement.
///
/// Between two statements the cursor belongs to the one before it while they share a line, and
/// to the one after it otherwise. Before the first statement it belongs to the first, and after
/// the last terminator to the last.
pub fn statement_at(sql: &str, syntax: impl Into<Syntax>, offset: usize) -> Option<Statement> {
    let mut statements = split(sql, syntax);
    let index = index_at(&statements, sql, offset)?;
    Some(statements.swap_remove(index))
}

/// [`statement_at`] over statements already split from `sql`: the index of the cursor's statement.
pub fn index_at(statements: &[Statement], sql: &str, offset: usize) -> Option<usize> {
    let last = statements.len().checked_sub(1)?;
    let offset = offset.min(sql.len());
    let next = statements.partition_point(|statement| statement.extent().end < offset);
    if next > last {
        return Some(last);
    }
    if next == 0 || statements[next].range.start <= offset {
        return Some(next);
    }
    let gap = sql
        .as_bytes()
        .get(statements[next - 1].extent().end..offset)
        .unwrap_or_default();
    Some(if gap.contains(&b'\n') { next } else { next - 1 })
}
