use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use quary_core::capabilities::Capabilities;
use quary_core::changes::{ChangeSet, Check, Checks, Commit, NewValue, Standing};
use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{Cancel, ConnectionTarget, Driver, DriverKind, Finish, RunOptions, Session, Transaction};
use quary_core::grid::Column;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::RowIdentity;
use quary_core::script::OnError;
use quary_core::type_class::TypeClass;

use super::fake::{Fault, Server, items};
use super::*;

mod drops;

/// Counts its connections and drops one when told to, like a server that ends a backend.
#[derive(Default)]
struct Flaky {
    connects: AtomicUsize,
    drop_next: Arc<AtomicBool>,
    refuse: AtomicBool,
    /// Whether reading a table's structure ends the connection, every time.
    structure_drops: Arc<AtomicBool>,
    structure_reads: Arc<AtomicUsize>,
}

struct FlakySession {
    connection: usize,
    drop_next: Arc<AtomicBool>,
    structure_drops: Arc<AtomicBool>,
    structure_reads: Arc<AtomicUsize>,
    closed: bool,
    transaction: Transaction,
}

impl Driver for Flaky {
    fn kind(&self) -> DriverKind {
        DriverKind::Demo
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &AnsiDialect
    }

    fn capabilities(&self) -> Capabilities {
        crate::demo::DemoDriver.capabilities()
    }

    fn connect(&self, _target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        if self.refuse.load(Ordering::Relaxed) {
            return Err(DbError::new("connection refused"));
        }
        Ok(Box::new(FlakySession {
            connection: self.connects.fetch_add(1, Ordering::Relaxed) + 1,
            drop_next: self.drop_next.clone(),
            structure_drops: self.structure_drops.clone(),
            structure_reads: self.structure_reads.clone(),
            closed: false,
            transaction: Transaction::Idle,
        }))
    }
}

impl Session for FlakySession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo::default())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn table_structure(&mut self, _table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.structure_reads.fetch_add(1, Ordering::Relaxed);
        if self.structure_drops.load(Ordering::Relaxed) || self.drop_next.swap(false, Ordering::Relaxed) {
            self.closed = true;
            return Err(DbError::new("connection closed"));
        }
        Ok(TableStructure::default())
    }

    fn create_statement(&mut self, _object: &SchemaObject) -> Result<String, DbError> {
        Ok("CREATE".to_owned())
    }

    /// Answers with the number of the connection it ran on, marked when it ran read-only.
    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        if self.closed || self.drop_next.swap(false, Ordering::Relaxed) {
            self.closed = true;
            return Err(DbError::new("connection closed"));
        }
        if let "BEGIN" | "COMMIT" = sql {
            self.transaction = match sql {
                "BEGIN" => Transaction::Open,
                _ => Transaction::Idle,
            };
            sink(Event::Transaction(self.transaction));
            sink(Event::Finished(Finish::Changed(0, Duration::ZERO)));
            return Ok(());
        }
        sink(Event::Begin(vec![Column::new(
            0,
            "connection",
            "int8",
            TypeClass::Number,
        )]));
        let mut answer = self.connection.to_string();
        if options.read_only {
            answer.push_str(" read-only");
        }
        sink(Event::Rows(vec![Box::from([Some(answer.into())])]));
        sink(Event::Finished(Finish::Done(Duration::ZERO)));
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(Ignored)
    }

    fn transaction_state(&self) -> Transaction {
        self.transaction
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

struct Ignored;

impl Cancel for Ignored {
    fn cancel(&self) {}
}

fn source(driver: &Arc<Flaky>) -> Source {
    Source::direct(driver.clone(), ConnectionTarget::default(), "Flaky")
}

fn in_place(driver: &Arc<Flaky>) -> Sessions {
    Sessions::new(source(driver), None, WorkspaceId(0))
}

fn job(tab: u64, n: u64, sql: &str) -> RunJob {
    RunJob {
        tab: TabId(tab),
        job: n,
        sql: sql.to_owned(),
        flavor: AnsiDialect.flavor(),
        statements: std::iter::once(0..sql.len()).collect(),
        cut: None,
        on_error: OnError::Stop,
        stop: Arc::default(),
        row_cap: None,
        heard: Some(0),
    }
}

/// The run a tab asks for after it showed the losses in `reports`.
fn told(run: RunJob, reports: &[Report]) -> RunJob {
    let heard = reports.iter().rev().find_map(|report| match report {
        Report::Run {
            update: RunUpdate::Lost(number),
            ..
        } => Some(*number),
        _ => None,
    });
    RunJob {
        heard: heard.or(run.heard),
        ..run
    }
}

/// The value of every row a run sent, then how it ended.
fn outcome(reports: &[Report], job: u64) -> (Vec<String>, Option<Result<(), DbError>>) {
    let mut values = Vec::new();
    let mut ended = None;
    for report in reports {
        match report {
            Report::Run {
                job: j,
                update: RunUpdate::Event(Event::Rows(rows)),
                ..
            } if *j == job => values.extend(rows.iter().filter_map(|r| r[0].as_deref().map(str::to_owned))),
            Report::Run {
                job: j,
                update: RunUpdate::Ended(result),
                ..
            } if *j == job => ended = Some(result.clone()),
            _ => {}
        }
    }
    (values, ended)
}

fn healths(reports: &[Report]) -> Vec<Health> {
    reports
        .iter()
        .filter_map(|r| match r {
            Report::Health { health, .. } => Some(health.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_tab_keeps_one_session_for_all_its_runs() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    for n in 0..10 {
        sessions.run(job(1, n, "SELECT 1")).expect("runs in place");
        let reports = sessions.drain();
        assert_eq!(outcome(&reports, n), (vec!["1".to_owned()], Some(Ok(()))));
    }
    assert_eq!(driver.connects.load(Ordering::Relaxed), 1);
}

#[test]
fn metadata_and_every_tab_have_sessions_of_their_own() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    sessions.open().expect("opens in place");
    sessions.run(job(1, 0, "SELECT 1")).expect("runs in place");
    sessions.run(job(2, 0, "SELECT 1")).expect("runs in place");
    sessions.run(job(1, 1, "SELECT 1")).expect("runs in place");
    let reports = sessions.drain();
    assert!(
        reports
            .iter()
            .any(|r| matches!(r, Report::Opened { result: Ok(_), .. }))
    );
    assert_eq!(driver.connects.load(Ordering::Relaxed), 3);
    assert_eq!(sessions.tab_count(), 2);
}

#[test]
fn a_dropped_connection_reconnects_and_runs_the_query_again_read_only() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    sessions.run(job(1, 0, "SELECT 1")).expect("runs in place");
    sessions.drain();
    driver.drop_next.store(true, Ordering::Relaxed);
    sessions.run(job(1, 1, "SELECT 1")).expect("runs in place");
    let reports = sessions.drain();
    assert_eq!(outcome(&reports, 1), (vec!["2 read-only".to_owned()], Some(Ok(()))));
    assert_eq!(healths(&reports), [Health::Reconnecting, Health::Connected]);
    sessions.run(job(1, 2, "SELECT 1")).expect("runs in place");
    assert_eq!(outcome(&sessions.drain(), 2), (vec!["2".to_owned()], Some(Ok(()))));
}

#[test]
fn a_dropped_change_is_not_repeated_but_the_next_run_has_a_connection() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    sessions.run(job(1, 0, "SELECT 1")).expect("runs in place");
    driver.drop_next.store(true, Ordering::Relaxed);
    sessions.run(job(1, 1, "UPDATE t SET a = 1")).expect("runs in place");
    let reports = sessions.drain();
    let failed = outcome(&reports, 1)
        .1
        .and_then(Result::err)
        .expect("it is not repeated");
    assert_eq!(failed.message, "connection closed");
    assert!(failed.hint.is_some_and(|hint| hint.contains("look whether it did")));
    sessions
        .run(told(job(1, 2, "SELECT 1"), &reports))
        .expect("runs in place");
    let reports = sessions.drain();
    assert_eq!(outcome(&reports, 2), (vec!["2".to_owned()], Some(Ok(()))));
}

/// What reading the details of a view called `v` came to.
fn details(sessions: &mut Sessions) -> Result<Details, DbError> {
    let job = DetailsJob {
        tab: TabId(1),
        job: 1,
        object: SchemaObject {
            object: ObjectRef::new(None, "v"),
            kind: ObjectKind::View,
            estimated_rows: None,
            comment: None,
            arguments: None,
        },
    };
    sessions.details(job).expect("runs in place");
    let mut results: Vec<Result<Details, DbError>> = sessions
        .drain()
        .into_iter()
        .filter_map(|report| match report {
            Report::Details { result, .. } => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1, "one answer to one read");
    results.remove(0)
}

#[test]
fn details_that_drop_the_connection_once_are_read_again() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    driver.drop_next.store(true, Ordering::Relaxed);
    assert!(details(&mut sessions).is_ok());
    assert_eq!(driver.structure_reads.load(Ordering::Relaxed), 2);
}

#[test]
fn details_that_drop_the_connection_every_time_fail_after_one_repeat() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    driver.structure_drops.store(true, Ordering::Relaxed);
    assert_eq!(details(&mut sessions), Err(DbError::new("connection closed")));
    assert_eq!(driver.structure_reads.load(Ordering::Relaxed), 2);
    driver.structure_drops.store(false, Ordering::Relaxed);
    assert!(details(&mut sessions).is_ok(), "a retry has a connection");
}

#[test]
fn a_definition_that_fails_leaves_the_structure_and_the_create_statement() {
    let driver = Arc::new(Flaky::default());
    let read = details(&mut in_place(&driver)).expect("the structure was read");
    assert_eq!(read.structure, TableStructure::default());
    assert!(matches!(read.definition, Some(Err(_))), "{:?}", read.definition);
    assert_eq!(read.create, Some(Ok("CREATE".to_owned())));
}

fn commit(tab: u64, n: u64) -> TabJob {
    TabJob::Commit(CommitJob {
        tab: TabId(tab),
        job: n,
        stop: Arc::default(),
    })
}

/// What was said of the commit `job`, once for each time.
fn commits(reports: &[Report], job: u64) -> Vec<Result<(), ApplyError>> {
    reports
        .iter()
        .filter_map(|r| match r {
            Report::Committed { job: j, result, .. } if *j == job => Some(result.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_commit_runs_on_the_tab_s_session_and_only_when_a_transaction_is_open() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    sessions.submit(commit(1, 1)).expect("runs in place");
    assert_eq!(commits(&sessions.drain(), 1), [Ok(())]);
    sessions.submit(commit(1, 2)).expect("runs in place");
    let again = commits(&sessions.drain(), 2);
    assert!(matches!(again[..], [Err(ApplyError::NotCommitted(_))]), "{again:?}");
    assert_eq!(driver.connects.load(Ordering::Relaxed), 1);
}

#[test]
fn a_commit_whose_connection_drops_is_said_once_to_be_unconfirmed() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    driver.drop_next.store(true, Ordering::Relaxed);
    sessions.submit(commit(1, 1)).expect("runs in place");
    let reports = sessions.drain();
    let said = commits(&reports, 1);
    assert!(matches!(said[..], [Err(ApplyError::Unconfirmed(_))]), "{said:?}");
    assert_eq!(healths(&reports).last(), Some(&Health::Connected));
}

#[test]
fn a_query_whose_transaction_was_lost_is_not_repeated_outside_it() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    driver.drop_next.store(true, Ordering::Relaxed);
    sessions.run(job(1, 1, "SELECT 1")).expect("runs in place");
    let (rows, ended) = outcome(&sessions.drain(), 1);
    let lost = ended.and_then(Result::err).expect("it is not repeated");
    assert_eq!((rows, lost.message.as_str()), (Vec::new(), "connection closed"));
}

/// A new row staged on the table `items`, to commit on the session of tab 1.
fn new_row(job: u64, may_meet_users_transaction: bool) -> TabJob {
    let (table, structure) = (ObjectRef::new(Some("public"), "items"), items());
    let identity = RowIdentity::resolve(&structure, ObjectKind::Table, &AnsiDialect).expect("it has a key");
    let mut changes = ChangeSet::new(table.clone(), &structure, identity);
    let added = changes.step("Add Row", |staged| staged.insert([("name", NewValue::value("ada"))]));
    assert!(added.is_ok());
    let statements = changes.to_statements(&AnsiDialect).expect("the row can be written");
    TabJob::Apply(Box::new(ApplyJob {
        tab: TabId(1),
        job,
        commit: Commit {
            table,
            structure,
            statements,
        },
        may_meet_users_transaction,
        stop: Arc::default(),
    }))
}

fn applied(reports: Vec<Report>) -> Option<Result<(), CommitError>> {
    reports.into_iter().find_map(|report| match report {
        Report::Applied { result, .. } => Some(result),
        _ => None,
    })
}

#[test]
fn a_transaction_open_before_a_commit_of_edits_is_ended_only_when_it_cannot_be_the_user_s() {
    for may_be_users in [true, false] {
        let server = Arc::new(Server::default());
        server.state().structure = Some(items());
        let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
        sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
        sessions.run(job(1, 1, "UPDATE t")).expect("runs in place");
        sessions.drain();
        sessions.submit(new_row(2, may_be_users)).expect("runs in place");
        let refused = Err(CommitError::Failed(ApplyError::TransactionOpen));
        assert_eq!(applied(sessions.drain()), Some(refused));
        let connects = if may_be_users { 1 } else { 2 };
        assert_eq!(server.state().connects, connects);
        assert_eq!(
            server.state().ran,
            ["BEGIN", "UPDATE t"],
            "nothing of the commit is sent"
        );

        sessions.submit(commit(1, 3)).expect("runs in place");
        let committed = commits(&sessions.drain(), 3);
        assert_eq!(matches!(committed[..], [Ok(())]), may_be_users, "{committed:?}");
        assert_eq!(server.state().saved.len(), usize::from(may_be_users));
        assert_eq!(server.state().connects, if may_be_users { 1 } else { 2 });
    }
}

#[test]
fn a_transaction_a_commit_of_edits_began_itself_never_stays_on_a_session_of_the_user() {
    let server = Arc::new(Server::default());
    server.state().structure = Some(items());
    server.state().fault = Some(("INSERT", Fault::Refused));
    server.state().keeps_transactions = true;
    let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
    sessions.submit(new_row(0, true)).expect("runs in place");
    assert!(applied(sessions.drain()).is_some_and(|result| result.is_err()));
    assert_eq!(server.state().connects, 1, "nothing asked for another connection yet");
    sessions.run(job(1, 1, "UPDATE t")).expect("runs in place");
    assert_eq!(ends(&sessions.drain(), 1), [Ok(())]);
    let state = server.state();
    assert_eq!((state.connects, state.read_only), (2, 0), "that run is no repeat");
}

#[test]
fn a_session_closed_after_a_commit_of_edits_tells_its_tab_what_went_with_it() {
    let server = Arc::new(Server::default());
    server.state().structure = Some(items());
    server.state().fault = Some(("INSERT", Fault::Refused));
    server.state().keeps_transactions = true;
    let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
    sessions.run(job(1, 0, "SET ROLE app")).expect("runs in place");
    sessions.submit(new_row(1, true)).expect("runs in place");
    sessions.drain();
    sessions.run(job(1, 2, "UPDATE t")).expect("runs in place");
    let reports = sessions.drain();
    let ended = ends(&reports, 2);
    assert!(
        matches!(&ended[..], [Err(err)] if err.message.contains("replaced")),
        "{ended:?}"
    );
    assert!(!server.state().ran.iter().any(|sql| sql == "UPDATE t"));
    sessions
        .run(told(job(1, 3, "UPDATE t"), &reports))
        .expect("runs in place");
    assert_eq!(ends(&sessions.drain(), 3), [Ok(())]);
    assert_eq!(server.state().connects, 2);
}

fn comparing(job: u64) -> TabJob {
    TabJob::Compare(CompareJob {
        tab: TabId(1),
        job,
        checks: Checks {
            queries: vec![Check {
                unheld: None,
                sql: "SELECT COUNT(*) FROM items".to_owned(),
                rows: 1,
                deleted: false,
            }],
            has_new_rows: false,
        },
        dialect: &AnsiDialect,
        stop: Arc::default(),
    })
}

#[test]
fn comparing_leaves_a_session_without_a_transaction_also_when_it_fails() {
    for (fault, standing) in [
        (None, Some(Standing::AsRead)),
        (Some(("SELECT COUNT(", Fault::Refused)), None),
        (Some(("SELECT COUNT(", Fault::Panic)), None),
        (Some(("ROLLBACK", Fault::Unanswered)), Some(Standing::AsRead)),
    ] {
        let server = Arc::new(Server::default());
        server.state().structure = Some(items());
        server.state().fault = fault;
        let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
        sessions.submit(comparing(0)).expect("runs in place");
        let told: Vec<Option<Standing>> = sessions
            .drain()
            .into_iter()
            .filter_map(|report| match report {
                Report::Compared { result, .. } => Some(result.ok()),
                _ => None,
            })
            .collect();
        assert_eq!(told, [standing], "{fault:?}");
        server.state().fault = None;
        sessions.run(job(1, 1, "SELECT 1")).expect("runs in place");
        assert_eq!(ends(&sessions.drain(), 1), [Ok(())], "{fault:?}");
    }
}

#[test]
fn a_panic_while_a_row_is_read_again_is_told_and_replaces_the_session() {
    let server = Arc::new(Server::default());
    server.state().structure = Some(items());
    server.state().fault = Some(("SELECT", Fault::Panic));
    let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
    let look = TabJob::Look(LookJob {
        tab: TabId(1),
        job: 0,
        sql: "SELECT id FROM items".to_owned(),
        stop: Arc::default(),
    });
    sessions.submit(look).expect("runs in place");
    let reports = sessions.drain();
    let told = reports
        .iter()
        .any(|r| matches!(r, Report::Looked { result: Err(_), .. }));
    assert!(told, "{reports:?}");
    server.state().fault = None;
    sessions.run(job(1, 1, "SELECT 1")).expect("runs in place");
    assert_eq!(ends(&sessions.drain(), 1), [Ok(())]);
    assert_eq!(server.state().connects, 2);
}

#[test]
fn a_stop_during_a_commit_of_edits_cancels_it_and_keeps_the_connection() {
    let server = Arc::new(Server::default());
    server.state().structure = Some(items());
    server.state().fault = Some(("INSERT", Fault::Held));
    let (mut sessions, rx) = with_workers(server.source());
    let commit = new_row(0, false);
    let stop = commit.stop().clone();
    sessions.submit(commit).expect("a worker starts");
    server.until_waiting();
    stop.request();
    sessions.run(job(1, 1, "SELECT 1")).expect("the worker takes it");
    let reports = until_ended(&rx, 1, Duration::from_secs(5));
    let cancelled = Err(CommitError::Failed(ApplyError::Cancelled));
    assert_eq!(applied(reports), Some(cancelled));
    let state = server.state();
    assert_eq!((state.cancels, state.connects), (1, 1));
    assert!(state.ran.iter().any(|sql| sql == "ROLLBACK") && state.saved.is_empty());
}

#[test]
fn a_commit_of_edits_that_waits_is_not_sent_once_its_tab_closed() {
    for disconnects in [false, true] {
        let server = Arc::new(Server::default());
        server.state().structure = Some(items());
        let (mut sessions, rx) = with_workers(server.source());
        sessions.run(job(1, 0, "WAIT")).expect("a worker starts");
        server.until_waiting();
        sessions.submit(new_row(1, false)).expect("the worker takes it");
        sessions.run(job(1, 2, "SELECT 1")).expect("the worker takes it");
        if disconnects {
            assert_eq!(disconnected(&mut sessions, 1), Ok(Disconnected::Ended));
        } else {
            sessions.close_tab(TabId(1));
        }
        drop(sessions);
        let mut told = std::iter::from_fn(|| rx.recv_timeout(Duration::from_secs(5)).ok());
        assert!(!told.any(|r| matches!(r, Report::Applied { result: Ok(()), .. })));
        assert_eq!(server.state().ran, ["WAIT"], "disconnected: {disconnects}");
    }
}

#[test]
fn a_commit_of_edits_is_sent_again_only_when_its_connection_was_lost_before_it() {
    for (statement, is_unconfirmed) in [("INSERT", false), ("COMMIT", true)] {
        let server = Arc::new(Server::default());
        server.state().structure = Some(items());
        server.state().fault = Some((statement, Fault::Closed));
        let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
        sessions.submit(new_row(0, false)).expect("runs in place");
        let reports = sessions.drain();
        let told = reports.iter().filter(|r| matches!(r, Report::Applied { .. })).count();
        assert_eq!(told, 1);
        let result = applied(reports).expect("it was answered");
        assert_eq!(result.is_err_and(|error| error.is_unconfirmed()), is_unconfirmed);
        let state = server.state();
        assert_eq!(state.ran.iter().filter(|sql| *sql == "BEGIN").count(), 1, "{statement}");
    }
}

/// Every way the run `job` was said to end.
fn ends(reports: &[Report], job: u64) -> Vec<Result<(), DbError>> {
    reports
        .iter()
        .filter_map(|r| match r {
            Report::Run {
                job: j,
                update: RunUpdate::Ended(result),
                ..
            } if *j == job => Some(result.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_connection_lost_after_its_last_answer_ends_the_transaction_at_once() {
    let server = Arc::new(Server::default());
    server.state().last_answer = Some("UPDATE t");
    let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    sessions.run(job(1, 1, "UPDATE t")).expect("runs in place");
    let reports = sessions.drain();
    let said = ends(&reports, 1);
    assert!(
        matches!(&said[..], [Err(err)] if err.message.contains("after the statement was answered")),
        "{said:?}"
    );
    let place = |test: fn(&Report) -> bool| reports.iter().position(test);
    let ended = place(|r| {
        matches!(
            r,
            Report::Run {
                update: RunUpdate::Ended(Err(_)),
                ..
            }
        )
    });
    let reconnecting = place(|r| {
        matches!(
            r,
            Report::Health {
                health: Health::Reconnecting,
                ..
            }
        )
    });
    assert!(ended.is_some() && ended < reconnecting, "{ended:?} {reconnecting:?}");
    assert_eq!(server.state().ran, ["BEGIN", "UPDATE t"], "nothing is repeated");
}

#[test]
fn a_connection_lost_after_it_answered_a_commit_lost_nothing() {
    let server = Arc::new(Server::default());
    server.state().last_answer = Some("COMMIT");
    let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    sessions.run(job(1, 1, "COMMIT")).expect("runs in place");
    assert_eq!(ends(&sessions.drain(), 1), [Ok(())]);
}

/// Sessions on workers whose tab 1 began a transaction and waits in the statement `sql`.
fn waiting_in(server: &Arc<Server>, sql: &str) -> (Sessions, Receiver<Report>, Arc<Stop>) {
    let (mut sessions, rx) = with_workers(server.source());
    sessions.run(job(1, 0, "BEGIN")).expect("a worker starts");
    let waiting = job(1, 1, sql);
    let stop = waiting.stop.clone();
    sessions.run(waiting).expect("the worker takes it");
    server.until_waiting();
    (sessions, rx, stop)
}

/// Disconnects the tab `tab` and returns what was heard of it so far.
fn disconnected(sessions: &mut Sessions, tab: u64) -> Result<Disconnected, mpsc::TryRecvError> {
    let (tx, rx) = mpsc::channel();
    let heard = OnDisconnected::new(move |what| {
        let _ = tx.send(what);
    });
    sessions.disconnect_tab(TabId(tab), heard);
    rx.try_recv()
}

#[test]
fn a_tab_without_a_job_in_flight_is_disconnected_at_once() {
    let server = Arc::new(Server::default());
    let mut sessions = Sessions::new(server.source(), None, WorkspaceId(0));
    assert_eq!(disconnected(&mut sessions, 1), Ok(Disconnected::Ended));
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    assert_eq!(disconnected(&mut sessions, 1), Ok(Disconnected::Ended));
    assert_eq!((server.requests(), sessions.tab_count()), ((0, 0), 0));
}

#[test]
fn a_stop_inside_a_transaction_keeps_its_connection() {
    let server = Arc::new(Server::default());
    let (mut sessions, rx, stop) = waiting_in(&server, "WAIT");
    stop.request();
    let reports = until_ended(&rx, 1, Duration::from_secs(5));
    assert_eq!(ends(&reports, 1), [Ok(())]);
    let failed = |r: &Report| {
        matches!(
            r,
            Report::Run {
                update: RunUpdate::Event(Event::Transaction(Transaction::Failed)),
                ..
            }
        )
    };
    assert!(reports.iter().any(failed), "{reports:?}");
    sessions.run(job(1, 2, "ROLLBACK")).expect("the worker takes it");
    until_ended(&rx, 2, Duration::from_secs(5));
    let state = server.state();
    assert_eq!((state.connects, state.cancels, state.disconnects), (1, 1, 0));
    assert_eq!(state.ran, ["BEGIN", "WAIT", "ROLLBACK"]);
}

#[test]
fn a_stop_the_server_never_heard_is_sent_again_and_disconnecting_ends_the_connection() {
    let server = Arc::new(Server::default());
    server.state().is_deaf = true;
    let (mut sessions, rx, stop) = waiting_in(&server, "WAIT");
    stop.request();
    stop.request();
    assert_eq!(server.requests(), (2, 0));
    assert_eq!(disconnected(&mut sessions, 1), Ok(Disconnected::Ended));
    assert_eq!(server.requests(), (2, 1));
    drop(sessions);
    let reports: Vec<Report> = rx.iter().collect();
    assert!(ends(&reports, 1).is_empty(), "nobody waits for it");
    assert_eq!(healths(&reports), [Health::Connecting, Health::Connected]);
}

#[test]
fn a_disconnect_reaches_a_replaced_run_that_has_not_returned() {
    let server = Arc::new(Server::default());
    server.state().is_deaf = true;
    let (mut sessions, rx) = with_workers(server.source());
    let replaced = job(1, 0, "WAIT");
    let stop = replaced.stop.clone();
    sessions.run(replaced).expect("a worker starts");
    server.until_waiting();
    stop.request();
    sessions.run(job(1, 1, "SELECT 1")).expect("the worker takes it");
    assert_eq!(disconnected(&mut sessions, 1), Ok(Disconnected::Ended));
    assert_eq!(server.requests(), (1, 1));
    drop(sessions);
    while rx.recv().is_ok() {}
    assert_eq!(server.state().ran, ["WAIT"], "the run after it is never sent");
}

#[test]
fn a_commit_in_flight_is_left_alone_by_a_stop_and_ends_when_disconnected() {
    let server = Arc::new(Server::default());
    server.state().holds_commits = true;
    let (mut sessions, rx) = with_workers(server.source());
    sessions.run(job(1, 0, "BEGIN")).expect("a worker starts");
    let commit = commit(1, 1);
    commit.stop().request();
    sessions.submit(commit).expect("the worker takes it");
    server.until_waiting();
    assert_eq!(server.state().cancels, 0);
    assert_eq!(disconnected(&mut sessions, 1), Ok(Disconnected::Ended));
    assert_eq!(server.state().disconnects, 1);
    drop(sessions);
    let reports: Vec<Report> = rx.iter().collect();
    assert!(commits(&reports, 1).is_empty(), "{reports:?}");
}

#[test]
fn a_statement_that_failed_by_itself_as_it_was_stopped_is_not_a_lost_connection() {
    let server = Arc::new(Server::default());
    server.state().fails_when_stopped = true;
    let (mut sessions, rx) = with_workers(server.source());
    let waiting = job(1, 0, "WAIT");
    let stop = waiting.stop.clone();
    sessions.run(waiting).expect("a worker starts");
    server.until_waiting();
    stop.request();
    let reports = until_ended(&rx, 0, Duration::from_secs(5));
    assert_eq!(ends(&reports, 0), [Err(DbError::new("division by zero"))]);
    assert_eq!(healths(&reports), [Health::Connecting, Health::Connected]);
}

#[test]
fn a_run_stopped_before_it_started_does_not_run() {
    let driver = Arc::new(Flaky::default());
    let mut sessions = in_place(&driver);
    let stopped = job(1, 0, "SELECT 1");
    stopped.stop.request();
    sessions.run(stopped).expect("runs in place");
    assert_eq!(outcome(&sessions.drain(), 0), (Vec::new(), Some(Ok(()))));
}

#[test]
fn the_demo_opens_and_runs_in_place_even_with_a_window() {
    let mut sessions = Sessions::new(Source::demo(), None, WorkspaceId(0));
    assert!(matches!(sessions.mode, Mode::InPlace(_)));
    sessions.open().expect("opens in place");
    sessions.run(job(0, 0, "SELECT 1")).expect("runs in place");
    let reports = sessions.drain();
    assert!(
        reports
            .iter()
            .any(|r| matches!(r, Report::Opened { result: Ok((info, objects)), .. } if info.database == "demo" && objects.len() == 5))
    );
    assert!(matches!(
        reports.last(),
        Some(Report::Run {
            update: RunUpdate::Ended(Ok(())),
            ..
        })
    ));
}

/// Sessions on worker threads whose reports arrive on the returned channel.
fn with_workers(source: Source) -> (Sessions, Receiver<Report>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let deliver: Deliver = Arc::new(move |report| {
        let _ = tx.lock().unwrap_or_else(PoisonError::into_inner).send(report);
    });
    (Sessions::with_workers(source, deliver), rx)
}

/// Waits for the run `job` to end, keeping every report on the way.
fn until_ended(rx: &Receiver<Report>, job: u64, within: Duration) -> Vec<Report> {
    let deadline = Instant::now() + within;
    let mut reports = Vec::new();
    while let Ok(report) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        let ended = matches!(&report, Report::Run { job: j, update: RunUpdate::Ended(_), .. } if *j == job);
        reports.push(report);
        if ended {
            return reports;
        }
    }
    panic!("run {job} did not end within {within:?}: {reports:?}");
}

#[test]
fn workers_take_a_tabs_runs_in_order_on_one_session() {
    let driver = Arc::new(Flaky::default());
    let (mut sessions, rx) = with_workers(source(&driver));
    for n in 0..5 {
        sessions.run(job(1, n, "SELECT 1")).expect("a worker starts");
    }
    let reports = until_ended(&rx, 4, Duration::from_secs(5));
    let ended: Vec<u64> = reports
        .iter()
        .filter_map(|r| match r {
            Report::Run {
                job,
                update: RunUpdate::Ended(Ok(())),
                ..
            } => Some(*job),
            _ => None,
        })
        .collect();
    assert_eq!(ended, [0, 1, 2, 3, 4]);
    assert_eq!(driver.connects.load(Ordering::Relaxed), 1);
}

#[test]
fn a_stop_ends_the_wait_for_a_reconnect() {
    let driver = Arc::new(Flaky::default());
    let (mut sessions, rx) = with_workers(source(&driver));
    sessions.run(job(1, 0, "SELECT 1")).expect("a worker starts");
    until_ended(&rx, 0, Duration::from_secs(5));
    driver.drop_next.store(true, Ordering::Relaxed);
    driver.refuse.store(true, Ordering::Relaxed);
    let waiting = job(1, 1, "SELECT 1");
    let stop = waiting.stop.clone();
    sessions.run(waiting).expect("a worker starts");
    std::thread::sleep(Duration::from_millis(400));
    let stopped = Instant::now();
    stop.request();
    let lost = rx
        .iter()
        .find_map(|r| match r {
            Report::Health {
                health: Health::Stopped(err),
                ..
            } => Some(err),
            _ => None,
        })
        .expect("the session reports that it stopped waiting");
    assert!(stopped.elapsed() < Duration::from_millis(500));
    assert_eq!(lost, DbError::new("connection refused"));
}

#[test]
fn closing_a_tab_stops_its_run_without_waiting() {
    let driver = Arc::new(Flaky::default());
    let (mut sessions, _rx) = with_workers(source(&driver));
    let run = job(1, 0, "SELECT 1");
    let stop = run.stop.clone();
    sessions.run(run).expect("a worker starts");
    let closing = Instant::now();
    sessions.close_tab(TabId(1));
    assert!(closing.elapsed() < Duration::from_millis(50));
    assert!(stop.is_requested());
    assert_eq!(sessions.tab_count(), 0);
}

mod postgres {
    //! Sessions against a real server. Ignored by default and skipped when the fixture server is
    //! absent: `docker compose up -d --wait && cargo test -p quary-app -- --ignored`.

    use quary_testkit::tls::with_options;

    use super::*;

    /// The test server, with its sessions named `name` in `pg_stat_activity`.
    fn server(name: &str) -> Option<Source> {
        let url = quary_testkit::pg_url()?;
        let named = with_options(&url, &format!("application_name={name}"));
        Some(Source::postgres(named))
    }

    fn value(reports: &[Report], job: u64) -> String {
        match outcome(reports, job) {
            (values, Some(Ok(()))) if values.len() == 1 => values[0].clone(),
            other => panic!("run {job}: {other:?}"),
        }
    }

    fn run(sessions: &mut Sessions, rx: &Receiver<Report>, tab: u64, n: u64, sql: &str) -> Vec<Report> {
        sessions.run(job(tab, n, sql)).expect("a worker starts");
        until_ended(rx, n, Duration::from_secs(10))
    }

    /// This session's backend, and how many backends share its name.
    const BACKEND: &str = "SELECT pg_backend_pid() || ' ' || (SELECT count(*) FROM pg_stat_activity \
        WHERE application_name = current_setting('application_name'))";

    #[test]
    #[ignore = "needs a Postgres server"]
    fn ten_queries_in_a_tab_use_one_backend() {
        let Some(source) = server("quary_ten_queries") else {
            return;
        };
        let (mut sessions, rx) = with_workers(source);
        let backends: Vec<String> = (0..10)
            .map(|n| value(&run(&mut sessions, &rx, 1, n, BACKEND), n))
            .collect();
        assert!(backends.iter().all(|b| *b == backends[0]), "{backends:?}");
        assert!(backends[0].ends_with(" 1"), "{backends:?}");
        let other = value(&run(&mut sessions, &rx, 2, 10, BACKEND), 10);
        assert_ne!(other.split(' ').next(), backends[0].split(' ').next());
        assert!(other.ends_with(" 2"), "{other}");
    }

    fn stopped_within_a_second(sql: &str) {
        let Some(source) = server("quary_stop") else { return };
        let (mut sessions, rx) = with_workers(source);
        run(&mut sessions, &rx, 1, 0, "SELECT 1");
        let sleeping = job(1, 1, sql);
        let stop = sleeping.stop.clone();
        sessions.run(sleeping).expect("a worker starts");
        std::thread::sleep(Duration::from_millis(500));
        let stopped = Instant::now();
        stop.request();
        let reports = until_ended(&rx, 1, Duration::from_secs(1));
        assert!(stopped.elapsed() < Duration::from_secs(1), "{sql}");
        let cancelled = reports.iter().any(|r| {
            matches!(
                r,
                Report::Run {
                    update: RunUpdate::Event(Event::Finished(Finish::Cancelled)),
                    ..
                }
            )
        });
        assert!(cancelled, "{sql}: {reports:?}");
        assert_eq!(value(&run(&mut sessions, &rx, 1, 2, "SELECT 'next'"), 2), "next");
    }

    #[test]
    #[ignore = "needs a Postgres server"]
    fn stop_ends_a_sleeping_query_within_a_second() {
        stopped_within_a_second("SELECT pg_sleep(30)");
    }

    #[test]
    #[ignore = "needs a Postgres server"]
    fn stop_ends_a_sleeping_script_within_a_second() {
        stopped_within_a_second("SELECT pg_sleep(30); SELECT 1");
    }

    #[test]
    #[ignore = "needs a Postgres server"]
    fn a_stop_inside_a_transaction_keeps_its_connection_and_reports_it_failed() {
        let Some(source) = server("quary_stop_transaction") else {
            return;
        };
        let (mut sessions, rx) = with_workers(source);
        let backend = value(&run(&mut sessions, &rx, 1, 0, BACKEND), 0);
        run(&mut sessions, &rx, 1, 1, "BEGIN");
        let sleeping = job(1, 2, "SELECT pg_sleep(30)");
        let stop = sleeping.stop.clone();
        sessions.run(sleeping).expect("a worker starts");
        std::thread::sleep(Duration::from_millis(500));
        stop.request();
        let reports = until_ended(&rx, 2, Duration::from_secs(5));
        let transaction = reports.iter().rev().find_map(|r| match r {
            Report::Run {
                update: RunUpdate::Event(Event::Transaction(transaction)),
                ..
            } => Some(*transaction),
            _ => None,
        });
        assert_eq!(transaction, Some(Transaction::Failed), "{reports:?}");
        run(&mut sessions, &rx, 1, 3, "ROLLBACK");
        assert_eq!(value(&run(&mut sessions, &rx, 1, 4, BACKEND), 4), backend);
    }

    #[test]
    #[ignore = "needs a Postgres server"]
    fn a_stop_while_idle_does_not_reach_the_next_run() {
        let Some(source) = server("quary_idle_stop") else {
            return;
        };
        let (mut sessions, rx) = with_workers(source);
        let finished = job(1, 0, "SELECT 1");
        let stop = finished.stop.clone();
        sessions.run(finished).expect("a worker starts");
        until_ended(&rx, 0, Duration::from_secs(10));
        stop.request();
        std::thread::sleep(Duration::from_millis(200));
        let next = run(&mut sessions, &rx, 1, 1, "SELECT 'ran' FROM pg_sleep(0.5)");
        assert_eq!(value(&next, 1), "ran");
    }

    #[test]
    #[ignore = "needs a Postgres server"]
    fn a_terminated_backend_reconnects_and_runs_the_query() {
        let Some(source) = server("quary_reconnect") else {
            return;
        };
        let (mut sessions, rx) = with_workers(source);
        run(&mut sessions, &rx, 1, 0, "SELECT 'open'");
        let others = "SELECT count(pg_terminate_backend(pid))::text FROM pg_stat_activity \
            WHERE application_name = 'quary_reconnect' AND pid <> pg_backend_pid()";
        assert_eq!(value(&run(&mut sessions, &rx, 2, 1, others), 1), "1");
        std::thread::sleep(Duration::from_millis(200));
        let reports = run(&mut sessions, &rx, 1, 2, "SELECT 'back'");
        assert_eq!(value(&reports, 2), "back");
        assert_eq!(healths(&reports), [Health::Reconnecting, Health::Connected]);
    }

    #[test]
    #[ignore = "needs a Postgres server"]
    fn closing_a_window_s_sessions_leaves_no_connection_on_the_server() {
        const NAME: &str = "quary_closed_window";
        let (Some(source), Some(mut watch)) = (server(NAME), quary_testkit::pg()) else {
            return;
        };
        let count = format!("SELECT count(*) FROM pg_stat_activity WHERE application_name = '{NAME}'");
        let (mut sessions, rx) = with_workers(source);
        sessions.open().expect("a worker starts");
        run(&mut sessions, &rx, 1, 0, "SELECT 1");
        sessions.run(job(2, 1, "SELECT pg_sleep(60)")).expect("a worker starts");
        let mut open_within_10_s = |expected: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let open = quary_testkit::scalar(&mut *watch, &count);
                if open.as_deref() == Some(expected) || Instant::now() > deadline {
                    return open;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        assert_eq!(open_within_10_s("3").as_deref(), Some("3"));
        drop(sessions);
        assert_eq!(open_within_10_s("0").as_deref(), Some("0"));
    }
}
