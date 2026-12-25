//! A SQL file run against a real server: rows sent with `COPY`, the line of an error, a cancel, and
//! what a single transaction leaves behind. Ignored by default and skipped when the fixture server
//! is absent: `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

#![allow(clippy::expect_used)]

use std::cell::Cell;
use std::io::Read;
use std::time::{Duration, Instant};

use quary_core::driver::{Cancel, Event, RunOptions, Session};
use quary_core::split::Flavor;
use quary_core::sql_file::{Changes, End, FileError, Mode, Report, run_file};

fn run(session: &mut dyn Session, sql: &str, mode: Mode) -> Report {
    run_file(
        session,
        sql.as_bytes(),
        Flavor::Postgres.into(),
        mode,
        &|| false,
        &|| Ok(()),
        &mut |_| {},
    )
}

fn value(session: &mut dyn Session, sql: &str) -> Option<String> {
    let mut value = None;
    let ran = session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Rows(rows) = event {
            value = rows.first().and_then(|row| row.first()?.as_deref().map(str::to_owned));
        }
    });
    ran.expect("the query runs");
    value
}

fn stopped(report: &Report) -> &FileError {
    match &report.end {
        End::Stopped(fault) => fault,
        end => panic!("the run was not stopped by an error: {end:?}"),
    }
}

/// A table of its own for one test, gone when it ends, looked at from a session that outlives the
/// one that ran the file.
struct Scratch {
    table: String,
    session: Box<dyn Session>,
}

impl Scratch {
    fn new(name: &str) -> Option<Scratch> {
        let mut session = quary_testkit::pg()?;
        let table = format!("quary_file_{name}");
        quary_testkit::rows(&mut *session, &format!("DROP TABLE IF EXISTS {table}"));
        quary_testkit::rows(
            &mut *session,
            &format!("CREATE TABLE {table} (id int PRIMARY KEY, label text)"),
        );
        Some(Scratch { table, session })
    }

    /// Runs `sql` with `$t` read as the table, on a session of its own, and tells whether that was
    /// closed by it.
    fn run(&self, sql: &str, mode: Mode) -> (Report, bool) {
        let mut session = quary_testkit::pg().expect("the server answered before");
        let report = run(&mut *session, &sql.replace("$t", &self.table), mode);
        (report, session.is_closed())
    }

    fn ids(&mut self) -> String {
        let sql = format!("SELECT string_agg(id::text, ',' ORDER BY id) FROM {}", self.table);
        value(&mut *self.session, &sql).unwrap_or_default()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let drop = format!(
            "DROP TABLE IF EXISTS {0}; DROP FUNCTION IF EXISTS {0}_raises",
            self.table
        );
        let _ = self.session.run(&drop, &RunOptions::default(), &mut |_| {});
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn rows_arrive_and_errors_name_their_lines_in_the_file() {
    let Some(mut scratch) = Scratch::new("rows") else {
        return;
    };
    let sql = "COPY $t FROM stdin;\n1\téén; twee\n2\t\\N\n\\.\n\
        SELECT count(*) FROM generate_series(1, 200000);\n\
        COPY $t FROM STDOUT;\n3\tdrie\n\\.\n\
        INSERT INTO $t VALUES (1, 'again'),\n  (5, nope);\n\
        INSERT INTO $t VALUES (6, 'last');\n";
    let (report, _) = scratch.run(sql, Mode::ContinueOnError);
    assert_eq!(report.end, End::Completed, "{report:?}");
    assert_eq!((report.statements, report.failed, report.rows), (4, 1, 3));
    assert_eq!(report.errors[0].line, 10, "{:?}", report.errors);
    assert_eq!(scratch.ids(), "1,2,3,6");
    let label = format!("SELECT label FROM {} WHERE id = 1", scratch.table);
    assert_eq!(value(&mut *scratch.session, &label).as_deref(), Some("één; twee"));
}

/// Each `COPY` here fails in another way: before the server asks for rows, in a trigger and by an option
/// before it reads one, and on a row. The driver is one answer behind after the first three, so what
/// follows would be reported on the wrong statement. On a slow server the driver's own words can stand
/// in for those of the two refused before a row was read.
#[test]
#[ignore = "needs a Postgres server"]
fn a_copy_that_fails_ends_the_run_and_names_its_own_line() {
    let raising = "CREATE FUNCTION $t_raises() RETURNS trigger LANGUAGE plpgsql AS \
        $$BEGIN RAISE EXCEPTION 'not today'; END$$; \
        CREATE TRIGGER raises BEFORE INSERT ON $t FOR EACH STATEMENT EXECUTE FUNCTION $t_raises();\n";
    let missing = "COPY quary_file_nowhere FROM stdin;\n1\n\\.\n";
    let cases = [
        ("missing", "", missing, 2, "42P01"),
        ("trigger", raising, "COPY $t FROM stdin;\n2\tb\n\\.\n", 3, "P0001"),
        ("freeze", "", "COPY $t (id) FROM stdin (FREEZE);\n5\n\\.\n", 2, "55000"),
        ("row", "", "COPY $t (id) FROM stdin;\n3\nfour\n\\.\n", 4, "22P02"),
    ];
    let after = "INSERT INTO $t VALUES (7, 'after');\nSELECT 1/0;\nCOPY $t (id) FROM stdin;\n8\n\\.\n";
    for (name, before, copy, line, sqlstate) in cases {
        let Some(mut scratch) = Scratch::new(name) else { return };
        let sql = format!("INSERT INTO $t VALUES (1, 'before');\n{before}{copy}{after}");
        let (report, is_closed) = scratch.run(&sql, Mode::ContinueOnError);
        let End::CopyFailed(fault) = &report.end else {
            panic!("{name} did not end the run: {report:?}");
        };
        assert_eq!(fault.line, line, "{name}");
        let code = fault.error.sqlstate.as_deref();
        let told_by_the_driver = code == Some("XX000") && fault.error.message.contains("refused");
        let words_can_be_lost = matches!(name, "trigger" | "freeze");
        assert!(
            code == Some(sqlstate) || (words_can_be_lost && told_by_the_driver),
            "{name}: {fault:?}"
        );
        assert_eq!((report.failed, report.changes), (0, Changes::Kept), "{name}");
        assert!(is_closed, "{name}");
        assert_eq!(scratch.ids(), "1", "{name}");
    }
}

/// The trigger raises long after every row was sent, so its error comes in together with the answers to
/// all that followed it.
#[test]
#[ignore = "needs a Postgres server"]
fn a_copy_refused_after_its_rows_were_sent_is_not_a_lost_connection() {
    let Some(mut scratch) = Scratch::new("late") else {
        return;
    };
    let sql = "INSERT INTO $t VALUES (1, 'before');\n\
        CREATE FUNCTION $t_raises() RETURNS trigger LANGUAGE plpgsql AS \
        $$BEGIN PERFORM pg_sleep(0.3); RAISE EXCEPTION 'not today'; END$$; \
        CREATE TRIGGER raises BEFORE INSERT ON $t FOR EACH STATEMENT EXECUTE FUNCTION $t_raises();\n\
        COPY $t FROM stdin;\n2\tb\n3\tc\n\\.\nINSERT INTO $t VALUES (7, 'after');\n";
    let (report, is_closed) = scratch.run(sql, Mode::ContinueOnError);
    let End::CopyFailed(fault) = &report.end else {
        panic!("the refusal did not end the run: {report:?}");
    };
    assert_eq!((fault.line, report.changes), (3, Changes::Kept), "{fault:?}");
    let words = &fault.error.message;
    assert!(words == "not today" || words.contains("refused"), "{words}");
    assert!(is_closed, "nothing is asked of a connection that is out of step");
    assert_eq!(scratch.ids(), "1");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_copy_in_a_transaction_that_failed_leaves_the_connection_in_step() {
    let Some(mut scratch) = Scratch::new("after_failure") else {
        return;
    };
    let sql = "BEGIN;\nSELECT 1/0;\nCOPY $t (id) FROM stdin;\n1\n2\n\\.\nCOMMIT;\n\
        COPY $t (id) FROM stdin;\n3\n\\.\nSELECT 1/0;\nINSERT INTO $t VALUES (4, 'after');";
    let (report, is_closed) = scratch.run(sql, Mode::ContinueOnError);
    assert_eq!((&report.end, report.changes), (&End::Completed, Changes::Kept));
    let lines: Vec<u64> = report.errors.iter().map(|err| err.line).collect();
    assert_eq!((lines.as_slice(), report.failed), ([2, 7, 11].as_slice(), 4));
    assert!(!is_closed);
    assert_eq!(scratch.ids(), "3,4");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_single_transaction_saves_everything_or_nothing() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = session.as_mut();
    run(
        session,
        "CREATE TEMPORARY TABLE quary_whole (id int)",
        Mode::StopOnError,
    );
    let report = run(
        session,
        "INSERT INTO quary_whole VALUES (1);\nCOPY quary_whole FROM stdin;\n2\n\\.\n",
        Mode::SingleTransaction,
    );
    assert_eq!((&report.end, report.changes), (&End::Completed, Changes::Kept));
    assert_eq!(value(session, "SELECT count(*) FROM quary_whole").as_deref(), Some("2"));
    let report = run(
        session,
        "INSERT INTO quary_whole VALUES (3);\n\nSELECT 1 / 0;\n",
        Mode::SingleTransaction,
    );
    assert_eq!(stopped(&report).line, 3);
    assert_eq!(report.changes, Changes::RolledBack);
    session
        .run_discarding("ROLLBACK")
        .expect("the connection is still open");
    assert_eq!(value(session, "SELECT count(*) FROM quary_whole").as_deref(), Some("2"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_file_that_turns_backslashes_into_escapes_is_split_as_the_server_reads_it() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = session.as_mut();
    let version = value(session, "SHOW server_version_num").and_then(|number| number.parse::<u32>().ok());
    if version.is_none_or(|version| version >= 190_000) {
        eprintln!("skipped: this server always reads a backslash as itself");
        return;
    }
    let sql = "SET standard_conforming_strings = off;\n\
        CREATE TEMPORARY TABLE quary_escaped (label text);\n\
        INSERT INTO quary_escaped VALUES ('it\\'s; one');";
    let report = run(session, sql, Mode::StopOnError);
    assert_eq!((&report.end, report.statements), (&End::Completed, 3));
    assert_eq!(
        value(session, "SELECT label FROM quary_escaped").as_deref(),
        Some("it's; one")
    );
}

/// Asks for the stop from a thread of its own once `wait` has passed.
fn cancel_after(canceller: Box<dyn Cancel>, wait: Duration) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        canceller.cancel();
    })
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_cancel_ends_a_long_statement_and_no_other_connection_goes_on() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let session = session.as_mut();
    let started = Instant::now();
    let canceller = cancel_after(session.canceller(), Duration::from_millis(300));
    let sql = "SET search_path = pg_temp;\nSELECT pg_sleep(60);\nSELECT 1;";
    let report = run(session, sql, Mode::ContinueOnError);
    canceller.join().expect("the cancelling thread does not panic");
    assert_eq!((&report.end, report.statements), (&End::Cancelled, 1));
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(session.is_closed());
    assert!(session.run_discarding("SELECT 1").is_err(), "it does not reconnect");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_cancel_during_a_copy_keeps_none_of_its_rows() {
    let Some(mut scratch) = Scratch::new("cut") else { return };
    let mut session = quary_testkit::pg().expect("the server answered before");
    let head = format!(
        "ALTER TABLE {0} DROP CONSTRAINT {0}_pkey;\nCOPY {0} (id) FROM stdin;\n",
        scratch.table
    );
    let sent = Cell::new(0);
    let report = run_file(
        &mut *session,
        head.as_bytes().chain(Rows::default()),
        Flavor::Postgres.into(),
        Mode::StopOnError,
        &|| sent.get() > 100_000,
        &|| Ok(()),
        &mut |progress| sent.set(progress.rows),
    );
    assert_eq!((&report.end, report.rows), (&End::Cancelled, 0));
    assert!(session.is_closed());
    assert_eq!(scratch.ids(), "");
}

/// Rows without an end.
#[derive(Default)]
struct Rows {
    at: usize,
}

impl Read for Rows {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        const ROW: &[u8] = b"42\n";
        for byte in buffer.iter_mut() {
            *byte = ROW[self.at];
            self.at = (self.at + 1) % ROW.len();
        }
        Ok(buffer.len())
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_connection_the_server_ends_stops_the_run_for_good() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let sql = "SELECT 1;\nSELECT pg_terminate_backend(pg_backend_pid());\nSELECT 2;\nSELECT 3;";
    let report = run(session.as_mut(), sql, Mode::ContinueOnError);
    assert!(matches!(report.end, End::Lost(_)), "{report:?}");
    assert!(report.statements <= 1, "{report:?}");
}
