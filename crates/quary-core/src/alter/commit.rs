//! Runs the changes to a structure.

use std::fmt;

use crate::capabilities::Capabilities;
use crate::changes::apply as steps;
use crate::changes::{ApplyError, Statement};
use crate::dialect::Dialect;
use crate::driver::{Driver, Event, Finish, Session, Transaction};
use crate::error::DbError;
use crate::grid::Value;
use crate::object::ObjectRef;
use crate::schema::{TableSource, TableStructure};

use super::{Alter, AlterError, Plan, Proof, Setting, TableDraft, TableEdits};

/// The SQLSTATE of a statement that waited too long for a lock, `lock_not_available`.
const LOCK_NOT_AVAILABLE: &str = "55P03";

/// Why changes to a structure did not all go through.
#[derive(Clone, Debug, PartialEq)]
pub enum CommitError {
    /// They cannot be written as SQL. Nothing ran.
    Unwritten(AlterError),
    /// Someone else held a lock for longer than
    /// [`limit_lock_wait`](crate::dialect::Dialect::limit_lock_wait) allows. Nothing was changed.
    Busy(Box<DbError>),
    /// The table could not be [held](crate::dialect::Dialect::hold_structure). Nothing was changed.
    Unheld(Box<DbError>),
    /// The structure could not be read again. Nothing was changed.
    Unread(Box<DbError>),
    /// The table is not as it was when the changes were staged: this is what it is now. Nothing was
    /// changed.
    Changed(Box<TableStructure>),
    /// A statement failed, or the commit did. The first `done` statements took effect and stay, which
    /// is none of them on a database that takes back changes to a structure. After
    /// [`ApplyError::Unconfirmed`] that is not known: the statement or commit it is about may have
    /// gone through too.
    Failed { done: usize, error: ApplyError },
    /// A [check](super::Rebuild::checks) found this wrong. Nothing was changed.
    Lost(String),
    /// A setting that the commit changed could not be put back to `value`, so the session must not be
    /// used any more. `error` is what became of the commit, `None` when it went through.
    NotPutBack {
        setting: String,
        value: String,
        error: Option<Box<CommitError>>,
    },
    /// Quary itself failed on the way, so nobody knows what ran.
    Panicked,
}

impl CommitError {
    /// Whether the changes may be in the database all the same.
    pub fn is_unconfirmed(&self) -> bool {
        match self {
            CommitError::Panicked
            | CommitError::Failed {
                error: ApplyError::Unconfirmed(_),
                ..
            } => true,
            CommitError::NotPutBack { error: Some(error), .. } => error.is_unconfirmed(),
            _ => false,
        }
    }

    /// What the server answered, when it refused something.
    pub fn server_error(&self) -> Option<&DbError> {
        match self {
            CommitError::Busy(error) | CommitError::Unheld(error) | CommitError::Unread(error) => Some(error),
            CommitError::Failed { error, .. } => error.server_error(),
            CommitError::NotPutBack { error, .. } => error.as_deref()?.server_error(),
            CommitError::Unwritten(_) | CommitError::Changed(_) | CommitError::Lost(_) | CommitError::Panicked => None,
        }
    }
}

impl fmt::Display for CommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommitError::Unwritten(error) => write!(f, "{error}"),
            CommitError::Busy(_) => f.write_str(
                "Someone else is using this table or one it is linked to, so nothing was changed. Try again when \
                 they are done.",
            ),
            CommitError::Unheld(error) => write!(f, "the table could not be locked: {error}"),
            CommitError::Unread(error) => write!(f, "the structure could not be read again: {error}"),
            CommitError::Changed(_) => {
                f.write_str("someone else changed the table's structure since it was read; nothing was changed")
            }
            CommitError::Lost(what) => write!(f, "{what}, so nothing was changed"),
            CommitError::NotPutBack { setting, value, error } => {
                match error {
                    Some(error) => write!(f, "{error}")?,
                    None => f.write_str("the changes were made")?,
                }
                write!(f, "; connect again, since {setting} could not be put back to {value}")
            }
            CommitError::Failed { done: 0, error } => write!(f, "{error}"),
            CommitError::Failed { done, error } if error.server_error().is_some_and(is_busy) => {
                f.write_str("Someone else is using this table or one it is linked to, so a statement was given up. ")?;
                match done {
                    1 => f.write_str("The one before it is done and stays.")?,
                    done => write!(f, "The {done} before it are done and stay.")?,
                }
                f.write_str(" Try the rest again when they are done.")
            }
            CommitError::Failed { done: 1, error } => write!(f, "{error}; the statement before it is done and stays"),
            CommitError::Failed { done, error } => {
                write!(f, "{error}; the {done} statements before it are done and stay")
            }
            CommitError::Panicked => f.write_str("Quary failed during the commit, so the changes may be saved"),
        }
    }
}

impl std::error::Error for CommitError {}

impl From<AlterError> for CommitError {
    fn from(error: AlterError) -> CommitError {
        CommitError::Unwritten(error)
    }
}

impl From<ApplyError> for CommitError {
    fn from(error: ApplyError) -> CommitError {
        match error {
            ApplyError::NotStarted(error) | ApplyError::Refused { error, .. } | ApplyError::NotCommitted(error)
                if is_busy(&error) =>
            {
                CommitError::Busy(error)
            }
            error => CommitError::Failed { done: 0, error },
        }
    }
}

pub(super) fn is_busy(error: &DbError) -> bool {
    error.sqlstate.as_deref() == Some(LOCK_NOT_AVAILABLE)
}

/// Whether the database has no sense for the statement, rather than no way to run it now.
fn is_not_understood(error: &DbError) -> bool {
    error.sqlstate.as_deref().is_some_and(|code| code.starts_with("42"))
}

fn unless_busy(error: DbError, otherwise: fn(Box<DbError>) -> CommitError) -> CommitError {
    let error = Box::new(error);
    if is_busy(&error) {
        CommitError::Busy(error)
    } else {
        otherwise(error)
    }
}

/// Makes the changes of `edits`, in one transaction where the database can take them back, after
/// reading the structure again: when it differs from [`TableEdits::read`] nothing runs. Where the
/// database can, the table is held from before that read, so nobody changes it in between.
///
/// The caller asks safe mode first, and gives the `session` that [`TableEdits::read`] was read on: see
/// [`TableEdits::new`]. A table without a schema is refused where the database has schemas.
///
/// `sink` and `stopped` are those of [`apply`](crate::changes::apply). A statement waits for whoever
/// uses the table, and others wait behind it, so each wait ends after
/// [`limit_lock_wait`](crate::dialect::Dialect::limit_lock_wait) with [`CommitError::Busy`]. That is a
/// limit per lock: a change that locks several tables, such as one with foreign keys to busy ones,
/// can wait as many times. No statement can bound the sum without counting its own work as well, so
/// the interface has to offer a stop.
pub fn commit(
    session: &mut dyn Session,
    driver: &dyn Driver,
    edits: &TableEdits,
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), CommitError> {
    let server = connected(session, driver)?;
    let dialect = server.dialect;
    let plan = edits.plan(dialect)?;
    let referenced = edits.changes().iter().filter_map(|change| match change {
        Alter::AddForeignKey(foreign) => Some(&foreign.referenced_table),
        _ => None,
    });
    in_a_schema(&server, std::iter::once(edits.table()).chain(referenced))?;
    run(
        session,
        &server,
        &plan,
        stopped,
        sink,
        &mut |session, in_transaction| {
            if stopped() {
                return Err(ApplyError::Cancelled.into());
            }
            if let Some(hold) = dialect
                .hold_structure(edits.table(), edits.read())
                .filter(|_| in_transaction)
            {
                match steps::run(session, &hold, &mut |_| {}) {
                    Ok(Some(Finish::Cancelled)) => return Err(ApplyError::Cancelled.into()),
                    Ok(_) => {}
                    Err(error) => return Err(unless_busy(error, CommitError::Unheld)),
                }
            }
            let now = session.table_structure(edits.table()).map_err(|error| {
                if stopped() {
                    CommitError::from(ApplyError::Cancelled)
                } else {
                    unless_busy(error, CommitError::Unread)
                }
            })?;
            if is_same(&now, edits.read()) {
                Ok(())
            } else {
                Err(CommitError::Changed(Box::new(now)))
            }
        },
    )
}

/// Creates the table of `draft`, in one transaction where the database can take it back. As for
/// [`commit`], the caller asks safe mode first, and its tables need a schema where there are any.
pub fn commit_new(
    session: &mut dyn Session,
    driver: &dyn Driver,
    draft: &TableDraft,
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), CommitError> {
    let server = connected(session, driver)?;
    let types: Vec<&str> = draft.columns.iter().map(|column| column.type_name.as_str()).collect();
    let plan = Plan {
        statements: draft.to_statements(server.dialect)?,
        settings: server.dialect.structure_settings(&types),
        ..Plan::default()
    };
    let referenced = draft.foreign_keys.iter().map(|foreign| &foreign.referenced_table);
    in_a_schema(&server, std::iter::once(&draft.table).chain(referenced))?;
    run(session, &server, &plan, stopped, sink, &mut |_, _| Ok(()))
}

/// What the connected server says of itself, which its driver can only guess.
pub(super) struct Connected {
    pub(super) dialect: &'static dyn Dialect,
    pub(super) capabilities: Capabilities,
}

/// Asks the server of `session` what it is. An open transaction is refused first: when it failed, the
/// server answers nothing.
pub(super) fn connected(session: &mut dyn Session, driver: &dyn Driver) -> Result<Connected, CommitError> {
    if session.transaction_state() != Transaction::Idle {
        return Err(ApplyError::TransactionOpen.into());
    }
    let info = session
        .server_info()
        .map_err(|error| ApplyError::NotStarted(Box::new(error)))?;
    Ok(Connected {
        dialect: info.dialect(driver),
        capabilities: info.capabilities(driver),
    })
}

/// Refuses a table that would go by the search path, which can find another one than was read.
fn in_a_schema<'a>(server: &Connected, mut tables: impl Iterator<Item = &'a ObjectRef>) -> Result<(), AlterError> {
    match tables.find(|table| table.schema.is_none()) {
        Some(table) if server.capabilities.schemas => Err(AlterError::NoSchema(table.name.clone())),
        _ => Ok(()),
    }
}

/// What has to hold before the first statement runs. It is told whether a transaction is open.
type Precondition<'a> = &'a mut dyn FnMut(&mut dyn Session, bool) -> Result<(), CommitError>;

fn run(
    session: &mut dyn Session,
    server: &Connected,
    plan: &Plan,
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
    precondition: Precondition<'_>,
) -> Result<(), CommitError> {
    if plan.statements.is_empty() {
        return Ok(());
    }
    with_settings(session, &plan.settings, |session| {
        if server.capabilities.transactional_ddl {
            return in_a_transaction(session, server, plan, stopped, sink, precondition);
        }
        still_open(session)?;
        precondition(session, false)?;
        one_by_one(session, &plan.statements, stopped, sink)
    })
}

/// Does `work` under `settings` and puts back what they were, whatever comes of it.
pub(super) fn with_settings<T>(
    session: &mut dyn Session,
    settings: &[Setting],
    work: impl FnOnce(&mut dyn Session) -> Result<T, CommitError>,
) -> Result<T, CommitError> {
    let mut before = Vec::new();
    let done = change_settings(session, settings, &mut before).and_then(|()| work(session));
    put_back(session, &before, done)
}

fn in_a_transaction(
    session: &mut dyn Session,
    server: &Connected,
    plan: &Plan,
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
    precondition: Precondition<'_>,
) -> Result<(), CommitError> {
    steps::begin(session)?;
    let written = limit_waits(session, server.dialect)
        .and_then(|()| precondition(session, true))
        .and_then(|()| write(session, plan, stopped, sink));
    if let Err(error) = written {
        steps::roll_back(session);
        return Err(error);
    }
    Ok(steps::commit(session)?)
}

/// Runs the statements of `plan`, and each check where it belongs between them.
fn write(
    session: &mut dyn Session,
    plan: &Plan,
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), CommitError> {
    let mut start = 0;
    for done in 0..=plan.statements.len() {
        let checks: Vec<&Proof> = plan.checks_after(done).collect();
        if checks.is_empty() && done < plan.statements.len() {
            continue;
        }
        let part = &plan.statements[start..done];
        let sink = &mut |event| {
            sink(match event {
                Event::Statement(index) => Event::Statement(start + index),
                event => event,
            });
        };
        steps::write(session, part, stopped, sink)
            .map_err(|error| with_known_names(counted_from(start, error), &plan.names))?;
        start = done;
        for check in checks {
            prove(session, check, &plan.names)?;
            if stopped() {
                return Err(ApplyError::Cancelled.into());
            }
        }
    }
    Ok(())
}

fn prove(session: &mut dyn Session, check: &Proof, names: &[(String, String)]) -> Result<(), CommitError> {
    let found = first_value(session, &check.sql).map_err(|error| with_known_names(error, names));
    match (found, &check.refused) {
        (Ok(Some(wrong)), _) if check.rows_tell => Err(CommitError::Lost(wrong)),
        (Ok(_), _) => Ok(()),
        (Err(ApplyError::NotStarted(error)), Some(what)) if !session.is_closed() && is_not_understood(&error) => {
            Err(CommitError::Lost(format!("{what} ({})", error.message)))
        }
        (Err(ApplyError::NotStarted(error)), _) => Err(ApplyError::NotCommitted(error).into()),
        (Err(error), _) => Err(error.into()),
    }
}

/// `error` in the names the user knows.
fn with_known_names(mut error: ApplyError, names: &[(String, String)]) -> ApplyError {
    if let ApplyError::Refused { error, .. } | ApplyError::NotStarted(error) = &mut error {
        for (used, known) in names {
            error.message = error.message.replace(used, known);
        }
    }
    error
}

/// `error` with the index of its statement counted from `start` on.
fn counted_from(start: usize, error: ApplyError) -> ApplyError {
    match error {
        ApplyError::Refused {
            index,
            error,
            updates_wait,
        } => ApplyError::Refused {
            index: start + index,
            error,
            updates_wait,
        },
        ApplyError::WrongRowCount {
            index,
            change,
            rows,
            expected,
        } => ApplyError::WrongRowCount {
            index: start + index,
            change,
            rows,
            expected,
        },
        ApplyError::TransactionLost { index } => ApplyError::TransactionLost { index: start + index },
        error => error,
    }
}

/// The first value that `sql` returns, `None` without a row.
fn first_value(session: &mut dyn Session, sql: &str) -> Result<Option<String>, ApplyError> {
    let mut found: Option<Value> = None;
    let finish = steps::run(session, sql, &mut |event| {
        if let Event::Rows(rows) = event
            && found.is_none()
        {
            found = rows.first().and_then(|row| row.first()).cloned();
        }
    });
    match finish {
        Ok(Some(Finish::Cancelled)) => Err(ApplyError::Cancelled),
        Ok(_) => Ok(found.map(|value| value.map(String::from).unwrap_or_default())),
        Err(error) => Err(ApplyError::NotStarted(Box::new(error))),
    }
}

/// Changes the settings and keeps in `before` what they were, also of the one that fails and of one that
/// already is as needed: a statement of the commit can change it for a while, and a rollback does not
/// put it back. A setting is read again after it was changed: a server can ignore the change without an
/// error.
fn change_settings<'a>(
    session: &mut dyn Session,
    settings: &'a [Setting],
    before: &mut Vec<(&'a Setting, String)>,
) -> Result<(), CommitError> {
    for setting in settings {
        let missing = |what: &str| {
            let error = DbError::new(format!("{} {what}", setting.name));
            CommitError::from(ApplyError::NotStarted(Box::new(error)))
        };
        let was = first_value(session, &setting.read)?.ok_or_else(|| missing("has no value"))?;
        let wanted = setting.wanted(&was);
        let is_set = setting.is_same(&was, &wanted);
        before.push((setting, was));
        if !is_set && !set(session, setting, &wanted)? {
            return Err(missing("could not be changed"));
        }
    }
    Ok(())
}

/// Whether the setting has `value` after it was set to it.
fn set(session: &mut dyn Session, setting: &Setting, value: &str) -> Result<bool, ApplyError> {
    match steps::run(session, &setting.to(value), &mut |_| {}) {
        Ok(Some(Finish::Cancelled)) => return Err(ApplyError::Cancelled),
        Ok(_) => {}
        Err(error) => return Err(ApplyError::NotStarted(Box::new(error))),
    }
    has(session, setting, value)
}

fn has(session: &mut dyn Session, setting: &Setting, value: &str) -> Result<bool, ApplyError> {
    let now = first_value(session, &setting.read)?;
    Ok(now.is_some_and(|now| setting.is_same(&now, value)))
}

/// Puts the settings back after what `ran`, whatever came of it. A stop that was meant for that can still
/// end one of these runs, so each is tried a few times. One that the server lets nobody set was not changed
/// either.
fn put_back<T>(
    session: &mut dyn Session,
    before: &[(&Setting, String)],
    mut ran: Result<T, CommitError>,
) -> Result<T, CommitError> {
    const TRIES: usize = 5;
    if session.is_closed() {
        return ran;
    }
    for (setting, value) in before {
        let mut is_back = || match set(session, setting, value) {
            Ok(is_set) => is_set,
            Err(_) => has(session, setting, value) == Ok(true),
        };
        if !(0..TRIES).any(|_| is_back()) {
            ran = Err(CommitError::NotPutBack {
                setting: setting.name.clone(),
                value: value.clone(),
                error: ran.err().map(Box::new),
            });
        }
    }
    ran
}

pub(super) fn limit_waits(session: &mut dyn Session, dialect: &dyn Dialect) -> Result<(), CommitError> {
    let Some(limit) = dialect.limit_lock_wait() else {
        return Ok(());
    };
    match steps::run(session, limit, &mut |_| {}) {
        Ok(Some(Finish::Cancelled)) => Err(ApplyError::Cancelled.into()),
        Ok(_) => Ok(()),
        Err(error) => Err(ApplyError::NotStarted(Box::new(error)).into()),
    }
}

/// Refuses to go on when a session closed its connection to stop something: the next one it opens has none of
/// the settings.
fn still_open(session: &dyn Session) -> Result<(), ApplyError> {
    if session.is_closed() {
        let error = DbError::new("the connection was closed, and with it the settings of the commit");
        return Err(ApplyError::NotStarted(Box::new(error)));
    }
    Ok(())
}

/// Runs statements that each commit on their own.
fn one_by_one(
    session: &mut dyn Session,
    statements: &[Statement],
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), CommitError> {
    for (done, statement) in statements.iter().enumerate() {
        let failed = |error: ApplyError| {
            Err(match done {
                0 => CommitError::from(error),
                _ => CommitError::Failed { done, error },
            })
        };
        if stopped() {
            return failed(ApplyError::Cancelled);
        }
        if let Err(error) = still_open(session) {
            return failed(error);
        }
        sink(Event::Statement(done));
        match steps::run(session, &statement.sql, sink) {
            Ok(Some(Finish::Cancelled)) => return failed(ApplyError::Cancelled),
            Ok(_) => {}
            Err(error) if steps::is_unconfirmed(session, &error) => {
                return failed(ApplyError::Unconfirmed(Box::new(error)));
            }
            Err(error) => {
                return failed(ApplyError::Refused {
                    index: done,
                    error: Box::new(error),
                    updates_wait: false,
                });
            }
        }
    }
    Ok(())
}

/// Whether both describe the same table, whatever its size, its owner and the partitions it has. Tables that
/// inherit from it are compared: a column dropped from it goes from them too, with values nobody was
/// warned about. Which writes fail is left out, since that also depends on the settings of the session,
/// which a commit changes.
pub fn is_same(now: &TableStructure, read: &TableStructure) -> bool {
    let compared = |structure: &TableStructure| TableStructure {
        estimated_rows: None,
        size_bytes: None,
        owner: None,
        parts: if structure.has_inheriting_tables {
            structure.parts.clone()
        } else {
            Vec::new()
        },
        has_foreign_parts: false,
        source: structure.source.clone().map(|source| TableSource {
            failing: Vec::new(),
            ..source
        }),
        ..structure.clone()
    };
    compared(now) == compared(read)
}
