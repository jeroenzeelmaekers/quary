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
    /// The server refused the statement at `index`. `updates_wait` when it deletes a row the server
    /// has to keep whole, such as one still referenced, and updates that may move rows away from it
    /// were to run later.
    Refused {
        index: usize,
        error: Box<DbError>,
        updates_wait: bool,
    },
    /// The statement at `index` touched `rows` rows instead of `expected`.
    WrongRowCount {
        index: usize,
        change: Change,
        rows: u64,
        expected: u64,
    },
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

    /// What the server answered, when it refused something.
    pub fn server_error(&self) -> Option<&DbError> {
        match self {
            ApplyError::NotStarted(error)
            | ApplyError::Refused { error, .. }
            | ApplyError::NotCommitted(error)
            | ApplyError::Unconfirmed(error) => Some(error),
            ApplyError::TransactionOpen
            | ApplyError::WrongRowCount { .. }
            | ApplyError::Cancelled
            | ApplyError::TransactionLost { .. } => None,
        }
    }
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApplyError::TransactionOpen => f.write_str("a transaction is already open; commit or roll it back first"),
            ApplyError::Refused {
                error,
                updates_wait: true,
                ..
            } => write!(
                f,
                "{error}; if this commit moves rows away from the deleted one, take the deletion back, commit, and \
                 delete the row after that"
            ),
            ApplyError::NotStarted(error) | ApplyError::Refused { error, .. } | ApplyError::NotCommitted(error) => {
                write!(f, "{error}")
            }
            ApplyError::WrongRowCount {
                change: Change::Insert(_),
                rows: 0,
                ..
            } => f.write_str("the server did not insert the row"),
            ApplyError::WrongRowCount {
                change: Change::Delete(_),
                rows: 0,
                ..
            } => f.write_str(
                "the row was changed or deleted since it was read, or the server does not let it be deleted; if \
                     this commit also deletes rows it is related to, take those deletions back, commit, and delete \
                     them after that",
            ),
            ApplyError::WrongRowCount { rows: 0, .. } => {
                f.write_str("the row was changed or deleted since it was read, or the server does not let it change")
            }
            ApplyError::WrongRowCount { rows, expected, .. } => {
                write!(f, "the statement changed {rows} rows instead of {expected}")
            }
            ApplyError::Cancelled => f.write_str("the commit was cancelled"),
            ApplyError::TransactionLost { .. } => f.write_str("the transaction ended before it was committed"),
            ApplyError::Unconfirmed(error) => write!(
                f,
                "the connection dropped before the server confirmed the commit, so the changes may be saved: {error}"
            ),
        }
    }
}

impl std::error::Error for ApplyError {}

/// Runs `statements` on `session` in a transaction of their own and commits it, or rolls it back
/// at the first one that fails or does not report the [rows](Statement::rows) it has to.
/// A commit must never be repeated on a new connection: it may have gone through.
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

/// Commits the transaction the runs of `session` left open. A failed one is left as it is, since the
/// server would roll it back.
pub fn commit_open(session: &mut dyn Session) -> Result<(), ApplyError> {
    let refusal = match session.transaction_state() {
        Transaction::Open => return commit(session),
        Transaction::Failed => "the transaction failed, so it can only be rolled back",
        Transaction::Idle if session.is_closed() => {
            "the connection was lost before the commit, and the server rolled the transaction back"
        }
        Transaction::Idle => "the transaction is no longer open",
    };
    Err(not_committed(DbError::new(refusal)))
}

pub(crate) fn begin(session: &mut dyn Session) -> Result<(), ApplyError> {
    let started = run(session, "BEGIN", &mut |_| {});
    if started.is_ok() && session.transaction_state() == Transaction::Open {
        return Ok(());
    }
    roll_back(session);
    Err(match started {
        Err(error) => ApplyError::NotStarted(Box::new(error)),
        Ok(Some(Finish::Cancelled)) => ApplyError::Cancelled,
        Ok(_) => ApplyError::NotStarted(Box::new(DbError::new("the transaction did not start"))),
    })
}

pub(crate) fn write(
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
        let finish = run(session, &statement.sql, sink).map_err(|error| refused(statements, index, error))?;
        match (finish, statement.rows) {
            (Some(Finish::Cancelled), _) => return Err(ApplyError::Cancelled),
            (_, None) => {}
            (Some(Finish::Changed(rows, _)), Some(expected)) if rows == expected => {}
            (Some(Finish::Changed(rows, _)), Some(expected)) => {
                return Err(ApplyError::WrongRowCount {
                    index,
                    change: statement.change.clone(),
                    rows,
                    expected,
                });
            }
            (_, Some(_)) => {
                let error = DbError::new("the server did not say how many rows the statement changed");
                return Err(refused(statements, index, error));
            }
        }
        if session.transaction_state() != Transaction::Open {
            return Err(if stopped() {
                ApplyError::Cancelled
            } else {
                ApplyError::TransactionLost { index }
            });
        }
    }
    if stopped() {
        return Err(ApplyError::Cancelled);
    }
    Ok(())
}

pub(crate) fn commit(session: &mut dyn Session) -> Result<(), ApplyError> {
    match run(session, "COMMIT", &mut |_| {}) {
        Ok(Some(Finish::Cancelled)) => {
            if session.transaction_state() != Transaction::Idle {
                roll_back(session);
            }
            Err(ApplyError::Cancelled)
        }
        Ok(Some(Finish::RolledBack(_))) => Err(not_committed(DbError::new("the server rolled the transaction back"))),
        Ok(_) => Ok(()),
        Err(error) if is_unconfirmed(session, &error) => Err(ApplyError::Unconfirmed(Box::new(error))),
        Err(error) => {
            roll_back(session);
            Err(not_committed(error))
        }
    }
}

fn refused(statements: &[Statement], index: usize, error: DbError) -> ApplyError {
    let of_a_constraint = error.sqlstate.as_deref().is_some_and(|code| code.starts_with("23"));
    let mut rest = statements.iter().skip(index).map(|statement| &statement.change);
    let deletes = matches!(rest.next(), Some(Change::Delete(_)));
    ApplyError::Refused {
        index,
        updates_wait: of_a_constraint && deletes && rest.any(|change| matches!(change, Change::Update(_))),
        error: Box::new(error),
    }
}

fn not_committed(error: DbError) -> ApplyError {
    ApplyError::NotCommitted(Box::new(error))
}

/// The errors that end a connection with its transaction for being idle too long, which a `COMMIT`
/// that reached the server cannot get.
const TIMED_OUT: [&str; 2] = ["25P03", "25P04"];

/// Whether `error` leaves open what became of the `COMMIT`: the connection failed or the server shut
/// it down, instead of an answer. A server that crashes over it says why and then closes.
pub(crate) fn is_unconfirmed(session: &dyn Session, error: &DbError) -> bool {
    match error.sqlstate.as_deref() {
        Some(code) if code.starts_with("08") || code.starts_with("57P") => true,
        Some(code) => session.is_closed() && !TIMED_OUT.contains(&code),
        None => session.is_closed(),
    }
}

/// Ends the transaction, also when the session does not know of one, which only gives a warning. On
/// a closed connection the server rolls back on its own.
pub(crate) fn roll_back(session: &mut dyn Session) {
    if !session.is_closed() {
        let _ = run(session, "ROLLBACK", &mut |_| {});
    }
}

pub(crate) fn run(
    session: &mut dyn Session,
    sql: &str,
    sink: &mut dyn FnMut(Event),
) -> Result<Option<Finish>, DbError> {
    let mut finish = None;
    session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Finished(finished) = &event {
            finish = Some(finished.clone());
        }
        sink(event);
    })?;
    Ok(finish)
}
