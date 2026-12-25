//! What only DuckDB has: one process per file, files of rows, nested types, what SQL may reach.
#![allow(clippy::expect_used)]

mod support;

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use quary_core::changes::{ApplyError, ChangeError, NewValue};
use quary_core::driver::{
    ConnectionTarget, Disconnected, Driver, Event, Finish, OnDisconnected, RunOptions, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::{ReadOnly, RowIdentity};
use quary_core::type_class::TypeClass;
use quary_duckdb::{DuckDbDriver, shared_memory};
use quary_testkit::editing::{self, Opened};
use quary_testkit::{rows, scalar};

use support::{Folder, load, open, play};

const ENDLESS: &str = "SELECT sum(a.range * b.range) FROM range(100000000000) a, range(1000) b";
const HELD: &str = "QUARY_DUCKDB_TEST_HOLDS";

fn dialect() -> &'static dyn quary_core::dialect::Dialect {
    DuckDbDriver.dialect()
}

fn refused(target: &ConnectionTarget) -> DbError {
    match DuckDbDriver.connect(target) {
        Ok(_) => panic!("the database opens"),
        Err(err) => err,
    }
}

fn finish(session: &mut dyn Session, sql: &str, options: &RunOptions) -> Result<Option<Finish>, DbError> {
    let mut finish = None;
    session.run(sql, options, &mut |event| {
        if let Event::Finished(finished) = event {
            finish = Some(finished);
        }
    })?;
    Ok(finish)
}

fn fails(session: &mut dyn Session, sql: &str) -> DbError {
    match finish(session, sql, &RunOptions::default()) {
        Ok(finish) => panic!("{sql} finished as {finish:?}"),
        Err(err) => err,
    }
}

fn main_table(name: &str) -> ObjectRef {
    ObjectRef::new(Some("main"), name)
}

fn edit(session: &mut dyn Session, table: &str) -> Opened {
    editing::open(session, dialect(), main_table(table))
}

fn texts(session: &mut dyn Session, sql: &str) -> Vec<Vec<Option<String>>> {
    rows(session, sql)
        .iter()
        .map(|row| row.iter().map(|value| value.as_deref().map(str::to_owned)).collect())
        .collect()
}

fn count(session: &mut dyn Session, table: &str) -> Option<String> {
    scalar(session, &format!("SELECT count(*) FROM {table}"))
}

fn cancel_after(session: &dyn Session, wait: Duration) -> std::thread::JoinHandle<()> {
    let canceller = session.canceller();
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        canceller.cancel();
    })
}

#[test]
fn a_file_is_only_made_when_that_is_asked_for() {
    let folder = Folder::new();
    for options in ["", "?mode=rw", "?mode=ro"] {
        let err = refused(&folder.url("typo.duckdb", options));
        assert!(err.message.contains("typo.duckdb"), "{err:?}");
        assert!(!folder.path("typo.duckdb").exists(), "{options:?} made a file");
    }
    let mut session = open(&folder.url("new.duckdb", "?mode=rwc"));
    play(&mut *session, "CREATE TABLE t (a integer);");
    assert!(folder.path("new.duckdb").exists());
    let attached = format!("ATTACH '{}' AS other", folder.path("typo.duckdb").display());
    let err = fails(&mut *session, &attached);
    assert!(err.hint.is_some_and(|hint| hint.contains("external_access")));
    assert!(!folder.path("typo.duckdb").exists(), "ATTACH made a file");
}

#[test]
fn a_file_opens_one_way_at_a_time() {
    let folder = Folder::new();
    drop(load(&folder.url("fixture.duckdb", "?mode=rwc")));
    let mut session = open(&folder.url("fixture.duckdb", "?mode=ro"));
    assert_eq!(count(&mut *session, "customers").as_deref(), Some("3"));
    fails(&mut *session, "DELETE FROM customers");
    assert_eq!(session.transaction_state(), Transaction::Idle);

    std::os::unix::fs::symlink(folder.path("fixture.duckdb"), folder.path("link.duckdb")).expect("the link is made");
    for (name, options, now) in [
        ("fixture.duckdb", "", "for reading only"),
        ("link.duckdb", "?mode=rwc", "for reading only"),
        ("fixture.duckdb", "?mode=ro&external_access=true", "without access"),
    ] {
        let err = refused(&folder.url(name, options));
        assert!(err.message.contains(now) && err.hint.is_some(), "{err:?}");
    }
    let mut second = open(&folder.url("link.duckdb", "?mode=ro"));
    assert_eq!(count(&mut *second, "customers").as_deref(), Some("3"));
    drop((session, second));
    let mut writer = open(&folder.url("fixture.duckdb", ""));
    play(&mut *writer, "DELETE FROM event_log;");
}

#[test]
fn a_file_is_not_opened_a_second_time_by_another_name() {
    let folder = Folder::new();
    let mut session = open(&folder.url("shop.duckdb", "?mode=rwc"));
    play(&mut *session, "CREATE TABLE t (a integer);");
    std::fs::hard_link(folder.path("shop.duckdb"), folder.path("again.duckdb")).expect("the link is made");
    for options in ["", "?mode=ro"] {
        let err = refused(&folder.url("again.duckdb", options));
        assert!(
            err.message.contains("the same file as") && err.message.contains("shop.duckdb"),
            "{err:?}"
        );
        assert!(err.hint.is_some(), "{err:?}");
    }
    drop(session);
    let mut again = open(&folder.url("again.duckdb", ""));
    assert_eq!(count(&mut *again, "t").as_deref(), Some("0"));
}

#[test]
fn a_database_that_stopped_for_good_ends_its_sessions_and_opens_again_after_them() {
    let folder = Folder::new();
    let mut first = open(&folder.url("stops.duckdb", "?mode=rwc"));
    let mut second = open(&folder.url("stops.duckdb", ""));
    play(
        &mut *first,
        "CREATE TABLE t (a integer); INSERT INTO t VALUES (1); SET debug_checkpoint_abort = 'before_header';",
    );
    assert!(!first.is_closed());
    fails(&mut *first, "CHECKPOINT");
    assert!(first.is_closed());
    assert!(second.objects().is_err());
    assert!(second.is_closed());
    for session in [first, second] {
        let err = refused(&folder.url("stops.duckdb", ""));
        assert!(err.message.contains("stopped"), "{err:?}");
        assert!(err.hint.is_some_and(|hint| hint.contains("open it again")));
        drop(session);
    }
    let mut after = open(&folder.url("stops.duckdb", ""));
    assert_eq!(count(&mut *after, "t").as_deref(), Some("1"));
}

#[test]
fn another_database_that_stopped_leaves_the_session_open() {
    let mut session = open(&shared_memory("attaches"));
    let folder = Folder::new();
    play(
        &mut *session,
        &format!(
            "ATTACH '{}' AS other; CREATE TABLE other.t (a integer); INSERT INTO other.t VALUES (1);\n\
             SET debug_checkpoint_abort = 'before_header';",
            folder.path("other.duckdb").display()
        ),
    );
    fails(&mut *session, "CHECKPOINT other");
    assert!(!session.is_closed(), "only the attached database stopped");
    assert_eq!(scalar(&mut *session, "SELECT 1").as_deref(), Some("1"));
}

/// Not a test of its own: the test below runs it in another process, which opens the file it is told and
/// keeps it until it is stopped.
#[test]
fn holds_a_file_for_another_process() {
    if let Ok(target) = std::env::var(HELD) {
        let _session = open(&ConnectionTarget::new(target));
        println!("\nopened");
        std::thread::sleep(Duration::from_secs(120));
    }
}

#[test]
fn a_file_another_program_has_says_so() {
    let folder = Folder::new();
    drop(open(&folder.url("held.duckdb", "?mode=rwc")));
    for (theirs, ours, hint) in [
        ("", "", "no other can open it"),
        ("", "?mode=ro", "no other can open it"),
        ("?mode=ro", "", "only reads it"),
    ] {
        let mut other = Command::new(std::env::current_exe().expect("the path of this test"))
            .args(["--exact", "holds_a_file_for_another_process", "--nocapture"])
            .env(HELD, folder.url("held.duckdb", theirs).as_str())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the test runs once more");
        let output = BufReader::new(other.stdout.take().expect("its output"));
        let opened = output.lines().map_while(Result::ok).any(|line| line == "opened");
        let err = DuckDbDriver.connect(&folder.url("held.duckdb", ours)).err();
        let reads_too = DuckDbDriver.connect(&folder.url("held.duckdb", "?mode=ro")).is_ok();
        other.kill().expect("it stops");
        other.wait().expect("it is over");
        assert!(opened, "the other process did not open the file");
        let err = err.expect("the file does not open");
        assert!(err.message.contains("in use by another program"), "{err:?}");
        assert!(err.hint.as_deref().is_some_and(|text| text.contains(hint)), "{err:?}");
        assert_eq!(reads_too, theirs == "?mode=ro");
    }
}

#[test]
fn sql_in_a_file_does_not_reach_out_of_it() {
    let folder = Folder::new();
    std::fs::write(folder.path("rows.csv"), "a,b\n1,x\n2,y\n").expect("the file is written");
    let csv = folder.path("rows.csv").display().to_string();
    let read = format!("SELECT count(*) FROM read_csv('{csv}')");
    let mut session = open(&folder.url("closed.duckdb", "?mode=rwc"));
    for sql in [
        read.clone(),
        format!("COPY (SELECT 1) TO '{csv}'"),
        "INSTALL httpfs".to_owned(),
        "SET enable_external_access = true".to_owned(),
    ] {
        fails(&mut *session, &sql);
    }
    drop(session);
    let mut session = open(&folder.url("closed.duckdb", "?external_access=true"));
    assert_eq!(scalar(&mut *session, &read).as_deref(), Some("2"));
    let mut memory = open(&shared_memory("reads-files"));
    assert_eq!(scalar(&mut *memory, &read).as_deref(), Some("2"));
    for name in ["autoinstall_known_extensions", "autoload_known_extensions"] {
        let setting = format!("SELECT current_setting('{name}')::varchar");
        assert_eq!(scalar(&mut *memory, &setting).as_deref(), Some("false"), "{name}");
    }
}

#[test]
fn a_file_of_rows_is_a_view_that_reads_nothing_else() {
    let folder = Folder::new();
    let written = |name: &str| folder.path(name).display().to_string();
    let mut maker = open(&shared_memory("makes-rows"));
    play(
        &mut *maker,
        &format!(
            "COPY (SELECT 1 AS a, 'x' AS b UNION ALL SELECT 2, NULL) TO '{}' (FORMAT parquet);\n\
             COPY (SELECT 1 AS a, 'x' AS b) TO '{}';",
            written("its rows.parquet"),
            written("plain.csv"),
        ),
    );
    std::fs::write(folder.path("tabs.tsv"), "a\tb\n1\tx\n").expect("the file is written");
    for (file, name, expected) in [
        ("its rows.parquet", "its rows", "2"),
        ("plain.csv", "plain", "1"),
        ("tabs.tsv", "tabs", "1"),
    ] {
        let mut session = open(&ConnectionTarget::new(written(file)));
        let listed = session.objects().expect("the view is listed");
        assert_eq!(listed.len(), 1, "{file}");
        assert_eq!((&*listed[0].object.name, listed[0].kind), (name, ObjectKind::View));
        let structure = session.table_structure(&listed[0].object).expect("its columns");
        let names: Vec<&str> = structure.columns.iter().map(|column| column.name.as_str()).collect();
        assert_eq!(names, ["a", "b"], "{file}");
        let sql = dialect().qualified(&listed[0].object);
        assert_eq!(count(&mut *session, &sql).as_deref(), Some(expected), "{file}");
        let other = if file == "plain.csv" { "tabs.tsv" } else { "plain.csv" };
        fails(&mut *session, &format!("SELECT * FROM read_csv('{}')", written(other)));
    }
    let mut session = open(&ConnectionTarget::new(written("plain.csv")));
    let err = fails(
        &mut *session,
        &format!("SELECT * FROM read_csv('{}')", written("tabs.tsv")),
    );
    assert!(err.hint.is_some_and(|hint| !hint.contains("external_access")));
    std::fs::write(folder.path("broken.parquet"), "no parquet").expect("the file is written");
    refused(&ConnectionTarget::new(written("broken.parquet")));
}

#[test]
fn a_name_that_reads_as_a_pattern_or_a_partition_is_only_a_name() {
    let folder = Folder::new();
    std::fs::create_dir(folder.path("year=2024")).expect("the folder is made");
    let names = ["s[1].csv", "a*b.csv", "a?b.csv", "year=2024/plain.csv"];
    for name in ["s1.csv", "a-b.csv"] {
        std::fs::write(folder.path(name), "wrong\n0\n").expect("the file is written");
    }
    for name in names {
        std::fs::write(folder.path(name), "a\n1\n").expect("the file is written");
    }
    for name in names {
        let mut session = open(&ConnectionTarget::new(folder.path(name).display().to_string()));
        let listed = session.objects().expect("the view is listed");
        let structure = session.table_structure(&listed[0].object).expect("its columns");
        let columns: Vec<&str> = structure.columns.iter().map(|column| column.name.as_str()).collect();
        assert_eq!(columns, ["a"], "{name}");
        let sql = format!("SELECT a FROM {}", dialect().qualified(&listed[0].object));
        assert_eq!(scalar(&mut *session, &sql).as_deref(), Some("1"), "{name}");
    }
}

#[test]
fn a_database_named_like_one_of_its_schemas_opens() {
    let folder = Folder::new();
    let mut session = open(&folder.url("sales.duckdb", "?mode=rwc"));
    play(
        &mut *session,
        "CREATE SCHEMA Sales; CREATE TABLE Sales.orders AS SELECT 1 AS id;",
    );
    drop(session);
    let mut session = open(&folder.url("sales.duckdb", ""));
    assert_eq!(
        scalar(&mut *session, "SELECT id FROM \"Sales\".\"orders\"").as_deref(),
        Some("1")
    );
    let info = session.server_info().expect("the server info");
    assert_eq!(info.database, "sales.duckdb");
}

#[test]
fn a_database_in_memory_lives_as_long_as_a_session_has_it_open() {
    let (one, two) = (shared_memory("one"), shared_memory("two"));
    let mut first = open(&one);
    play(&mut *first, "CREATE TABLE t (a integer); INSERT INTO t VALUES (1);");
    let mut second = open(&one);
    assert_eq!(count(&mut *second, "t").as_deref(), Some("1"));
    assert_eq!(open(&two).objects(), Ok(Vec::new()));
    drop(first);
    assert_eq!(count(&mut *second, "t").as_deref(), Some("1"));
    drop(second);
    assert_eq!(open(&one).objects(), Ok(Vec::new()));
}

#[test]
fn a_run_refuses_what_it_cannot_run_as_meant() {
    let mut session = open(&shared_memory("refusals"));
    play(
        &mut *session,
        "CREATE TABLE t (a integer); INSERT INTO t VALUES (1), (2); CREATE SEQUENCE s;",
    );
    let read_only = RunOptions {
        read_only: true,
        ..RunOptions::default()
    };
    for sql in [
        "DELETE FROM t",
        "WITH gone AS (DELETE FROM t RETURNING a) FROM gone",
        "EXPLAIN ANALYZE DELETE FROM t",
        "DROP TABLE t",
        "SELECT nextval('s')",
        "EXPLAIN ANALYZE SELECT nextval('s')",
    ] {
        assert!(finish(&mut *session, sql, &read_only).is_err(), "{sql}");
        assert_eq!(session.transaction_state(), Transaction::Idle, "{sql}");
    }
    assert!(finish(&mut *session, "FROM t", &read_only).is_ok());
    assert_eq!(scalar(&mut *session, "SELECT nextval('s')").as_deref(), Some("1"));
    play(&mut *session, "BEGIN;");
    assert!(finish(&mut *session, "FROM t", &read_only).is_err());
    assert_eq!(session.transaction_state(), Transaction::Open);
    play(&mut *session, "ROLLBACK;");
    for sql in ["SELECT ?", "SELECT $1", "SELECT $name"] {
        let err = fails(&mut *session, sql);
        assert!(err.message.contains("parameters"), "{err:?}");
    }
    play(&mut *session, "PREPARE p AS SELECT $1::integer;");
    assert_eq!(scalar(&mut *session, "EXECUTE p(5)").as_deref(), Some("5"));
    let err = fails(&mut *session, "DELETE FROM t\0 WHERE a = 1");
    assert_eq!(err.position, Some(14), "{err:?}");
    assert_eq!(count(&mut *session, "t").as_deref(), Some("2"));
    let text = "a\0b'); DROP TABLE t; --";
    let sql = format!("SELECT {}", dialect().literal(Some(text), TypeClass::Text));
    assert_eq!(scalar(&mut *session, &sql).as_deref(), Some(text));
}

#[test]
fn a_statement_that_writes_is_saved_whole_past_the_row_cap() {
    let mut session = open(&shared_memory("returning"));
    play(&mut *session, "CREATE TABLE t (a integer PRIMARY KEY);");
    let capped = RunOptions {
        row_cap: Some(1),
        ..RunOptions::default()
    };
    let insert = "INSERT INTO t SELECT range FROM range(10000) RETURNING a";
    let ended = finish(&mut *session, insert, &capped);
    assert!(matches!(ended, Ok(Some(Finish::Capped(_)))), "{ended:?}");
    assert_eq!(count(&mut *session, "t").as_deref(), Some("10000"));
    let insert = "INSERT INTO t SELECT 20000 - range FROM range(15000) RETURNING a";
    let err = finish(&mut *session, insert, &capped).expect_err("a key is taken twice");
    assert_eq!(err.sqlstate.as_deref(), Some("23000"), "{err:?}");
    assert_eq!(count(&mut *session, "t").as_deref(), Some("10000"));
}

#[test]
fn a_statement_stopped_in_a_transaction_fails_the_transaction() {
    let mut session = open(&shared_memory("stopped"));
    play(
        &mut *session,
        "CREATE TABLE t (a bigint); BEGIN; INSERT INTO t VALUES (1);",
    );
    assert_eq!(session.transaction_state(), Transaction::Open);
    let stopper = cancel_after(&*session, Duration::from_millis(300));
    let insert = "INSERT INTO t SELECT range FROM range(100000000000)";
    assert_eq!(
        finish(&mut *session, insert, &RunOptions::default()),
        Ok(Some(Finish::Cancelled))
    );
    assert!(stopper.join().is_ok());
    assert_eq!(session.transaction_state(), Transaction::Failed);
    let committed = finish(&mut *session, "COMMIT", &RunOptions::default());
    assert!(matches!(committed, Ok(Some(Finish::RolledBack(_)))), "{committed:?}");
    assert_eq!(session.transaction_state(), Transaction::Idle);
    assert_eq!(count(&mut *session, "t").as_deref(), Some("0"));
}

/// Whatever moment the stop comes at, the word of the commit and what is stored agree. The stops are spread
/// over the time a commit takes, and go on until one came in time and one too late.
#[test]
fn a_stop_around_a_commit_tells_what_became_of_it() {
    let folder = Folder::new();
    let mut session = open(&folder.url("commit.duckdb", "?mode=rwc"));
    play(&mut *session, "CREATE TABLE t (id integer PRIMARY KEY, a varchar);");
    let mut took = Duration::ZERO;
    let (mut saved, mut cancelled) = (0, 0);
    for round in 0..400_u32 {
        if round > 40 && saved > 0 && cancelled > 0 {
            break;
        }
        play(
            &mut *session,
            "DELETE FROM t; INSERT INTO t SELECT range, 'old' FROM range(20);",
        );
        let mut table = edit(&mut *session, "t");
        for row in 0..20 {
            table.update(row, "a", NewValue::value("new"));
        }
        if round == 0 {
            let started = Instant::now();
            assert_eq!(editing::commit(&mut *session, dialect(), &table.changes), Ok(()));
            took = started.elapsed();
            continue;
        }
        let stopper = cancel_after(&*session, took * (round % 40) / 30);
        let committed = editing::commit(&mut *session, dialect(), &table.changes);
        assert!(stopper.join().is_ok());
        let expected = match committed {
            Ok(()) => {
                saved += 1;
                "new"
            }
            Err(ApplyError::Cancelled) => {
                cancelled += 1;
                "old"
            }
            Err(err) => panic!("round {round}: {err:?}"),
        };
        assert_eq!(session.transaction_state(), Transaction::Idle, "round {round}");
        let mut other = open(&folder.url("commit.duckdb", ""));
        let found = texts(&mut *other, "SELECT DISTINCT a FROM t");
        assert_eq!(found, [[Some(expected.to_owned())]], "round {round}");
    }
    assert!(cancelled > 0, "no stop came before a commit was done");
    assert!(saved > 0, "every stop came before the commit was done");
}

#[test]
fn a_session_disconnected_between_runs_has_ended_and_runs_nothing_more() {
    let mut session = open(&shared_memory("disconnect-idle"));
    play(
        &mut *session,
        "CREATE TABLE t (a integer); BEGIN; INSERT INTO t VALUES (1);",
    );
    let (tx, rx) = std::sync::mpsc::channel();
    session.canceller().disconnect(OnDisconnected::new(move |what| {
        let _ = tx.send(what);
    }));
    assert_eq!(rx.try_recv(), Ok(Disconnected::Ended));
    fails(&mut *session, "COMMIT");
}

#[test]
fn disconnecting_ends_a_run_and_its_transaction() {
    let folder = Folder::new();
    let mut session = open(&folder.url("disconnect.duckdb", "?mode=rwc"));
    play(
        &mut *session,
        "CREATE TABLE t (a integer); BEGIN; INSERT INTO t VALUES (1);",
    );
    let canceller = session.canceller();
    let running = std::thread::spawn(move || finish(&mut *session, ENDLESS, &RunOptions::default()));
    std::thread::sleep(Duration::from_millis(300));
    let (tx, rx) = std::sync::mpsc::channel();
    canceller.disconnect(OnDisconnected::new(move |what| {
        let _ = tx.send(what);
    }));
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(Disconnected::Ended));
    assert!(matches!(running.join(), Ok(Ok(Some(Finish::Cancelled)))));
    let mut after = open(&folder.url("disconnect.duckdb", "?mode=ro"));
    assert_eq!(count(&mut *after, "t").as_deref(), Some("0"));
}

#[test]
fn rows_without_a_key_are_told_apart_by_their_number() {
    let mut session = open(&shared_memory("rowid"));
    play(
        &mut *session,
        "CREATE TABLE t (a varchar, u union (num integer, str varchar), l integer[]);\n\
         INSERT INTO t VALUES ('same', 1, [1]), ('same', 1, [1]), ('same', '1', [1]), (NULL, NULL, NULL);",
    );
    let mut table = edit(&mut *session, "t");
    for row in 0..4 {
        table.update(row, "a", NewValue::value(format!("row {row}")));
    }
    assert_eq!(editing::commit(&mut *session, dialect(), &table.changes), Ok(()));
    let read = texts(&mut *session, "SELECT a, union_tag(u)::varchar FROM t ORDER BY a");
    let tags: Vec<Option<&str>> = read.iter().map(|row| row[1].as_deref()).collect();
    assert_eq!(tags, [Some("num"), Some("num"), Some("str"), None]);
}

#[test]
fn a_value_whose_text_does_not_say_its_type_is_not_edited() {
    let mut session = open(&shared_memory("loses-type"));
    play(
        &mut *session,
        "CREATE TABLE t (id integer PRIMARY KEY, v variant, s struct (u union (num integer, str varchar)),\n\
         u union (num integer, str varchar));\n\
         INSERT INTO t SELECT 1, 1, {'u': union_value(num := 1)}, union_value(num := 1);",
    );
    let mut table = edit(&mut *session, "t");
    for name in ["v", "s"] {
        assert_eq!(
            table.changes.check_writable(name),
            Err(ChangeError::LosesType(name.to_owned()))
        );
    }
    table.update(0, "u", NewValue::value("union_value(\"str\" := '2')"));
    assert_eq!(editing::commit(&mut *session, dialect(), &table.changes), Ok(()));
    let tags = "SELECT union_tag(s.u)::varchar, union_tag(u)::varchar FROM t";
    let read = texts(&mut *session, tags);
    assert_eq!(read, [[Some("num".to_owned()), Some("str".to_owned())]]);
}

#[test]
fn a_row_that_moved_or_was_replaced_is_not_edited() {
    let mut session = open(&shared_memory("moved"));
    play(
        &mut *session,
        "CREATE TABLE t (a varchar, l varchar[]); INSERT INTO t VALUES ('mine', ['x']), ('other', ['y']);",
    );
    let mut table = edit(&mut *session, "t");
    table.update(0, "a", NewValue::value("changed"));
    play(
        &mut *session,
        "DELETE FROM t WHERE a = 'mine'; INSERT INTO t VALUES ('theirs', ['x']);",
    );
    assert!(editing::commit(&mut *session, dialect(), &table.changes).is_err());
    let left = texts(&mut *session, "SELECT a FROM t ORDER BY a");
    assert_eq!(left, [[Some("other".to_owned())], [Some("theirs".to_owned())]]);

    let identity = |session: &mut dyn Session, name: &str, kind| {
        let structure = session.table_structure(&main_table(name)).expect("the table is there");
        RowIdentity::resolve(&structure, kind, dialect())
    };
    play(
        &mut *session,
        "CREATE TABLE named (rowid varchar); CREATE VIEW seen AS SELECT a FROM t;",
    );
    assert!(matches!(
        identity(&mut *session, "t", ObjectKind::Table),
        Ok(RowIdentity::Locator { .. })
    ));
    let named: Result<RowIdentity, ReadOnly> = identity(&mut *session, "named", ObjectKind::Table);
    assert!(named.is_err(), "{named:?}");
    assert!(identity(&mut *session, "seen", ObjectKind::View).is_err());
}

#[test]
fn a_value_that_is_too_long_is_cut_and_says_so() {
    let mut session = open(&shared_memory("long"));
    let sql = "SELECT repeat('é', 9 * 1024 * 1024)";
    let value = scalar(&mut *session, sql).expect("a value");
    assert!(value.len() < 17 * 1024 * 1024, "{}", value.len());
    let end: String = value.chars().skip_while(|c| *c == 'é').collect();
    assert_eq!(end, "… (cut here, the whole value has 18874368 bytes)");
}

#[test]
fn a_pivot_tells_its_columns_once_it_ran() {
    let mut session = open(&shared_memory("pivot"));
    play(
        &mut *session,
        "CREATE TABLE cities (country varchar, y integer, pop integer);\n\
         INSERT INTO cities VALUES ('NL', 2000, 1), ('NL', 2010, 2);",
    );
    let mut names = Vec::new();
    let pivot = "PIVOT cities ON y USING sum(pop)";
    let ran = session.run(pivot, &RunOptions::default(), &mut |event| {
        if let Event::Begin(columns) = event {
            names = columns.into_iter().map(|column| column.name).collect();
        }
    });
    assert_eq!(ran, Ok(()));
    assert_eq!(names, ["country", "2000", "2010"]);
    assert_eq!(session.transaction_state(), Transaction::Idle);
    let listed = session.schema_objects(Some("main")).expect("the objects");
    assert_eq!(listed.len(), 1, "{listed:?}");
}

#[test]
fn an_object_is_created_again_as_duckdb_writes_it() {
    let mut session = open(&shared_memory("create"));
    play(
        &mut *session,
        "CREATE TABLE log (n integer);\n\
         CREATE TABLE t (a varchar UNIQUE, \"b c\" integer, d integer GENERATED ALWAYS AS (\"b c\" + 1) VIRTUAL);\n\
         CREATE INDEX t_b ON t (\"b c\");\n\
         CREATE TRIGGER t_a AFTER INSERT ON t FOR EACH STATEMENT INSERT INTO log VALUES (1);\n\
         COMMENT ON TABLE t IS 'it''s t'; COMMENT ON COLUMN t.a IS 'an a';\n\
         CREATE MACRO plus(x, y) AS x + y;",
    );
    let structure = session.table_structure(&main_table("t")).expect("the table");
    assert_eq!(structure.indexes[0].columns, ["b c"]);
    assert_eq!(structure.triggers.len(), 1);
    assert_eq!(structure.comment.as_deref(), Some("it's t"));
    assert!(structure.columns[2].generated.is_some() && !structure.columns[2].is_writable());

    let listed = session.schema_objects(Some("main")).expect("the objects");
    let object = |name: &str| listed.iter().find(|object| object.object.name == name).expect("listed");
    let sql = session.create_statement(object("t")).expect("its text");
    for part in [
        "CREATE TABLE t(",
        "CREATE INDEX t_b",
        "CREATE TRIGGER t_a",
        "COMMENT ON TABLE \"main\".\"t\" IS 'it''s t';",
        "COMMENT ON COLUMN \"main\".\"t\".\"a\" IS 'an a';",
    ] {
        assert!(sql.contains(part), "{part} is not in {sql}");
    }
    let plus = session.definition(object("plus")).expect("its text");
    let mut copy = open(&shared_memory("create-copy"));
    play(&mut *copy, &format!("CREATE TABLE log (n integer);\n{sql}\n{plus}"));
    assert_eq!(copy.table_structure(&main_table("t")), Ok(structure));
    assert_eq!(scalar(&mut *copy, "SELECT plus(1, 2)").as_deref(), Some("3"));
}
