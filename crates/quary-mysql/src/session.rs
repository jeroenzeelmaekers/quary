//! One connection to a MySQL or MariaDB server. Every call blocks and is meant for a worker thread.

use std::sync::Arc;
use std::time::{Duration, Instant};

use quary_core::dialect::is_plain_number;
use quary_core::driver::{
    Cancel, ConnectionTarget, Event, Finish, RunOptions, ServerInfo, ServerProfile, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_core::split::{Flavor, Syntax};
use quary_core::sql::TransactionEnd;
use quary_core::type_class::TypeClass;

use crate::CAPABILITIES;
use crate::ask::{rows, scalar, tell};
use crate::cancel::{MySqlCancel, Runs, Stop, Stopper, Timer};
use crate::dialect::{LOCK_WAIT_SECONDS, MySqlDialect, string};
use crate::greeting::{SPEAK_UTF8, Settings, described_version, greet, settings};
use crate::statement::{Statement, called_names};
use crate::wire::{self, ColumnType, Connection, Options, Outcome, Reply, TextRow, WireError};
use crate::{introspect, target, types};

const SERVER_INFO: &str = "SELECT DATABASE(), VERSION()";
const COMMIT_CANCELLED: &str = "The commit was stopped, so the server rolled the transaction back.";
const CALL_CANCELLED: &str = "The call was stopped. What its statements had saved by then stays.";
const COMMITTED_BEFORE: &str = "The statement was stopped, but the server had saved the open transaction before it \
    began, as it does for CREATE, ALTER and DROP. What came before it stays.";
const HUNG_UP: &str = "The server could not be asked to stop the statement, so Quary closed the connection. The next \
    run opens a new one. The database chosen with USE, autocommit and other settings, an open transaction, table \
    locks, variables and temporary tables are gone.";
const NOT_STOPPED: &str = "The server could not be asked to stop the statement, so it ran on.";
const STOP_UNANSWERED: &str = "The server did not answer the request to stop the statement. It ran on, and the \
    request can still stop a later statement of this transaction.";

/// Runs a query again after its connection dropped, without the chance that it changes data twice.
const BEGIN_READ_ONLY: &str = "START TRANSACTION READ ONLY";
/// Does nothing, and is what a `KILL QUERY` hits that came after its statement had ended.
const CATCH_KILL: &str = "DO 0";

/// How long the server may take to say where the transaction stands after an error.
const ANSWER_LIMIT: Duration = Duration::from_secs(10);
/// How long the rows after the row cap are read before the server is asked to stop: a short rest comes
/// sooner than a second connection.
const REST_LIMIT: Duration = Duration::from_millis(100);
/// How long the structure side waits for a table another session has locked. It shares its connection
/// with the sidebar, which would wait with it.
const SHORT_WAIT: (&str, &str) = ("lock_wait_timeout", LOCK_WAIT_SECONDS);
/// How long MariaDB waits for each locked table while it lists them; what it did not get to read is left out.
const SHORTEST_WAIT: (&str, &str) = ("lock_wait_timeout", "1");
/// The `sql_mode` under which the server writes a structure the same whatever the session uses.
const PLAIN_MODE: (&str, &str) = ("sql_mode", "");
/// The most warnings shown for one statement.
const WARNINGS: &str = "SHOW WARNINGS LIMIT 20";

const ACCESS_DENIED: [u16; 2] = [1045, 1698];
const INTERRUPTED: u16 = 1317;
/// A comparison of texts whose character sets have no collation in common.
const MIXED_COLLATIONS: [u16; 3] = [1267, 1270, 1271];
const CHARSET_HINT: &str =
    "The character set of a column may not hold every character of the text it is compared with.";

pub struct MySqlSession {
    options: Options,
    /// `None` once the connection was closed to stop a query. The next call opens one.
    connection: Option<Connection>,
    /// Which server the connection is to.
    server: Option<String>,
    /// Where the transaction stood after the last statement run, on the open connection.
    transaction: Transaction,
    settings: Settings,
    /// Whether the server did not answer what the settings are after a statement that can have changed them.
    is_unread: bool,
    /// What to say of the settings that no run has said yet.
    unsaid: Option<&'static str>,
    runs: Arc<Runs>,
}

/// What a statement came to.
struct Ran {
    finish: Finish,
    returned_rows: bool,
    /// How many results with rows came after the one that was shown.
    more_results: usize,
    /// Whether the server stopped it at the row cap.
    is_cut: bool,
}

impl Ran {
    /// The run was stopped before its statement went out.
    const NOT_SENT: Ran = Ran {
        finish: Finish::Cancelled,
        returned_rows: false,
        more_results: 0,
        is_cut: false,
    };
}

impl MySqlSession {
    pub(crate) fn connect(target: &ConnectionTarget) -> Result<MySqlSession, DbError> {
        let mut session = MySqlSession {
            options: target::options(target)?,
            connection: None,
            server: None,
            transaction: Transaction::Idle,
            settings: Settings::default(),
            is_unread: false,
            unsaid: None,
            runs: Arc::default(),
        };
        session.connection()?;
        Ok(session)
    }

    /// The open connection, opening a new one when the last was closed to stop a query.
    fn connection(&mut self) -> Result<&mut Connection, DbError> {
        let connection = match self.connection.take() {
            Some(connection) => connection,
            None => self.open()?,
        };
        Ok(self.connection.insert(connection))
    }

    fn open(&mut self) -> Result<Connection, DbError> {
        self.transaction = Transaction::Idle;
        let deadline = Instant::now() + self.options.timeout;
        let opened = wire::connect_stoppable(&self.options, |closer| self.runs.opens(closer))
            .and_then(|connection| greet(connection, deadline));
        self.runs.opened();
        let greeted = opened.map_err(|err| self.not_connected(err))?;
        self.server = greeted.server;
        self.learn(greeted.settings);
        Ok(greeted.connection)
    }

    fn not_connected(&self, err: WireError) -> DbError {
        match &err {
            WireError::Server(server)
                if ACCESS_DENIED.contains(&server.code) && self.options.password.expose().is_empty() =>
            {
                DbError::password_not_sent()
            }
            _ => err.into(),
        }
    }

    fn learn(&mut self, settings: Settings) {
        self.unsaid = settings.notice_since(self.settings).or(self.unsaid);
        self.settings = settings;
        self.is_unread = false;
    }

    /// Asks for the settings when the server did not answer what they are.
    fn know_settings(&mut self) -> Result<(), DbError> {
        if self.is_unread {
            let settings = settings(self.connection()?)?;
            self.learn(settings);
        }
        Ok(())
    }

    /// Opens a connection as a run does, so that a stop or a disconnect meanwhile holds for it.
    fn open_for_script(&mut self) -> Result<(), DbError> {
        if !self.runs.enter() {
            return Err(not_connected().into());
        }
        let opened = self.connection().map(|_| ());
        if self.runs.is_disconnected() {
            self.connection = None;
        }
        self.runs.leave(false);
        opened
    }

    /// A connection of its own for reading `CREATE` statements, whose text depends on the `sql_mode` and
    /// on the database a connection is in. It names no database, so the server names every one.
    fn aside(&self) -> Result<Connection, DbError> {
        let options = Options {
            address: self.connection.as_ref().and_then(Connection::address),
            database: None,
            ..self.options.clone()
        };
        let mut connection = wire::connect(&options)?;
        tell(&mut connection, SPEAK_UTF8)?;
        let plain = format!("SET SESSION sql_mode = '', lock_wait_timeout = {LOCK_WAIT_SECONDS}");
        tell(&mut connection, &plain)?;
        Ok(connection)
    }

    fn stopper(&self, may_hang_up: bool) -> Result<Stopper, WireError> {
        let connection = self.connection.as_ref().ok_or_else(not_connected)?;
        Ok(Stopper {
            options: Options {
                address: connection.address(),
                database: None,
                ..self.options.clone()
            },
            server: self.server.clone(),
            id: connection.id(),
            closer: connection.closer()?,
            may_hang_up,
        })
    }

    fn run_connected(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if let Some(err) = self.connection().err() {
            if !self.runs.is_stopped() {
                return Err(err);
            }
            sink(Event::Transaction(self.transaction));
            sink(Event::Finished(Finish::Cancelled));
            return Ok(());
        }
        let syntax = self.settings.syntax(Flavor::MySql.into());
        let statement = Statement::read(sql, syntax);
        let inside = self.transaction != Transaction::Idle;
        let is_repeat = options.read_only && statement.is_query && !inside;
        if is_repeat {
            tell(self.connection()?, BEGIN_READ_ONLY)?;
        }
        let stopper = Arc::new(self.stopper(statement.is_query && !inside)?);
        let mut stops = Vec::new();
        let ran = if self.runs.start(stopper.clone()) {
            self.stream(sql, statement, options, &stopper, &mut stops, sink)
        } else {
            Ok(Ran::NOT_SENT)
        };
        let requests = self.runs.end();
        let is_cancelled = requests.is_some();
        let asked = requests.unwrap_or_default();
        let was_interrupted = matches!(&ran, Err(err) if is_interrupted(err));

        let mut notices = Vec::new();
        if loses_connection(&asked, inside) || loses_connection(&stops, inside) {
            notices.push(HUNG_UP.to_owned());
        } else if !was_interrupted && let Some(notice) = ran_on(&asked) {
            notices.push(notice.to_owned());
        }
        stops.extend(asked);
        let was_hung_up = stops.contains(&Stop::HungUp);
        if let Ok(ran) = &ran
            && stops.is_empty()
        {
            notices.extend(self.notices_of(ran));
        }
        self.settle(&stops, inside, ran.is_err());
        if is_repeat {
            self.end_repeat();
        }
        if statement.is_query && (was_interrupted || ran.as_ref().is_ok_and(|ran| ran.is_cut)) {
            notices.extend(self.undone_function(sql, syntax));
        }
        if statement.may_set
            && let Some(connection) = &mut self.connection
        {
            match settings(connection) {
                Ok(settings) => self.learn(settings),
                Err(_) => self.is_unread = true,
            }
        }
        notices.extend(self.unsaid.take().map(str::to_owned));
        let finish = match ran {
            Ok(_) if is_cancelled && statement.is_query => Ok(Finish::Cancelled),
            Ok(ran) => Ok(ran.finish),
            Err(err) if is_cancelled && (was_hung_up || is_interrupted(&err)) => {
                let has_ended = inside && self.transaction == Transaction::Idle && !self.is_closed();
                let notice = match statement.end {
                    _ if statement.is_call => (!inside || has_ended).then_some(CALL_CANCELLED),
                    Some(TransactionEnd::Saves) => has_ended.then_some(COMMIT_CANCELLED),
                    Some(_) => None,
                    None => has_ended.then_some(COMMITTED_BEFORE),
                };
                notices.extend(notice.map(str::to_owned));
                Ok(Finish::Cancelled)
            }
            Err(err) => Err(self.describe(err)),
        };
        for notice in notices {
            sink(Event::Notice(notice));
        }
        sink(Event::Transaction(self.transaction));
        sink(Event::Finished(finish?));
        Ok(())
    }

    /// Runs `sql` and sends its first result. A query is not read past the row cap; anything else is, since
    /// stopping it could undo what it wrote.
    fn stream(
        &mut self,
        sql: &str,
        statement: Statement,
        options: &RunOptions,
        stopper: &Arc<Stopper>,
        stops: &mut Vec<Stop>,
        sink: &mut dyn FnMut(Event),
    ) -> Result<Ran, WireError> {
        let started = Instant::now();
        let connection = self.connection.as_mut().ok_or_else(not_connected)?;
        let columns = match connection.query(sql)? {
            Reply::Rows(columns) => columns,
            Reply::Done(outcome) => {
                return Ok(Ran {
                    finish: Finish::Changed(outcome.changed, started.elapsed()),
                    returned_rows: false,
                    more_results: pass_over(connection)?,
                    is_cut: false,
                });
            }
        };
        let (shapes, columns): (Vec<Shape>, Vec<Column>) = columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let (class, name) = types::of_result(column);
                let is_bit = column.kind == ColumnType::MYSQL_TYPE_BIT;
                (Shape { class, is_bit }, Column::new(index, &column.name, &name, class))
            })
            .unzip();
        sink(Event::Begin(columns));
        let mut batch: Vec<Row> = Vec::new();
        let mut size = options.first_batch.max(1);
        let mut left = options.row_cap;
        let mut is_capped = false;
        while let Some(row) = connection.next_row()? {
            if statement.is_query && self.runs.is_stopped() {
                batch.clear();
                break;
            }
            if left == Some(0) {
                is_capped = true;
                if statement.is_query {
                    break;
                }
                continue;
            }
            left = left.map(|left| left - 1);
            batch.push(text_row(&row, &shapes));
            if batch.len() == size || left == Some(0) {
                sink(Event::Rows(std::mem::take(&mut batch)));
                size = options.batch.max(1);
            }
        }
        if !batch.is_empty() {
            sink(Event::Rows(batch));
        }
        let took = started.elapsed();
        let mut is_cut = false;
        let more_results = if is_capped && statement.is_query {
            let timer = Timer::start(stopper.clone(), REST_LIMIT);
            let rest = pass_over(connection);
            stops.extend(timer.end());
            if let Err(err) = rest {
                is_cut = is_interrupted(&err);
                if !is_cut && !stops.contains(&Stop::HungUp) {
                    return Err(err);
                }
            }
            0
        } else {
            pass_over(connection)?
        };
        Ok(Ran {
            finish: if is_capped {
                Finish::Capped(took)
            } else {
                Finish::Done(took)
            },
            returned_rows: true,
            more_results,
            is_cut,
        })
    }

    /// What the server has to say about a statement that ran. The warnings of one that returned no rows are
    /// only counted, because asking for them would change what `ROW_COUNT()` returns after it.
    fn notices_of(&mut self, ran: &Ran) -> Vec<String> {
        let mut notices = Vec::new();
        if ran.more_results > 0 {
            notices.push(format!(
                "The call returned more than one result. Quary shows the first and left out {}.",
                ran.more_results
            ));
        }
        let Some(connection) = &mut self.connection else {
            return notices;
        };
        match (connection.last().warnings, ran.returned_rows) {
            (0, _) => {}
            (1, false) => notices.push("The server has 1 warning. SHOW WARNINGS lists it.".to_owned()),
            (count, false) => notices.push(format!("The server has {count} warnings. SHOW WARNINGS lists them.")),
            (_, true) => {
                let warnings = rows(connection, WARNINGS).unwrap_or_default();
                notices.extend(warnings.iter().filter_map(|warning| warning_text(warning)));
            }
        }
        notices
    }

    /// What to say of a stopped query that calls a stored function which may write: the server undid what it
    /// wrote with the query, but not in a table without transactions, such as one of MyISAM.
    fn undone_function(&mut self, sql: &str, syntax: Syntax) -> Option<String> {
        let names = called_names(sql, syntax);
        if names.is_empty() || self.runs.is_disconnected() {
            return None;
        }
        let names: Vec<String> = names.iter().map(|name| string(name)).collect();
        let writes = format!(
            "SELECT routine_name FROM information_schema.routines WHERE routine_type = 'FUNCTION' \
             AND sql_data_access NOT IN ('NO SQL', 'READS SQL DATA') AND routine_name IN ({}) LIMIT 1",
            names.join(", ")
        );
        let name = scalar(self.connection.as_mut()?, &writes).ok()??;
        Some(format!(
            "The query was stopped before its end, so anything its function {name} wrote in tables with \
             transactions is undone."
        ))
    }

    /// Makes the connection fit for the next statement, and learns where the transaction stands: no request
    /// to stop may be left that could hit a later statement.
    fn settle(&mut self, stops: &[Stop], inside: bool, has_failed: bool) {
        if loses_connection(stops, inside) {
            self.connection = None;
        }
        let outcome = self.connection.as_mut().and_then(|connection| {
            if stops.is_empty() && !has_failed {
                return Some(connection.last());
            }
            answer_after(connection, !stops.is_empty()).ok()
        });
        self.transaction = match outcome {
            Some(outcome) if outcome.in_transaction() => Transaction::Open,
            _ => Transaction::Idle,
        };
    }

    fn end_repeat(&mut self) {
        if let Some(connection) = &mut self.connection
            && tell(connection, "COMMIT").is_err()
        {
            self.connection = None;
        }
        self.transaction = Transaction::Idle;
    }

    /// Asks under these settings and puts back what they were. When that fails the connection is given up and
    /// so is the answer: a commit that goes on after it would run without its own settings.
    fn asking<T>(
        &mut self,
        settings: &[(&str, &str)],
        ask: impl FnOnce(&mut Connection) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let connection = self.connection()?;
        let names: Vec<String> = settings.iter().map(|(name, _)| format!("@@SESSION.{name}")).collect();
        let before = rows(connection, &format!("SELECT {}", names.join(", ")))?;
        let before: Vec<String> = before.into_iter().flatten().map(Option::unwrap_or_default).collect();
        let put_back: Vec<(&str, &str)> = settings
            .iter()
            .zip(&before)
            .map(|((name, _), value)| (*name, value.as_str()))
            .collect();
        tell(connection, &set_session(settings))?;
        let answer = ask(connection);
        if let Err(error) = tell(connection, &set_session(&put_back)) {
            self.connection = None;
            return answer.and(Err(error.into()));
        }
        answer
    }

    /// MariaDB opens every table to list it, so it waits for each that is locked.
    fn listing<T>(&mut self, list: impl FnOnce(&mut Connection) -> Result<T, DbError>) -> Result<T, DbError> {
        if self.connection()?.is_mariadb() {
            self.asking(&[SHORTEST_WAIT], list)
        } else {
            list(self.connection()?)
        }
    }

    /// `err` as the app shows it. One that ended the connection has no SQLSTATE: whatever the server said,
    /// nobody knows what became of the statement.
    fn describe(&self, err: WireError) -> DbError {
        let is_mixed = matches!(&err, WireError::Server(server) if MIXED_COLLATIONS.contains(&server.code));
        let described = DbError::from(err);
        DbError {
            hint: is_mixed.then(|| CHARSET_HINT.to_owned()),
            sqlstate: described.sqlstate.filter(|_| !self.is_closed()),
            ..described
        }
    }
}

impl Session for MySqlSession {
    /// The profile is of the server that answers, which can be the other one than the driver is for.
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        self.know_settings()?;
        let connection = self.connection()?;
        let answer = rows(connection, SERVER_INFO)?;
        let is_encrypted = connection.is_encrypted();
        let is_mariadb = connection.is_mariadb();
        let dialect = MySqlDialect::of(is_mariadb, self.settings.has_plain_backslashes());
        let mut fields = answer.into_iter().flatten().map(Option::unwrap_or_default);
        Ok(ServerInfo {
            database: fields.next().unwrap_or_default(),
            version: described_version(fields.next().unwrap_or_default(), &self.options, is_encrypted),
            profile: Some(ServerProfile {
                capabilities: CAPABILITIES,
                dialect,
                note: None,
            }),
        })
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        introspect::databases(self.connection()?)
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        self.listing(introspect::objects)
    }

    /// The databases, which are the only namespaces there are.
    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        let names = introspect::databases(self.connection()?)?;
        Ok(names
            .into_iter()
            .map(|name| SchemaInfo {
                name,
                owner: None,
                comment: None,
            })
            .collect())
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        self.listing(|connection| introspect::schema_objects(connection, schema))
    }

    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.asking(&[PLAIN_MODE], |connection| {
            introspect::table_structure(connection, table)
        })
    }

    fn table_structure_unless_locked(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.asking(&[PLAIN_MODE, SHORT_WAIT], |connection| {
            introspect::table_structure(connection, table)
        })
    }

    fn definition(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        introspect::definition(&mut self.aside()?, object)
    }

    fn create_statement(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        introspect::create_statement(&mut self.aside()?, &object.object)
    }

    /// The canceller asks the server to stop the statement, over a second connection. A query's rows are
    /// not sent on from then on.
    ///
    /// Once it was disconnected the session sends nothing more, and closes its connection before the run in
    /// flight returns.
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if !self.runs.enter() {
            self.connection = None;
            self.transaction = Transaction::Idle;
            sink(Event::Transaction(self.transaction));
            sink(Event::Finished(Finish::Cancelled));
            return Ok(());
        }
        let ran = self.run_connected(sql, options, sink);
        let broke = self.connection.as_ref().is_some_and(Connection::is_closed);
        if self.runs.is_disconnected() {
            self.connection = None;
        }
        self.runs.leave(broke);
        ran
    }

    fn syntax(&mut self, known: Syntax) -> Result<Syntax, DbError> {
        if self.connection.is_none() {
            self.open_for_script()?;
        }
        self.know_settings()?;
        Ok(self.settings.syntax(known))
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(MySqlCancel(self.runs.clone()))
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
        self.connection.as_ref().is_none_or(Connection::is_closed)
    }

    fn was_ended(&mut self) -> bool {
        self.connection.as_mut().is_some_and(|connection| {
            connection.notice_end();
            connection.is_closed()
        })
    }

    fn check(&mut self, limit: Duration) -> Result<(), DbError> {
        if let Some(connection) = &mut self.connection {
            connection.ping_within(limit)?;
        }
        Ok(())
    }
}

/// Whether these `stops` cost the session its connection. A request that was not answered can come late,
/// and outside a transaction a new connection is the way to be safe from it.
fn loses_connection(stops: &[Stop], inside: bool) -> bool {
    stops.contains(&Stop::HungUp) || (!inside && stops.contains(&Stop::Unanswered))
}

/// What to say when none of the requests to stop a statement got through.
fn ran_on(asked: &[Stop]) -> Option<&'static str> {
    if asked.is_empty() || asked.contains(&Stop::Killed) {
        None
    } else if asked.contains(&Stop::Unanswered) {
        Some(STOP_UNANSWERED)
    } else {
        Some(NOT_STOPPED)
    }
}

/// How the values of a result column are shown.
struct Shape {
    class: TypeClass,
    is_bit: bool,
}

fn text_row(row: &TextRow, shapes: &[Shape]) -> Row {
    row.values()
        .zip(shapes)
        .map(|(value, shape)| value.map(|bytes| types::shown(bytes, shape.class, shape.is_bit)))
        .collect()
}

/// Reads the rest of a statement's answer, and returns how many results with rows it held.
fn pass_over(connection: &mut Connection) -> Result<usize, WireError> {
    let mut results = 0;
    while let Some(reply) = connection.next_result()? {
        results += usize::from(matches!(reply, Reply::Rows(_)));
    }
    Ok(results)
}

/// Asks where the transaction stands, with a statement before it for a late `KILL QUERY` to hit when there
/// can be one.
fn answer_after(connection: &mut Connection, may_be_killed: bool) -> Result<Outcome, WireError> {
    connection.set_deadline(Some(Instant::now() + ANSWER_LIMIT))?;
    if may_be_killed {
        let _ = tell(connection, CATCH_KILL);
    }
    let outcome = connection.ping()?;
    connection.set_deadline(None)?;
    Ok(outcome)
}

/// The statement that gives settings of the session these values: numbers, or texts such as an `sql_mode`.
fn set_session(settings: &[(&str, &str)]) -> String {
    let changes = settings.iter().map(|(name, value)| {
        if is_plain_number(value) {
            format!("SESSION {name} = {value}")
        } else {
            format!("SESSION {name} = {}", string(value))
        }
    });
    format!("SET {}", changes.collect::<Vec<_>>().join(", "))
}

/// A row of `SHOW WARNINGS` in words. A note is left out, as it is no more than what the server thought.
fn warning_text(warning: &[Option<String>]) -> Option<String> {
    let [Some(level), _, Some(message)] = warning else {
        return None;
    };
    (level != "Note").then(|| format!("{level}: {message}"))
}

fn is_interrupted(err: &WireError) -> bool {
    matches!(err, WireError::Server(server) if server.code == INTERRUPTED)
}

fn not_connected() -> WireError {
    WireError::Io(std::io::ErrorKind::NotConnected.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_that_did_not_get_through_is_told_of() {
        assert_eq!(ran_on(&[]), None);
        assert_eq!(ran_on(&[Stop::NotSent, Stop::Killed]), None);
        assert_eq!(ran_on(&[Stop::NotSent]), Some(NOT_STOPPED));
        assert_eq!(ran_on(&[Stop::NotSent, Stop::Unanswered]), Some(STOP_UNANSWERED));
    }

    #[test]
    fn a_connection_is_given_up_when_a_late_stop_could_hit_what_comes_next() {
        assert!(loses_connection(&[Stop::HungUp], false));
        assert!(loses_connection(&[Stop::Unanswered], false));
        assert!(
            !loses_connection(&[Stop::Unanswered], true),
            "a transaction is worth more"
        );
        assert!(!loses_connection(&[Stop::NotSent, Stop::Killed], false));
    }

    #[test]
    fn a_note_is_not_a_warning() {
        let warning = |level: &str| {
            [
                Some(level.to_owned()),
                Some("1292".to_owned()),
                Some("Truncated".to_owned()),
            ]
        };
        assert_eq!(warning_text(&warning("Warning")).as_deref(), Some("Warning: Truncated"));
        assert_eq!(warning_text(&warning("Note")), None);
        assert_eq!(warning_text(&[None, None, None]), None);
    }
}
