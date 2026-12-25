//! What a case works with: a session of its own, tables that are dropped after it, and what a
//! statement sent.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use quary_core::capabilities::Capabilities;
use quary_core::changes::{ApplyError, ChangeSet};
use quary_core::dialect::Dialect;
use quary_core::driver::{Event, Finish, RunOptions, ServerInfo, Session, Transaction};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row, Value};
use quary_core::object::ObjectRef;
use quary_core::schema::TableStructure;
use quary_core::type_class::TypeClass;

use super::Fixture;
use crate::editing::{self, Opened};

/// What one statement sent, in the order the driver promises.
#[derive(Debug, Default)]
pub(super) struct Ran {
    pub columns: Option<Vec<Column>>,
    pub batches: Vec<usize>,
    pub rows: Vec<Row>,
    pub finish: Option<Finish>,
    pub transaction: Option<Transaction>,
}

impl Ran {
    fn hear(&mut self, sql: &str, event: Event) {
        assert!(self.finish.is_none(), "{sql} sent {event:?} after it finished");
        match event {
            Event::Begin(columns) => {
                assert!(self.columns.is_none(), "{sql} began a second result set");
                self.columns = Some(columns);
            }
            Event::Rows(rows) => {
                let Some(columns) = &self.columns else {
                    panic!("{sql} sent rows before their columns");
                };
                for row in &rows {
                    assert_eq!(row.len(), columns.len(), "{sql} sent a row of another width");
                }
                self.batches.push(rows.len());
                self.rows.extend(rows);
            }
            Event::Finished(finish) => self.finish = Some(finish),
            Event::Transaction(transaction) => self.transaction = Some(transaction),
            Event::Notice(_) => {}
            Event::Statement(_) | Event::Recut { .. } | Event::Failed(_) => {
                panic!("{sql} sent {event:?}, which only a script does")
            }
        }
    }

    /// The first column of every row.
    pub fn firsts(&self) -> Vec<Value> {
        self.rows.iter().map(|row| row.first().cloned().flatten()).collect()
    }
}

/// Runs one statement, and returns what it sent or why the server refused it.
pub(super) fn attempt(session: &mut dyn Session, sql: &str, options: &RunOptions) -> Result<Ran, DbError> {
    let mut ran = Ran::default();
    session.run(sql, options, &mut |event| ran.hear(sql, event))?;
    assert!(ran.finish.is_some(), "{sql} ended without saying how it finished");
    Ok(ran)
}

pub(super) fn run(session: &mut dyn Session, sql: &str) -> Ran {
    match attempt(session, sql, &RunOptions::default()) {
        Ok(ran) => ran,
        Err(err) => panic!("{sql} failed: {err}"),
    }
}

/// How many rows `sql` says it changed.
fn changed(session: &mut dyn Session, sql: &str) -> u64 {
    let ran = run(session, sql);
    assert!(ran.columns.is_none(), "{sql} returned a result set");
    match ran.finish {
        Some(Finish::Changed(rows, _)) => rows,
        finish => panic!("{sql} did not say how many rows it changed: {finish:?}"),
    }
}

fn count(session: &mut dyn Session, dialect: &dyn Dialect, table: &ObjectRef) -> usize {
    let sql = format!("SELECT COUNT(*) FROM {}", dialect.qualified(table));
    let counted = run(session, &sql).firsts();
    match counted.first().and_then(|n| n.as_deref()?.parse().ok()) {
        Some(count) => count,
        None => panic!("{sql} returned {counted:?}"),
    }
}

pub(super) fn connect(fixture: &Fixture<'_>) -> Box<dyn Session> {
    match fixture.driver.connect(&fixture.target) {
        Ok(session) => session,
        Err(err) => panic!("the driver does not connect to its fixture: {err}"),
    }
}

/// A table or view a case made.
pub(super) struct Made {
    kind: &'static str,
    object: ObjectRef,
}

impl Made {
    fn drop_sql(&self, dialect: &dyn Dialect) -> String {
        format!("DROP {} IF EXISTS {}", self.kind, dialect.qualified(&self.object))
    }
}

/// Drops what a case made, the last first, on a new connection: the case may have left its own broken.
pub(super) fn drop_made(fixture: &Fixture<'_>, server: &ServerInfo, made: &[Made]) {
    if made.is_empty() {
        return;
    }
    let mut session = connect(fixture);
    for made in made.iter().rev() {
        run(&mut *session, &made.drop_sql(server.dialect(fixture.driver)));
    }
}

static NEXT: AtomicUsize = AtomicUsize::new(1);

pub(super) struct Bench<'a> {
    pub fixture: &'a Fixture<'a>,
    /// What the server said of itself, which can differ from what the driver says.
    server: &'a ServerInfo,
    pub session: Box<dyn Session>,
    notes: Vec<String>,
    made: Vec<Made>,
}

impl<'a> Bench<'a> {
    pub fn open(fixture: &'a Fixture<'a>, server: &'a ServerInfo) -> Bench<'a> {
        Bench {
            fixture,
            server,
            session: connect(fixture),
            notes: Vec::new(),
            made: Vec::new(),
        }
    }

    /// Closes the session, and returns what was left out and what has to be dropped.
    pub fn close(self) -> (Vec<String>, Vec<Made>) {
        (self.notes, self.made)
    }

    pub fn dialect(&self) -> &'static dyn Dialect {
        self.server.dialect(self.fixture.driver)
    }

    pub fn capabilities(&self) -> Capabilities {
        self.server.capabilities(self.fixture.driver)
    }

    /// Says in the report that a part of the case did not run, and why.
    pub fn leave_out(&mut self, why: impl Into<String>) {
        self.notes.push(why.into());
    }

    pub fn attempt(&mut self, sql: &str, options: &RunOptions) -> Result<Ran, DbError> {
        attempt(&mut *self.session, sql, options)
    }

    pub fn run(&mut self, sql: &str) -> Ran {
        run(&mut *self.session, sql)
    }

    /// The error `sql` has to end with.
    pub fn refused(&mut self, sql: &str) -> DbError {
        match self.attempt(sql, &RunOptions::default()) {
            Ok(ran) => panic!("{sql} should fail, but it ran: {ran:?}"),
            Err(err) => err,
        }
    }

    /// How many rows `sql` says it changed.
    pub fn changed(&mut self, sql: &str) -> u64 {
        changed(&mut *self.session, sql)
    }

    /// [`changed`](Bench::changed) on a connection of its own, as someone else would run it.
    pub fn changed_elsewhere(&self, sql: &str) -> u64 {
        changed(&mut *connect(self.fixture), sql)
    }

    pub fn count(&mut self, table: &ObjectRef) -> usize {
        let dialect = self.dialect();
        count(&mut *self.session, dialect, table)
    }

    /// The rows a second connection sees, which are the committed ones.
    pub fn committed(&self, table: &ObjectRef) -> usize {
        count(&mut *connect(self.fixture), self.dialect(), table)
    }

    /// Runs `sql` and cancels it when it is not done within `limit`, so that a driver which reads
    /// everything fails instead of running for hours. Tells whether it was in time.
    pub fn run_within(
        &mut self,
        limit: Duration,
        sql: &str,
        options: &RunOptions,
        sink: &mut dyn FnMut(Event),
    ) -> (Result<(), DbError>, bool) {
        let canceller = self.session.canceller();
        let (done, waiting) = mpsc::channel::<()>();
        let guard = std::thread::spawn(move || {
            let late = waiting.recv_timeout(limit) == Err(RecvTimeoutError::Timeout);
            if late {
                canceller.cancel();
            }
            late
        });
        let ran = self.session.run(sql, options, sink);
        drop(done);
        match guard.join() {
            Ok(late) => (ran, !late),
            Err(_) => panic!("the canceller panicked"),
        }
    }

    /// A table of the fixture.
    pub fn fixture_table(&self, name: &str) -> ObjectRef {
        ObjectRef::new(self.fixture.schema, name)
    }

    /// `sql` with the fixture's `{schema}` filled in.
    pub fn written(&self, sql: &str) -> String {
        match self.fixture.scratch {
            Some(schema) => sql.replace("{schema}", &self.dialect().quote_ident(schema)),
            None => sql.to_owned(),
        }
    }

    /// A free name in the scratch schema that starts with `name`, for a `TABLE` or a `VIEW`, which is
    /// dropped after the case.
    pub fn free_name(&mut self, kind: &'static str, name: &str) -> ObjectRef {
        let name = format!("{name} {}", NEXT.fetch_add(1, Ordering::Relaxed));
        let object = ObjectRef::new(self.fixture.scratch, &name);
        let made = Made {
            kind,
            object: object.clone(),
        };
        self.run(&made.drop_sql(self.dialect()));
        self.made.push(made);
        object
    }

    /// A new table with `columns`, as `CREATE TABLE` lists them.
    pub fn create(&mut self, name: &str, columns: &str) -> ObjectRef {
        let table = self.free_name("TABLE", name);
        let sql = format!("CREATE TABLE {} ({columns})", self.dialect().qualified(&table));
        self.run(&self.written(&sql));
        table
    }

    /// Adds a row, each value written as the dialect stores it.
    pub fn insert(&mut self, table: &ObjectRef, values: &[(TypeClass, Option<&str>)]) {
        let dialect = self.dialect();
        let written: Vec<String> = values
            .iter()
            .map(|(class, value)| match value {
                Some(value) => dialect.stored(value, *class),
                None => dialect.literal(None, *class),
            })
            .collect();
        let sql = format!(
            "INSERT INTO {} VALUES ({})",
            dialect.qualified(table),
            written.join(", ")
        );
        assert_eq!(self.changed(&sql), 1, "{sql}");
    }

    pub fn structure(&mut self, table: &ObjectRef) -> TableStructure {
        match self.session.table_structure(table) {
            Ok(structure) => structure,
            Err(err) => panic!("the structure of {} could not be read: {err}", table.name),
        }
    }

    /// The table as a tab reads it, ready to be edited.
    pub fn edit(&mut self, table: &ObjectRef) -> Opened {
        let dialect = self.dialect();
        editing::open(&mut *self.session, dialect, table.clone())
    }

    pub fn commit(&mut self, changes: &ChangeSet) -> Result<(), ApplyError> {
        let dialect = self.dialect();
        editing::commit(&mut *self.session, dialect, changes)
    }

    /// Checks where the driver says the transaction stands after `ran`, in its event and when asked.
    pub fn assert_transaction(&self, sql: &str, ran: &Ran, expected: Transaction) {
        let state = self.session.transaction_state();
        assert_eq!(state, expected, "the state of the transaction after {sql}");
        assert_eq!(ran.transaction, Some(expected), "the transaction event of {sql}");
    }
}

pub(super) fn text(value: &str) -> Value {
    Some(value.into())
}
