//! Questions the driver asks of its own accord, whose answers are small.

use crate::wire::{Connection, Reply, WireError};

/// A row of an answer, `None` for `NULL`.
pub(crate) type Answer = Vec<Option<String>>;

/// Runs a statement whose answer does not matter.
pub(crate) fn tell(connection: &mut Connection, sql: &str) -> Result<(), WireError> {
    rows(connection, sql).map(drop)
}

/// The rows of the first result of `sql`.
pub(crate) fn rows(connection: &mut Connection, sql: &str) -> Result<Vec<Answer>, WireError> {
    let mut rows = Vec::new();
    if let Reply::Rows(_) = connection.query(sql)? {
        while let Some(row) = connection.next_row()? {
            rows.push(
                row.values()
                    .map(|value| value.map(|bytes| String::from_utf8_lossy(bytes).into_owned()))
                    .collect(),
            );
        }
    }
    while connection.next_result()?.is_some() {}
    Ok(rows)
}

/// The first value of the first row `sql` returns.
pub(crate) fn scalar(connection: &mut Connection, sql: &str) -> Result<Option<String>, WireError> {
    let rows = rows(connection, sql)?;
    Ok(rows.into_iter().next().and_then(|row| row.into_iter().next().flatten()))
}
