//! The seam between the app and a database: a [`Driver`] opens [`Session`]s, a session answers
//! metadata questions and runs SQL, streaming what comes back as [`Event`]s. Every call blocks
//! and is meant for a worker thread.

use std::fmt;
use std::io::{self, Write};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::capabilities::Capabilities;
use crate::dialect::Dialect;
use crate::error::DbError;
use crate::grid::{Column, Row};
use crate::object::{DbObject, ObjectKind, ObjectRef};
use crate::schema::{DefinitionTarget, EditableDefinition, SchemaInfo, SchemaObject, TableStructure};
use crate::split::Syntax;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverKind {
    Postgres,
    MySql,
    MariaDb,
    Sqlite,
    /// Generated data, no server. It has no serialised form, so it is never saved.
    #[serde(skip)]
    Demo,
}

/// Where a driver connects to: a connection URL or a file path, in the driver's own form.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ConnectionTarget(String);

impl ConnectionTarget {
    pub fn new(target: impl Into<String>) -> ConnectionTarget {
        ConnectionTarget(target.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ConnectionTarget {
    /// A target may carry a password, so it never prints.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ConnectionTarget(…)")
    }
}

/// One per database kind.
pub trait Driver: Send + Sync {
    fn kind(&self) -> DriverKind;
    fn dialect(&self) -> &'static dyn Dialect;
    /// What the database supports, which the interface reads instead of matching on the kind.
    fn capabilities(&self) -> Capabilities;
    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError>;
    /// Whether `err` says that an object cannot be replaced by the definition that was run, only
    /// dropped and created again.
    fn refuses_replace(&self, _err: &DbError) -> bool {
        false
    }
    /// Whether every call answers at once from memory, so its sessions can run on the calling
    /// thread and need no worker.
    fn is_immediate(&self) -> bool {
        false
    }
}

/// One live connection.
pub trait Session: Send {
    fn server_info(&mut self) -> Result<ServerInfo, DbError>;
    fn databases(&mut self) -> Result<Vec<String>, DbError>;
    /// Tables and views outside the system's own schemas, ordered by schema then name.
    fn objects(&mut self) -> Result<Vec<DbObject>, DbError>;
    /// The schemas of the connected database outside the system's own, ordered by name. Not
    /// called for a driver whose [`Capabilities::schemas`] is `false`.
    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        Err(not_described())
    }
    /// Everything `schema` holds, in one round trip, ordered by name. `None` asks a database
    /// without namespaces for everything it holds.
    fn schema_objects(&mut self, _schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        Err(not_described())
    }
    /// The full structure of a table, view or materialized view.
    fn table_structure(&mut self, _table: &ObjectRef) -> Result<TableStructure, DbError> {
        Err(not_described())
    }
    /// [`Session::table_structure`], but where the server can wait for a table another session has
    /// locked, an error after a short while instead.
    fn table_structure_unless_locked(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.table_structure(table)
    }
    /// The text that creates a view, materialized view, function or procedure, as the server
    /// writes it.
    fn definition(&mut self, _object: &SchemaObject) -> Result<String, DbError> {
        Err(not_described())
    }
    /// The definition of `target` as a statement that can be edited and run again on this session,
    /// with the schema of every name outside the system catalog, except inside the body of a routine
    /// that the server keeps as text. `None` when the server no longer has it under that name and
    /// with those arguments.
    fn editable_definition(&mut self, _target: &DefinitionTarget) -> Result<Option<EditableDefinition>, DbError> {
        Err(not_described())
    }
    /// The views or routines a `CREATE` of `kind` under the name `object` made, the one changed last
    /// first: overloads share a name. Without a schema it is the one this session creates in.
    fn named(&mut self, _object: &ObjectRef, _kind: ObjectKind) -> Result<Vec<SchemaObject>, DbError> {
        Ok(Vec::new())
    }
    /// The statements that create a table, view or materialized view again, which mean the same on
    /// every connection, led by a comment that names what the object has that they leave out. They
    /// fit what the server holds under that name now, or this fails, whatever kind `object` says.
    fn create_statement(&mut self, _object: &SchemaObject) -> Result<String, DbError> {
        Err(not_described())
    }
    /// A script starts: every [`Session::run`] up to the next call is one of its statements. For a
    /// driver with something to say once per script instead of after each statement.
    fn begin_script(&mut self) {}
    /// Runs `sql` and streams what it returns to `sink`. Every result set ends with
    /// [`Event::Finished`], and a script can send several; the run ends when this returns, with
    /// a failure if there was one, even after a [`Event::Begin`].
    ///
    /// The events of one statement come in this order: [`Event::Begin`] when it returns rows, its
    /// [`Event::Rows`], [`Event::Transaction`] from a driver that knows, and [`Event::Finished`]
    /// last. An [`Event::Notice`] can come anywhere before that. A statement that fails sends no
    /// [`Event::Finished`]: its error is what this returns, after its [`Event::Transaction`].
    /// [`Event::Statement`] and [`Event::Failed`] are [`run_script`](crate::script::run_script)'s,
    /// never the driver's.
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError>;
    /// Runs one statement and drops the rows it returns as they arrive, for a script whose results
    /// nobody looks at, so that a large result takes no memory. It never opens a new connection, and
    /// a cancel closes this one, also inside a transaction.
    fn run_discarding(&mut self, sql: &str) -> Result<Finish, DbError> {
        let mut finish = Finish::Changed(0, Duration::ZERO);
        self.run(sql, &RunOptions::default(), &mut |event| {
            if let Event::Finished(finished) = event {
                finish = finished;
            }
        })?;
        Ok(finish)
    }
    /// Runs a `COPY … FROM stdin` with the rows `feed` writes, and finishes with how many the
    /// server took. An error from `feed` takes the whole `COPY` back. It never opens a new
    /// connection, and an error can close this one: see [`is_closed`](Self::is_closed).
    fn copy_in(&mut self, _sql: &str, _feed: &mut CopyFeed<'_>) -> Result<Finish, DbError> {
        Err(DbError::new("this database does not take rows with COPY"))
    }
    /// `known` with what the connection's settings now say of quotes and backslashes, for a script
    /// that can have changed them.
    fn syntax(&mut self, known: Syntax) -> Result<Syntax, DbError> {
        Ok(known)
    }
    /// A handle that stops the run in flight, usable from another thread. A cancel while nothing
    /// runs does nothing, so it never reaches a later run. A run cancelled inside a transaction
    /// keeps the connection that holds it, so the transaction ends only when it is told to.
    fn canceller(&self) -> Box<dyn Cancel>;
    /// Where the transaction stands after the last run, [`Transaction::Idle`] when the run lost its
    /// connection. [`apply`](crate::changes::apply) refuses a driver that does not report an open one.
    fn transaction_state(&self) -> Transaction {
        Transaction::Idle
    }
    /// Whether the connection is gone, so the session can never answer again.
    fn is_closed(&self) -> bool {
        false
    }
    /// Whether the server has ended the connection, looked up without sending it anything, so it
    /// is safe inside a transaction. A server that went away without a word goes unnoticed.
    fn was_ended(&mut self) -> bool {
        self.is_closed()
    }
    /// Asks the server for a sign of life and waits for it no longer than `limit`; afterwards the
    /// connection counts as closed. Only for a session that holds no transaction.
    fn check(&mut self, _limit: Duration) -> Result<(), DbError> {
        if self.was_ended() {
            return Err(DbError::new("the connection closed"));
        }
        Ok(())
    }
}

/// Writes the rows of a `COPY … FROM stdin`, in the form the file holds them.
pub type CopyFeed<'a> = dyn FnMut(&mut dyn Write) -> io::Result<()> + 'a;

fn not_described() -> DbError {
    DbError::new("this database does not describe its schema")
}

pub trait Cancel: Send + Sync {
    /// Asks the session to stop the run in flight, again when it was asked before, since the first
    /// request may never have arrived. Returns at once.
    fn cancel(&self);
    /// Asks the server to end the session's connection with the transaction it holds, also while
    /// a statement does not answer. The session is not used again. Returns at once, and `heard`
    /// learns within [`DISCONNECT_LIMIT`] what is known of it.
    fn disconnect(&self, heard: OnDisconnected) {
        self.cancel();
        heard.say(Disconnected::Unconfirmed);
    }
}

/// How long a disconnect waits for the server before it counts as unconfirmed.
pub const DISCONNECT_LIMIT: Duration = Duration::from_millis(2_500);

/// What became of a request to end a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disconnected {
    /// The connection ended, or nothing ran on it any more: a transaction still open on it is rolled
    /// back.
    Ended,
    /// The server could not be asked or did not answer: a transaction stays open, with its locks,
    /// until its statement ends.
    Unconfirmed,
}

/// Hears once what became of a disconnect. One dropped without a word hears
/// [`Disconnected::Unconfirmed`], so whoever waits for it always gets an answer.
pub struct OnDisconnected(Option<Box<dyn FnOnce(Disconnected) + Send>>);

impl OnDisconnected {
    pub fn new(hear: impl FnOnce(Disconnected) + Send + 'static) -> OnDisconnected {
        OnDisconnected(Some(Box::new(hear)))
    }

    pub fn say(mut self, what: Disconnected) {
        self.tell(what);
    }

    fn tell(&mut self, what: Disconnected) {
        if let Some(hear) = self.0.take() {
            hear(what);
        }
    }
}

impl Drop for OnDisconnected {
    fn drop(&mut self) {
        self.tell(Disconnected::Unconfirmed);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerInfo {
    /// The database this session is connected to.
    pub database: String,
    /// The server's version as it reports it, empty when unknown.
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOptions {
    /// Rows in the first batch, kept small so the grid paints early.
    pub first_batch: usize,
    /// Rows in every later batch.
    pub batch: usize,
    /// The most rows a result set sends before the run stops reading it; `None` reads them all.
    pub row_cap: Option<usize>,
    /// Let the server refuse to change data: for a page of a table, whose condition may be SQL of the
    /// user's own, and for a run repeated on a new connection, which must not change data twice. A
    /// driver that cannot promise it for a statement refuses to run it.
    pub read_only: bool,
    /// Undo what the run set on the session once it is over, so that it does not reach the next one. Only
    /// for a [read-only](RunOptions::read_only) run, which has nothing else to undo.
    pub leaves_no_settings: bool,
}

impl Default for RunOptions {
    fn default() -> RunOptions {
        RunOptions {
            first_batch: 500,
            batch: 10_000,
            row_cap: None,
            read_only: false,
            leaves_no_settings: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A result set starts, with its columns.
    Begin(Vec<Column>),
    Rows(Vec<Row>),
    /// A message from the server that is not an error, such as a notice or a warning.
    Notice(String),
    Finished(Finish),
    /// A statement of a script starts: its index among the statements the run was given. Every
    /// event up to the next one belongs to it.
    Statement(usize),
    /// The statement in flight failed, and the script goes on or stops as the run asked.
    Failed(DbError),
    /// Where the session's transaction stands after the statement, for a driver that knows. It
    /// comes before the statement's [`Event::Finished`].
    Transaction(Transaction),
}

/// Where a session's transaction stands between statements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transaction {
    /// Each statement commits on its own.
    #[default]
    Idle,
    /// A transaction a statement began is open until a `COMMIT` or `ROLLBACK`.
    Open,
    /// The open transaction failed: the server ignores every statement until it ends, and a
    /// `COMMIT` rolls it back.
    Failed,
}

/// How one result set or statement ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finish {
    /// Every row arrived.
    Done(Duration),
    /// The row cap was reached with rows still unread, which the run left on the server.
    Capped(Duration),
    /// A statement that returns no rows: how many it changed.
    Changed(u64, Duration),
    /// A `COMMIT` or `PREPARE TRANSACTION` of a failed transaction, which the server rolled back
    /// instead.
    RolledBack(Duration),
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_target_never_prints_its_contents() {
        let target = ConnectionTarget::new("postgres://app:hunter2@localhost/app");
        assert_eq!(target.as_str(), "postgres://app:hunter2@localhost/app");
        assert!(!format!("{target:?}").contains("hunter2"));
    }

    #[test]
    fn a_disconnect_is_heard_of_exactly_once_even_when_nobody_answers() {
        let (tx, rx) = std::sync::mpsc::channel();
        let hearing = || {
            let tx = tx.clone();
            OnDisconnected::new(move |what| tx.send(what).expect("the test listens"))
        };
        hearing().say(Disconnected::Ended);
        drop(hearing());
        let heard: Vec<Disconnected> = rx.try_iter().collect();
        assert_eq!(heard, [Disconnected::Ended, Disconnected::Unconfirmed]);
    }

    #[test]
    fn the_traits_are_object_safe_and_cross_threads() {
        fn sendable<T: Send + ?Sized>() {}
        fn shareable<T: Send + Sync + ?Sized>() {}
        sendable::<Box<dyn Session>>();
        shareable::<Box<dyn Driver>>();
        shareable::<Box<dyn Cancel>>();
        shareable::<&'static dyn Dialect>();
    }
}
