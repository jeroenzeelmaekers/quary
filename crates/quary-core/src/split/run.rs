use std::ops::Range;

use super::{Statement, Syntax, split_in_turns, statement_at};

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
    run_statements(sql, syntax.into(), &[], scope, selection).map(|(range, _)| range)
}

/// [`run_range`] with the statements in it, whose own ranges are counted from its start. They are the ones
/// found in all of the script or the selection, also when a `DELIMITER` line before the first says where
/// they end. `turns` are those of [`split_in_turns`].
pub(crate) fn run_statements(
    sql: &str,
    syntax: Syntax,
    turns: &[(usize, Syntax)],
    scope: RunScope,
    selection: Range<usize>,
) -> Option<(Range<usize>, Vec<Statement>)> {
    let is_selected = selection.start < selection.end;
    let (offset, statements) = match scope {
        RunScope::Current | RunScope::Selection if is_selected => {
            let offset = selection.start;
            (offset, split_in_turns(sql.get(selection)?, syntax, turns))
        }
        RunScope::Current => (0, vec![statement_at(sql, syntax, selection.end)?]),
        RunScope::All => (0, split_in_turns(sql, syntax, turns)),
        RunScope::Selection => return None,
    };
    let start = statements.first()?.range.start;
    let end = statements.last()?.extent().end;
    let statements = statements.into_iter().map(|statement| from(statement, start)).collect();
    Some((start + offset..end + offset, statements))
}

/// `statement` with its ranges counted from byte `start`.
fn from(statement: Statement, start: usize) -> Statement {
    let moved = |range: Range<usize>| range.start.saturating_sub(start)..range.end.saturating_sub(start);
    Statement {
        range: moved(statement.range),
        keyword: moved(statement.keyword),
        copy_data: statement.copy_data.map(moved),
        ..statement
    }
}
