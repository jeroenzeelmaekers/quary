use std::ops::Range;

use super::{Flavor, Statement, split, statement_at};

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
pub fn run_range(sql: &str, flavor: Flavor, scope: RunScope, selection: Range<usize>) -> Option<Range<usize>> {
    let selected = selection.start < selection.end;
    match scope {
        RunScope::Current if selected => selection_range(sql, flavor, selection),
        RunScope::Current => statement_at(sql, flavor, selection.end).map(|statement| statement.range),
        RunScope::All => span(&split(sql, flavor), 0),
        RunScope::Selection if selected => selection_range(sql, flavor, selection),
        RunScope::Selection => None,
    }
}

fn selection_range(sql: &str, flavor: Flavor, selection: Range<usize>) -> Option<Range<usize>> {
    let start = selection.start;
    let selected = sql.get(selection)?;
    span(&split(selected, flavor), start)
}

fn span(statements: &[Statement], offset: usize) -> Option<Range<usize>> {
    let first = statements.first()?;
    let last = statements.last()?;
    Some(first.range.start + offset..last.range.end + offset)
}
