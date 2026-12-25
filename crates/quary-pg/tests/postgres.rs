//! The driver against a real server, through the core traits only. Ignored by default and
//! skipped when the fixture server is absent:
//! `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

use std::time::{Duration, Instant};

use quary_core::connection::{Password, format_connection_url, parse_connection_url};
use quary_core::dialect::Dialect;
use quary_core::driver::{
    Cancel, ConnectionTarget, Disconnected, Driver, Event, Finish, OnDisconnected, RunOptions, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::type_class::TypeClass;
use quary_pg::PgDriver;
use quary_testkit::conformance::HOSTILE_TEXT;
use quary_testkit::tls::with_options;

fn session() -> Option<Box<dyn Session>> {
    quary_testkit::pg()
}

fn dialect() -> &'static dyn Dialect {
    PgDriver.dialect()
}

struct Outcome {
    columns: Vec<Column>,
    rows: Vec<Row>,
    batches: usize,
    finishes: Vec<Finish>,
}

fn run_with(session: &mut dyn Session, sql: &str, options: &RunOptions) -> Result<Outcome, DbError> {
    let mut outcome = Outcome {
        columns: Vec::new(),
        rows: Vec::new(),
        batches: 0,
        finishes: Vec::new(),
    };
    session.run(sql, options, &mut |event| match event {
        Event::Begin(columns) => outcome.columns = columns,
        Event::Rows(rows) => {
            outcome.batches += 1;
            outcome.rows.extend(rows);
        }
        Event::Notice(_) | Event::Statement(_) | Event::Failed(_) | Event::Transaction(_) => {}
        Event::Finished(finish) => outcome.finishes.push(finish),
    })?;
    Ok(outcome)
}

fn run(session: &mut dyn Session, sql: &str) -> Outcome {
    match run_with(session, sql, &RunOptions::default()) {
        Ok(outcome) => outcome,
        Err(err) => panic!("{sql} failed: {err}"),
    }
}

fn single(session: &mut dyn Session, sql: &str) -> Option<String> {
    run(session, sql).rows[0][0].as_deref().map(str::to_owned)
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_server_describes_itself_and_lists_its_databases() {
    let Some(mut session) = session() else { return };
    let info = session.server_info().expect("server info");
    assert_eq!(
        Some(info.database.clone()),
        single(&mut *session, "SELECT current_database()")
    );
    assert!(
        info.version.chars().next().is_some_and(|c| c.is_ascii_digit()),
        "{}",
        info.version
    );
    let databases = session.databases().expect("databases");
    assert!(databases.contains(&info.database));
    assert!(!databases.iter().any(|d| d == "template0"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_query_streams_in_batches_and_reports_each_column_type() {
    let Some(mut session) = session() else { return };
    let options = RunOptions {
        first_batch: 10,
        batch: 100,
        row_cap: None,
        ..RunOptions::default()
    };
    let outcome = run_with(
        &mut *session,
        "SELECT n::int4 AS id, n::numeric / 3 AS ratio, 'row ' || n AS label, n % 2 = 0 AS even, \
                now() AS at, '{\"a\": 1}'::jsonb AS doc, '\\x6869'::bytea AS raw, \
                '6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c'::uuid AS key, ARRAY[n, n] AS pair, \
                point(1, 2) AS place, NULL::text AS nothing \
         FROM generate_series(1, 250) AS n;",
        &options,
    )
    .expect("the query runs");
    assert_eq!(outcome.rows.len(), 250);
    assert_eq!(outcome.batches, 4);
    assert!(matches!(outcome.finishes[..], [Finish::Done(_)]));
    let classes: Vec<(&str, TypeClass)> = outcome.columns.iter().map(|c| (c.ty.as_str(), c.class)).collect();
    assert_eq!(
        classes,
        [
            ("int4", TypeClass::Number),
            ("numeric", TypeClass::Number),
            ("text", TypeClass::Text),
            ("bool", TypeClass::Bool),
            ("timestamptz", TypeClass::DateTime),
            ("jsonb", TypeClass::Json),
            ("bytea", TypeClass::Binary),
            ("uuid", TypeClass::Uuid),
            ("_int4", TypeClass::Array),
            ("point", TypeClass::Other),
            ("text", TypeClass::Text),
        ]
    );
    let first = &outcome.rows[0];
    assert_eq!(first[0].as_deref(), Some("1"));
    assert_eq!(first[3].as_deref(), Some("f"));
    assert_eq!(first[6].as_deref(), Some("\\x6869"));
    assert_eq!(first[8].as_deref(), Some("{1,1}"));
    assert_eq!(first[10], None);
}

#[test]
#[ignore = "needs a Postgres server"]
fn enums_and_domains_are_classified_by_kind() {
    let Some(mut session) = session() else { return };
    run(
        &mut *session,
        "DROP TYPE IF EXISTS quary_it_mood CASCADE; DROP DOMAIN IF EXISTS quary_it_quantity CASCADE; \
         CREATE TYPE quary_it_mood AS ENUM ('sad', 'happy'); CREATE DOMAIN quary_it_quantity AS int4",
    );
    let outcome = run(
        &mut *session,
        "SELECT 'happy'::quary_it_mood, 3::quary_it_quantity, ARRAY['sad']::quary_it_mood[]",
    );
    let classes: Vec<TypeClass> = outcome.columns.iter().map(|c| c.class).collect();
    assert_eq!(classes, [TypeClass::Enum, TypeClass::Number, TypeClass::Array]);
    assert_eq!(outcome.columns[0].ty, "quary_it_mood");
    run(
        &mut *session,
        "DROP TYPE quary_it_mood CASCADE; DROP DOMAIN quary_it_quantity CASCADE",
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn statements_without_rows_report_what_they_changed() {
    let Some(mut session) = session() else { return };
    run(&mut *session, "CREATE TEMP TABLE quary_it_changes (id int)");
    let inserted = run(
        &mut *session,
        "INSERT INTO quary_it_changes SELECT generate_series(1, 7)",
    );
    assert!(matches!(inserted.finishes[..], [Finish::Changed(7, _)]));
    assert!(inserted.columns.is_empty());
    let script = run(
        &mut *session,
        "DELETE FROM quary_it_changes WHERE id > 5; SELECT id FROM quary_it_changes",
    );
    assert_eq!(script.rows.len(), 5);
    assert_eq!(script.columns[0].class, TypeClass::Other);
    assert!(matches!(script.finishes[..], [Finish::Done(_)]));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_with_query_that_changes_data_runs_without_a_cursor() {
    let Some(mut session) = session() else { return };
    run(&mut *session, "CREATE TEMP TABLE quary_it_cte (id int)");
    let added = run(
        &mut *session,
        "WITH added AS (INSERT INTO quary_it_cte VALUES (1), (2) RETURNING id) SELECT id FROM added",
    );
    assert_eq!(added.rows.len(), 2);
    assert!(matches!(added.finishes[..], [Finish::Done(_)]));
    assert_eq!(
        single(&mut *session, "SELECT count(*) FROM quary_it_cte").as_deref(),
        Some("2")
    );
}

/// Runs `test` against a table and a sequence of its own, permanent because Postgres lets a
/// read-only transaction lock and draw from temporary ones, and drops them after.
fn with_permanent_objects(session: &mut dyn Session, name: &str, test: impl FnOnce(&mut dyn Session, &str, &str)) {
    let (table, sequence) = (format!("quary_it_{name}_t"), format!("quary_it_{name}_s"));
    run(
        session,
        &format!("DROP TABLE IF EXISTS {table}; DROP SEQUENCE IF EXISTS {sequence}"),
    );
    run(
        session,
        &format!("CREATE TABLE {table} (id int); CREATE SEQUENCE {sequence}"),
    );
    run(session, &format!("INSERT INTO {table} VALUES (1), (2), (3)"));
    test(session, &table, &sequence);
    run(session, &format!("DROP TABLE {table}; DROP SEQUENCE {sequence}"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_query_that_locks_rows_runs_and_commits() {
    let Some(mut session) = session() else { return };
    with_permanent_objects(&mut *session, "lock", |session, table, _| {
        for sql in [
            format!("SELECT id FROM {table} ORDER BY id FOR UPDATE"),
            format!("SELECT id FROM {table} FOR SHARE"),
        ] {
            let locked = run(session, &sql);
            assert_eq!(locked.rows.len(), 3, "{sql}");
            assert!(matches!(locked.finishes[..], [Finish::Done(_)]), "{sql}");
        }
    });
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_query_calling_nextval_advances_the_sequence_for_good() {
    let Some(mut session) = session() else { return };
    with_permanent_objects(&mut *session, "nextval", |session, _, sequence| {
        let drawn = run(
            session,
            &format!("SELECT nextval('{sequence}') FROM generate_series(1, 3)"),
        );
        assert_eq!(drawn.rows.len(), 3);
        assert!(matches!(drawn.finishes[..], [Finish::Done(_)]));
        assert_eq!(
            single(session, &format!("SELECT nextval('{sequence}')")).as_deref(),
            Some("4")
        );
    });
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_repeated_run_is_read_only_and_cannot_change_data() {
    let Some(mut session) = session() else { return };
    with_permanent_objects(&mut *session, "repeat", |session, _, sequence| {
        let options = RunOptions {
            read_only: true,
            ..RunOptions::default()
        };
        let refused = run_with(session, &format!("SELECT nextval('{sequence}')"), &options);
        assert!(refused.is_err_and(|err| err.is_read_only_refusal()));
        let not_a_query = run_with(session, &format!("DROP SEQUENCE {sequence}"), &options);
        assert!(not_a_query.is_err(), "only a query runs in a transaction of its own");
        assert_eq!(
            single(session, &format!("SELECT nextval('{sequence}')")).as_deref(),
            Some("1")
        );
    });
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_setting_a_page_changes_does_not_outlive_it() {
    let Some(mut session) = session() else { return };
    let session = &mut *session;
    let options = RunOptions {
        read_only: true,
        leaves_no_settings: true,
        ..RunOptions::default()
    };
    let before = single(session, "SHOW statement_timeout");
    let page = "SELECT 1 WHERE set_config('statement_timeout', '77s', false) IS NOT NULL";
    assert_eq!(
        run_with(session, page, &options).map(|page| page.rows.len()).ok(),
        Some(1)
    );
    assert_eq!(single(session, "SHOW statement_timeout"), before);
    run(session, "BEGIN");
    assert!(
        run_with(session, "SELECT 1", &options).is_err(),
        "it cannot be read-only in there"
    );
    run(session, "ROLLBACK");
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_row_cap_stops_reading_a_result_set_and_says_so() {
    let Some(mut session) = session() else { return };
    let options = RunOptions {
        first_batch: 10,
        batch: 100,
        row_cap: Some(250),
        ..RunOptions::default()
    };
    for sql in [
        "SELECT generate_series(1, 1000)",
        "SELECT 1; SELECT generate_series(1, 1000)",
    ] {
        let capped = run_with(&mut *session, sql, &options).expect("the query runs");
        assert_eq!(capped.rows.len(), 250, "{sql}");
        assert!(matches!(capped.finishes[..], [Finish::Capped(_)]), "{sql}");
    }
    let exact = run_with(&mut *session, "SELECT generate_series(1, 250)", &options).expect("the query runs");
    assert_eq!(exact.rows.len(), 250);
    assert!(matches!(exact.finishes[..], [Finish::Done(_)]));
    assert_eq!(run(&mut *session, "SELECT generate_series(1, 30)").rows.len(), 30);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_failure_carries_the_servers_message_code_and_position() {
    let Some(mut session) = session() else { return };
    let missing = run_with(
        &mut *session,
        "SELECT * FROM quary_no_such_table",
        &RunOptions::default(),
    )
    .err()
    .expect("the relation does not exist");
    assert_eq!(missing.message, "relation \"quary_no_such_table\" does not exist");
    assert_eq!(missing.sqlstate.as_deref(), Some("42P01"));
    assert_eq!(missing.position, Some(15));
    let hinted = run_with(
        &mut *session,
        "DROP TABLE pg_catalog.quary_nope, x.y.z.w",
        &RunOptions::default(),
    )
    .err()
    .expect("the statement is invalid");
    assert!(hinted.sqlstate.is_some());
    let halfway = run_with(
        &mut *session,
        "SELECT 1 / (3 - n) FROM generate_series(1, 5) AS n",
        &RunOptions::default(),
    )
    .err()
    .expect("the third row divides by zero");
    assert_eq!(halfway.sqlstate.as_deref(), Some("22012"));
    assert!(
        single(&mut *session, "SELECT 1").is_some(),
        "the session survives a failed run"
    );
}

#[test]
fn an_unreachable_server_is_an_error_not_a_panic() {
    let refused = PgDriver.connect(&ConnectionTarget::new("postgres://nobody@127.0.0.1:1/none"));
    assert!(refused.is_err_and(|err| !err.message.is_empty()));
}

#[test]
#[ignore = "needs a Postgres server"]
fn cancelling_stops_a_streaming_query_at_the_next_fetch() {
    let Some(mut session) = session() else { return };
    let canceller = session.canceller();
    let options = RunOptions {
        first_batch: 10,
        batch: 10,
        row_cap: None,
        ..RunOptions::default()
    };
    let mut rows = 0;
    let mut finishes = Vec::new();
    let mut transaction = None;
    session
        .run(
            "SELECT generate_series(1, 100000)",
            &options,
            &mut |event| match event {
                Event::Rows(batch) => {
                    rows += batch.len();
                    canceller.cancel();
                }
                Event::Finished(finish) => finishes.push(finish),
                Event::Transaction(now) => transaction = Some(now),
                _ => {}
            },
        )
        .expect("a cancelled run is not a failure");
    assert_eq!(rows, 10);
    assert_eq!(transaction, Some(Transaction::Idle));
    assert_eq!(finishes, [Finish::Cancelled]);
    assert_eq!(run(&mut *session, "SELECT generate_series(1, 30)").rows.len(), 30);
}

fn cancelled_within_a_second(sql: &str) {
    let Some(mut session) = session() else { return };
    let canceller = session.canceller();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
        Instant::now()
    });
    let outcome = run_with(&mut *session, sql, &RunOptions::default());
    let returned = Instant::now();
    let Ok(cancelled) = stopper.join() else {
        panic!("the stopping thread panicked")
    };
    assert!(returned.duration_since(cancelled) < Duration::from_secs(1), "{sql}");
    match outcome {
        Ok(outcome) => assert_eq!(outcome.finishes, [Finish::Cancelled], "{sql}"),
        Err(err) => panic!("a cancelled run is not a failure: {err}"),
    }
    assert_eq!(
        single(&mut *session, "SELECT 'still open'").as_deref(),
        Some("still open")
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn cancelling_stops_a_long_script_on_the_server() {
    cancelled_within_a_second("SELECT pg_sleep(30); SELECT 1");
}

const BACKEND: &str = "SELECT pg_backend_pid()";

#[test]
#[ignore = "needs a Postgres server"]
fn cancelling_inside_a_transaction_fails_it_on_the_same_connection() {
    let Some(mut session) = session() else { return };
    let backend = single(&mut *session, BACKEND);
    run(&mut *session, "BEGIN");
    let canceller = session.canceller();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
    });
    let sleeping = run(&mut *session, "SELECT pg_sleep(30)");
    stopper.join().expect("the stopping thread does not panic");
    assert_eq!(sleeping.finishes, [Finish::Cancelled]);
    assert_eq!(session.transaction_state(), Transaction::Failed);
    let ended = run(&mut *session, "COMMIT");
    assert!(
        matches!(ended.finishes[..], [Finish::RolledBack(_)]),
        "{:?}",
        ended.finishes
    );
    assert_eq!(single(&mut *session, BACKEND), backend);
}

/// Runs `sql` while another thread does `meanwhile` with the session's canceller after 300 ms.
fn run_during(
    session: &mut dyn Session,
    sql: &str,
    meanwhile: fn(&dyn Cancel),
    sink: &mut dyn FnMut(Event),
) -> Result<(), DbError> {
    let canceller = session.canceller();
    let other = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        meanwhile(&*canceller);
    });
    let ran = session.run(sql, &RunOptions::default(), sink);
    assert!(other.join().is_ok(), "the other thread does not panic");
    ran
}

#[test]
#[ignore = "needs a Postgres server"]
fn disconnecting_ends_the_backend_that_holds_the_transaction_while_it_runs() {
    let (Some(mut held), Some(mut other)) = (session(), session()) else {
        return;
    };
    let backend = single(&mut *held, BACKEND).expect("a pid");
    run(&mut *held, "BEGIN");
    let started = Instant::now();
    let _ = run_during(
        &mut *held,
        "SELECT pg_sleep(30)",
        |canceller| canceller.disconnect(OnDisconnected::new(|_| {})),
        &mut |_| {},
    );
    assert!(held.is_closed());
    assert!(started.elapsed() < Duration::from_secs(5));
    std::thread::sleep(Duration::from_millis(200));
    let left = format!("SELECT count(*) FROM pg_stat_activity WHERE pid = {backend}");
    assert_eq!(single(&mut *other, &left).as_deref(), Some("0"));
}

/// Nobody asked yet which backend holds the transaction, so only the cancel request reaches it.
#[test]
#[ignore = "needs a Postgres server"]
fn disconnecting_while_the_first_statement_of_a_transaction_waits_for_a_lock_ends_it() {
    let (Some(mut held), Some(mut other)) = (session(), session()) else {
        return;
    };
    let backend = single(&mut *held, BACKEND).expect("a pid");
    run_each(
        &mut *other,
        &[
            "DROP TABLE IF EXISTS quary_it_locked",
            "CREATE TABLE quary_it_locked (id int)",
            "BEGIN",
            "LOCK TABLE quary_it_locked",
        ],
    );
    run(&mut *held, "BEGIN");
    let started = Instant::now();
    let _ = run_during(
        &mut *held,
        "LOCK TABLE quary_it_locked",
        |canceller| canceller.disconnect(OnDisconnected::new(|_| {})),
        &mut |_| {},
    );
    assert!(held.is_closed());
    assert!(started.elapsed() < Duration::from_secs(5));
    std::thread::sleep(Duration::from_millis(200));
    run_each(&mut *other, &["COMMIT", "DROP TABLE quary_it_locked"]);
    let left = format!("SELECT count(*) FROM pg_stat_activity WHERE pid = {backend}");
    assert_eq!(single(&mut *other, &left).as_deref(), Some("0"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_session_disconnected_between_runs_has_ended_and_runs_nothing_more() {
    let Some(mut session) = session() else { return };
    run(&mut *session, "BEGIN");
    let (tx, rx) = std::sync::mpsc::channel();
    session.canceller().disconnect(OnDisconnected::new(move |what| {
        let _ = tx.send(what);
    }));
    assert_eq!(rx.try_recv(), Ok(Disconnected::Ended));
    let refused = run(&mut *session, "SELECT 1");
    assert_eq!((refused.finishes, refused.batches), (vec![Finish::Cancelled], 0));
    assert!(session.is_closed());
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_commit_that_is_stopped_says_that_the_server_rolled_back() {
    let Some(mut session) = session() else { return };
    for sql in [
        "CREATE TEMP TABLE orders (id int)",
        "CREATE FUNCTION pg_temp.slowly() RETURNS trigger LANGUAGE plpgsql \
            AS $$ BEGIN PERFORM pg_sleep(30); RETURN NULL; END $$",
        "CREATE CONSTRAINT TRIGGER slowly AFTER INSERT ON orders DEFERRABLE INITIALLY DEFERRED \
            FOR EACH ROW EXECUTE FUNCTION pg_temp.slowly()",
        "BEGIN",
        "INSERT INTO orders VALUES (1)",
    ] {
        run(&mut *session, sql);
    }
    let mut events = Vec::new();
    run_during(&mut *session, "COMMIT", |canceller| canceller.cancel(), &mut |event| {
        events.push(event)
    })
    .expect("a cancelled commit is not a failure");
    assert_eq!(events.last(), Some(&Event::Finished(Finish::Cancelled)));
    assert!(events.contains(&Event::Transaction(Transaction::Idle)), "{events:?}");
    let said = |event: &Event| matches!(event, Event::Notice(notice) if notice.contains("rolled the transaction back"));
    assert!(events.iter().any(said), "{events:?}");
    assert_eq!(
        single(&mut *session, "SELECT count(*) FROM orders").as_deref(),
        Some("0")
    );
}

/// Runs each of `script` on its own, as a script or a user going line by line does.
fn run_each(session: &mut dyn Session, script: &[&str]) {
    for sql in script {
        run(session, sql);
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_transaction_takes_its_settings_statement_by_statement_before_its_first_query() {
    let Some(mut session) = session() else { return };
    let settings = [
        "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        "SET TRANSACTION READ ONLY",
        "SET TRANSACTION DEFERRABLE",
    ];
    for begin in ["BEGIN", "COMMIT AND CHAIN", "ROLLBACK AND CHAIN"] {
        run(&mut *session, begin);
        assert_eq!(session.transaction_state(), Transaction::Open, "{begin}");
        run_each(&mut *session, &settings);
        assert_eq!(session.transaction_state(), Transaction::Open, "{begin}");
        let set = "SELECT concat_ws(' ', current_setting('transaction_isolation'), \
            current_setting('transaction_read_only'), current_setting('transaction_deferrable'))";
        assert_eq!(
            single(&mut *session, set).as_deref(),
            Some("serializable on on"),
            "{begin}"
        );
        run(&mut *session, "SELECT 1");
    }
    run(&mut *session, "ROLLBACK");
    assert_eq!(session.transaction_state(), Transaction::Idle);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_transaction_can_import_the_snapshot_of_another() {
    let (Some(mut session), Some(mut other)) = (session(), session()) else {
        return;
    };
    run(&mut *other, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    let snapshot = single(&mut *other, "SELECT pg_export_snapshot()").expect("a snapshot");
    let import = format!("SET TRANSACTION SNAPSHOT '{snapshot}'");
    run_each(
        &mut *session,
        &[
            "BEGIN",
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            &import,
            "ROLLBACK",
        ],
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_repeatable_read_transaction_sees_what_was_committed_before_its_first_query() {
    let (Some(mut session), Some(mut other)) = (session(), session()) else {
        return;
    };
    run_each(
        &mut *session,
        &[
            "CREATE TEMP TABLE orders (id int)",
            "BEGIN ISOLATION LEVEL REPEATABLE READ",
            "LOCK TABLE orders",
        ],
    );
    let committed = single(&mut *other, "SELECT pg_current_xact_id()").expect("a transaction id");
    let sees = format!("SELECT pg_visible_in_snapshot('{committed}', pg_current_snapshot())");
    assert_eq!(single(&mut *session, &sees).as_deref(), Some("t"));
    run(&mut *session, "ROLLBACK");
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_transaction_is_followed_through_savepoints_failures_and_its_end_without_a_word() {
    let Some(mut session) = session() else { return };
    let mut notices = Vec::new();
    for (sql, left) in [
        ("SET search_path = public", Transaction::Idle),
        ("BEGIN", Transaction::Open),
        ("SAVEPOINT a", Transaction::Open),
        ("SELECT 1 / 0", Transaction::Failed),
        ("ROLLBACK TO SAVEPOINT a", Transaction::Open),
        ("SELECT 1 / 0", Transaction::Failed),
        ("COMMIT AND CHAIN", Transaction::Open),
        ("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE", Transaction::Open),
        ("SET no_such_setting = 1", Transaction::Failed),
        ("ROLLBACK", Transaction::Idle),
        ("SHOW search_path", Transaction::Idle),
    ] {
        let ran = session.run(sql, &RunOptions::default(), &mut |event| {
            if let Event::Notice(notice) = event {
                notices.push(notice);
            }
        });
        assert_eq!(ran.is_err(), left == Transaction::Failed, "{sql}: {ran:?}");
        assert_eq!(session.transaction_state(), left, "{sql}");
    }
    assert!(notices.is_empty(), "{notices:?}");
}

#[test]
#[ignore = "needs a Postgres server"]
fn preparing_a_failed_transaction_says_that_the_server_rolled_it_back() {
    let Some(mut session) = session() else { return };
    run(&mut *session, "BEGIN");
    assert!(run_with(&mut *session, "SELECT 1 / 0", &RunOptions::default()).is_err());
    let ended = run(&mut *session, "PREPARE TRANSACTION 'quary_it_failed'");
    assert!(
        matches!(ended.finishes[..], [Finish::RolledBack(_)]),
        "{:?}",
        ended.finishes
    );
    assert_eq!(session.transaction_state(), Transaction::Idle);
}

/// The query stops at its next fetch, so the cancel request usually finds it already closed.
#[test]
#[ignore = "needs a Postgres server"]
fn a_cancel_that_comes_after_its_query_ended_leaves_the_open_transaction_alone() {
    let Some(mut session) = session() else { return };
    let backend = single(&mut *session, BACKEND);
    let options = RunOptions {
        first_batch: 10,
        batch: 10,
        ..RunOptions::default()
    };
    let mut survived = 0;
    for _ in 0..5 {
        run(&mut *session, "BEGIN");
        let canceller = session.canceller();
        session
            .run("SELECT generate_series(1, 1000)", &options, &mut |event| {
                if matches!(event, Event::Rows(_)) {
                    canceller.cancel();
                }
            })
            .expect("a cancelled run is not a failure");
        assert_ne!(session.transaction_state(), Transaction::Idle);
        if session.transaction_state() == Transaction::Open {
            survived += 1;
            let after = single(&mut *session, "SELECT 'reached' FROM pg_sleep(0.3)");
            assert_eq!(after.as_deref(), Some("reached"));
        }
        run(&mut *session, "ROLLBACK");
        assert_eq!(single(&mut *session, BACKEND), backend);
    }
    assert!(survived > 0, "every cancel landed on the query, so nothing was tested");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_cancel_while_idle_does_not_reach_the_next_run() {
    let Some(mut session) = session() else { return };
    let canceller = session.canceller();
    canceller.cancel();
    std::thread::sleep(Duration::from_millis(200));
    let streamed = run(
        &mut *session,
        "SELECT n FROM generate_series(1, 30) AS n, pg_sleep(0.3)",
    );
    assert_eq!(streamed.rows.len(), 30);
    assert!(matches!(streamed.finishes[..], [Finish::Done(_)]));
    canceller.cancel();
    std::thread::sleep(Duration::from_millis(200));
    let executed = run(&mut *session, "SELECT pg_sleep(0.3); SELECT 2");
    assert!(matches!(executed.finishes[..], [Finish::Done(_)]));
}

#[test]
#[ignore = "needs a Postgres server"]
fn literals_read_back_as_the_value_they_were_written_from() {
    let Some(mut session) = session() else { return };
    let d = dialect();
    for conforming in quary_testkit::pg_string_settings(&mut *session) {
        run(
            &mut *session,
            &format!("SET standard_conforming_strings = {conforming}"),
        );
        for value in HOSTILE_TEXT {
            let sql = format!("SELECT {}::text", d.literal(Some(value), TypeClass::Text));
            assert_eq!(
                single(&mut *session, &sql).as_deref(),
                Some(value),
                "{conforming}: {sql}"
            );
        }
        let typed = [
            ("-12.50", TypeClass::Number, "numeric"),
            ("1e-07", TypeClass::Number, "float8"),
            ("NaN", TypeClass::Number, "float8"),
            ("t", TypeClass::Bool, "bool"),
            ("f", TypeClass::Bool, "bool"),
            ("{\"a\": \"it's \\\\ here\"}", TypeClass::Json, "jsonb"),
            ("\\x6869", TypeClass::Binary, "bytea"),
            ("6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c", TypeClass::Uuid, "uuid"),
            ("{a,\"b c\",\"d\\\\e\"}", TypeClass::Array, "text[]"),
            ("2026-01-02", TypeClass::DateTime, "date"),
        ];
        for (value, class, ty) in typed {
            let sql = format!("SELECT ({})::{ty}", d.literal(Some(value), class));
            assert_eq!(
                single(&mut *session, &sql).as_deref(),
                Some(value),
                "{conforming}: {sql}"
            );
        }
        assert_eq!(
            single(
                &mut *session,
                &format!("SELECT {}::text", d.literal(None, TypeClass::Text))
            ),
            None
        );
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn paging_and_placeholders_are_accepted_by_the_server() {
    let Some(mut session) = session() else { return };
    let d = dialect();
    let page = run(
        &mut *session,
        &format!(
            "SELECT n FROM generate_series(1, 50) AS n ORDER BY n {}",
            d.limit_offset(5, 20)
        ),
    );
    let values: Vec<Option<&str>> = page.rows.iter().map(|r| r[0].as_deref()).collect();
    assert_eq!(values, [Some("21"), Some("22"), Some("23"), Some("24"), Some("25")]);
    run(
        &mut *session,
        &format!(
            "PREPARE quary_it_plan (int, int) AS SELECT {} + {}; DEALLOCATE quary_it_plan",
            d.placeholder(1),
            d.placeholder(2)
        ),
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_terminated_backend_closes_the_session() {
    let (Some(mut victim), Some(mut killer)) = (session(), session()) else {
        return;
    };
    let pid = single(&mut *victim, "SELECT pg_backend_pid()").expect("a pid");
    assert!(!victim.is_closed());
    run(&mut *killer, &format!("SELECT pg_terminate_backend({pid})"));
    std::thread::sleep(Duration::from_millis(100));
    assert!(run_with(&mut *victim, "SELECT 1", &RunOptions::default()).is_err());
    assert!(victim.is_closed());
}

/// Runs `sql` and stops it once it is under way, then tells whether its connection was given up.
fn stopped(session: &mut dyn Session, sql: &str) -> bool {
    let canceller = session.canceller();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        canceller.cancel();
    });
    let outcome = run_with(session, sql, &RunOptions::default());
    assert!(stopper.join().is_ok(), "the stopping thread panicked");
    assert!(outcome.is_ok_and(|o| o.finishes == [Finish::Cancelled]), "{sql}");
    session.is_closed()
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_stopped_run_keeps_its_connection_and_settings_when_the_server_answers() {
    let Some(mut session) = session() else { return };
    let backend = single(&mut *session, "SELECT pg_backend_pid()");
    run(&mut *session, "SET search_path = staging");
    for sql in ["SELECT pg_sleep(30)", "DO 'BEGIN PERFORM pg_sleep(30); END'"] {
        assert!(!stopped(&mut *session, sql), "{sql}");
        assert_eq!(single(&mut *session, "SELECT pg_backend_pid()"), backend, "{sql}");
        assert_eq!(single(&mut *session, "SHOW search_path").as_deref(), Some("staging"));
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_stopped_run_gives_its_connection_up_when_a_request_may_still_come() {
    let Some(mut session) = session() else { return };
    let backend = single(&mut *session, "SELECT pg_backend_pid()");
    run(&mut *session, "SET statement_timeout = '1min'");
    assert!(stopped(&mut *session, "SELECT pg_sleep(30)"));
    assert_ne!(single(&mut *session, "SELECT pg_backend_pid()"), backend);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_dropped_session_leaves_no_connection_on_the_server() {
    let (Some(url), Some(mut watch)) = (quary_testkit::pg_url(), session()) else {
        return;
    };
    let target = ConnectionTarget::new(with_options(&url, "application_name=quary_dropped_session"));
    let dropped = PgDriver.connect(&target).expect("the test server answers");
    let mut open_within_5_s = |expected: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let open = single(
                &mut *watch,
                "SELECT count(*) FROM pg_stat_activity WHERE application_name = 'quary_dropped_session'",
            );
            if open.as_deref() == Some(expected) || Instant::now() > deadline {
                return open;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    assert_eq!(open_within_5_s("1").as_deref(), Some("1"));
    drop(dropped);
    assert_eq!(open_within_5_s("0").as_deref(), Some("0"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_password_the_server_asks_for_and_did_not_get_is_told_from_a_wrong_one() {
    let Some(url) = quary_testkit::pg_url() else { return };
    let config = parse_connection_url(&url)
        .expect("the test server's URL is valid")
        .config;
    let refusal = |password: Option<Password>| {
        let target = ConnectionTarget::new(format_connection_url(&config, password.as_ref()));
        PgDriver.connect(&target).err().expect("the server asks for a password")
    };
    assert!(refusal(None).is_password_not_sent());
    let wrong = refusal(Some(Password::new("generated-wrong-password")));
    assert!(!wrong.is_password_not_sent());
    assert_eq!(wrong.sqlstate.as_deref(), Some("28P01"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_cancel_for_one_run_never_reaches_the_runs_after_it() {
    let Some(mut session) = session() else { return };
    let rounds = 240;
    let mut cancelled = 0;
    let mut failures = Vec::new();
    for round in 0..rounds {
        let canceller = session.canceller();
        let delay = Duration::from_micros(15_000 + (round * 37 % 10_000));
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(delay);
            canceller.cancel();
        });
        let sleeping = run_with(&mut *session, "SELECT pg_sleep(0.02)", &RunOptions::default());
        if sleeping.is_ok_and(|o| o.finishes == [Finish::Cancelled]) {
            cancelled += 1;
        }
        stopper.join().expect("the stopping thread does not panic");
        for sql in ["SELECT pg_sleep(0.1)", "SELECT pg_sleep(0.01); SELECT 1"] {
            if let Err(err) = run_with(&mut *session, sql, &RunOptions::default()) {
                failures.push(format!("round {round}, {sql}: {:?} {}", err.sqlstate, err.message));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert!(cancelled > 0, "no round was cancelled, so nothing was tested");
}
