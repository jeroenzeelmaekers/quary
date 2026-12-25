//! What becomes of a job whose connection dropped: one that only reads repeats once at most or
//! waits for the new connection, and anything else runs only when its tab asks again, knowing
//! that what it had on the old connection is gone.

use quary_core::object::ObjectRef;
use quary_core::schema::SchemaCache;

use super::super::restarting::{Server, Stopped};
use super::*;

fn sessions(server: &Server) -> Sessions {
    Sessions::new(server.source(), None, WorkspaceId(0))
}

fn closed() -> DbError {
    DbError::new("connection closed")
}

/// Asks one of a workspace's sessions for a piece of work.
type Ask = fn(&mut Sessions) -> std::io::Result<()>;

fn ended(reports: &[Report], job: u64) -> Option<Result<(), DbError>> {
    outcome(reports, job).1
}

#[test]
fn work_that_drops_its_connection_every_time_repeats_once_and_then_says_why() {
    let table = || StructureJob {
        tab: TabId(1),
        job: 7,
        table: ObjectRef::new(None, "orders"),
        stop: Arc::default(),
    };
    let asked: [(&str, Ask); 3] = [
        ("open", Sessions::open),
        ("describe", |sessions| {
            let ticket = SchemaCache::default().load_schemas().expect("nothing is loaded yet");
            sessions.describe(Describe::Schemas(ticket))
        }),
        ("run", |sessions| sessions.run(job(1, 7, "SELECT 1"))),
    ];
    let failure = |reports: &[Report]| {
        reports.iter().find_map(|report| match report {
            Report::Opened { result: Err(err), .. }
            | Report::Structure { result: Err(err), .. }
            | Report::Run {
                update: RunUpdate::Ended(Err(err)),
                ..
            } => Some(err.clone()),
            Report::Described { answer, .. } => answer.error().cloned(),
            _ => None,
        })
    };
    for (name, ask) in asked {
        let server = Server::default();
        server.drop_next(100);
        let mut sessions = sessions(&server);
        ask(&mut sessions).expect("runs in place");
        assert_eq!(failure(&sessions.drain()), Some(closed()), "{name}");
        assert_eq!(
            server.connects(),
            3,
            "{name}: the first, one to repeat on, one for later"
        );
    }
    let server = Server::default();
    server.drop_next(100);
    let mut sessions = sessions(&server);
    sessions.submit(TabJob::Structure(table())).expect("runs in place");
    assert_eq!(failure(&sessions.drain()), Some(closed()));
    assert_eq!(server.connects(), 3);
}

/// Two tabs with a session each, after which the server restarts and the first tab finds out.
fn restarted_under(second: &str) -> (Server, Sessions) {
    let server = Server::default();
    let mut sessions = sessions(&server);
    sessions.run(job(1, 0, "SELECT 1")).expect("runs in place");
    sessions.run(job(2, 0, second)).expect("runs in place");
    server.restart();
    sessions.run(job(1, 1, "SELECT 2")).expect("runs in place");
    assert_eq!(ended(&sessions.drain(), 1), Some(Ok(())));
    (server, sessions)
}

/// Why the run `job` failed.
fn failure(reports: &[Report], job: u64) -> DbError {
    match ended(reports, job) {
        Some(Err(err)) => err,
        other => panic!("run {job}: {other:?}"),
    }
}

const NOT_RUN: &str = "The connection was replaced, so this was not run";

#[test]
fn a_query_asked_for_after_the_server_restarted_waits_and_runs_read_only() {
    let (server, mut sessions) = restarted_under("SELECT 1");
    sessions.run(job(2, 2, "SELECT 3")).expect("runs in place");
    let reports = sessions.drain();
    assert_eq!(ended(&reports, 2), Some(Ok(())));
    assert_eq!(healths(&reports), [Health::Reconnecting, Health::Connected]);
    assert_eq!(server.ran().last().map(String::as_str), Some("SELECT 3 (read-only)"));
}

#[test]
fn what_may_write_or_count_on_lost_settings_runs_only_when_asked_for_again() {
    for (before, sql) in [
        ("SELECT 1", "UPDATE t SET a = 1"),
        ("SELECT 1", "SELECT purge()"),
        ("SET search_path = staging", "DELETE FROM orders"),
        ("SET search_path = staging", "SELECT * FROM orders"),
        ("CREATE TEMP TABLE t (a int)", "SELECT * FROM t"),
        ("SELECT set_config('role', 'reader', false)", "SELECT 3"),
        ("BEGIN", "UPDATE t SET a = 1"),
        ("BEGIN", "SELECT 3"),
    ] {
        let (server, mut sessions) = restarted_under(before);
        sessions.run(job(2, 2, sql)).expect("runs in place");
        let reports = sessions.drain();
        let failed = failure(&reports, 2);
        assert_eq!(failed.message, NOT_RUN, "{before}; {sql}");
        let detail = failed.detail.unwrap_or_default();
        assert_eq!(detail.contains("transaction"), before == "BEGIN", "{detail}");
        assert_eq!(healths(&reports), [Health::Reconnecting, Health::Connected]);
        assert!(!server.ran().iter().any(|ran| ran.starts_with(sql)), "{before}; {sql}");
        sessions.run(told(job(2, 3, sql), &reports)).expect("runs in place");
        assert_eq!(ended(&sessions.drain(), 3), Some(Ok(())), "{sql}: asked for again");
        assert_eq!(server.ran().last().map(String::as_str), Some(sql));
    }
}

#[test]
fn a_stop_that_costs_the_connection_is_told_before_anything_runs_on_another() {
    for (before, transaction) in [("SET search_path = staging", false), ("BEGIN", true)] {
        for restarts in [false, true] {
            let server = Server::default();
            let mut sessions = sessions(&server);
            sessions.run(job(2, 0, "SELECT 1")).expect("runs in place");
            sessions.run(job(1, 0, before)).expect("runs in place");
            let stopped = job(1, 1, "SELECT 2");
            server.stop_next(Stopped::Replaced, &stopped.stop);
            sessions.run(stopped).expect("runs in place");
            let reports = sessions.drain();
            let said = reports.iter().any(|r| {
                matches!(
                    r,
                    Report::TransactionLost {
                        tab: TabId(1),
                        may_be_saved: false
                    }
                )
            });
            assert_eq!(said, transaction, "{before}");
            if restarts {
                server.restart();
                sessions.run(job(2, 9, "SELECT 1")).expect("runs in place");
                sessions.drain();
            }
            for (n, sql) in [(2, "DELETE FROM orders"), (3, "SELECT * FROM orders")] {
                sessions.run(job(1, n, sql)).expect("runs in place");
                let failed = failure(&sessions.drain(), n);
                assert_eq!(failed.message, NOT_RUN, "{before}; {sql}");
                let detail = failed.detail.unwrap_or_default();
                assert_eq!(detail.contains("transaction"), transaction, "{detail}");
            }
            assert!(!server.ran().iter().any(|ran| ran.contains("orders")));
            sessions.run(job(1, 4, "DELETE FROM orders")).expect("runs in place");
            let reports = sessions.drain();
            sessions
                .run(told(job(1, 5, "DELETE FROM orders"), &reports))
                .expect("runs in place");
            assert_eq!(ended(&sessions.drain(), 5), Some(Ok(())));
        }
    }
}

fn says_the_transaction_is_lost(reports: &[Report]) -> bool {
    reports.iter().any(|r| {
        matches!(
            r,
            Report::TransactionLost {
                tab: TabId(1),
                may_be_saved: false
            }
        )
    })
}

#[test]
fn a_stopped_statement_that_fails_by_itself_still_tells_of_its_lost_transaction() {
    let server = Server::default();
    let mut sessions = sessions(&server);
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    sessions.drain();
    let stopped = job(1, 1, "INSERT INTO orders VALUES (1)");
    server.stop_next(Stopped::Failed, &stopped.stop);
    sessions.run(stopped).expect("runs in place");
    let reports = sessions.drain();
    assert_eq!(failure(&reports, 1).message, "duplicate key");
    assert!(says_the_transaction_is_lost(&reports));
    assert!(healths(&reports).is_empty(), "a stop is not a drop: {reports:?}");
    sessions.run(job(1, 2, "DELETE FROM orders")).expect("runs in place");
    let failed = failure(&sessions.drain(), 2);
    assert_eq!(failed.message, NOT_RUN);
    assert!(failed.detail.is_some_and(|detail| detail.contains("rolled back")));
}

/// Whether the tab heard that its transaction can have been saved.
fn says_it_can_have_been_saved(reports: &[Report]) -> bool {
    reports.iter().any(|r| {
        matches!(
            r,
            Report::TransactionLost {
                tab: TabId(1),
                may_be_saved: true
            }
        )
    })
}

#[test]
fn a_stopped_commit_without_an_answer_can_have_been_saved_and_the_next_run_says_so() {
    for (script, in_doubt) in [
        ("COMMIT", true),
        ("END", true),
        ("INSERT INTO orders VALUES (1)", false),
        ("ROLLBACK", false),
    ] {
        let server = Server::default();
        let mut sessions = sessions(&server);
        sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
        sessions.drain();
        let stopped = job(1, 1, script);
        server.stop_next(Stopped::Replaced, &stopped.stop);
        sessions.run(stopped).expect("runs in place");
        let reports = sessions.drain();
        assert_eq!(says_it_can_have_been_saved(&reports), in_doubt, "{script}");
        assert_eq!(says_the_transaction_is_lost(&reports), !in_doubt, "{script}");
        sessions.run(job(1, 2, "DELETE FROM orders")).expect("runs in place");
        let failed = failure(&sessions.drain(), 2);
        assert_eq!(failed.message, NOT_RUN);
        let detail = failed.detail.unwrap_or_default();
        assert_eq!(detail.contains("saved or not"), in_doubt, "{detail}");
        assert_eq!(detail.contains("rolled back"), !in_doubt, "{detail}");
    }
}

#[test]
fn a_commit_whose_connection_drops_can_have_been_saved() {
    let server = Server::default();
    let mut sessions = sessions(&server);
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    sessions.drain();
    server.drop_next(1);
    sessions.run(job(1, 1, "COMMIT")).expect("runs in place");
    let hint = failure(&sessions.drain(), 1).hint.unwrap_or_default();
    assert!(hint.contains("saved or not") && hint.contains("Look before"), "{hint}");
    assert!(!hint.contains("rolled back"), "{hint}");
    sessions
        .run(job(1, 2, "INSERT INTO orders VALUES (1)"))
        .expect("runs in place");
    assert_eq!(server.ran(), ["BEGIN"]);
}

#[test]
fn a_connection_that_ends_as_its_run_returns_loses_only_a_transaction_that_is_open() {
    for (scripts, lost) in [(&["BEGIN"][..], true), (&["BEGIN", "COMMIT"][..], false)] {
        let server = Server::default();
        let mut sessions = sessions(&server);
        for (n, sql) in (0..).zip(scripts) {
            if n + 1 == scripts.len() as u64 {
                server.end_after_next();
            }
            sessions.run(job(1, n, sql)).expect("runs in place");
        }
        let reports = sessions.drain();
        assert_eq!(says_the_transaction_is_lost(&reports), lost, "{scripts:?}");
        sessions.run(job(1, 9, "DELETE FROM orders")).expect("runs in place");
        let failed = failure(&sessions.drain(), 9);
        assert_eq!(failed.message, NOT_RUN);
        let detail = failed.detail.unwrap_or_default();
        assert_eq!(detail.contains("transaction"), lost, "{detail}");
    }
}

#[test]
fn a_stop_that_costs_a_tab_nothing_lets_the_next_run_go_on() {
    for (before, how) in [
        ("SET search_path = staging", Stopped::Kept),
        ("SELECT 1", Stopped::Replaced),
    ] {
        let server = Server::default();
        let mut sessions = sessions(&server);
        sessions.run(job(1, 0, before)).expect("runs in place");
        let stopped = job(1, 1, "SELECT 2");
        server.stop_next(how, &stopped.stop);
        sessions.run(stopped).expect("runs in place");
        sessions.drain();
        sessions.run(job(1, 2, "DELETE FROM orders")).expect("runs in place");
        assert_eq!(ended(&sessions.drain(), 2), Some(Ok(())), "{before}, {how:?}");
        assert_eq!(server.ran(), [before, "DELETE FROM orders"]);
    }
}

#[test]
fn a_tab_that_has_not_heard_of_its_lost_transaction_is_told_before_anything_runs() {
    let (server, mut sessions) = restarted_under("BEGIN");
    let replaced = job(2, 2, "UPDATE t SET a = 1");
    sessions.run(replaced).expect("runs in place");
    sessions.drain();
    sessions.run(job(2, 3, "UPDATE t SET a = 2")).expect("runs in place");
    let reports = sessions.drain();
    let failed = failure(&reports, 3);
    assert_eq!(failed.message, NOT_RUN);
    assert!(failed.detail.is_some_and(|detail| detail.contains("rolled back")));
    assert!(!server.ran().iter().any(|ran| ran.starts_with("UPDATE")));
    sessions
        .run(told(job(2, 4, "UPDATE t SET a = 2"), &reports))
        .expect("runs in place");
    assert_eq!(ended(&sessions.drain(), 4), Some(Ok(())));
}

#[test]
fn a_lost_transaction_is_found_between_runs_and_a_live_one_is_left_alone() {
    let server = Server::default();
    let mut sessions = sessions(&server);
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    sessions.drain();
    sessions.check_transaction(TabId(1));
    assert!(sessions.drain().is_empty() && sessions.is_open(TabId(1)));
    server.restart();
    sessions.check_transaction(TabId(1));
    assert!(matches!(
        sessions.drain()[..],
        [Report::TransactionLost {
            tab: TabId(1),
            may_be_saved: false
        }]
    ));
    assert!(!sessions.is_open(TabId(1)));
    sessions.run(job(1, 1, "UPDATE t SET a = 1")).expect("runs in place");
    assert_eq!(failure(&sessions.drain(), 1).message, NOT_RUN);
}

#[test]
fn sessions_that_were_replaced_tell_the_tabs_that_had_settings_on_them() {
    let server = Server::default();
    let mut before = sessions(&server);
    before
        .run(job(1, 0, "SET search_path = staging"))
        .expect("runs in place");
    before.run(job(2, 0, "SELECT 1")).expect("runs in place");
    let after = Sessions::replacing(&before, server.source(), None, WorkspaceId(0));
    let mut sessions = Sessions::replacing(&after, server.source(), None, WorkspaceId(0));
    sessions.run(job(1, 1, "DELETE FROM orders")).expect("runs in place");
    sessions.run(job(2, 5, "DELETE FROM orders")).expect("runs in place");
    let reports = sessions.drain();
    assert_eq!(failure(&reports, 1).message, NOT_RUN);
    let answers = reports.iter().filter(|report| {
        matches!(
            report,
            Report::Run {
                tab: TabId(2),
                update: RunUpdate::Ended(Ok(())),
                ..
            }
        )
    });
    assert_eq!(answers.count(), 1);
    assert_eq!(server.ran().iter().filter(|ran| ran.starts_with("DELETE")).count(), 1);
}

#[test]
fn a_run_on_a_tab_without_a_session_waits_while_another_reconnects() {
    let server = Server::default();
    let (mut sessions, rx) = with_workers(server.source());
    sessions.run(job(1, 0, "SELECT 1")).expect("a worker starts");
    until_ended(&rx, 0, Duration::from_secs(5));
    server.restart();
    server.refuse(true);
    sessions.run(job(1, 1, "SELECT 1")).expect("a worker starts");
    let mut reports = Vec::new();
    while healths(&reports).last() != Some(&Health::Reconnecting) {
        reports.push(
            rx.recv_timeout(Duration::from_secs(5))
                .expect("the first tab reconnects"),
        );
    }
    sessions.run(job(2, 2, "SELECT 2")).expect("a worker starts");
    let asked = Instant::now();
    while server.refusals() < 2 {
        assert!(asked.elapsed() < Duration::from_secs(5), "both sessions tried");
        std::thread::sleep(Duration::from_millis(5));
    }
    server.refuse(false);
    let reports = until_ended(&rx, 2, Duration::from_secs(8));
    assert_eq!(ended(&reports, 2), Some(Ok(())), "{reports:?}");
    assert!(!healths(&reports).iter().any(|health| matches!(health, Health::Lost(_))));
    assert!(server.ran().contains(&"SELECT 2 (read-only)".to_owned()));
}

/// Waits until the session of the last job reports that it reconnects.
fn until_reconnecting(rx: &Receiver<Report>) {
    let waits = |report: &Report| {
        matches!(
            report,
            Report::Health {
                health: Health::Reconnecting,
                ..
            }
        )
    };
    while !waits(&rx.recv_timeout(Duration::from_secs(5)).expect("the tab reconnects")) {}
}

#[test]
fn a_run_that_replaces_the_only_one_waiting_takes_over_its_wait() {
    for next_tab in [1, 2] {
        let server = Server::default();
        let (mut sessions, rx) = with_workers(server.source());
        sessions.run(job(1, 0, "SELECT 1")).expect("a worker starts");
        until_ended(&rx, 0, Duration::from_secs(5));
        server.restart();
        server.refuse(true);
        let waiting = job(1, 1, "SELECT 1");
        let stop = waiting.stop.clone();
        sessions.run(waiting).expect("a worker starts");
        until_reconnecting(&rx);
        stop.request();
        until_ended(&rx, 1, Duration::from_secs(5));
        let refused = server.refusals();
        sessions.run(job(next_tab, 2, "SELECT 2")).expect("a worker starts");
        until_reconnecting(&rx);
        assert!(server.refusals() > refused, "it tried before it waited");
        server.refuse(false);
        let reports = until_ended(&rx, 2, Duration::from_secs(8));
        assert_eq!(ended(&reports, 2), Some(Ok(())), "tab {next_tab}: {reports:?}");
        assert!(server.ran().contains(&"SELECT 2 (read-only)".to_owned()));
    }
}

#[test]
fn a_run_that_can_write_does_not_take_over_a_wait() {
    let server = Server::default();
    let (mut sessions, rx) = with_workers(server.source());
    sessions.run(job(1, 0, "SELECT 1")).expect("a worker starts");
    until_ended(&rx, 0, Duration::from_secs(5));
    server.restart();
    server.refuse(true);
    let waiting = job(1, 1, "SELECT 1");
    let stop = waiting.stop.clone();
    sessions.run(waiting).expect("a worker starts");
    until_reconnecting(&rx);
    stop.request();
    sessions.run(job(1, 2, "DELETE FROM a")).expect("a worker starts");
    let reports = until_ended(&rx, 2, Duration::from_secs(5));
    assert!(matches!(ended(&reports, 2), Some(Err(_))), "{reports:?}");
    server.refuse(false);
    assert!(!server.ran().iter().any(|sql| sql.starts_with("DELETE")));
}

#[test]
fn a_query_whose_connection_drops_in_a_transaction_is_not_repeated() {
    let server = Server::default();
    let mut sessions = sessions(&server);
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    server.drop_next(1);
    sessions.run(job(1, 1, "SELECT 1")).expect("runs in place");
    let failed = failure(&sessions.drain(), 1);
    assert_eq!(failed.message, closed().message);
    assert!(failed.hint.is_some_and(|hint| hint.contains("rolled back")));
    assert_eq!(server.ran(), ["BEGIN"]);
}

#[test]
fn stopping_a_run_that_waits_for_the_connection_ends_it_unrun() {
    let (server, mut sessions) = restarted_under("SELECT 1");
    server.refuse(true);
    let waiting = job(2, 2, "SELECT 3");
    let stop = waiting.stop.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        stop.request();
    });
    let asked = Instant::now();
    sessions.run(waiting).expect("runs in place");
    assert!(asked.elapsed() < Duration::from_secs(1), "it waited on after the stop");
    stopper.join().expect("the stopper ran");
    let reports = sessions.drain();
    assert!(matches!(ended(&reports, 2), Some(Err(_))), "{reports:?}");
    assert!(!server.ran().iter().any(|sql| sql.starts_with("SELECT 3")));
}
