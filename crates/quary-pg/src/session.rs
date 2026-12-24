//! One Postgres connection. Every call blocks and is meant for a worker thread.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use postgres::error::{ErrorPosition, SqlState};
use postgres::fallible_iterator::FallibleIterator;
use postgres::{CancelToken, Client, Config, SimpleQueryMessage, SimpleQueryRow};
use quary_core::connection::TlsSettings;
use tokio_postgres_rustls::MakeRustlsConnect;

use quary_core::driver::{Cancel, ConnectionTarget, Event, Finish, RunOptions, ServerInfo, Session, Transaction};
use quary_core::error::{DbError, InternalPosition};
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_core::split::{Flavor, split};
use quary_core::sql::is_cursor_query;
use quary_core::type_class::TypeClass;

use crate::introspect;
use crate::types::type_class;
use crate::{hint, target, tls};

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

/// How long reaching a host may take, a cancel request's included, unless the target says. TLS and
/// login together get as long again.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// When a silent connection is asked for a sign of life, how often again, and how many silences
/// end it, unless the target says. The system's own two hours would leave a tab waiting after the
/// Mac slept or a VPN closed.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(30);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
const KEEPALIVE_RETRIES: u32 = 3;

/// What the driver library takes `keepalives_idle` to be when the target does not say.
const UNSET_KEEPALIVE_IDLE: Duration = Duration::from_secs(2 * 60 * 60);

/// Tells whether the server ends statements by itself, with the same code as for a cancel request.
const SHOW_STATEMENT_TIMEOUT: &str = "SHOW statement_timeout";

/// Where a cancel request may land that is still on its way.
const CATCH_CANCEL: &str = "SELECT pg_sleep(1)";

/// How long to listen for the end of a connection the server closed earlier: long enough to read
/// what has already arrived.
const LISTEN: Duration = Duration::from_millis(50);

pub struct PgSession {
    config: Config,
    tls: TlsSettings,
    connector: MakeRustlsConnect,
    /// `None` once a run was cancelled and its request may still be on the way, since that would
    /// stop whatever runs next: the connection is never used again, and the next call opens one.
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
        keep_alive(&mut config);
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

    /// Opens a connection on a thread of its own, since the library limits only reaching the host:
    /// a server that accepts and then says nothing would hold the caller for ever. The thread it
    /// is given up on ends with its connection.
    fn open(&self) -> Result<Client, DbError> {
        let limit = open_limit(&self.config);
        let (config, connector, tls) = (self.config.clone(), self.connector.clone(), self.tls.clone());
        let (opened, answer) = mpsc::channel();
        std::thread::Builder::new()
            .name("quary.pg.connect".into())
            .spawn(move || {
                let _ = opened.send(open(&config, connector, &tls));
            })
            .map_err(|err| DbError::new(format!("could not start a worker thread: {err}")))?;
        answer.recv_timeout(limit).unwrap_or_else(|_| Err(no_answer(limit)))
    }

    /// The open connection, opening a new one when the last was retired.
    fn client(&mut self) -> Result<&mut Client, DbError> {
        let client = match self.client.take() {
            Some(client) => client,
            None => {
                let client = self.open()?;
                self.transaction = Transaction::Idle;
                client
            }
        };
        Ok(self.client.insert(client))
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

    /// Where the transaction stands now: a failed one refuses even this query. `None` when the
    /// server could not be asked.
    fn transaction(&mut self) -> Option<Transaction> {
        match self.in_transaction() {
            Ok(true) => Some(Transaction::Open),
            Ok(false) => Some(Transaction::Idle),
            Err(err) if err.sqlstate.as_deref() == Some(SqlState::IN_FAILED_SQL_TRANSACTION.code()) => {
                Some(Transaction::Failed)
            }
            Err(_) => None,
        }
    }

    /// Whether the connection of a cancelled run can be used again, with the settings it has: its
    /// request has landed, on the run or on a statement that waits for it, and no transaction is
    /// left. A statement timeout looks the same as a request, so with one nobody can tell.
    fn outlasts_cancel(&mut self, finish: &Result<Finish, DbError>) -> bool {
        let answered = finish.as_ref().err().is_some_and(is_cancelled);
        let landed = match self.query(SHOW_STATEMENT_TIMEOUT) {
            Ok(rows) if rows.first().and_then(|row| row.get(0)) != Some("0") => false,
            Ok(_) => answered || self.query(CATCH_CANCEL).err().as_ref().is_some_and(is_cancelled),
            Err(err) => is_cancelled(&err),
        };
        landed && self.transaction() == Some(Transaction::Idle)
    }

    /// Whether a transaction the script began is open, which a query's cursor joins instead of
    /// committing it: outside one, each statement starts a transaction of its own.
    fn in_transaction(&mut self) -> Result<bool, DbError> {
        let rows = self.query("SELECT transaction_timestamp() <> statement_timestamp()")?;
        Ok(rows.first().and_then(|row| row.get(0)) == Some("t"))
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
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        let skipped = &sql[..sql.len() - sql.trim_start().len()];
        let sql = sql.trim().trim_end_matches(';').trim_end();
        self.notices.clear();
        let token = self.client()?.cancel_token();
        let rolls_back = self.transaction == Transaction::Failed && is_commit(sql);
        self.runs.start(token, self.connector.clone());
        let finish = if is_cursor_query(sql, Flavor::Postgres) {
            self.stream(sql, options, sink)
        } else {
            self.execute(sql, options, sink)
        };
        let cancelled = self.runs.end();
        if cancelled {
            if !self.outlasts_cancel(&finish) {
                self.client = None;
            }
            self.transaction = Transaction::Idle;
            sink(Event::Transaction(Transaction::Idle));
        } else if let Some(transaction) = self.transaction() {
            self.transaction = transaction;
            sink(Event::Transaction(transaction));
        }
        self.notices.send(sink);
        let finish = match finish {
            Err(err) if cancelled && is_cancelled(&err) => Finish::Cancelled,
            Err(err) => return Err(unshifted(err, skipped)),
            Ok(Finish::Changed(_, took)) if rolls_back => Finish::RolledBack(took),
            Ok(finish) => finish,
        };
        sink(Event::Finished(finish));
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(PgCancel(self.runs.clone()))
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

/// Asks for signs of life sooner than the system would, where the target does not say.
fn keep_alive(config: &mut Config) {
    if config.get_keepalives_idle() == UNSET_KEEPALIVE_IDLE {
        config.keepalives_idle(KEEPALIVE_IDLE);
    }
    if config.get_keepalives_interval().is_none() {
        config.keepalives_interval(KEEPALIVE_INTERVAL);
    }
    if config.get_keepalives_retries().is_none() {
        config.keepalives_retries(KEEPALIVE_RETRIES);
    }
}

/// How long opening may take from start to end: the time to reach each host, and as long again for
/// TLS and login.
fn open_limit(config: &Config) -> Duration {
    let hosts = u32::try_from(config.get_hosts().len()).unwrap_or(1).max(1);
    let reach = config.get_connect_timeout().copied().unwrap_or(CONNECT_TIMEOUT);
    reach.saturating_mul(hosts).saturating_mul(2)
}

fn open(config: &Config, connector: MakeRustlsConnect, tls: &TlsSettings) -> Result<Client, DbError> {
    let mut client = config.connect(connector).map_err(|err| {
        let host = config.get_hosts().first().map(host_name).unwrap_or_default();
        tls::explain(&err, tls, &host).unwrap_or_else(|| hint::connect_failure(err, tls.mode))
    })?;
    client.batch_execute(PRINT_EXACTLY).map_err(describe)?;
    Ok(client)
}

fn no_answer(limit: Duration) -> DbError {
    DbError {
        hint: Some(
            "The server may be paused or overloaded, or something on the way to it accepts connections without \
             passing them on."
                .to_owned(),
        ),
        ..DbError::new(format!(
            "the server did not finish connecting within {} seconds",
            limit.as_secs()
        ))
    }
}

/// The session's runs, counted, so a cancel reaches only the run it was asked for. The lock is
/// never held across network I/O, so a cancel from the UI thread never waits on the server.
#[derive(Default)]
struct Runs {
    state: Mutex<RunState>,
}

#[derive(Default)]
struct RunState {
    run: u64,
    /// The token of the run in flight and the connector its cancel request goes through; `None`
    /// while idle.
    running: Option<(CancelToken, MakeRustlsConnect)>,
    cancelled: bool,
}

impl Runs {
    fn start(&self, token: CancelToken, connector: MakeRustlsConnect) {
        let mut state = self.state();
        state.run += 1;
        state.running = Some((token, connector));
        state.cancelled = false;
    }

    /// Ends the run and tells whether a cancel request was sent for it.
    fn end(&self) -> bool {
        let mut state = self.state();
        state.running = None;
        state.cancelled
    }

    fn state(&self) -> MutexGuard<'_, RunState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Marks the run in flight cancelled, which retires its connection when it returns, and sends
/// the cancel request from a thread of its own, since that opens a connection to the server.
struct PgCancel(Arc<Runs>);

impl Cancel for PgCancel {
    fn cancel(&self) {
        let (token, connector) = {
            let mut state = self.0.state();
            let Some(running) = state.running.clone().filter(|_| !state.cancelled) else {
                return;
            };
            state.cancelled = true;
            running
        };
        let _ = std::thread::Builder::new()
            .name("quary.pg.cancel".into())
            .spawn(move || token.cancel_query(connector));
    }
}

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
struct Notices(Arc<Mutex<Vec<String>>>);

impl Notices {
    fn push(&self, notice: &postgres::error::DbError) {
        self.held().push(format!("{}: {}", notice.severity(), notice.message()));
    }

    fn clear(&self) {
        self.held().clear();
    }

    fn send(&self, sink: &mut dyn FnMut(Event)) {
        let notices = std::mem::take(&mut *self.held());
        for notice in notices {
            sink(Event::Notice(notice));
        }
    }

    fn held(&self) -> MutexGuard<'_, Vec<String>> {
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
    fn a_server_that_accepts_and_then_says_nothing_is_given_up_on() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("it listens").port();
        for sslmode in ["disable", "require"] {
            let asked = Instant::now();
            let target = format!("postgresql://quary@127.0.0.1:{port}/quary?connect_timeout=1&sslmode={sslmode}");
            let failed = PgSession::connect(&ConnectionTarget::new(target));
            let err = failed.err().expect("nobody answers");
            assert!(err.message.contains("within 2 seconds"), "{sslmode}: {err}");
            assert!(asked.elapsed() < Duration::from_secs(5), "{sslmode}");
        }
    }

    #[test]
    fn a_silent_connection_is_noticed_within_a_minute_unless_the_target_says_otherwise() {
        let kept = |target: &str| {
            let mut config: Config = target.parse().expect("a valid target");
            keep_alive(&mut config);
            (
                config.get_keepalives_idle(),
                config.get_keepalives_interval(),
                config.get_keepalives_retries(),
            )
        };
        assert_eq!(
            kept("host=localhost"),
            (KEEPALIVE_IDLE, Some(KEEPALIVE_INTERVAL), Some(KEEPALIVE_RETRIES))
        );
        assert_eq!(kept("host=localhost keepalives_idle=300").0, Duration::from_secs(300));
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
