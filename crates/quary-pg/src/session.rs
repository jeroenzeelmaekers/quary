//! One Postgres connection. Every call blocks and is meant for a worker thread.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use postgres::error::{ErrorPosition, SqlState};
use postgres::{Client, Config, SimpleQueryMessage, SimpleQueryRow};
use quary_core::connection::TlsSettings;
use tokio_postgres_rustls::MakeRustlsConnect;

use quary_core::driver::{
    Cancel, ConnectionTarget, CopyFeed, Event, Finish, RunOptions, ServerInfo, Session, Transaction,
};
use quary_core::error::{DbError, InternalPosition};
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_core::split::{Flavor, Syntax, split};
use quary_core::sql::{TransactionEnd, is_cursor_query, transaction_end};
use quary_core::type_class::TypeClass;

use crate::cancel::{Holder, PgCancel, Runs};
use crate::introspect;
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

/// Makes the server print values that read back as the same value, whatever the role, the database
/// and the connection's `options` set: every digit of a float, dates in the ISO order, intervals and
/// `bytea` in the forms the grid shows. A row is found again by the values it was read with. What a
/// script sets later stays.
const PRINT_EXACTLY: &str = "SET extra_float_digits = 1; SET DateStyle = 'ISO'; \
    SET IntervalStyle = 'postgres'; SET bytea_output = 'hex'";

/// How long opening a connection may take, a cancel request's included, unless the target says.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Where a cancel request that comes after its statement ended may land without failing the
/// transaction: a statement that waits for it after a savepoint.
const SAVEPOINT: &str = "SAVEPOINT quary_stop";
const CATCH_CANCEL: &str = "SELECT pg_sleep(1)";
const CAUGHT_CANCEL: &str = "ROLLBACK TO SAVEPOINT quary_stop";
const RELEASE_SAVEPOINT: &str = "RELEASE SAVEPOINT quary_stop";

/// Whether a transaction is open, and which: the backend that holds it and when it began, written
/// the same whatever the script set `DateStyle` or `TimeZone` to.
const ASK_TRANSACTION: &str = "SELECT transaction_timestamp() <> statement_timestamp(), pg_backend_pid(), \
    to_char(transaction_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US')";

const COMMIT_CANCELLED: &str = "The commit was stopped, so the server rolled the transaction back.";

pub struct PgSession {
    config: Config,
    tls: TlsSettings,
    connector: MakeRustlsConnect,
    /// `None` once a run outside a transaction was cancelled: a cancel request reaches the server
    /// some time after it is sent, so the connection it was sent for is never used again, and the
    /// next call opens one. Inside a transaction the connection stays, since closing it would roll
    /// the transaction back, and the next statement waits until the request has landed.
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

    fn open(&self) -> Result<Client, DbError> {
        let mut client = self.config.connect(self.connector.clone()).map_err(|err| {
            if is_password_missing(&err) {
                return DbError::password_not_sent();
            }
            let host = self.config.get_hosts().first().map(host_name).unwrap_or_default();
            tls::explain(&err, &self.tls, &host).unwrap_or_else(|| describe(err))
        })?;
        client.batch_execute(PRINT_EXACTLY).map_err(describe)?;
        Ok(client)
    }

    /// The open connection, opening a new one when the last was retired.
    fn client(&mut self) -> Result<&mut Client, DbError> {
        let client = match self.client.take() {
            Some(client) => client,
            None => {
                let client = self.open()?;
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
    /// functions such as `nextval()` work; it is read-only only when the run repeats one a dropped
    /// connection cut short, so a repeat can never change data twice.
    fn stream(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<Finish, DbError> {
        let started = Instant::now();
        let statement = self.client()?.prepare(sql).map_err(describe)?;
        let columns = statement
            .columns()
            .iter()
            .enumerate()
            .map(|(i, c)| Column::new(i, c.name(), c.type_().name(), type_class(c.type_())))
            .collect();
        sink(Event::Begin(columns));
        let inside = self.in_transaction()?;
        if !inside {
            let begin = if options.read_only { "BEGIN READ ONLY" } else { "BEGIN" };
            self.client()?.batch_execute(begin).map_err(describe)?;
        }
        let fetched = self.fetch_through_cursor(sql, options, sink, started);
        let end = if inside { "CLOSE quary_rows" } else { "COMMIT" };
        let closed = self.client()?.batch_execute(end).map_err(describe);
        let finish = fetched?;
        closed?;
        Ok(finish)
    }

    /// Where a cancelled run left the transaction it ran in, once its cancel requests can no longer
    /// reach a later statement: one stopped the run and the others have gone out, or they have
    /// landed in a savepoint. `None` when the connection was lost.
    fn transaction_after_cancel(&mut self, finish: &Result<Finish, DbError>) -> Option<Transaction> {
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
        self.transaction()
    }

    /// Where the transaction stands now, `None` when the server could not be asked. A question that
    /// fails, as when it times out, fails the transaction too, which only a second one shows.
    fn transaction(&mut self) -> Option<Transaction> {
        self.ask_transaction().or_else(|| self.ask_transaction())
    }

    /// A failed transaction refuses even this query.
    fn ask_transaction(&mut self) -> Option<Transaction> {
        match self.in_transaction() {
            Ok(true) => Some(Transaction::Open),
            Ok(false) => Some(Transaction::Idle),
            Err(err) if err.sqlstate.as_deref() == Some(SqlState::IN_FAILED_SQL_TRANSACTION.code()) => {
                Some(Transaction::Failed)
            }
            Err(_) => None,
        }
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
        let rolls_back = self.transaction == Transaction::Failed && is_commit(sql);
        if !self.runs.start(token) {
            sink(Event::Finished(Finish::Cancelled));
            return Ok(());
        }
        let finish = if is_cursor_query(sql, Flavor::Postgres) {
            self.stream(sql, options, sink)
        } else {
            self.execute(sql, options, sink)
        };
        let cancelled = self.runs.end();
        let end = transaction_end(sql, Flavor::Postgres);
        let ended = end.is_some() && finish.as_ref().is_ok_and(|finish| *finish != Finish::Cancelled);
        let left = if !cancelled {
            self.transaction()
        } else if inside && !self.runs.is_disconnected() {
            self.transaction_after_cancel(&finish)
        } else {
            if !self.runs.is_disconnected() {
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

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        introspect::schema_objects(self.client()?, schema.unwrap_or("public"))
    }

    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        introspect::table_structure(self.client()?, table)
    }

    fn definition(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        introspect::definition(self.client()?, object)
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

/// Whether `sql` ends the transaction with a commit, which the server turns into a rollback
/// when the transaction failed.
fn is_commit(sql: &str) -> bool {
    let statements = split(sql, Flavor::Postgres);
    let keyword = statements.first().and_then(|statement| statement.first_keyword(sql));
    keyword.is_some_and(|word| word.eq_ignore_ascii_case("commit") || word.eq_ignore_ascii_case("end"))
}

const DECLARE: &str = "DECLARE quary_rows NO SCROLL CURSOR FOR ";

/// What the server says while a statement runs, kept until the run sends it on.
#[derive(Clone, Default)]
struct Notices(Arc<Mutex<Heard>>);

#[derive(Default)]
struct Heard {
    notices: Vec<String>,
    /// Nobody reads them, so none is kept: a statement can send any number.
    drops_all: bool,
}

impl Notices {
    fn push(&self, notice: &postgres::error::DbError) {
        let mut heard = self.heard();
        if !heard.drops_all {
            heard
                .notices
                .push(format!("{}: {}", notice.severity(), notice.message()));
        }
    }

    fn drop_all(&self, drops_all: bool) {
        self.heard().drops_all = drops_all;
    }

    fn clear(&self) {
        self.heard().notices.clear();
    }

    fn send(&self, sink: &mut dyn FnMut(Event)) {
        let notices = std::mem::take(&mut self.heard().notices);
        for notice in notices {
            sink(Event::Notice(notice));
        }
    }

    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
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

/// Whether the server asked for a password and the config holds none, which the client reports as a
/// configuration error with this cause.
fn is_password_missing(err: &postgres::Error) -> bool {
    std::error::Error::source(err).is_some_and(|cause| cause.to_string() == "password missing")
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
    }
}

fn host_name(host: &postgres::config::Host) -> String {
    match host {
        postgres::config::Host::Tcp(name) => name.clone(),
        postgres::config::Host::Unix(path) => path.display().to_string(),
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
    fn a_commit_is_told_from_other_statements_by_its_first_keyword() {
        for sql in ["COMMIT", "commit work", "END", "  -- done\nEnd transaction"] {
            assert!(is_commit(sql), "{sql}");
        }
        for sql in ["ROLLBACK", "SELECT 'commit'", "COMMENT ON TABLE t IS 'x'", ""] {
            assert!(!is_commit(sql), "{sql}");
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
