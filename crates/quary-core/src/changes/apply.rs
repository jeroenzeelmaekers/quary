//! Commits statements in one transaction.

use std::fmt;

use crate::driver::{Event, Finish, RunOptions, Session, Transaction};
use crate::error::DbError;

use super::{Change, Statement};

/// Why a commit did not go through. Nothing was changed, except perhaps after
/// [`ApplyError::Unconfirmed`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyError {
    /// The session already has a transaction open, which the commit would have ended.
    TransactionOpen,
    /// The transaction did not start.
    NotStarted(Box<DbError>),
    /// The server refused the statement at `index`.
    Refused { index: usize, error: Box<DbError> },
    /// The statement at `index` touched `rows` rows instead of one.
    WrongRowCount { index: usize, change: Change, rows: u64 },
    /// The statements were stopped.
    Cancelled,
    /// The transaction was gone after the statement at `index`, as when its connection was closed.
    TransactionLost { index: usize },
    /// Every statement passed, but the server refused the `COMMIT`: a deferred constraint failed.
    NotCommitted(Box<DbError>),
    /// The connection dropped during the `COMMIT`, so the changes may or may not be saved.
    Unconfirmed(Box<DbError>),
}

impl ApplyError {
    /// The index of the statement that failed, `None` when it was not a statement.
    pub fn statement(&self) -> Option<usize> {
        match self {
            ApplyError::Refused { index, .. }
            | ApplyError::WrongRowCount { index, .. }
            | ApplyError::TransactionLost { index } => Some(*index),
            _ => None,
        }
    }
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApplyError::TransactionOpen => f.write_str("a transaction is already open; commit or roll it back first"),
            ApplyError::NotStarted(error) | ApplyError::Refused { error, .. } | ApplyError::NotCommitted(error) => {
                write!(f, "{error}")
            }
            ApplyError::WrongRowCount {
                change: Change::Insert(_),
                rows: 0,
                ..
            } => f.write_str("the server did not insert the row"),
            ApplyError::WrongRowCount { rows: 0, .. } => {
                f.write_str("the row was changed or deleted since it was read, or the server does not let it change")
            }
            ApplyError::WrongRowCount { rows, .. } => {
                write!(f, "the statement changed {rows} rows instead of one")
            }
            ApplyError::Cancelled => f.write_str("the commit was cancelled"),
            ApplyError::TransactionLost { .. } => f.write_str("the transaction ended before it was committed"),
            ApplyError::Unconfirmed(error) => write!(
                f,
                "the connection dropped during the commit, so check whether the changes were saved: {error}"
            ),
        }
    }
}

impl std::error::Error for ApplyError {}

/// Runs `statements` on `session` in a transaction of their own and commits it, or rolls it back
/// at the first one that fails or does not touch exactly one row.
///
/// Each statement's events go to `sink` after an [`Event::Statement`] with its index. `stopped` is
/// asked before each statement and before the `COMMIT`, since a cancel only reaches a statement
/// that is running.
pub fn apply(
    session: &mut dyn Session,
    statements: &[Statement],
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), ApplyError> {
    if session.transaction_state() != Transaction::Idle {
        return Err(ApplyError::TransactionOpen);
    }
    if statements.is_empty() {
        return Ok(());
    }
    begin(session)?;
    if let Err(error) = write(session, statements, stopped, sink) {
        roll_back(session);
        return Err(error);
    }
    commit(session)
}

fn begin(session: &mut dyn Session) -> Result<(), ApplyError> {
    match run(session, "BEGIN", &mut |_| {}) {
        Err(error) => Err(ApplyError::NotStarted(Box::new(error))),
        Ok(_) if session.transaction_state() == Transaction::Open => Ok(()),
        Ok(Some(Finish::Cancelled)) => Err(ApplyError::Cancelled),
        Ok(_) => Err(ApplyError::NotStarted(Box::new(DbError::new(
            "the transaction did not start",
        )))),
    }
}

fn write(
    session: &mut dyn Session,
    statements: &[Statement],
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), ApplyError> {
    for (index, statement) in statements.iter().enumerate() {
        if stopped() {
            return Err(ApplyError::Cancelled);
        }
        sink(Event::Statement(index));
        match run(session, &statement.sql, sink) {
            Err(error) => return Err(refused(index, error)),
            Ok(Some(Finish::Cancelled)) => return Err(ApplyError::Cancelled),
            Ok(Some(Finish::Changed(1, _))) => {}
            Ok(Some(Finish::Changed(rows, _))) => {
                return Err(ApplyError::WrongRowCount {
                    index,
                    change: statement.change.clone(),
                    rows,
                });
            }
            Ok(_) => {
                let error = DbError::new("the server did not say how many rows the statement changed");
                return Err(refused(index, error));
            }
        }
        if session.transaction_state() != Transaction::Open {
            return Err(ApplyError::TransactionLost { index });
        }
    }
    if stopped() {
        return Err(ApplyError::Cancelled);
    }
    Ok(())
}

fn commit(session: &mut dyn Session) -> Result<(), ApplyError> {
    match run(session, "COMMIT", &mut |_| {}) {
        Ok(Some(Finish::Cancelled)) => Err(ApplyError::Cancelled),
        Ok(Some(Finish::RolledBack(_))) => Err(not_committed(DbError::new("the server rolled the transaction back"))),
        Ok(_) => Ok(()),
        Err(error) if session.is_closed() && !is_answer(&error) => Err(ApplyError::Unconfirmed(Box::new(error))),
        Err(error) => {
            roll_back(session);
            Err(not_committed(error))
        }
    }
}

fn refused(index: usize, error: DbError) -> ApplyError {
    ApplyError::Refused {
        index,
        error: Box::new(error),
    }
}

fn not_committed(error: DbError) -> ApplyError {
    ApplyError::NotCommitted(Box::new(error))
}

/// Whether the server answered with `error`, rather than the connection failing or the server
/// shutting down.
fn is_answer(error: &DbError) -> bool {
    error
        .sqlstate
        .as_deref()
        .is_some_and(|code| !code.starts_with("08") && !code.starts_with("57P"))
}

/// Ends a transaction that is still there. When that fails the connection is gone, and the server
/// rolls back on its own.
fn roll_back(session: &mut dyn Session) {
    if session.transaction_state() != Transaction::Idle {
        let _ = run(session, "ROLLBACK", &mut |_| {});
    }
}

fn run(session: &mut dyn Session, sql: &str, sink: &mut dyn FnMut(Event)) -> Result<Option<Finish>, DbError> {
    let mut finish = None;
    session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Finished(finished) = &event {
            finish = Some(finished.clone());
        }
        sink(event);
    })?;
    Ok(finish)
}
