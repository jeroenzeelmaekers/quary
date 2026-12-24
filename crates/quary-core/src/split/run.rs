use std::ops::Range;

use super::{Statement, Syntax, split, statement_at};

/// What a run takes from the editor's script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunScope {
    /// The selection when there is one, else the statement under the caret.
    Current,
    /// Every statement.
    All,
    /// The selection only.
    Selection,
}

/// The bytes of `sql` a run of `scope` sends, from its first statement to its last, when the
/// editor's selection spans `selection` (the caret alone when empty). `None` when there is
/// nothing to run.
pub fn run_range(
    sql: &str,
    syntax: impl Into<Syntax>,
    scope: RunScope,
    selection: Range<usize>,
) -> Option<Range<usize>> {
    let syntax = syntax.into();
    let selected = selection.start < selection.end;
    match scope {
        RunScope::Current if selected => selection_range(sql, syntax, selection),
        RunScope::Current => statement_at(sql, syntax, selection.end).map(|statement| statement.extent()),
        RunScope::All => span(&split(sql, syntax), 0),
        RunScope::Selection if selected => selection_range(sql, syntax, selection),
        RunScope::Selection => None,
    }
}

fn selection_range(sql: &str, syntax: Syntax, selection: Range<usize>) -> Option<Range<usize>> {
    let start = selection.start;
    let selected = sql.get(selection)?;
    span(&split(selected, syntax), start)
}

fn span(statements: &[Statement], offset: usize) -> Option<Range<usize>> {
    let first = statements.first()?;
    let last = statements.last()?;
    Some(first.range.start + offset..last.extent().end + offset)
}
