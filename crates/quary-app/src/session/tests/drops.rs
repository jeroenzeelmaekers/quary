//! What becomes of a job whose connection dropped: it repeats once at most, waits for the new
//! connection when it was never sent, and never leaves its transaction.

use quary_core::object::ObjectRef;
use quary_core::schema::SchemaCache;

use super::super::fake::Server;
use super::*;

fn sessions(server: &Server) -> Sessions {
    Sessions::new(server.source(), None, WorkspaceId(0))
}

fn closed() -> DbError {
    DbError::new("connection closed")
}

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
    let asked: [(&str, fn(&mut Sessions) -> std::io::Result<()>); 3] = [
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

#[test]
fn a_change_asked_for_after_the_server_restarted_waits_and_runs_once() {
    let (server, mut sessions) = restarted_under("SELECT 1");
    sessions.run(job(2, 2, "UPDATE t SET a = 1")).expect("runs in place");
    let reports = sessions.drain();
    assert_eq!(ended(&reports, 2), Some(Ok(())));
    assert_eq!(healths(&reports), [Health::Reconnecting, Health::Connected]);
    assert_eq!(
        server.ran(),
        ["SELECT 1", "SELECT 1", "SELECT 2 (read-only)", "UPDATE t SET a = 1"]
    );
}

#[test]
fn nothing_runs_on_a_new_connection_when_its_transaction_was_on_the_old_one() {
    for sql in ["UPDATE t SET a = 1", "SELECT 3"] {
        let (server, mut sessions) = restarted_under("BEGIN");
        sessions.run(job(2, 2, sql)).expect("runs in place");
        assert_eq!(ended(&sessions.drain(), 2), Some(Err(closed())), "{sql}");
        assert!(!server.ran().iter().any(|ran| ran.starts_with(sql)), "{sql}");
        sessions.run(job(2, 3, sql)).expect("runs in place");
        assert_eq!(ended(&sessions.drain(), 3), Some(Ok(())), "{sql}: asked for again");
    }
}

#[test]
fn a_query_whose_connection_drops_in_a_transaction_is_not_repeated() {
    let server = Server::default();
    let mut sessions = sessions(&server);
    sessions.run(job(1, 0, "BEGIN")).expect("runs in place");
    server.drop_next(1);
    sessions.run(job(1, 1, "SELECT 1")).expect("runs in place");
    assert_eq!(ended(&sessions.drain(), 1), Some(Err(closed())));
    assert_eq!(server.ran(), ["BEGIN"]);
}

#[test]
fn stopping_a_run_that_waits_for_the_connection_ends_it_unrun() {
    let (server, mut sessions) = restarted_under("SELECT 1");
    server.refuse(true);
    let waiting = job(2, 2, "UPDATE t SET a = 1");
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
    assert!(!server.ran().iter().any(|sql| sql.starts_with("UPDATE")));
}
