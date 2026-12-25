//! One Postgres connection. Every call blocks and is meant for a worker thread.

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use postgres::error::{ErrorPosition, SqlState};
use postgres::fallible_iterator::FallibleIterator;
use postgres::{Client, Config, SimpleQueryMessage, SimpleQueryRow};
use quary_core::connection::TlsSettings;
use tokio_postgres_rustls::MakeRustlsConnect;

use quary_core::driver::{
    Cancel, ConnectionTarget, CopyFeed, Event, Finish, RunOptions, ServerInfo, Session, Transaction,
};
use quary_core::error::{DbError, ErrorPlace, InternalPosition};
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{DefinitionTarget, EditableDefinition, SchemaInfo, SchemaObject, TableStructure};
use quary_core::split::{Flavor, Syntax, split};
use quary_core::sql::{TransactionEnd, is_cursor_query, transaction_end};
use quary_core::type_class::TypeClass;

use crate::cancel::{Holder, PgCancel, Runs};
use crate::connect::{self, CONNECT_TIMEOUT};
use crate::copy_end::{EARLY_REFUSAL, refusal};
use crate::introspect;
use crate::notices::Notices;
use crate::types::type_class;
use crate::{target, tls};

const SERVER_INFO: &str = "SELECT current_database(), current_setting('server_version')";

const LIST_DATABASES: &str = "SELECT datname FROM pg_database \
    WHERE datallowconn AND NOT datistemplate ORDER BY datname";

const LIST_OBJECTS: &str = "SELECT n.nspname, c.relname, c.relkind, c.reltuples::bigint \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE c.relkind IN ('r', 'p', 'v', 'm') \
      AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname !~ '^pg_toast' \
    ORDER BY n.nspname, c.relname";

/// How long a read of a table's structure waits for a table another session has locked, before the
/// reads behind it on the same connection go on, such as the sidebar's.
const SHORT_WAIT: &str = "SET LOCAL lock_timeout = '3s'";

/// Where a cancel request that comes after its statement ended may land without failing the
/// transaction: a statement that waits for it after a savepoint.
const SAVEPOINT: &str = "SAVEPOINT quary_stop";
const CATCH_CANCEL: &str = "SELECT pg_sleep(1)";
const CAUGHT_CANCEL: &str = "ROLLBACK TO SAVEPOINT quary_stop";
const RELEASE_SAVEPOINT: &str = "RELEASE SAVEPOINT quary_stop";

/// Asks whether a transaction is open without taking its snapshot, since a script may still set the
/// isolation level, import a snapshot or lock tables before its first query. The two statements of
/// [`MARK_TRANSACTION`] share a transaction of their own when none is open, which takes the mark
/// with it and spares the server a warning, so the mark is still there only in an open one.
const MARK_TRANSACTION: &str = "SET LOCAL quary.open = 'on'; SHOW quary.open";
const SHOW_MARK: &str = "SHOW quary.open";

/// Whether a transaction is open, and which: the backend that holds it and when it began, written
/// the same whatever the script set `DateStyle` or `TimeZone` to. A query, so it takes the
/// transaction's snapshot: only for one that has it.
const ASK_TRANSACTION: &str = "SELECT transaction_timestamp() <> statement_timestamp(), pg_backend_pid(), \
    to_char(transaction_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US')";

/// The first words of statements for which the server takes a snapshot before anything else, so a
/// query right before or after one changes nothing. `LOCK`, `SET` and what controls a transaction
/// are not among them. After one that is left out, the state costs another round trip, and during
/// one that comes first in its transaction, nobody knows yet which backend holds it: a disconnect
/// can then only cancel the statement.
const TAKE_SNAPSHOT: [&str; 21] = [
    "SELECT", "WITH", "VALUES", "TABLE", "INSERT", "UPDATE", "DELETE", "MERGE", "EXPLAIN", "CALL", "DO", "CREATE",
    "ALTER", "DROP", "TRUNCATE", "COPY", "REFRESH", "REINDEX", "CLUSTER", "ANALYZE", "EXECUTE",
];

/// Tells whether the server ends statements by itself, with the same code as for a cancel request.
const SHOW_STATEMENT_TIMEOUT: &str = "SHOW statement_timeout";

/// How long to listen for the end of a connection the server closed earlier: long enough to read
/// what has already arrived.
const LISTEN: Duration = Duration::from_millis(50);

const COMMIT_CANCELLED: &str = "The commit was stopped, so the server rolled the transaction back.";

pub struct PgSession {
    config: Config,
    tls: TlsSettings,
    connector: MakeRustlsConnect,
    /// `None` once a run was cancelled outside a transaction and its request may still be on the way,
    /// since that would stop whatever runs next: the connection is never used again, and the next
    /// call opens one. Inside a transaction the connection stays, since closing it would roll the
    /// transaction back, and the next statement waits until the request has landed.
    client: Option<Client>,
    runs: Arc<Runs>,
    notices: Notices,
    /// Where the transaction stood after the last statement run, on the open connection.
    transaction: Transaction,
}

impl PgSession {
    pub(crate) fn connect(target: &ConnectionTarget) -> Result<PgSession, DbError> {
        let target::Target {
            mut config,
            tls,
            key_passphrase,
        } = target::parse(target.as_str())?;
        if config.get_connect_timeout().is_none() {
            config.connect_timeout(CONNECT_TIMEOUT);
        }
        connect::keep_alive(&mut config);
        let connector = tls::connector(&tls, key_passphrase)?;
        let notices = Notices::default();
        let heard = notices.clone();
        config.notice_callback(move |notice| heard.push(&notice));
        let mut session = PgSession {
            config,
            tls,
            connector,
            client: None,
            runs: Arc::default(),
            notices,
            transaction: Transaction::Idle,
        };
        session.client()?;
        Ok(session)
    }

    /// The open connection, opening a new one when the last was retired.
    fn client(&mut self) -> Result<&mut Client, DbError> {
        let client = match self.client.take() {
            Some(client) => client,
            None => {
                let client = connect::open(&self.config, &self.connector, &self.tls)?;
                self.transaction = Transaction::Idle;
                self.runs.state().holder = None;
                client
            }
        };
        Ok(self.client.insert(client))
    }

    /// Runs `work` as one run a cancel reaches, on the open connection and no other: a new one
    /// would not have the settings and the transaction of the script before it.
    fn on_this_connection(
        &mut self,
        work: impl FnOnce(&mut Client) -> Result<u64, DbError>,
    ) -> Result<Finish, DbError> {
        if !self.runs.enter() {
            self.client = None;
            return Ok(Finish::Cancelled);
        }
        let ran = self.work_on_client(work);
        let broke = self.client.as_ref().is_some_and(|client| broke(client, &ran));
        if self.runs.is_disconnected() {
            self.client = None;
        }
        self.runs.leave(broke);
        ran
    }

    fn work_on_client(&mut self, work: impl FnOnce(&mut Client) -> Result<u64, DbError>) -> Result<Finish, DbError> {
        let started = Instant::now();
        let Some(client) = self.client.as_mut() else {
            return Err(DbError::new("the connection is closed"));
        };
        if !self.runs.start(client.cancel_token()) {
            return Ok(Finish::Cancelled);
        }
        self.notices.drop_all(true);
        let ran = work(client);
        let cancelled = self.runs.end();
        self.notices.drop_all(false);
        if cancelled {
            self.client = None;
        }
        match ran {
            Err(err) if cancelled && err.sqlstate.as_deref() == Some(SqlState::QUERY_CANCELED.code()) => {
                Ok(Finish::Cancelled)
            }
            ran => ran.map(|count| Finish::Changed(count, started.elapsed())),
        }
    }

    fn query(&mut self, sql: &str) -> Result<Vec<SimpleQueryRow>, DbError> {
        Ok(rows(self.client()?.simple_query(sql).map_err(describe)?))
    }

    /// A query: read through a server-side cursor so a large result arrives in batches and the
    /// values come back as the text the server would print. The transaction that holds the cursor
    /// commits with the run, as the statement would on its own, so `FOR UPDATE` and volatile
    /// functions such as `nextval()` work. A read-only run gets a read-only transaction, which it cannot
    /// have inside one the script began, and is rolled back when its settings are to go with it.
    fn stream(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<Finish, DbError> {
        let started = Instant::now();
        let inside = self.in_transaction()?;
        if inside && options.read_only {
            return Err(DbError::new("a query cannot run read-only inside an open transaction"));
        }
        let statement = self.client()?.prepare(sql).map_err(describe)?;
        let columns = statement
            .columns()
            .iter()
            .enumerate()
            .map(|(i, c)| Column::new(i, c.name(), c.type_().name(), type_class(c.type_())))
            .collect();
        sink(Event::Begin(columns));
        if !inside {
            let begin = if options.read_only { "BEGIN READ ONLY" } else { "BEGIN" };
            self.client()?.batch_execute(begin).map_err(describe)?;
        }
        let fetched = self.fetch_through_cursor(sql, options, sink, started);
        let end = if inside {
            "CLOSE quary_rows"
        } else if options.read_only && options.leaves_no_settings {
            "ROLLBACK"
        } else {
            "COMMIT"
        };
        let closed = self.client()?.batch_execute(end).map_err(describe);
        let finish = fetched?;
        closed?;
        Ok(finish)
    }

    /// Where a cancelled run left the transaction it ran in, once its cancel requests can no longer
    /// reach a later statement: one stopped the run and the others have gone out, or they have
    /// landed in a savepoint. `None` when the connection was lost.
    fn transaction_after_cancel(
        &mut self,
        finish: &Result<Finish, DbError>,
        has_snapshot: bool,
    ) -> Option<Transaction> {
        let requests = self.runs.wait_for_requests(CONNECT_TIMEOUT);
        if !finish.as_ref().err().is_some_and(is_cancelled) {
            let client = self.client.as_mut()?;
            match client.batch_execute(SAVEPOINT) {
                Ok(()) => {
                    for _ in 0..requests {
                        let _ = client.batch_execute(CATCH_CANCEL);
                        let _ = client.batch_execute(CAUGHT_CANCEL);
                    }
                    let _ = client.batch_execute(RELEASE_SAVEPOINT);
                }
                Err(err) if err.code() == Some(&SqlState::NO_ACTIVE_SQL_TRANSACTION) => {
                    self.client = None;
                    return Some(Transaction::Idle);
                }
                Err(_) => {}
            }
        }
        self.transaction(has_snapshot)
    }

    /// Where the transaction stands now, `None` when the server could not be asked. A question that
    /// fails, as when it times out, fails the transaction too, which only a second one shows.
    fn transaction(&mut self, has_snapshot: bool) -> Option<Transaction> {
        self.ask_transaction(has_snapshot)
            .or_else(|| self.ask_transaction(has_snapshot))
    }

    /// A failed transaction refuses to answer, however it is asked.
    fn ask_transaction(&mut self, has_snapshot: bool) -> Option<Transaction> {
        let open = if has_snapshot {
            self.in_transaction()
        } else {
            self.is_marked()
        };
        match open {
            Ok(true) => Some(Transaction::Open),
            Ok(false) => Some(Transaction::Idle),
            Err(err) if err.sqlstate.as_deref() == Some(SqlState::IN_FAILED_SQL_TRANSACTION.code()) => {
                Some(Transaction::Failed)
            }
            Err(_) => None,
        }
    }

    /// Whether a transaction is open, by a mark that only lives inside one.
    fn is_marked(&mut self) -> Result<bool, DbError> {
        self.client()?.batch_execute(MARK_TRANSACTION).map_err(describe)?;
        let open = match self.client()?.simple_query(SHOW_MARK) {
            Ok(messages) => rows(messages).first().and_then(|row| row.get(0)) == Some("on"),
            Err(err) if err.code() == Some(&SqlState::UNDEFINED_OBJECT) => false,
            Err(err) => return Err(describe(err)),
        };
        if !open {
            self.runs.state().holder = None;
        }
        Ok(open)
    }

    /// Learns which backend holds the open transaction before the first statement that may keep it
    /// busy, so it can be ended meanwhile.
    fn know_holder(&mut self, takes_snapshot: bool) -> Result<(), DbError> {
        let is_known = self.runs.state().holder.is_some();
        if takes_snapshot && !is_known && self.transaction == Transaction::Open {
            self.in_transaction()?;
        }
        Ok(())
    }

    /// Whether the connection of a run that was cancelled outside a transaction can be used again,
    /// with the settings it has: its one request has landed, on the run or on a statement that waits
    /// for it, and no transaction is left. A statement timeout looks the same as a request, so with
    /// one nobody can tell.
    fn outlasts_cancel(&mut self, finish: &Result<Finish, DbError>) -> bool {
        if self.runs.wait_for_requests(CONNECT_TIMEOUT) != 1 {
            return false;
        }
        let answered = finish.as_ref().err().is_some_and(is_cancelled);
        let landed = match self.query(SHOW_STATEMENT_TIMEOUT) {
            Ok(rows) if rows.first().and_then(|row| row.get(0)) != Some("0") => false,
            Ok(_) => answered || self.query(CATCH_CANCEL).err().as_ref().is_some_and(is_cancelled),
            Err(err) => is_cancelled(&err),
        };
        landed && self.transaction(true) == Some(Transaction::Idle)
    }

    /// Whether a transaction the script began is open, which a query's cursor joins instead of
    /// committing it: outside one, each statement starts a transaction of its own.
    fn in_transaction(&mut self) -> Result<bool, DbError> {
        let rows = self.query(ASK_TRANSACTION)?;
        let field = |i| rows.first().and_then(|row| row.get(i));
        let open = field(0) == Some("t");
        let holder = field(1).and_then(|pid| pid.parse().ok()).zip(field(2));
        self.runs.state().holder = holder.filter(|_| open).map(|(pid, began)| Holder {
            pid,
            began: began.to_owned(),
        });
        Ok(open)
    }

    /// Whether the open transaction reads the catalog as it stood when it began.
    fn keeps_its_snapshot(&mut self) -> Result<bool, DbError> {
        let rows = self.query("SHOW transaction_isolation")?;
        let level = rows.first().and_then(|row| row.get(0));
        Ok(matches!(level, Some("repeatable read" | "serializable")))
    }

    /// Runs `read` under `settings` and [`SHORT_WAIT`] and takes them back however it ends: they
    /// hold for a transaction of their own, or for a savepoint inside one the script began, and a
    /// connection that cannot undo them is not used again.
    fn with_settings<T>(
        &mut self,
        settings: &str,
        read: impl FnOnce(&mut Client) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let (begin, end) = if self.in_transaction()? {
            (
                "SAVEPOINT quary_read",
                "ROLLBACK TO SAVEPOINT quary_read; RELEASE SAVEPOINT quary_read",
            )
        } else {
            ("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY", "ROLLBACK")
        };
        let client = self.client()?;
        client.batch_execute(begin).map_err(describe)?;
        let read = client
            .batch_execute(&format!("{SHORT_WAIT}; {settings}"))
            .map_err(describe)
            .and_then(|()| read(client));
        if let Err(err) = client.batch_execute(end) {
            self.client = None;
            return read.and(Err(describe(err)));
        }
        read
    }

    fn fetch_through_cursor(
        &mut self,
        sql: &str,
        options: &RunOptions,
        sink: &mut dyn FnMut(Event),
        started: Instant,
    ) -> Result<Finish, DbError> {
        let declare = format!("{DECLARE}{sql}");
        self.client()?
            .batch_execute(&declare)
            .map_err(|err| shifted(describe(err), DECLARE))?;
        let mut size = options.first_batch.max(1);
        let mut left = options.row_cap;
        loop {
            if self.runs.state().cancelled {
                return Ok(Finish::Cancelled);
            }
            let wanted = left.map_or(size, |left| size.min(left.saturating_add(1)));
            let mut batch: Vec<Row> = self
                .query(&format!("FETCH {wanted} FROM quary_rows"))?
                .iter()
                .map(text_row)
                .collect();
            let capped = left.is_some_and(|left| batch.len() > left);
            if let Some(left) = left.as_mut() {
                batch.truncate(*left);
                *left -= batch.len();
            }
            let last = batch.len() < wanted;
            self.notices.send(sink);
            if !batch.is_empty() {
                sink(Event::Rows(batch));
            }
            if capped {
                return Ok(Finish::Capped(started.elapsed()));
            }
            if last {
                return Ok(Finish::Done(started.elapsed()));
            }
            size = options.batch.max(1);
        }
    }

    /// Anything else (DML, DDL, several statements): run it as is and show the last result.
    fn execute(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<Finish, DbError> {
        let started = Instant::now();
        let mut changed = 0;
        let mut batch: Vec<Row> = Vec::new();
        let mut columns: Option<Vec<Column>> = None;
        for message in self.client()?.simple_query(sql).map_err(describe)? {
            match message {
                SimpleQueryMessage::RowDescription(described) => {
                    columns = Some(
                        described
                            .iter()
                            .enumerate()
                            .map(|(i, c)| Column::new(i, c.name(), "", TypeClass::Other))
                            .collect(),
                    );
                    batch.clear();
                }
                SimpleQueryMessage::Row(r) => batch.push(text_row(&r)),
                SimpleQueryMessage::CommandComplete(n) => changed = n,
                _ => {}
            }
        }
        let Some(columns) = columns else {
            return Ok(Finish::Changed(changed, started.elapsed()));
        };
        sink(Event::Begin(columns));
        let capped = options.row_cap.is_some_and(|cap| batch.len() > cap);
        if let Some(cap) = options.row_cap {
            batch.truncate(cap);
        }
        if !batch.is_empty() {
            sink(Event::Rows(batch));
        }
        Ok(if capped {
            Finish::Capped(started.elapsed())
        } else {
            Finish::Done(started.elapsed())
        })
    }

    fn run_connected(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        let skipped = &sql[..sql.len() - sql.trim_start().len()];
        let sql = sql.trim().trim_end_matches(';').trim_end();
        self.notices.clear();
        let token = self.client()?.cancel_token();
        let inside = self.transaction != Transaction::Idle;
        let end = transaction_end(sql, Flavor::Postgres);
        let rolls_back = rolls_back(self.transaction, end);
        let has_snapshot = takes_snapshot(sql);
        if !self.runs.start(token) {
            sink(Event::Finished(Finish::Cancelled));
            return Ok(());
        }
        let finish = match self.know_holder(has_snapshot) {
            Err(err) => Err(err),
            Ok(()) if self.runs.state().cancelled => Ok(Finish::Cancelled),
            Ok(()) if is_cursor_query(sql, Flavor::Postgres) => self.stream(sql, options, sink),
            Ok(()) if options.read_only => Err(DbError::new("only a query can run read-only")),
            Ok(()) => self.execute(sql, options, sink),
        };
        let cancelled = self.runs.end();
        if end.is_some() {
            self.runs.state().holder = None;
        }
        let ended = end.is_some() && finish.as_ref().is_ok_and(|finish| *finish != Finish::Cancelled);
        let left = if !cancelled {
            self.transaction(has_snapshot)
        } else if inside && !self.runs.is_disconnected() {
            self.transaction_after_cancel(&finish, has_snapshot)
        } else {
            if !self.runs.is_disconnected() && !self.outlasts_cancel(&finish) {
                self.client = None;
            }
            Some(Transaction::Idle)
        };
        if let Some(transaction) = left.or(ended.then_some(Transaction::Idle)) {
            self.transaction = transaction;
            sink(Event::Transaction(transaction));
        }
        self.notices.send(sink);
        let finish = match finish {
            Err(err) if cancelled && is_cancelled(&err) => {
                if inside && end == Some(TransactionEnd::Saves) && left == Some(Transaction::Idle) {
                    sink(Event::Notice(COMMIT_CANCELLED.to_owned()));
                }
                Finish::Cancelled
            }
            Err(err) => return Err(unshifted(err, skipped)),
            Ok(Finish::Changed(_, took)) if rolls_back => Finish::RolledBack(took),
            Ok(finish) => finish,
        };
        sink(Event::Finished(finish));
        Ok(())
    }
}

impl Session for PgSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        let rows = self.query(SERVER_INFO)?;
        let field = |i| rows.first().and_then(|r| r.get(i)).unwrap_or_default().to_owned();
        Ok(ServerInfo {
            database: field(0),
            version: field(1),
        })
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(self
            .query(LIST_DATABASES)?
            .iter()
            .filter_map(|r| r.get(0).map(str::to_owned))
            .collect())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(self
            .query(LIST_OBJECTS)?
            .iter()
            .map(|r| DbObject {
                object: ObjectRef::new(r.get(0), r.get(1).unwrap_or_default()),
                kind: if matches!(r.get(2), Some("v" | "m")) {
                    ObjectKind::View
                } else {
                    ObjectKind::Table
                },
                estimated_rows: r
                    .get(3)
                    .and_then(|n| n.parse::<i64>().ok())
                    .and_then(|n| u64::try_from(n).ok()),
            })
            .collect())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        introspect::schemas(self.client()?)
    }

    /// Read under the settings a definition is read under, so that a routine's arguments, which find
    /// it again, are written the same whatever the `search_path` is.
    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        self.with_settings(introspect::PORTABLE, |client| {
            introspect::schema_objects(client, schema.unwrap_or("public"))
        })
    }

    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        introspect::table_structure(self.client()?, table)
    }

    /// A cancel request stops the read, as it does a run.
    fn table_structure_unless_locked(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        let token = self.client()?.cancel_token();
        if !self.runs.start(token) {
            return Err(DbError::new("the session was let go of"));
        }
        let read = self.with_settings("", |client| introspect::table_structure(client, table));
        if self.runs.end() {
            self.client = None;
        }
        read
    }

    fn definition(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        self.with_settings(introspect::PORTABLE, |client| introspect::definition(client, object))
    }

    fn editable_definition(&mut self, target: &DefinitionTarget) -> Result<Option<EditableDefinition>, DbError> {
        let as_of_transaction = self.in_transaction()? && self.keeps_its_snapshot()?;
        let read = self.with_settings(introspect::EDITABLE, |client| introspect::editable(client, target))?;
        Ok(read.map(|definition| EditableDefinition {
            as_of_transaction,
            ..definition
        }))
    }

    fn named(&mut self, object: &ObjectRef, kind: ObjectKind) -> Result<Vec<SchemaObject>, DbError> {
        let schema = match &object.schema {
            Some(schema) => schema.clone(),
            None => {
                let rows = self.query("SELECT current_schema()")?;
                match rows.first().and_then(|row| row.get(0)) {
                    Some(schema) => schema.to_owned(),
                    None => return Ok(Vec::new()),
                }
            }
        };
        self.with_settings(introspect::EDITABLE, |client| {
            introspect::named(client, &schema, &object.name, kind)
        })
    }

    fn create_statement(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        self.with_settings(introspect::PORTABLE, |client| {
            introspect::create_statement(client, &object.object)
        })
    }

    /// The canceller sends the server a cancel request, which stops the statement it is running,
    /// and stops a streaming query before its next fetch.
    ///
    /// Once it was disconnected it sends nothing more, and closes its connection before the run in
    /// flight returns.
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if !self.runs.enter() {
            self.client = None;
            sink(Event::Finished(Finish::Cancelled));
            return Ok(());
        }
        let ran = self.run_connected(sql, options, sink);
        let broke = self.client.as_ref().is_some_and(|client| broke(client, &ran));
        if self.runs.is_disconnected() {
            self.client = None;
        }
        self.runs.leave(broke);
        ran
    }

    /// The rows are read and dropped as the server sends them.
    fn run_discarding(&mut self, sql: &str) -> Result<Finish, DbError> {
        self.on_this_connection(|client| client.batch_execute(sql).map_err(describe).map(|()| 0))
    }

    /// An error closes the connection. The driver sends the end of the rows even for a `COPY` the
    /// server refused, and the server answers both, so the driver would take every later answer for
    /// that of the statement after it.
    fn copy_in(&mut self, sql: &str, feed: &mut CopyFeed<'_>) -> Result<Finish, DbError> {
        let copied = self.on_this_connection(|client| {
            let mut rows = client.copy_in(sql).map_err(describe)?;
            let opened = Instant::now();
            match feed(&mut rows) {
                Ok(()) => {
                    std::thread::sleep(EARLY_REFUSAL.saturating_sub(opened.elapsed()));
                    rows.finish().map_err(|err| refusal(describe(err)))
                }
                Err(err) => Err(unsent(err)),
            }
        });
        if copied.is_err() {
            self.client = None;
        }
        copied
    }

    fn syntax(&mut self, known: Syntax) -> Result<Syntax, DbError> {
        let Some(client) = self.client.as_mut() else {
            return Ok(known);
        };
        let shown = rows(
            client
                .simple_query("SHOW standard_conforming_strings")
                .map_err(describe)?,
        );
        Ok(Syntax {
            backslash_escapes: shown.first().and_then(|row| row.get(0)) == Some("off"),
            ..known
        })
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(PgCancel {
            runs: self.runs.clone(),
            config: self.config.clone(),
            connector: self.connector.clone(),
        })
    }

    fn transaction_state(&self) -> Transaction {
        if self.is_closed() {
            Transaction::Idle
        } else {
            self.transaction
        }
    }

    /// Also when a new connection was needed and could not be opened.
    fn is_closed(&self) -> bool {
        self.client.as_ref().is_none_or(Client::is_closed)
    }

    fn was_ended(&mut self) -> bool {
        let Some(client) = self.client.as_mut() else {
            return false;
        };
        let mut notifications = client.notifications();
        let mut arriving = notifications.timeout_iter(LISTEN);
        while let Ok(Some(_)) = arriving.next() {}
        drop(arriving);
        drop(notifications);
        client.is_closed()
    }

    /// Sends an empty query, which takes no snapshot. A connection that stays silent is let go on
    /// a thread of its own, since closing it waits for the answer.
    fn check(&mut self, limit: Duration) -> Result<(), DbError> {
        let Some(client) = self.client.as_mut() else {
            return Ok(());
        };
        let Err(err) = client.is_valid(limit) else {
            return Ok(());
        };
        if !client.is_closed()
            && let Some(silent) = self.client.take()
        {
            let _ = std::thread::Builder::new()
                .name("quary.pg.retire".into())
                .spawn(move || drop(silent));
        }
        Err(describe(err))
    }
}

/// Whether the connection broke under a run, so nobody knows what the server still does, rather than
/// the server saying that it ends it.
fn broke<T>(client: &Client, ran: &Result<T, DbError>) -> bool {
    match ran {
        Err(DbError {
            sqlstate: Some(code), ..
        }) if code.starts_with("57P") => false,
        Err(DbError { sqlstate: None, .. }) => true,
        _ => client.is_closed(),
    }
}

/// Whether the server cancelled the statement.
fn is_cancelled(err: &DbError) -> bool {
    err.sqlstate.as_deref() == Some(SqlState::QUERY_CANCELED.code())
}

/// Whether the server answers a statement that would save the transaction by rolling it back,
/// without an error: it does when the transaction failed.
fn rolls_back(transaction: Transaction, end: Option<TransactionEnd>) -> bool {
    transaction == Transaction::Failed && end == Some(TransactionEnd::Saves)
}

/// Whether `sql` is one statement that takes the transaction's snapshot by itself.
fn takes_snapshot(sql: &str) -> bool {
    let statements = split(sql, Flavor::Postgres);
    let [statement] = statements.as_slice() else {
        return false;
    };
    let keyword = statement.first_keyword(sql);
    keyword.is_some_and(|word| TAKE_SNAPSHOT.iter().any(|taker| word.eq_ignore_ascii_case(taker)))
}

const DECLARE: &str = "DECLARE quary_rows NO SCROLL CURSOR FOR ";

/// `err` from a statement sent after `prefix`, with its position counted in the statement alone.
fn shifted(mut err: DbError, prefix: &str) -> DbError {
    let chars = u32::try_from(prefix.chars().count()).unwrap_or(u32::MAX);
    err.position = err.position.map(|at| at.saturating_sub(chars).max(1));
    err
}

/// `err` from a statement that was sent without the text `skipped` before it, with its position
/// counted from where the statement was given.
fn unshifted(mut err: DbError, skipped: &str) -> DbError {
    let chars = u32::try_from(skipped.chars().count()).unwrap_or(u32::MAX);
    err.position = err.position.map(|at| at.saturating_add(chars));
    err
}

/// Why the rows of a `COPY` could not be written: the connection's own error when it is one.
fn unsent(err: io::Error) -> DbError {
    let message = err.to_string();
    match err.into_inner().map(|inner| inner.downcast::<postgres::Error>()) {
        Some(Ok(inner)) => describe(*inner),
        _ => DbError::new(message),
    }
}

/// The line of the rows a `COPY` failed on, from the context the server adds:
/// `COPY orders, line 3, column id: "x"`.
fn copy_line(context: &str) -> Option<u32> {
    let copy = context.lines().find(|line| line.starts_with("COPY "))?;
    let (_, after) = copy.split_once(", line ")?;
    let digits = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
    after.get(..digits)?.parse().ok()
}

pub(crate) fn describe(err: postgres::Error) -> DbError {
    let Some(db) = err.as_db_error() else {
        return DbError {
            sqlstate: err.code().map(|c| c.code().to_owned()),
            ..DbError::new(err.to_string())
        };
    };
    let (position, internal) = match db.position() {
        Some(ErrorPosition::Original(at)) => (Some(*at), None),
        Some(ErrorPosition::Internal { position, query }) => (
            None,
            Some(InternalPosition {
                position: *position,
                query: query.clone(),
            }),
        ),
        None => (None, None),
    };
    let error = DbError {
        message: db.message().to_owned(),
        detail: db.detail().map(str::to_owned),
        hint: db.hint().map(str::to_owned),
        position,
        sqlstate: Some(db.code().code().to_owned()),
        at: None,
    };
    error.with_place(ErrorPlace {
        internal,
        table: db.table().map(|table| ObjectRef::new(db.schema(), table)),
        column: db.column().map(str::to_owned),
        constraint: db.constraint().map(str::to_owned),
        copy_line: db.where_().and_then(copy_line),
    })
}

fn rows(messages: Vec<SimpleQueryMessage>) -> Vec<SimpleQueryRow> {
    messages
        .into_iter()
        .filter_map(|m| match m {
            SimpleQueryMessage::Row(r) => Some(r),
            _ => None,
        })
        .collect()
}

fn text_row(r: &SimpleQueryRow) -> Row {
    (0..r.len()).map(|i| r.get(i).map(Box::from)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_saving_a_failed_transaction_rolls_it_back_instead() {
        let answer = |transaction, sql| rolls_back(transaction, transaction_end(sql, Flavor::Postgres));
        for sql in [
            "COMMIT",
            "-- done\nEnd work",
            "COMMIT AND CHAIN",
            "prepare transaction 'orders'",
        ] {
            assert!(answer(Transaction::Failed, sql), "{sql}");
            assert!(!answer(Transaction::Open, sql), "{sql}");
        }
        for sql in [
            "ROLLBACK",
            "PREPARE q AS SELECT 1",
            "COMMENT ON TABLE t IS 'commit'",
            "",
        ] {
            assert!(!answer(Transaction::Failed, sql), "{sql}");
        }
    }

    #[test]
    fn nothing_that_may_come_before_a_transactions_first_query_is_taken_for_one() {
        for sql in [
            "BEGIN",
            "START TRANSACTION",
            "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            "SET TRANSACTION SNAPSHOT '00000003-0000001B-1'",
            "SHOW transaction_isolation",
            "LOCK TABLE orders",
            "SAVEPOINT a",
            "COMMIT AND CHAIN",
            "BEGIN; SELECT 1",
            "SELECT 1; COMMIT AND CHAIN",
            "",
        ] {
            assert!(!takes_snapshot(sql), "{sql}");
        }
        for sql in [
            "select 1",
            "-- all\nUPDATE t SET a = 1",
            "WITH x AS (SELECT 1) TABLE x",
            "COPY orders FROM '/tmp/orders.csv'",
            "REFRESH MATERIALIZED VIEW totals",
            "REINDEX TABLE orders",
            "CLUSTER orders",
            "ANALYZE orders",
            "EXECUTE monthly(1)",
        ] {
            assert!(takes_snapshot(sql), "{sql}");
        }
    }

    #[test]
    fn the_line_a_copy_failed_on_is_read_from_the_server_s_context() {
        assert_eq!(copy_line("COPY orders, line 3, column id: \"x\""), Some(3));
        assert_eq!(copy_line("COPY orders, line 12"), Some(12));
        assert_eq!(copy_line("COPY orders, line 7: \"1, line 2\""), Some(7));
        let trigger = "PL/pgSQL function f() line 3 at RAISE\nCOPY orders, line 4: \"4\"";
        assert_eq!(copy_line(trigger), Some(4));
        assert_eq!(copy_line("PL/pgSQL function f() line 3 at RAISE"), None);
        assert_eq!(copy_line("COPY orders"), None);
    }

    #[test]
    fn a_position_counts_from_the_text_the_statement_was_given_as() {
        let at = |position| DbError {
            position: Some(position),
            ..DbError::new("syntax error")
        };
        assert_eq!(shifted(at(45), DECLARE).position, Some(5));
        assert_eq!(unshifted(at(5), "  \n ").position, Some(9));
    }
}
