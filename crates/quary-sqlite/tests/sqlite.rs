//! What only SQLite has: files, locks, values of any type in any column, attached databases.
#![allow(clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use quary_core::alter::{self, Alter, CommitError, TableEdits};
use quary_core::changes::{ApplyError, NewValue};
use quary_core::driver::{
    ConnectionTarget, Disconnected, Driver, Event, Finish, OnDisconnected, RunOptions, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::page::query_columns;
use quary_core::query::{Filter, FilterOp, FilterValue, ReadOnly, RowIdentity, TableQuery};
use quary_core::schema::Identity;
use quary_core::type_class::TypeClass;
use quary_sqlite::{SqliteDriver, shared_memory};
use quary_testkit::editing::{self, Opened};
use quary_testkit::{rows, scalar};

use support::{Folder, load, open, play};

fn dialect() -> &'static dyn quary_core::dialect::Dialect {
    SqliteDriver.dialect()
}

fn refused(target: &ConnectionTarget) -> DbError {
    match SqliteDriver.connect(target) {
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

fn identity(session: &mut dyn Session, name: &str, kind: ObjectKind) -> Result<RowIdentity, ReadOnly> {
    let structure = session.table_structure(&main_table(name)).expect("the table is there");
    RowIdentity::resolve(&structure, kind, dialect())
}

#[test]
fn a_file_is_only_made_when_that_is_asked_for() {
    let folder = Folder::new();
    for options in ["", "?mode=rw", "?mode=ro", "?immutable=1"] {
        let err = refused(&folder.url("typo.db", options));
        assert!(err.message.contains("typo.db"), "{err:?}");
        assert!(!folder.path("typo.db").exists(), "{options:?} made a file");
    }
    let mut session = open(&folder.url("new.db", "?mode=rwc"));
    play(&mut *session, "CREATE TABLE t (a);");
    assert!(folder.path("new.db").exists());
    let attached = format!("ATTACH '{}' AS other", folder.path("typo.db").display());
    fails(&mut *session, &attached);
    assert!(!folder.path("typo.db").exists(), "ATTACH made a file");
}

#[test]
fn a_file_opened_for_reading_is_not_written() {
    let folder = Folder::new();
    drop(load(&folder.url("fixture.db", "?mode=rwc")));
    for options in ["?mode=ro", "?immutable=1"] {
        let mut session = open(&folder.url("fixture.db", options));
        assert_eq!(
            scalar(&mut *session, "SELECT count(*) FROM customers").as_deref(),
            Some("3")
        );
        let err = fails(&mut *session, "DELETE FROM customers");
        assert!(err.hint.is_some(), "{err:?}");
        assert_eq!(session.transaction_state(), Transaction::Idle);
    }
}

#[test]
fn a_read_only_run_refuses_a_statement_that_writes() {
    let mut session = open(&shared_memory("read-only-run"));
    play(&mut *session, "CREATE TABLE t (a); INSERT INTO t VALUES (1);");
    let options = RunOptions {
        read_only: true,
        ..RunOptions::default()
    };
    assert!(finish(&mut *session, "DELETE FROM t", &options).is_err());
    assert!(finish(&mut *session, "SELECT * FROM t", &options).is_ok());
    assert_eq!(scalar(&mut *session, "SELECT count(*) FROM t").as_deref(), Some("1"));
}

#[test]
fn a_parameter_without_a_value_is_not_taken_for_null() {
    let mut session = open(&shared_memory("parameters"));
    let err = fails(&mut *session, "SELECT ?1");
    assert!(err.message.contains("parameters"), "{err:?}");
}

#[test]
fn a_locked_database_is_waited_for_until_the_run_is_stopped() {
    let folder = Folder::new();
    let mut holder = open(&folder.url("locked.db", "?mode=rwc"));
    play(&mut *holder, "CREATE TABLE t (a);");
    let mut waiting = open(&folder.url("locked.db", ""));
    play(&mut *holder, "BEGIN EXCLUSIVE; INSERT INTO t VALUES (1);");

    let canceller = waiting.canceller();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
    });
    let started = Instant::now();
    let stopped = finish(&mut *waiting, "SELECT * FROM t", &RunOptions::default());
    assert_eq!(stopped, Ok(Some(Finish::Cancelled)));
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    assert!(stopper.join().is_ok());

    let err = fails(&mut *waiting, "SELECT * FROM t");
    assert!(err.message.contains("locked") && err.hint.is_some(), "{err:?}");
    let err = refused(&folder.url("locked.db", ""));
    assert!(err.message.contains("locked by another program"), "{err:?}");

    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        play(&mut *holder, "COMMIT;");
    });
    assert_eq!(scalar(&mut *waiting, "SELECT count(*) FROM t").as_deref(), Some("1"));
    assert!(releaser.join().is_ok());
}

#[test]
fn a_write_ahead_log_lets_one_session_read_while_another_writes() {
    let folder = Folder::new();
    let mut writer = open(&folder.url("wal.db", "?mode=rwc"));
    assert_eq!(
        scalar(&mut *writer, "PRAGMA journal_mode = WAL").as_deref(),
        Some("wal")
    );
    play(
        &mut *writer,
        "CREATE TABLE t (a); BEGIN IMMEDIATE; INSERT INTO t VALUES (1);",
    );
    for options in ["", "?mode=ro"] {
        let mut reader = open(&folder.url("wal.db", options));
        assert_eq!(scalar(&mut *reader, "SELECT count(*) FROM t").as_deref(), Some("0"));
    }
    play(&mut *writer, "COMMIT;");
}

#[test]
fn every_value_reads_as_what_it_is_whatever_its_column_says() {
    let mut session = load(&shared_memory("every-type"));
    let odd = rows(&mut *session, "SELECT * FROM every_type WHERE id = 3");
    let odd: Vec<Option<&str>> = odd[0].iter().map(|value| value.as_deref()).collect();
    assert_eq!(
        odd,
        [
            "3",
            "not a number",
            "1.5",
            "nor this",
            "X'DEADBEEF'",
            "n/a",
            "5",
            "1.5",
            "text",
            "2",
            "0",
            "1700000000",
            "not json",
            "7",
            "X'00'"
        ]
        .map(Some)
    );
    let mut table = edit(&mut *session, "every_type");
    table.update(2, "untyped", NewValue::value("X'01'"));
    table.update(1, "untyped", NewValue::value("5.0"));
    assert_eq!(editing::commit(&mut *session, dialect(), &table.changes), Ok(()));
    let kinds = rows(&mut *session, "SELECT typeof(untyped) FROM every_type ORDER BY id");
    let kinds: Vec<Option<&str>> = kinds.iter().map(|row| row[0].as_deref()).collect();
    assert_eq!(kinds, ["text", "real", "blob", "null"].map(Some));
}

#[test]
fn a_row_without_a_key_is_told_from_one_that_prints_alike() {
    let mut session = open(&shared_memory("alike"));
    play(
        &mut *session,
        "CREATE TABLE t (a, b text); INSERT INTO t VALUES (5, 'x'), ('5', 'x'), (5.0, 'x'), (NULL, 'x');",
    );
    let mut table = edit(&mut *session, "t");
    for row in 0..4 {
        table.update(row, "b", NewValue::value(format!("row {row}")));
    }
    assert_eq!(editing::commit(&mut *session, dialect(), &table.changes), Ok(()));
    let read = rows(&mut *session, "SELECT typeof(a), b FROM t ORDER BY rowid");
    let read: Vec<(&str, &str)> = read
        .iter()
        .map(|row| (row[0].as_deref().unwrap_or(""), row[1].as_deref().unwrap_or("")))
        .collect();
    assert_eq!(
        read,
        [
            ("integer", "row 0"),
            ("text", "row 1"),
            ("real", "row 2"),
            ("null", "row 3")
        ]
    );
}

#[test]
fn a_new_row_that_took_the_place_of_a_deleted_one_is_not_edited() {
    let mut session = open(&shared_memory("reused"));
    play(&mut *session, "CREATE TABLE t (a text); INSERT INTO t VALUES ('mine');");
    let mut table = edit(&mut *session, "t");
    table.update(0, "a", NewValue::value("changed"));
    play(&mut *session, "DELETE FROM t; INSERT INTO t VALUES ('theirs');");
    assert!(editing::commit(&mut *session, dialect(), &table.changes).is_err());
    assert_eq!(scalar(&mut *session, "SELECT a FROM t").as_deref(), Some("theirs"));
}

#[test]
fn a_column_is_set_to_its_default_by_its_expression() {
    let mut session = open(&shared_memory("defaults"));
    play(
        &mut *session,
        "CREATE TABLE t (id integer PRIMARY KEY, a text DEFAULT \"open\", b integer DEFAULT (1 + 2 -- three\n), c text);\n\
         INSERT INTO t VALUES (1, 'x', 9, 'x');",
    );
    let mut table = edit(&mut *session, "t");
    for column in ["a", "b", "c"] {
        table.update(0, column, NewValue::Default);
    }
    assert_eq!(editing::commit(&mut *session, dialect(), &table.changes), Ok(()));
    let read = rows(&mut *session, "SELECT a, b, c FROM t");
    let read: Vec<Option<&str>> = read[0].iter().map(|value| value.as_deref()).collect();
    assert_eq!(read, [Some("open"), Some("3"), None]);
}

#[test]
fn text_with_a_nul_character_is_written_whole() {
    let mut session = open(&shared_memory("nul"));
    let text = "a\0b'); DROP TABLE t; --";
    let sql = format!("SELECT {}", dialect().literal(Some(text), TypeClass::Text));
    assert_eq!(scalar(&mut *session, &sql).as_deref(), Some(text));
}

#[test]
fn what_finds_a_row_depends_on_how_its_table_is_made() {
    let mut session = open(&shared_memory("identity"));
    play(
        &mut *session,
        "CREATE TABLE plain (a);\n\
         CREATE TABLE hidden (_rowid_ text);\n\
         CREATE TABLE loose (code text PRIMARY KEY, a);\n\
         CREATE TABLE strict_key (code text PRIMARY KEY, a) WITHOUT ROWID;\n\
         CREATE TABLE numbered (id integer PRIMARY KEY, a integer AS (id * 2) STORED);\n\
         CREATE VIEW seen AS SELECT * FROM numbered;\n\
         CREATE TRIGGER seen_insert INSTEAD OF INSERT ON seen BEGIN INSERT INTO numbered VALUES (NEW.id); END;",
    );
    let mut of = |name: &str, kind| identity(&mut *session, name, kind);
    assert!(matches!(
        of("plain", ObjectKind::Table),
        Ok(RowIdentity::Locator { .. })
    ));
    assert_eq!(of("hidden", ObjectKind::Table), Err(ReadOnly::NoIdentity));
    assert!(matches!(
        of("loose", ObjectKind::Table),
        Ok(RowIdentity::Locator { .. })
    ));
    for keyed in ["strict_key", "numbered"] {
        assert!(
            matches!(of(keyed, ObjectKind::Table), Ok(RowIdentity::Key(_))),
            "{keyed}"
        );
    }
    assert!(of("seen", ObjectKind::View).is_err());

    let numbered = session
        .table_structure(&main_table("numbered"))
        .expect("the table is there");
    let id = numbered.column("id").expect("the column is there");
    assert_eq!((id.nullable, id.identity), (false, Some(Identity::ByDefault)));
    let generated = numbered.column("a").and_then(|column| column.generated.clone());
    let generated = generated.expect("the column is generated");
    assert_eq!((generated.expression.as_str(), generated.stored), ("id * 2", true));
}

#[test]
fn an_attached_database_is_a_schema() {
    let folder = Folder::new();
    drop(load(&folder.url("fixture.db", "?mode=rwc")));
    let mut session = open(&shared_memory("attached"));
    let names = |session: &mut dyn Session| -> Vec<String> {
        let schemas = session.schemas().expect("the schemas are listed");
        schemas.into_iter().map(|schema| schema.name).collect()
    };
    assert_eq!(names(&mut *session), ["main"]);
    let file = folder.path("fixture.db");
    let err = fails(&mut *session, &format!("ATTACH '{}' AS `my shop`", file.display()));
    assert!(err.hint.is_some_and(|hint| hint.contains("vfs=unix")));
    let attach = format!("ATTACH 'file:{}?vfs=unix' AS `my shop`;", file.display());
    play(&mut *session, &attach);
    play(&mut *session, "CREATE TEMP TABLE scratch (a);");
    assert_eq!(names(&mut *session), ["main", "my shop", "temp"]);
    let orders = ObjectRef::new(Some("my shop"), "orders");
    let structure = session.table_structure(&orders).expect("the table is there");
    assert_eq!(structure.foreign_keys[0].name, "orders_customer_fk");
    assert_eq!(structure.referenced_by.len(), 1, "{:?}", structure.referenced_by);
    let big = session.schema_objects(Some("my shop")).expect("the objects are listed");
    let big = big.iter().find(|object| object.object.name == "big_table");
    assert_eq!(big.and_then(|big| big.estimated_rows), Some(100_000));
}

#[test]
fn foreign_keys_are_kept() {
    let mut session = load(&shared_memory("foreign-keys"));
    assert_eq!(scalar(&mut *session, "PRAGMA foreign_keys").as_deref(), Some("1"));
    let err = fails(&mut *session, "INSERT INTO orders (customer_id) VALUES (99)");
    assert_eq!(err.sqlstate.as_deref(), Some("23000"), "{err:?}");
}

#[test]
fn a_database_in_memory_lives_as_long_as_a_session_has_it_open() {
    let (one, two) = (shared_memory("one"), shared_memory("two"));
    let mut first = open(&one);
    play(&mut *first, "CREATE TABLE t (a); INSERT INTO t VALUES (1);");
    let mut second = open(&one);
    assert_eq!(scalar(&mut *second, "SELECT count(*) FROM t").as_deref(), Some("1"));
    assert_eq!(open(&two).objects(), Ok(Vec::new()));
    drop(first);
    assert_eq!(scalar(&mut *second, "SELECT count(*) FROM t").as_deref(), Some("1"));
    drop(second);
    assert_eq!(open(&one).objects(), Ok(Vec::new()));
}

fn capped(rows: usize) -> RunOptions {
    RunOptions {
        row_cap: Some(rows),
        ..RunOptions::default()
    }
}

fn count(session: &mut dyn Session, table: &str) -> Option<String> {
    scalar(session, &format!("SELECT count(*) FROM {table}"))
        .as_deref()
        .map(str::to_owned)
}

#[test]
fn a_statement_that_writes_is_saved_whole_or_says_that_it_is_not() {
    const INSERT: &str = "INSERT INTO t VALUES (1), (2), (3) RETURNING a";
    let folder = Folder::new();
    let mut writer = open(&folder.url("returning.db", "?mode=rwc"));
    play(&mut *writer, "CREATE TABLE t (a);");
    let ended = finish(&mut *writer, INSERT, &capped(1));
    assert!(matches!(ended, Ok(Some(Finish::Capped(_)))), "{ended:?}");
    assert_eq!(count(&mut *writer, "t").as_deref(), Some("3"));

    let mut reader = open(&folder.url("returning.db", ""));
    play(&mut *reader, "BEGIN; SELECT * FROM t;");
    let err = finish(&mut *writer, INSERT, &capped(1)).expect_err("a reader holds the file");
    assert!(err.message.contains("locked"), "{err:?}");
    assert_eq!(count(&mut *writer, "t").as_deref(), Some("3"));

    let canceller = writer.canceller();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
    });
    assert_eq!(finish(&mut *writer, INSERT, &capped(1)), Ok(Some(Finish::Cancelled)));
    assert!(stopper.join().is_ok());
    play(&mut *reader, "COMMIT;");
    assert_eq!(count(&mut *writer, "t").as_deref(), Some("3"));
}

#[test]
fn a_key_that_is_checked_at_the_end_is_reported_past_the_row_cap() {
    let mut session = open(&shared_memory("deferred"));
    play(
        &mut *session,
        "CREATE TABLE p (id integer PRIMARY KEY);\n\
         CREATE TABLE c (p integer REFERENCES p DEFERRABLE INITIALLY DEFERRED);",
    );
    let err = finish(
        &mut *session,
        "INSERT INTO c VALUES (1), (2), (3) RETURNING p",
        &capped(1),
    );
    let err = err.expect_err("the rows refer to nothing");
    assert_eq!(err.sqlstate.as_deref(), Some("23000"), "{err:?}");
    assert_eq!(count(&mut *session, "c").as_deref(), Some("0"));
}

#[test]
fn a_statement_with_a_nul_character_does_not_run() {
    let mut session = open(&shared_memory("nul-statement"));
    play(&mut *session, "CREATE TABLE t (a); INSERT INTO t VALUES (1), (2);");
    let err = fails(&mut *session, "DELETE FROM t\0 WHERE a = 1");
    assert_eq!(err.position, Some(14), "{err:?}");
    fails(&mut *session, "DELETE FROM t; SELECT 'a\0b'");
    assert_eq!(count(&mut *session, "t").as_deref(), Some("2"));
}

#[test]
fn a_file_with_a_log_is_not_read_without_it() {
    let folder = Folder::new();
    let mut writer = open(&folder.url("log.db", "?mode=rwc"));
    scalar(&mut *writer, "PRAGMA journal_mode = WAL");
    play(&mut *writer, "CREATE TABLE t (a); INSERT INTO t VALUES (1);");
    std::os::unix::fs::symlink(folder.path("log.db"), folder.path("link.db")).expect("the link is made");
    for name in ["log.db", "link.db"] {
        let err = refused(&folder.url(name, "?immutable=1"));
        assert!(err.message.contains("log.db-wal"), "{err:?}");
        assert!(!err.hint.unwrap_or_default().contains("immutable"));
    }
    drop(writer);
    let mut session = open(&folder.url("log.db", "?immutable=1"));
    assert_eq!(count(&mut *session, "t").as_deref(), Some("1"));
}

#[test]
fn a_stop_while_the_changes_wait_to_be_committed_takes_them_back() {
    let folder = Folder::new();
    let mut session = open(&folder.url("commit.db", "?mode=rwc"));
    play(
        &mut *session,
        "CREATE TABLE t (id integer PRIMARY KEY, a text); INSERT INTO t VALUES (1, 'old');",
    );
    let mut table = edit(&mut *session, "t");
    table.update(0, "a", NewValue::value("new"));
    let mut reader = open(&folder.url("commit.db", ""));
    play(&mut *reader, "BEGIN; SELECT * FROM t;");
    let canceller = session.canceller();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        canceller.cancel();
    });
    let committed = editing::commit(&mut *session, dialect(), &table.changes);
    assert_eq!(committed, Err(ApplyError::Cancelled));
    assert!(stopper.join().is_ok());
    assert_eq!(session.transaction_state(), Transaction::Idle);
    play(&mut *reader, "COMMIT;");
    assert_eq!(scalar(&mut *reader, "SELECT a FROM t").as_deref(), Some("old"));
}

#[test]
fn a_row_that_vacuum_moved_is_not_taken_for_another() {
    let mut session = open(&shared_memory("vacuum"));
    play(
        &mut *session,
        "CREATE TABLE t (a text, b text); INSERT INTO t VALUES ('same', '1'), ('same', '2'), ('same', '3');",
    );
    let mut table = edit(&mut *session, "t");
    table.update(1, "a", NewValue::value("changed"));
    play(&mut *session, "DELETE FROM t WHERE b = '1'; VACUUM;");
    assert_eq!(
        scalar(&mut *session, "SELECT b FROM t WHERE rowid = 2").as_deref(),
        Some("3"),
        "the rows have new numbers"
    );
    assert!(editing::commit(&mut *session, dialect(), &table.changes).is_err());
    assert_eq!(
        scalar(&mut *session, "SELECT count(*) FROM t WHERE a = 'same'").as_deref(),
        Some("2")
    );
}

#[test]
fn an_edit_never_replaces_another_row() {
    let mut session = open(&shared_memory("replaces"));
    play(
        &mut *session,
        "CREATE TABLE t (id integer PRIMARY KEY, code text UNIQUE ON CONFLICT REPLACE);\n\
         INSERT INTO t VALUES (1, 'a'), (2, 'b');",
    );
    let mut table = edit(&mut *session, "t");
    table.update(0, "code", NewValue::value("b"));
    assert!(editing::commit(&mut *session, dialect(), &table.changes).is_err());
    let mut table = edit(&mut *session, "t");
    table.insert(&[("code", NewValue::value("b"))]);
    assert!(editing::commit(&mut *session, dialect(), &table.changes).is_err());
    assert_eq!(count(&mut *session, "t").as_deref(), Some("2"));
}

fn alter(session: &mut dyn Session, table: &str, changes: Vec<Alter>) -> Result<(), CommitError> {
    let table = main_table(table);
    let read = session.table_structure(&table).expect("the table is there");
    let mut edits = TableEdits::new(table, read);
    for change in changes {
        edits.stage(change);
    }
    alter::commit(session, &SqliteDriver, &edits, &|| false, &mut |_| {})
}

#[test]
fn a_rename_reaches_views_triggers_and_foreign_keys() {
    let mut session = open(&shared_memory("renames"));
    play(
        &mut *session,
        "CREATE TABLE t (id integer PRIMARY KEY, a text);\n\
         CREATE TABLE child (t_id integer REFERENCES t (id));\n\
         CREATE VIEW v AS SELECT a FROM t;\n\
         CREATE TRIGGER g AFTER INSERT ON child BEGIN UPDATE t SET a = 'seen' WHERE id = new.t_id; END;\n\
         INSERT INTO t VALUES (1, 'new');",
    );
    let column = Alter::RenameColumn {
        column: "a".to_owned(),
        name: "the state".to_owned(),
    };
    let renamed = alter(
        &mut *session,
        "t",
        vec![column, Alter::RenameTable("orders".to_owned())],
    );
    assert_eq!(renamed, Ok(()));
    play(&mut *session, "INSERT INTO child VALUES (1);");
    assert_eq!(scalar(&mut *session, "SELECT * FROM v").as_deref(), Some("seen"));
    let child = session
        .table_structure(&main_table("child"))
        .expect("the table is there");
    assert_eq!(child.foreign_keys[0].referenced_table, main_table("orders"));
}

#[test]
fn a_column_that_something_needs_is_not_dropped_and_nothing_else_is_changed() {
    let mut session = open(&shared_memory("drops"));
    play(
        &mut *session,
        "CREATE TABLE t (id integer PRIMARY KEY, a text, b text);\nCREATE INDEX by_b ON t (b);",
    );
    let before = session.table_structure(&main_table("t"));
    let drop = |column: &str| Alter::DropColumn(column.to_owned());
    let dropped = alter(&mut *session, "t", vec![drop("a"), drop("b")]);
    assert!(
        matches!(dropped, Err(CommitError::Failed { done: 0, .. })),
        "{dropped:?}"
    );
    assert_eq!(session.table_structure(&main_table("t")), before);
    assert_eq!(session.transaction_state(), Transaction::Idle);
}

#[test]
fn a_lock_is_waited_for_after_a_statement_set_another_timeout() {
    let folder = Folder::new();
    let mut holder = open(&folder.url("timeout.db", "?mode=rwc"));
    play(&mut *holder, "CREATE TABLE t (a);");
    let mut waiting = open(&folder.url("timeout.db", ""));
    play(&mut *waiting, "PRAGMA busy_timeout = 0;");
    play(&mut *holder, "BEGIN EXCLUSIVE; INSERT INTO t VALUES (1);");
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        play(&mut *holder, "COMMIT;");
    });
    assert_eq!(count(&mut *waiting, "t").as_deref(), Some("1"));
    assert!(releaser.join().is_ok());
}

fn disconnected(session: &dyn Session) -> std::sync::mpsc::Receiver<Disconnected> {
    let (tx, rx) = std::sync::mpsc::channel();
    session.canceller().disconnect(OnDisconnected::new(move |what| {
        let _ = tx.send(what);
    }));
    rx
}

#[test]
fn a_session_disconnected_between_runs_has_ended_and_runs_nothing_more() {
    let mut session = open(&shared_memory("disconnect-idle"));
    play(&mut *session, "CREATE TABLE t (a); BEGIN; INSERT INTO t VALUES (1);");
    assert_eq!(disconnected(&*session).try_recv(), Ok(Disconnected::Ended));
    fails(&mut *session, "COMMIT");
}

#[test]
fn disconnecting_ends_a_run_and_its_transaction() {
    let folder = Folder::new();
    let mut session = open(&folder.url("disconnect.db", "?mode=rwc"));
    play(&mut *session, "CREATE TABLE t (a); BEGIN; INSERT INTO t VALUES (1);");
    let canceller = session.canceller();
    let running = std::thread::spawn(move || {
        let endless = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n";
        finish(&mut *session, endless, &RunOptions::default())
    });
    std::thread::sleep(Duration::from_millis(300));
    let (tx, rx) = std::sync::mpsc::channel();
    canceller.disconnect(OnDisconnected::new(move |what| {
        let _ = tx.send(what);
    }));
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(Disconnected::Ended));
    assert!(matches!(running.join(), Ok(Ok(Some(Finish::Cancelled)))));
    let mut after = open(&folder.url("disconnect.db", ""));
    assert_eq!(count(&mut *after, "t").as_deref(), Some("0"));
    play(&mut *after, "INSERT INTO t VALUES (2);");
}

#[test]
fn a_table_is_created_again_with_its_indexes_and_triggers() {
    let mut session = open(&shared_memory("create"));
    let table = "CREATE TABLE t (a text UNIQUE, b integer)";
    let index = "CREATE INDEX t_b ON t (b)";
    let trigger = "CREATE TRIGGER t_a AFTER INSERT ON t BEGIN DELETE FROM t WHERE b < 0; END";
    let view = "CREATE VIEW v AS SELECT a FROM t";
    play(&mut *session, &format!("{table};\n{index};\n{trigger};\n{view};"));
    let listed = session.schema_objects(None).expect("the objects are listed");
    let mut created = |name: &str| {
        let object = listed.iter().find(|object| object.object.name == name);
        session.create_statement(object.expect("the object is listed"))
    };
    assert_eq!(created("t"), Ok(format!("{table};\n\n{index};\n\n{trigger};")));
    assert_eq!(created("v"), Ok(format!("{view};")));
    let triggers = session
        .table_structure(&main_table("t"))
        .expect("the table is there")
        .triggers;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].function, None);
}

#[test]
fn a_large_table_is_not_read_through_to_open_it() {
    let folder = Folder::new();
    let mut writer = open(&folder.url("large.db", "?mode=rwc"));
    play(
        &mut *writer,
        "CREATE TABLE small (id integer PRIMARY KEY, a text);\n\
         INSERT INTO small VALUES (1, 'a');\n\
         CREATE TABLE large (a text, b blob);\n\
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)\n\
         INSERT INTO large SELECT 'row ' || i, zeroblob(200) FROM n;",
    );
    drop(writer);
    let mut bytes = std::fs::read(folder.path("large.db")).expect("the file is there");
    let half = bytes.len() / 2;
    bytes[half..].fill(0xFF);
    std::fs::write(folder.path("large.db"), bytes).expect("the second half is damaged");

    let mut session = open(&folder.url("large.db", ""));
    session.schemas().expect("the schemas are listed");
    assert_eq!(session.schema_objects(None).map(|objects| objects.len()), Ok(2));
    session
        .table_structure(&main_table("large"))
        .expect("the table is there");
    assert_eq!(edit(&mut *session, "small").rows.len(), 1);
    let page = "SELECT a, b, _rowid_ FROM large ORDER BY _rowid_ LIMIT 501";
    let page = finish(&mut *session, page, &RunOptions::default());
    assert!(matches!(page, Ok(Some(Finish::Done(_)))), "{page:?}");
    let err = fails(&mut *session, "SELECT count(*) FROM large");
    assert!(err.message.contains("malformed"), "a scan sees the damage: {err:?}");
}

#[test]
fn a_trigger_keeps_its_own_word_for_conflicts() {
    let mut session = open(&shared_memory("trigger-conflicts"));
    play(
        &mut *session,
        "CREATE TABLE tags (name text UNIQUE);\n\
         CREATE TABLE t (id integer PRIMARY KEY, tag text);\n\
         CREATE TRIGGER t_added AFTER INSERT ON t BEGIN INSERT OR IGNORE INTO tags VALUES (NEW.tag); END;\n\
         CREATE TRIGGER t_changed AFTER UPDATE ON t BEGIN INSERT OR IGNORE INTO tags VALUES (NEW.tag); END;\n\
         INSERT INTO t VALUES (1, 'a'), (2, 'b');",
    );
    let mut table = edit(&mut *session, "t");
    table.update(0, "tag", NewValue::value("b"));
    table.insert(&[("tag", NewValue::value("a"))]);
    assert_eq!(editing::commit(&mut *session, dialect(), &table.changes), Ok(()));
    assert_eq!(count(&mut *session, "tags").as_deref(), Some("2"));
    assert_eq!(count(&mut *session, "t").as_deref(), Some("3"));
}

#[test]
fn a_view_that_searches_text_opens() {
    let mut session = open(&shared_memory("full-text"));
    play(
        &mut *session,
        "CREATE VIRTUAL TABLE notes USING fts5(body);\n\
         INSERT INTO notes VALUES ('a fox'), ('a dog');\n\
         CREATE VIEW foxes AS SELECT body FROM notes WHERE notes MATCH 'fox';",
    );
    let sql = dialect().select_all(&main_table("foxes"));
    assert_eq!(scalar(&mut *session, &sql).as_deref(), Some("a fox"));
}

#[test]
fn an_edited_cell_keeps_the_kind_of_its_value() {
    let mut session = open(&shared_memory("kinds"));
    play(
        &mut *session,
        "CREATE TABLE t (id integer PRIMARY KEY, a, b text, c json);\n\
         INSERT INTO t VALUES (1, '12', 'x', '[1]'), (2, 12, X'00', jsonb('[1]'));",
    );
    let binary = scalar(&mut *session, "SELECT jsonb('[2, 3]')").expect("it has a value");
    let mut table = edit(&mut *session, "t");
    for row in 0..2 {
        table.update(row, "a", NewValue::value("13"));
        table.update(row, "b", NewValue::value("X'01'"));
        table.update(row, "c", NewValue::value(&*binary));
    }
    assert_eq!(editing::commit(&mut *session, dialect(), &table.changes), Ok(()));
    let read = rows(
        &mut *session,
        "SELECT typeof(a), typeof(b), typeof(c) FROM t ORDER BY id",
    );
    let read: Vec<Vec<&str>> = read
        .iter()
        .map(|row| row.iter().map(|kind| kind.as_deref().unwrap_or("")).collect())
        .collect();
    assert_eq!(read, [["text", "text", "text"], ["integer", "blob", "blob"]]);
    let array = scalar(&mut *session, "SELECT json(c) FROM t WHERE id = 2");
    assert_eq!(array.as_deref(), Some("[2,3]"));
    let printed = rows(&mut *session, "SELECT a, b FROM t WHERE a = '13'");
    assert_eq!(printed.len(), 1, "the text is still found as text");
}

#[test]
fn a_number_typed_in_a_filter_is_one_for_a_computed_column() {
    let mut session = open(&shared_memory("computed"));
    play(
        &mut *session,
        "CREATE TABLE t (id integer PRIMARY KEY, price real, qty integer); INSERT INTO t VALUES (1, 5.5, 2), (2, 1.0, 2);\n\
         CREATE VIEW v AS SELECT id, price * qty AS total FROM t;",
    );
    let view = main_table("v");
    let structure = session.table_structure(&view).expect("the view is there");
    let found = |op, value: &str| {
        let query = TableQuery {
            filters: vec![Filter::new("total", op, FilterValue::one(value))],
            ..TableQuery::new(view.clone(), query_columns(&structure))
        };
        query.to_sql(dialect()).expect("the filter can be written")
    };
    for (op, value) in [(FilterOp::Greater, "10.00"), (FilterOp::Equal, "11.00")] {
        let sql = found(op, value);
        assert_eq!(scalar(&mut *session, &sql).as_deref(), Some("1"), "{sql}");
    }
}
