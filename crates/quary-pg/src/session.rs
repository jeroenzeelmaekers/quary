//! One Postgres connection. Every call blocks and is meant for a worker thread.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use postgres::error::{ErrorPosition, SqlState};
use postgres::{CancelToken, Client, NoTls, SimpleQueryMessage, SimpleQueryRow};

use quary_core::driver::{Cancel, ConnectionTarget, Event, Finish, RunOptions, ServerInfo, Session};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::sql::returns_rows;
use quary_core::type_class::TypeClass;

use crate::types::type_class;

const SERVER_INFO: &str = "SELECT current_database(), current_setting('server_version')";

const LIST_DATABASES: &str = "SELECT datname FROM pg_database \
    WHERE datallowconn AND NOT datistemplate ORDER BY datname";

const LIST_OBJECTS: &str = "SELECT n.nspname, c.relname, c.relkind, c.reltuples::bigint \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE c.relkind IN ('r', 'p', 'v', 'm') \
      AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname !~ '^pg_toast' \
    ORDER BY n.nspname, c.relname";

pub struct PgSession {
    client: Client,
    runs: Arc<Runs>,
}

impl PgSession {
    pub(crate) fn connect(target: &ConnectionTarget) -> Result<PgSession, DbError> {
        let client = Client::connect(target.as_str(), NoTls).map_err(describe)?;
        let runs = Arc::new(Runs {
            token: client.cancel_token(),
            state: Mutex::default(),
        });
        Ok(PgSession { client, runs })
    }

    fn query(&mut self, sql: &str) -> Result<Vec<SimpleQueryRow>, DbError> {
        Ok(rows(self.client.simple_query(sql).map_err(describe)?))
    }

    /// A query: read through a server-side cursor so a large result arrives in batches and the
    /// values come back as the text the server would print. The read-only transaction that holds
    /// the cursor ends with the run, so the session can run again.
    fn stream(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<Finish, DbError> {
        let started = Instant::now();
        let statement = self.client.prepare(sql).map_err(describe)?;
        let columns = statement
            .columns()
            .iter()
            .enumerate()
            .map(|(i, c)| Column::new(i, c.name(), c.type_().name(), type_class(c.type_())))
            .collect();
        sink(Event::Begin(columns));
        self.client.batch_execute("BEGIN READ ONLY").map_err(describe)?;
        let fetched = self.fetch_through_cursor(sql, options, sink, started);
        let closed = self.client.batch_execute("ROLLBACK").map_err(describe);
        let finish = fetched?;
        closed?;
        Ok(finish)
    }

    fn fetch_through_cursor(
        &mut self,
        sql: &str,
        options: &RunOptions,
        sink: &mut dyn FnMut(Event),
        started: Instant,
    ) -> Result<Finish, DbError> {
        self.client
            .batch_execute(&format!("DECLARE quary_rows NO SCROLL CURSOR FOR {sql}"))
            .map_err(describe)?;
        let mut size = options.first_batch.max(1);
        loop {
            if self.runs.state().cancelled {
                return Ok(Finish::Cancelled);
            }
            let batch: Vec<Row> = self
                .query(&format!("FETCH {size} FROM quary_rows"))?
                .iter()
                .map(text_row)
                .collect();
            let last = batch.len() < size;
            if !batch.is_empty() {
                sink(Event::Rows(batch));
            }
            if last {
                return Ok(Finish::Done(started.elapsed()));
            }
            size = options.batch.max(1);
        }
    }

    /// Anything else (DML, DDL, several statements): run it as is and show the last result.
    fn execute(&mut self, sql: &str, sink: &mut dyn FnMut(Event)) -> Result<Finish, DbError> {
        let started = Instant::now();
        let mut changed = 0;
        let mut batch: Vec<Row> = Vec::new();
        let mut columns: Option<Vec<Column>> = None;
        for message in self.client.simple_query(sql).map_err(describe)? {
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
        if !batch.is_empty() {
            sink(Event::Rows(batch));
        }
        Ok(Finish::Done(started.elapsed()))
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

    /// The canceller sends the server a cancel request, which stops the statement it is running,
    /// and stops a streaming query before its next fetch.
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        let sql = sql.trim().trim_end_matches(';').trim_end();
        self.runs.start();
        let finish = if returns_rows(sql) {
            self.stream(sql, options, sink)
        } else {
            self.execute(sql, sink)
        };
        let cancelled = self.runs.end();
        let finish = match finish {
            Err(err) if cancelled && err.sqlstate.as_deref() == Some(SqlState::QUERY_CANCELED.code()) => {
                Finish::Cancelled
            }
            finish => finish?,
        };
        sink(Event::Finished(finish));
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(PgCancel(self.runs.clone()))
    }

    fn is_closed(&self) -> bool {
        self.client.is_closed()
    }
}

/// The session's runs, counted, so a cancel reaches only the run it was asked for.
struct Runs {
    token: CancelToken,
    state: Mutex<RunState>,
}

#[derive(Default)]
struct RunState {
    run: u64,
    running: bool,
    cancelled: bool,
}

impl Runs {
    fn start(&self) {
        let mut state = self.state();
        state.run += 1;
        state.running = true;
        state.cancelled = false;
    }

    /// Ends the run and tells whether it was cancelled. Waits for a cancel request still being
    /// sent for it, so that request cannot reach the run after it.
    fn end(&self) -> bool {
        let mut state = self.state();
        state.running = false;
        state.cancelled
    }

    fn send_cancel(&self, run: u64) {
        let state = self.state();
        if state.running && state.run == run {
            let _ = self.token.cancel_query(NoTls);
        }
    }

    fn state(&self) -> MutexGuard<'_, RunState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Marks the run in flight cancelled and sends the cancel request from a thread of its own, since
/// it opens a connection to the server.
struct PgCancel(Arc<Runs>);

impl Cancel for PgCancel {
    fn cancel(&self) {
        let run = {
            let mut state = self.0.state();
            if !state.running || state.cancelled {
                return;
            }
            state.cancelled = true;
            state.run
        };
        let runs = self.0.clone();
        let _ = std::thread::Builder::new()
            .name("quary.pg.cancel".into())
            .spawn(move || runs.send_cancel(run));
    }
}

fn describe(err: postgres::Error) -> DbError {
    let Some(db) = err.as_db_error() else {
        return DbError {
            sqlstate: err.code().map(|c| c.code().to_owned()),
            ..DbError::new(err.to_string())
        };
    };
    DbError {
        message: db.message().to_owned(),
        detail: db.detail().map(str::to_owned),
        hint: db.hint().map(str::to_owned),
        position: db.position().map(|p| match p {
            ErrorPosition::Original(at) => *at,
            ErrorPosition::Internal { position, .. } => *position,
        }),
        sqlstate: Some(db.code().code().to_owned()),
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
