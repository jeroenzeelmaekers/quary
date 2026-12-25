//! One Postgres connection. Every call blocks and is meant for a worker thread.

mod columns;
mod transaction;

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use postgres::error::{ErrorPosition, SqlState};
use postgres::fallible_iterator::FallibleIterator;
use postgres::{Client, Config, SimpleQueryMessage, SimpleQueryRow};
use quary_core::connection::TlsSettings;
use tokio_postgres_rustls::MakeRustlsConnect;

use quary_core::driver::{
    Cancel, ConnectionTarget, CopyFeed, Event, Finish, RunOptions, ServerInfo, ServerProfile, Session, Transaction,
};
use quary_core::error::{DbError, InternalPosition};
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_core::split::{Flavor, Syntax, split};
use quary_core::sql::{TransactionEnd, is_cursor_query, transaction_end};
use quary_core::type_class::TypeClass;

use crate::cancel::{PgCancel, Runs};
use crate::connect::{self, CONNECT_TIMEOUT, Met};
use crate::notices::Notices;
use crate::pooler::{self, POOLER_NOTE, POOLER_NOTE_PREPARED};
use crate::server::{Family, Server};
use crate::{introspect, target, tls};
use columns::Columns;
use transaction::{follow, rolls_back, takes_snapshot};

const DATABASE: &str = "SELECT current_database()";

const LIST_DATABASES: &str = "SELECT datname FROM pg_database \
    WHERE datallowconn AND NOT datistemplate ORDER BY datname";

const LIST_OBJECTS: &str = "SELECT n.nspname, c.relname, c.relkind, c.reltuples::bigint \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE c.relkind IN ('r', 'p', 'v', 'm') \
      AND n.nspname <> 'information_schema' AND n.nspname !~ '^(pg_catalog$|pg_toast|pg_extension$|crdb_internal$|_?timescaledb_)' \
    ORDER BY n.nspname, c.relname";

/// How long to listen for the end of a connection the server closed earlier: long enough to read
/// what has already arrived.
const LISTEN: Duration = Duration::from_millis(50);

const SHOW_QUOTING: &str = "SHOW standard_conforming_strings";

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
    server: Server,
    /// Whether a pooler may give the next transaction another server session.
    is_shared: bool,
    /// Whether a backslash in a plain string escapes, as the server last said. `None` since a statement
    /// ran that can have changed it.
    escapes: Option<bool>,
}

impl PgSession {
    pub(crate) fn connect(target: &ConnectionTarget) -> Result<PgSession, DbError> {
        let target::Target {
            mut config,
            tls,
            key_passphrase,
            keeps_session,
        } = target::parse(target.as_str())?;
        if config.get_connect_timeout().is_none() {
            config.connect_timeout(CONNECT_TIMEOUT);
        }
        connect::keep_alive(&mut config);
        let connector = tls::connector(&tls, key_passphrase)?;
        let notices = Notices::default();
        let heard = notices.clone();
        config.notice_callback(move |notice| heard.push(&notice));
        let Met {
            client,
            server,
            config,
            is_shared,
        } = connect::meet(&config, &connector, &tls, keeps_session)?;
        Ok(PgSession {
            config,
            tls,
            connector,
            client: Some(client),
            runs: Arc::default(),
            notices,
            transaction: Transaction::Idle,
            server,
            is_shared,
            escapes: None,
        })
    }

    /// The open connection, opening a new one when the last was retired.
    fn client(&mut self) -> Result<&mut Client, DbError> {
        let client = match self.client.take() {
            Some(client) => client,
            None => {
                let client = connect::open(&self.config, &self.connector, &self.tls, &self.server, self.is_shared)?;
                self.transaction = Transaction::Idle;
                self.escapes = None;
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
        self.escapes = None;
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

    /// Opens a connection as a run does, so that a disconnect meanwhile holds for it.
    fn open_for_script(&mut self) -> Result<(), DbError> {
        if !self.runs.enter() {
            return Err(DbError::new("the connection is closed"));
        }
        let opened = self.client().map(|_| ());
        if self.runs.is_disconnected() {
            self.client = None;
        }
        self.runs.leave(false);
        opened
    }

    fn query(&mut self, sql: &str) -> Result<Vec<SimpleQueryRow>, DbError> {
        Ok(rows(self.client()?.simple_query(sql).map_err(describe)?))
    }

    /// A query: read through a server-side cursor so a large result arrives in batches and the
    /// values come back as the text the server would print. The transaction that holds the cursor
    /// commits with the run, as the statement would on its own, so `FOR UPDATE` and volatile
    /// functions such as `nextval()` work; it is read-only only when the run repeats one a dropped
    /// connection cut short, so a repeat can never change data twice.
    fn stream(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<Finish, DbError> {
        let started = Instant::now();
        let shared = self.is_shared;
        if !shared {
            let columns = self.prepared_columns(sql)?;
            sink(Event::Begin(columns));
        }
        let inside = self.in_transaction()?;
        if !inside {
            self.begin(options.read_only)?;
        }
        let columns = if shared {
            self.columns_inside(sql).map(Some)
        } else {
            Ok(None)
        };
        let fetched = columns.and_then(|columns| self.fetch_through_cursor(sql, columns, options, sink, started));
        let end = if inside { "CLOSE quary_rows" } else { "COMMIT" };
        let closed = self.client()?.batch_execute(end).map_err(describe);
        let finish = fetched?;
        closed?;
        Ok(finish)
    }

    fn begin(&mut self, read_only: bool) -> Result<(), DbError> {
        let begin = if read_only { "BEGIN READ ONLY" } else { "BEGIN" };
        let sql = if self.is_shared {
            format!("{begin}; {}", self.server.print_exactly(true))
        } else {
            begin.to_owned()
        };
        self.client()?.batch_execute(&sql).map_err(describe)
    }

    /// Runs `read` under `settings` and the server's short wait and takes them back however it ends: they
    /// hold for a transaction of their own, or for a savepoint inside one the script began, and a
    /// connection that cannot undo them is not used again.
    fn with_settings<T>(
        &mut self,
        settings: &str,
        read: impl FnOnce(&mut Client, &Server) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let server = self.server.clone();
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
            .batch_execute(&format!("{}; {settings}", server.short_wait()))
            .map_err(describe)
            .and_then(|()| read(client, &server));
        if let Err(err) = client.batch_execute(end) {
            self.client = None;
            return read.and(Err(describe(err)));
        }
        read
    }

    /// Reads `sql` in the open transaction. `columns` are the ones the sink has not heard of yet.
    fn fetch_through_cursor(
        &mut self,
        sql: &str,
        columns: Option<Columns>,
        options: &RunOptions,
        sink: &mut dyn FnMut(Event),
        started: Instant,
    ) -> Result<Finish, DbError> {
        let declare = self.server.declare();
        self.client()?
            .batch_execute(&format!("{declare}{sql}"))
            .map_err(|err| shifted(describe(err), declare))?;
        if let Some(columns) = columns {
            let columns = self.cursor_columns(columns)?;
            sink(Event::Begin(columns));
        }
        let mut size = options.first_batch.max(1);
        let mut left = options.row_cap;
        loop {
            if self.runs.state().cancelled {
                return Ok(Finish::Cancelled);
            }
            let wanted = left.map_or(size, |left| size.min(left.saturating_add(1)));
            let wanted = wanted.min(self.server.largest_fetch());
            let mut batch: Vec<Row> = self
                .query(&format!("FETCH FORWARD {wanted} FROM quary_rows"))?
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

    /// Runs what no cursor can read. On a shared session a change that returns rows gets a
    /// transaction, since only there the server prints them exactly.
    fn execute(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<Finish, DbError> {
        let alone = self.is_shared && self.transaction == Transaction::Idle;
        if !(alone && returns_what_it_changed(sql)) {
            return self.execute_as_is(sql, options, sink);
        }
        self.begin(false)?;
        let ran = self.execute_as_is(sql, options, sink);
        let end = if ran.is_ok() { "COMMIT" } else { "ROLLBACK" };
        let ended = self.client()?.batch_execute(end).map_err(describe);
        let finish = ran?;
        ended?;
        Ok(finish)
    }

    /// Anything else (DML, DDL, several statements): run it as is and show the last result.
    fn execute_as_is(
        &mut self,
        sql: &str,
        options: &RunOptions,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Finish, DbError> {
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
        if self.is_shared
            && let Some(refused) = pooler::left_behind(sql)
        {
            sink(Event::Transaction(self.transaction));
            return Err(refused);
        }
        let inside = self.transaction != Transaction::Idle;
        let escapes = self.server.family.escapes().or(self.escapes);
        let syntax = Syntax {
            backslash_escapes: escapes.unwrap_or_default(),
            ..Flavor::Postgres.into()
        };
        let end = transaction_end(sql, syntax);
        let rolls_back = rolls_back(self.transaction, end);
        let has_snapshot = takes_snapshot(sql);
        if !self.runs.start(token) {
            sink(Event::Finished(Finish::Cancelled));
            return Ok(());
        }
        let finish = match self.know_holder(has_snapshot) {
            Err(err) => Err(err),
            Ok(()) if self.runs.state().cancelled => Ok(Finish::Cancelled),
            Ok(()) if is_cursor_query(sql, syntax) => self.stream(sql, options, sink),
            Ok(()) => self.execute(sql, options, sink),
        };
        self.escapes = None;
        let cancelled = self.runs.end();
        if end.is_some() {
            self.runs.state().holder = None;
        }
        let ended = end.is_some() && finish.as_ref().is_ok_and(|finish| *finish != Finish::Cancelled);
        let stays = !cancelled || (inside && !self.runs.is_disconnected());
        let mut left = if !stays {
            if !self.runs.is_disconnected() && !self.outlasts_cancel(&finish) {
                self.client = None;
            }
            Some(Transaction::Idle)
        } else if self.server.family == Family::Redshift {
            if cancelled {
                self.runs.wait_for_requests(CONNECT_TIMEOUT);
            }
            Some(follow(self.transaction, sql, end, finish.is_err()))
        } else if cancelled {
            self.transaction_after_cancel(&finish, has_snapshot)
        } else {
            self.transaction(has_snapshot)
        };
        let is_new = left == Some(Transaction::Open) && (!inside || end.is_some());
        if is_new && self.is_shared {
            let settings = self.server.print_exactly(true);
            let refused = self
                .client
                .as_mut()
                .is_some_and(|c| c.batch_execute(&settings).is_err());
            if refused {
                left = self.transaction(has_snapshot);
            }
        }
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
        let rows = self.query(DATABASE)?;
        let database = rows.first().and_then(|row| row.get(0)).unwrap_or_default();
        Ok(ServerInfo {
            database: database.to_owned(),
            version: self.server.version.clone(),
            profile: Some(ServerProfile {
                capabilities: self.server.capabilities(),
                dialect: self.server.dialect(),
                note: self.is_shared.then_some(if self.server.tells_result_types() {
                    POOLER_NOTE
                } else {
                    POOLER_NOTE_PREPARED
                }),
            }),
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

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        let server = self.server.clone();
        introspect::schema_objects(self.client()?, &server, schema.unwrap_or("public"))
    }

    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        let server = self.server.clone();
        introspect::table_structure(self.client()?, &server, table)
    }

    fn table_structure_unless_locked(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.with_settings("", |client, server| introspect::table_structure(client, server, table))
    }

    fn definition(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        let portable = introspect::portable(self.server.family);
        self.with_settings(portable, |client, _| introspect::definition(client, object))
    }

    fn create_statement(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        let portable = introspect::portable(self.server.family);
        self.with_settings(portable, |client, server| {
            introspect::create_statement(client, server, object)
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
        if self.is_shared
            && let Some(refused) = pooler::left_behind(sql)
        {
            return Err(refused);
        }
        self.on_this_connection(|client| client.batch_execute(sql).map_err(describe).map(|()| 0))
    }

    /// An error closes the connection. The driver sends the end of the rows even for a `COPY` the
    /// server refused, and the server answers both, so the driver would take every later answer for
    /// that of the statement after it.
    fn copy_in(&mut self, sql: &str, feed: &mut CopyFeed<'_>) -> Result<Finish, DbError> {
        let copied = self.on_this_connection(|client| {
            let mut rows = client.copy_in(sql).map_err(describe)?;
            match feed(&mut rows) {
                Ok(()) => rows.finish().map_err(describe),
                Err(err) => Err(unsent(err)),
            }
        });
        if copied.is_err() {
            self.client = None;
        }
        copied
    }

    /// Mostly answered by the question about the transaction after the last statement. A failed
    /// transaction refuses the question, and there nothing runs anyway.
    fn syntax(&mut self, known: Syntax) -> Result<Syntax, DbError> {
        if let Some(backslash_escapes) = self.server.family.escapes() {
            return Ok(Syntax {
                backslash_escapes,
                ..known
            });
        }
        if self.client.is_none() {
            self.open_for_script()?;
        }
        if self.escapes.is_none() {
            self.escapes = match self.query(SHOW_QUOTING) {
                Ok(rows) => rows.first().and_then(|row| escapes(row.get(0))),
                Err(err) if err.sqlstate.as_deref() == Some(SqlState::IN_FAILED_SQL_TRANSACTION.code()) => {
                    return Ok(known);
                }
                Err(err) => return Err(err),
            };
        }
        let Some(backslash_escapes) = self.escapes else {
            return Err(DbError::new(
                "the server did not say what standard_conforming_strings is",
            ));
        };
        Ok(Syntax {
            backslash_escapes,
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

/// Whether a backslash escapes in a plain string, by what `standard_conforming_strings` is.
pub(crate) fn escapes(conforming: Option<&str>) -> Option<bool> {
    conforming.map(|setting| setting == "off")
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

/// Whether `sql` is one `INSERT`, `UPDATE`, `DELETE` or `MERGE` that returns rows.
fn returns_what_it_changed(sql: &str) -> bool {
    let statements = split(sql, Flavor::Postgres);
    matches!(statements.as_slice(), [statement] if statement.returns_rows && statement.modifies_data)
}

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
            Some(Box::new(InternalPosition {
                position: *position,
                query: query.clone(),
            })),
        ),
        None => (None, None),
    };
    DbError {
        message: db.message().to_owned(),
        detail: db.detail().map(str::to_owned),
        hint: db.hint().map(str::to_owned),
        position,
        internal,
        copy_line: db.where_().and_then(copy_line),
        sqlstate: Some(db.code().code().to_owned()),
        table: db.table().map(|table| ObjectRef::new(db.schema(), table)),
        column: db.column().map(str::to_owned),
        constraint: db.constraint().map(str::to_owned),
    }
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
        assert_eq!(shifted(at(45), Server::default().declare()).position, Some(5));
        assert_eq!(unshifted(at(5), "  \n ").position, Some(9));
    }
}
