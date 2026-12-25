//! Committing the edits of one table: its structure is read again first, and after a connection
//! that dropped during the `COMMIT` the rows are compared with what was read. They are held for that,
//! where the database can, since the server may still be busy with the `COMMIT`.

use std::collections::BTreeSet;
use std::fmt;

use crate::dialect::{Dialect, RowLock};
use crate::driver::{Event, Session, Transaction};
use crate::error::DbError;
use crate::object::ObjectRef;
use crate::schema::{ColumnInfo, ForeignKey, Key, TableStructure};

use super::apply::{begin, roll_back, run};
use super::{ApplyError, Statement, apply};

/// The statements that commit the edits of one table.
#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub table: ObjectRef,
    /// The structure the edits were staged with, which decided what the statements check and the
    /// order they run in.
    pub structure: TableStructure,
    pub statements: Vec<Statement>,
}

/// Why the edits of a table were not committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitError {
    /// The structure could not be read again, so nothing was sent.
    Unread(Box<DbError>),
    /// The table is not the one the edits were staged with, so nothing was sent. Each says one thing
    /// that changed.
    Altered(Vec<String>),
    Failed(ApplyError),
    /// Quary itself failed on the way, so nobody knows whether the `COMMIT` was sent.
    Panicked,
}

impl CommitError {
    /// Whether the edits may be saved all the same.
    pub fn is_unconfirmed(&self) -> bool {
        matches!(
            self,
            CommitError::Failed(ApplyError::Unconfirmed(_)) | CommitError::Panicked
        )
    }

    /// What the server answered, when it refused something.
    pub fn server_error(&self) -> Option<&DbError> {
        match self {
            CommitError::Unread(error) => Some(error),
            CommitError::Altered(_) | CommitError::Panicked => None,
            CommitError::Failed(error) => error.server_error(),
        }
    }
}

impl fmt::Display for CommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CommitError::Unread(error) => write!(f, "the table could not be read again first: {error}"),
            CommitError::Altered(changes) => {
                write!(f, "the table changed since it was opened: {}", changes.join(", "))
            }
            CommitError::Failed(error) => write!(f, "{error}"),
            CommitError::Panicked => f.write_str("Quary failed during the commit, so the changes may be saved"),
        }
    }
}

impl std::error::Error for CommitError {}

/// Commits `commit` with [`apply`], once the table still has the structure its edits were staged
/// with. A session that holds a transaction is left as it is.
pub fn commit(
    session: &mut dyn Session,
    commit: &Commit,
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), CommitError> {
    if session.transaction_state() != Transaction::Idle {
        return Err(CommitError::Failed(ApplyError::TransactionOpen));
    }
    if stopped() {
        return Err(CommitError::Failed(ApplyError::Cancelled));
    }
    let now = session.table_structure(&commit.table).map_err(|error| {
        if stopped() {
            CommitError::Failed(ApplyError::Cancelled)
        } else {
            CommitError::Unread(Box::new(error))
        }
    })?;
    let changes = altered(&commit.structure, &now);
    if !changes.is_empty() {
        return Err(CommitError::Altered(changes));
    }
    apply(session, &commit.statements, stopped, sink).map_err(CommitError::Failed)
}

/// What differs between two readings of a table's structure that an edit staged with the first
/// depends on: its columns, its keys and the references to and from it.
pub fn altered(before: &TableStructure, now: &TableStructure) -> Vec<String> {
    let mut changes = Vec::new();
    for column in &before.columns {
        match now.column(&column.name) {
            None => changes.push(format!("column \"{}\" is gone", column.name)),
            Some(now) => changes.extend(column_change(column, now)),
        }
    }
    let added = now.columns.iter().filter(|c| before.column(&c.name).is_none());
    changes.extend(added.map(|c| format!("column \"{}\" is new", c.name)));
    let is_unnumbered = |table: &TableStructure| table.columns.iter().any(|column| column.number.is_none());
    if (is_unnumbered(before) || is_unnumbered(now)) && order_kept(before, now) != order_kept(now, before) {
        changes.push("the columns are in another order".to_owned());
    }
    let columns = |key: &Option<Key>| key.as_ref().map(|key| key.columns.clone());
    if columns(&before.primary_key) != columns(&now.primary_key) {
        changes.push("the primary key is another".to_owned());
    }
    let unique = |keys: &[Key]| keys.iter().map(|key| key.columns.clone()).collect::<BTreeSet<_>>();
    if unique(&before.unique_keys) != unique(&now.unique_keys) {
        changes.push("the unique keys are others".to_owned());
    }
    if !same_references(&before.foreign_keys, &now.foreign_keys)
        || !same_references(&before.referenced_by, &now.referenced_by)
    {
        changes.push("the foreign keys are others".to_owned());
    }
    if before.has_inheriting_tables != now.has_inheriting_tables {
        changes.push("the tables that inherit from it are others".to_owned());
    }
    changes
}

/// The names of the columns of `table` that `other` has too, in their order.
fn order_kept<'a>(table: &'a TableStructure, other: &TableStructure) -> Vec<&'a str> {
    let names = table.columns.iter().map(|column| column.name.as_str());
    names.filter(|name| other.column(name).is_some()).collect()
}

fn column_change(before: &ColumnInfo, now: &ColumnInfo) -> Option<String> {
    let name = &before.name;
    if before.is_same_column(now) == Some(false) {
        return Some(format!("another column is called \"{name}\" now"));
    }
    if before.type_name != now.type_name {
        return Some(format!(
            "column \"{name}\" is {} instead of {}",
            now.type_name, before.type_name
        ));
    }
    if before.nullable != now.nullable {
        let takes = if now.nullable { "takes" } else { "no longer takes" };
        return Some(format!("column \"{name}\" {takes} NULL"));
    }
    if before.default != now.default {
        return Some(format!("column \"{name}\" has another default"));
    }
    if before.identity != now.identity || before.generated != now.generated {
        return Some(format!("column \"{name}\" is filled in another way"));
    }
    None
}

fn same_references(before: &[ForeignKey], now: &[ForeignKey]) -> bool {
    before.len() == now.len() && before.iter().all(|key| now.contains(key))
}

/// A query that counts the rows among some staged ones that still are as they were read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub sql: String,
    /// The same without holding the rows, when `sql` holds them. The security policies of a table can
    /// hide a row from a lock that a query and a deletion still find.
    pub unheld: Option<String>,
    /// How many rows it asks about.
    pub rows: u64,
    /// Whether the commit deletes them and adds no row that can have the key of one.
    pub deleted: bool,
}

/// What [`compare`] asks about a commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checks {
    pub queries: Vec<Check>,
    /// Whether the commit adds rows too. Committing again would add them twice, so then only a
    /// deleted row that is still there shows that nothing was saved: an edited one can read as
    /// before after it was saved, as when a column rounds the value.
    pub has_new_rows: bool,
}

/// What the server's rows say about a commit it did not confirm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Every row is as it was read: the commit did not go through.
    AsRead,
    /// No row is as it was read: the commit went through, unless someone else changed them all.
    Changed,
    /// `as_read` of `rows` are, but not all, or some could not be held. That does not tell: someone
    /// else can have changed the others, and a saved value can read as the one before it.
    Mixed { as_read: u64, rows: u64 },
    /// Another transaction holds the rows, which can be the commit itself.
    Busy,
    /// New rows were staged, which nothing addresses, and the others do not tell either.
    Unknown,
}

/// Asks the server how the rows of a commit it did not confirm stand now, in a transaction of its
/// own that is rolled back. It changes nothing. A session that holds a transaction is left as it is.
pub fn compare(session: &mut dyn Session, checks: &Checks, dialect: &dyn Dialect) -> Result<Standing, DbError> {
    if session.transaction_state() != Transaction::Idle {
        return Err(DbError::new(ApplyError::TransactionOpen.to_string()));
    }
    if checks.queries.is_empty() {
        return Ok(Standing::Unknown);
    }
    let lock = dialect.row_lock();
    begin(session).map_err(|error| match error.server_error() {
        Some(error) => error.clone(),
        None => DbError::new(error.to_string()),
    })?;
    let counted = count(session, &checks.queries, lock);
    roll_back(session);
    let rows: u64 = checks.queries.iter().map(|check| check.rows).sum();
    let is_proof = !checks.has_new_rows || checks.queries.iter().any(|check| check.deleted);
    let has_hidden = counted.as_ref().is_ok_and(|counted| counted.has_hidden);
    let is = |error: &DbError, code: fn(&RowLock) -> &'static str| {
        lock.as_ref()
            .is_some_and(|lock| error.sqlstate.as_deref() == Some(code(lock)))
    };
    match counted.map(|counted| counted.as_read) {
        Ok(0) => Ok(Standing::Changed),
        Ok(as_read) if as_read == rows && is_proof && !has_hidden => Ok(Standing::AsRead),
        Ok(_) if checks.has_new_rows => Ok(Standing::Unknown),
        Ok(as_read) => Ok(Standing::Mixed { as_read, rows }),
        Err(error) if is(&error, |lock| lock.timed_out) => Ok(Standing::Busy),
        Err(error) if is(&error, |lock| lock.denied) => Err(DbError {
            message: format!("it takes the right to update the rows, {}", error.message),
            ..error
        }),
        Err(error) => Err(error),
    }
}

/// How many of the rows asked about are as they were read.
#[derive(Default)]
struct Counted {
    as_read: u64,
    /// Whether some of them could not be held, so another transaction may be changing them.
    has_hidden: bool,
}

fn count(session: &mut dyn Session, checks: &[Check], lock: Option<RowLock>) -> Result<Counted, DbError> {
    if let Some(lock) = lock {
        run(session, lock.limit_wait, &mut |_| {})?;
    }
    let mut counted = Counted::default();
    for check in checks {
        let held = count_one(session, &check.sql)?;
        let found = match &check.unheld {
            Some(sql) => count_one(session, sql)?.max(held),
            None => held,
        };
        counted.has_hidden |= found > held;
        counted.as_read += found.min(check.rows);
    }
    Ok(counted)
}

fn count_one(session: &mut dyn Session, sql: &str) -> Result<u64, DbError> {
    let mut count = None;
    run(session, sql, &mut |event| {
        if let Event::Rows(rows) = event {
            let value = rows.first().and_then(|row| row.first()).and_then(|v| v.as_deref());
            count = value.and_then(|value| value.parse::<u64>().ok());
        }
    })?;
    count.ok_or_else(|| DbError::new("the server did not say how many rows are unchanged"))
}
