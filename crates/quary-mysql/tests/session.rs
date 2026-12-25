//! What the conformance suite does not ask of the driver: what the servers do that others do not, and
//! stopping a statement when no second connection gets through.

#![allow(clippy::expect_used)]

use std::io;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use quary_core::connection::{format_connection_url, parse_connection_url};
use quary_core::dialect::Dialect;
use quary_core::driver::{
    ConnectionTarget, DISCONNECT_LIMIT, Disconnected, Driver, Event, Finish, OnDisconnected, RunOptions, Session,
    Transaction,
};
use quary_core::error::DbError;
use quary_core::grid::Row;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::SchemaObject;
use quary_core::script::{Cut, OnError, Script, run_script};
use quary_core::split::RunScope;
use quary_core::type_class::TypeClass;
use quary_mysql::{MYSQL, MySqlDriver};
use quary_testkit::{Server, rows, scalar};

const SERVERS: [(Server, MySqlDriver); 2] = [
    (Server::MySql, MySqlDriver::MySql),
    (Server::MariaDb, MySqlDriver::MariaDb),
];

/// Runs `check` on a session to each server that is there.
fn on_each_server(check: impl Fn(Server, &mut dyn Session)) {
    for (server, driver) in SERVERS {
        if let Some(mut session) = quary_testkit::connect(server, &driver) {
            check(server, &mut *session);
        }
    }
}

#[derive(Default)]
struct Ran {
    rows: Vec<Row>,
    notices: Vec<String>,
    finish: Option<Finish>,
}

fn attempt(session: &mut dyn Session, sql: &str, options: &RunOptions) -> Result<Ran, DbError> {
    let mut ran = Ran::default();
    session.run(sql, options, &mut |event| match event {
        Event::Rows(rows) => ran.rows.extend(rows),
        Event::Notice(notice) => ran.notices.push(notice),
        Event::Finished(finish) => ran.finish = Some(finish),
        _ => {}
    })?;
    Ok(ran)
}

fn run(session: &mut dyn Session, sql: &str) -> Ran {
    attempt(session, sql, &RunOptions::default()).unwrap_or_else(|err| panic!("{sql} failed: {err}"))
}

fn capped(rows: usize) -> RunOptions {
    RunOptions {
        row_cap: Some(rows),
        ..RunOptions::default()
    }
}

/// Runs a script that goes on after an error, and returns the errors and the first value of every row.
fn run_all(session: &mut dyn Session, statements: &[&str], options: &RunOptions) -> (Vec<String>, Vec<String>) {
    let sql = statements.join(";\n");
    let cut = Cut::new(&sql, MYSQL.flavor(), RunScope::All, 0..0).expect("the script has a statement");
    let ranges: Vec<_> = cut
        .statements()
        .iter()
        .map(|statement| statement.range.clone())
        .collect();
    let script = Script {
        sql: cut.sql(),
        statements: &ranges,
        cut: Some(&cut),
    };
    let (mut errors, mut values) = (Vec::new(), Vec::new());
    let ran = run_script(
        session,
        &script,
        options,
        OnError::Continue,
        &|| false,
        &mut |event| match event {
            Event::Failed(err) => errors.push(err.message),
            Event::Rows(rows) => values.extend(rows.into_iter().filter_map(|row| Some(row[0].as_deref()?.to_owned()))),
            _ => {}
        },
    );
    assert_eq!(ran, Ok(()));
    (errors, values)
}

/// Stops the session's run after `wait`, and returns when it did.
fn stop_after(session: &dyn Session, wait: Duration) -> thread::JoinHandle<Instant> {
    let canceller = session.canceller();
    thread::spawn(move || {
        thread::sleep(wait);
        canceller.cancel();
        Instant::now()
    })
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_date_without_a_month_is_shown_and_found_again() {
    on_each_server(|server, session| {
        run(
            session,
            "CREATE TEMPORARY TABLE zero (id int PRIMARY KEY, d date, t datetime)",
        );
        run(session, "SET SESSION sql_mode = ''");
        run(
            session,
            "INSERT INTO zero VALUES (1, '0000-00-00', '2026-00-00 00:00:00')",
        );
        run(
            session,
            "SET SESSION sql_mode = 'STRICT_ALL_TABLES,NO_ZERO_DATE,NO_ZERO_IN_DATE'",
        );
        let dialect = MySqlDriver::MySql.dialect();
        for (column, value) in [("d", "0000-00-00"), ("t", "2026-00-00 00:00:00")] {
            assert_eq!(
                scalar(session, &format!("SELECT {column} FROM zero")).as_deref(),
                Some(value)
            );
            let same = dialect.unchanged(column, Some(value), TypeClass::DateTime, "date");
            let found = scalar(session, &format!("SELECT COUNT(*) FROM zero WHERE {same}"));
            assert_eq!(found.as_deref(), Some("1"), "{server:?}: {same}");
        }
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn two_moments_that_print_the_same_are_both_found() {
    on_each_server(|server, session| {
        run(
            session,
            "CREATE TEMPORARY TABLE clocks (at timestamp NOT NULL PRIMARY KEY)",
        );
        run(session, "SET SESSION time_zone = '+00:00'");
        run(
            session,
            "INSERT INTO clocks VALUES ('2026-10-25 00:30:00'), ('2026-10-25 01:30:00')",
        );
        run(session, "SET SESSION time_zone = 'Europe/Brussels'");
        let printed = "2026-10-25 02:30:00";
        let same = MYSQL.holds("at", printed, TypeClass::DateTime, "timestamp");
        let found = scalar(session, &format!("SELECT COUNT(*) FROM clocks WHERE {same}"));
        assert_eq!(found.as_deref(), Some("2"), "{server:?}: {same}");
        run(session, "SET SESSION sql_mode = 'STRICT_ALL_TABLES'");
        for (zone, edge) in [
            ("+00:00", "1970-01-01 00:00:01"),
            ("-05:00", "1969-12-31 19:00:01"),
            ("+05:00", "2038-01-19 08:14:07"),
        ] {
            run(session, "DELETE FROM clocks");
            run(session, &format!("SET SESSION time_zone = '{zone}'"));
            run(session, &format!("INSERT INTO clocks VALUES ('{edge}')"));
            let same = MYSQL.holds("at", edge, TypeClass::DateTime, "timestamp");
            run(session, &format!("DELETE FROM clocks WHERE {same}"));
            let left = scalar(session, "SELECT COUNT(*) FROM clocks");
            assert_eq!(left.as_deref(), Some("0"), "{server:?}: {same}");
        }
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn text_is_written_right_whatever_the_session_was_set_to() {
    let dialect = MySqlDriver::MySql.dialect();
    let value = "C:\\new \"it's\" é";
    let text = dialect.literal(Some(value), TypeClass::Text);
    on_each_server(|server, session| {
        for mode in ["", "NO_BACKSLASH_ESCAPES", "ANSI_QUOTES,PIPES_AS_CONCAT"] {
            run(session, &format!("SET SESSION sql_mode = '{mode}'"));
            assert_eq!(
                scalar(session, &format!("SELECT {text}")).as_deref(),
                Some(value),
                "{server:?} with {mode}"
            );
        }
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_script_is_cut_as_its_session_reads_quotes() {
    on_each_server(|server, session| {
        let sql = [
            "SET SESSION sql_mode = 'NO_BACKSLASH_ESCAPES'",
            r"SELECT 'C:\'",
            "SELECT 'a;b'",
            "SET SESSION sql_mode = 'ANSI_QUOTES'",
            r#"SELECT 'c\'; d' AS "x;y""#,
            "SELECT 4",
        ];
        let (errors, values) = run_all(session, &sql, &RunOptions::default());
        assert!(errors.is_empty(), "{server:?}: {errors:?}");
        assert_eq!(values, [r"C:\", "a;b", "c'; d", "4"], "{server:?}");

        run(session, "SET SESSION sql_mode = 'NO_BACKSLASH_ESCAPES'");
        let stale = [r"SELECT 'C:\'", "SELECT 2", "SELECT 'x'"];
        let (errors, values) = run_all(session, &stale, &RunOptions::default());
        assert!(values.is_empty(), "{server:?}: {values:?}");
        assert!(
            matches!(errors.as_slice(), [why] if why.starts_with("Nothing ran")),
            "{errors:?}"
        );
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_character_set_that_loses_text_is_told_of_once() {
    on_each_server(|server, session| {
        let said = |ran: &Ran, word: &str| ran.notices.iter().any(|notice| notice.contains(word));
        assert!(run(session, "SELECT 1").notices.is_empty(), "{server:?}");
        let set = run(session, "/*!40101 SET NAMES latin1 */");
        assert!(said(&set, "SET NAMES utf8mb4"), "{server:?}: {:?}", set.notices);
        assert!(!said(&run(session, "SET @a = 1"), "SET NAMES"), "it is said once");
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn warnings_are_shown_after_rows_and_counted_after_a_write() {
    on_each_server(|server, session| {
        let warned = run(session, "SELECT CAST('12abc' AS SIGNED)");
        assert!(
            warned.notices.iter().any(|notice| notice.starts_with("Warning: ")),
            "{server:?}: {:?}",
            warned.notices
        );
        run(session, "CREATE TEMPORARY TABLE short (a tinyint)");
        run(session, "SET SESSION sql_mode = ''");
        let cut = run(session, "INSERT INTO short VALUES (300), (400), (5)");
        assert_eq!(cut.notices, ["The server has 2 warnings. SHOW WARNINGS lists them."]);
        assert_eq!(scalar(session, "SELECT ROW_COUNT()").as_deref(), Some("3"));
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_call_shows_its_first_result_and_says_what_it_left_out() {
    on_each_server(|server, session| {
        run(session, "DROP PROCEDURE IF EXISTS quary_two_results");
        run(
            session,
            "CREATE PROCEDURE quary_two_results() BEGIN SELECT 1; SELECT 2; SELECT 3; END",
        );
        let called = run(session, "CALL quary_two_results()");
        run(session, "DROP PROCEDURE quary_two_results");
        assert_eq!(called.rows, [Row::from([Some("1".into())])], "{server:?}");
        assert!(matches!(called.finish, Some(Finish::Done(_))), "{:?}", called.finish);
        assert_eq!(
            called.notices,
            ["The call returned more than one result. Quary shows the first and left out 2."]
        );
        assert_eq!(scalar(session, "SELECT 'next'").as_deref(), Some("next"));
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_statement_that_writes_runs_to_its_end_past_the_row_cap() {
    on_each_server(|server, session| {
        run(session, "DROP PROCEDURE IF EXISTS quary_writes_late");
        run(session, "CREATE TEMPORARY TABLE late (id int)");
        run(
            session,
            "CREATE PROCEDURE quary_writes_late() BEGIN SELECT id FROM big_table; INSERT INTO late VALUES (1); END",
        );
        let called = attempt(session, "CALL quary_writes_late()", &capped(10)).expect("the call runs");
        run(session, "DROP PROCEDURE quary_writes_late");
        assert_eq!(called.rows.len(), 10, "{server:?}");
        assert!(matches!(called.finish, Some(Finish::Capped(_))), "{:?}", called.finish);
        assert_eq!(scalar(session, "SELECT COUNT(*) FROM late").as_deref(), Some("1"));
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_capped_query_keeps_the_transaction_and_the_session_it_ran_in() {
    let endless = "SELECT a.id FROM big_table a CROSS JOIN big_table b";
    on_each_server(|server, session| {
        run(session, "CREATE TEMPORARY TABLE kept (id int)");
        run(session, "BEGIN");
        run(session, "INSERT INTO kept VALUES (1)");
        for _ in 0..3 {
            let ran = attempt(session, endless, &capped(5)).expect("the query runs");
            assert!(matches!(ran.finish, Some(Finish::Capped(_))), "{:?}", ran.finish);
            assert_eq!(session.transaction_state(), Transaction::Open, "{server:?}");
            assert_eq!(scalar(session, "SELECT COUNT(*) FROM kept").as_deref(), Some("1"));
        }
        run(session, "COMMIT");
        assert_eq!(session.transaction_state(), Transaction::Idle);
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_query_stopped_at_the_row_cap_says_that_a_function_may_have_written() {
    on_each_server(|server, session| {
        run(session, "DROP FUNCTION IF EXISTS quary_counts");
        run(session, "CREATE TEMPORARY TABLE counted (id int)");
        run(
            session,
            "CREATE FUNCTION quary_counts(a int) RETURNS int MODIFIES SQL DATA \
             BEGIN INSERT INTO counted VALUES (a); RETURN a; END",
        );
        let endless = "SELECT quary_counts(a.id) FROM big_table a CROSS JOIN big_table b";
        let cut = attempt(session, endless, &capped(5));
        let kept = scalar(session, "SELECT COUNT(*) FROM counted");
        run(session, "DROP FUNCTION quary_counts");
        let cut = cut.expect("the query runs");
        assert!(matches!(cut.finish, Some(Finish::Capped(_))), "{:?}", cut.finish);
        assert!(
            cut.notices.iter().any(|notice| notice.contains("quary_counts")),
            "{server:?}: {:?}, {kept:?} rows are left",
            cut.notices
        );
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn stopping_a_definition_says_that_it_saved_what_came_before_it() {
    on_each_server(|server, session| {
        run(session, "DROP TABLE IF EXISTS quary_saved, quary_slow");
        run(session, "CREATE TABLE quary_saved (id int)");
        run(session, "BEGIN");
        run(session, "INSERT INTO quary_saved VALUES (1)");
        let stopper = stop_after(session, Duration::from_millis(300));
        let slow = run(
            session,
            "CREATE TABLE quary_slow AS SELECT id FROM big_table WHERE SLEEP(0.01) = 0",
        );
        stopper.join().expect("the canceller does not panic");
        run(session, "ROLLBACK");
        let saved = scalar(session, "SELECT COUNT(*) FROM quary_saved");
        run(session, "DROP TABLE IF EXISTS quary_saved, quary_slow");
        assert_eq!(slow.finish, Some(Finish::Cancelled), "{server:?}");
        assert_eq!(saved.as_deref(), Some("1"), "{server:?}");
        assert!(
            slow.notices
                .iter()
                .any(|notice| notice.contains("had saved the open transaction")),
            "{:?}",
            slow.notices
        );
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn stopping_a_write_leaves_the_transaction_open_without_it() {
    on_each_server(|server, session| {
        run(session, "CREATE TEMPORARY TABLE stopped (id int)");
        run(session, "BEGIN");
        run(session, "INSERT INTO stopped VALUES (1)");
        let stopper = stop_after(session, Duration::from_millis(300));
        let slow = run(
            session,
            "INSERT INTO stopped SELECT id FROM big_table WHERE SLEEP(0.01) = 0",
        );
        stopper.join().expect("the canceller does not panic");
        assert_eq!(slow.finish, Some(Finish::Cancelled), "{server:?}");
        assert_eq!(session.transaction_state(), Transaction::Open);
        assert_eq!(scalar(session, "SELECT COUNT(*) FROM stopped").as_deref(), Some("1"));
        run(session, "ROLLBACK");
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_definition_ends_the_transaction_as_the_server_does() {
    on_each_server(|server, session| {
        run(session, "DROP TABLE IF EXISTS quary_implicit_commit");
        run(session, "BEGIN");
        assert_eq!(session.transaction_state(), Transaction::Open);
        run(session, "CREATE TABLE quary_implicit_commit (id int)");
        assert_eq!(session.transaction_state(), Transaction::Idle, "{server:?}");
        run(session, "DROP TABLE quary_implicit_commit");
        run(session, "SET autocommit = 0");
        run(session, "SELECT COUNT(*) FROM orders");
        assert_eq!(session.transaction_state(), Transaction::Open, "{server:?}");
        run(session, "ROLLBACK");
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_connection_the_server_ended_is_noticed_without_asking() {
    for (server, driver) in SERVERS {
        let (Some(mut idle), Some(mut other)) = (
            quary_testkit::connect(server, &driver),
            quary_testkit::connect(server, &driver),
        ) else {
            continue;
        };
        run(&mut *idle, "BEGIN");
        assert!(!idle.was_ended() && idle.check(Duration::from_secs(5)).is_ok());
        assert_eq!(idle.transaction_state(), Transaction::Open, "a look changes nothing");
        let id = scalar(&mut *idle, "SELECT CONNECTION_ID()").expect("a connection has an id");
        run(&mut *other, &format!("KILL CONNECTION {id}"));
        let limit = Instant::now() + Duration::from_secs(5);
        while !idle.was_ended() && Instant::now() < limit {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(idle.was_ended() && idle.is_closed(), "{server:?}");
        assert!(idle.check(Duration::from_secs(5)).is_err());
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_row_another_transaction_changes_is_not_waited_for() {
    for (server, driver) in SERVERS {
        let (Some(mut session), Some(mut other)) = (
            quary_testkit::connect(server, &driver),
            quary_testkit::connect(server, &driver),
        ) else {
            continue;
        };
        run(&mut *session, "DROP TABLE IF EXISTS quary_held");
        run(&mut *session, "CREATE TABLE quary_held (id int PRIMARY KEY, a int)");
        run(&mut *session, "INSERT INTO quary_held VALUES (1, 1), (2, 2)");
        run(&mut *other, "BEGIN");
        run(&mut *other, "UPDATE quary_held SET a = 9 WHERE id = 1");
        let lock = driver.dialect().row_lock().expect("both servers hold rows");
        run(&mut *session, "BEGIN");
        run(&mut *session, lock.limit_wait);
        let mut count = |id: u32| {
            let sql = format!(
                "SELECT COUNT(*) FROM (SELECT 1 FROM quary_held WHERE id = {id}\n{}) AS held",
                lock.clause
            );
            attempt(&mut *session, &sql, &RunOptions::default()).map(|ran| ran.rows.len())
        };
        assert_eq!(count(2).expect("nobody holds the row"), 1);
        let busy = count(1).err().and_then(|err| err.sqlstate);
        assert_eq!(busy.as_deref(), Some(lock.timed_out), "{server:?}");
        run(&mut *session, "ROLLBACK");
        run(&mut *other, "ROLLBACK");
        run(&mut *session, "DROP TABLE quary_held");
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_repeated_query_cannot_write() {
    on_each_server(|server, session| {
        run(session, "DROP TABLE IF EXISTS quary_repeated");
        run(session, "DROP FUNCTION IF EXISTS quary_writes");
        run(session, "CREATE TABLE quary_repeated (id int)");
        run(
            session,
            "CREATE FUNCTION quary_writes() RETURNS int MODIFIES SQL DATA \
             BEGIN INSERT INTO quary_repeated VALUES (1); RETURN 1; END",
        );
        let options = RunOptions {
            read_only: true,
            ..RunOptions::default()
        };
        let refused = attempt(session, "SELECT quary_writes()", &options).err();
        let read = attempt(session, "SELECT COUNT(*) FROM quary_repeated", &options).expect("a read runs");
        run(session, "DROP FUNCTION quary_writes");
        run(session, "DROP TABLE quary_repeated");
        let code = refused.and_then(|err| err.sqlstate);
        assert_eq!(code.as_deref(), Some("25006"), "{server:?}");
        assert_eq!(read.rows, [Row::from([Some("0".into())])]);
        assert_eq!(session.transaction_state(), Transaction::Idle);
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn text_a_column_cannot_hold_is_explained() {
    on_each_server(|server, session| {
        run(
            session,
            "CREATE TEMPORARY TABLE narrow (a varchar(9) CHARACTER SET latin1 COLLATE latin1_swedish_ci)",
        );
        let sql = "SELECT * FROM narrow WHERE a = '日本'";
        let Err(err) = attempt(session, sql, &RunOptions::default()) else {
            panic!("{server:?} compares them");
        };
        assert!(
            err.hint.is_some_and(|hint| hint.contains("character set")),
            "{server:?}"
        );
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_create_statement_makes_the_same_table_in_the_same_place() {
    let table = ObjectRef::new(Some("quary"), "quary_created \\ `x`");
    let object = SchemaObject {
        object: table.clone(),
        kind: ObjectKind::Table,
        estimated_rows: None,
        comment: None,
        arguments: None,
    };
    let name = MySqlDriver::MySql.dialect().qualified(&table);
    on_each_server(|server, session| {
        run(session, &format!("DROP TABLE IF EXISTS {name}"));
        run(
            session,
            &format!(
                "CREATE TABLE {name} (id int AUTO_INCREMENT PRIMARY KEY, customer bigint, \
                 path varchar(20) DEFAULT 'C:\\\\new', KEY by_path (path(5)), \
                 CONSTRAINT quary_created_fk FOREIGN KEY (customer) REFERENCES customers (id), \
                 CONSTRAINT quary_created_ck CHECK (path <> 'it''s'))"
            ),
        );
        run(
            session,
            &format!(
                "CREATE TRIGGER quary_created_touch BEFORE UPDATE ON {name} FOR EACH ROW BEGIN SET NEW.path = 'a;b'; END"
            ),
        );
        let before = session.table_structure(&table).expect("the table has a structure");
        run(session, "SET SESSION sql_mode = 'ANSI_QUOTES'");
        let created = session.create_statement(&object).expect("the table can be written");
        run(session, "SET SESSION sql_mode = ''");
        run(session, &format!("DROP TABLE {name}"));
        for statement in quary_core::split::split(&created, MySqlDriver::MySql.dialect().flavor()) {
            run(session, statement.text(&created));
        }
        let after = session.table_structure(&table).expect("the table is back");
        run(session, &format!("DROP TABLE {name}"));
        assert_eq!(after.columns, before.columns, "{server:?}\n{created}");
        assert_eq!(after.checks, before.checks, "{server:?}");
        assert_eq!(after.indexes, before.indexes, "{server:?}");
        assert_eq!(after.foreign_keys, before.foreign_keys, "{server:?}");
        assert_eq!(after.triggers, before.triggers, "{server:?}");
        assert!(before.foreign_keys.len() == 1 && before.triggers.len() == 1);
    });
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_table_locked_for_writing_still_has_a_structure() {
    let table = ObjectRef::new(Some("quary"), "orders");
    for (server, driver) in SERVERS {
        let (Some(mut session), Some(mut other)) = (
            quary_testkit::connect(server, &driver),
            quary_testkit::connect(server, &driver),
        ) else {
            continue;
        };
        run(&mut *other, "LOCK TABLES orders WRITE");
        let asked = Instant::now();
        let structure = session.table_structure_unless_locked(&table);
        let took = asked.elapsed();
        run(&mut *other, "UNLOCK TABLES");
        assert_eq!(structure.map(|structure| structure.columns.len()), Ok(4), "{server:?}");
        assert!(took < Duration::from_secs(3), "{server:?}: {took:?}");
    }
}

#[test]
#[ignore = "needs a MariaDB server"]
fn a_table_that_is_being_replaced_does_not_hold_up_its_structure_for_long() {
    let driver = MySqlDriver::MariaDb;
    let (Some(mut session), Some(mut other)) = (
        quary_testkit::connect(Server::MariaDb, &driver),
        quary_testkit::connect(Server::MariaDb, &driver),
    ) else {
        return;
    };
    run(
        &mut *other,
        "CREATE OR REPLACE TABLE quary_replaced (id int PRIMARY KEY)",
    );
    let before = scalar(&mut *session, "SELECT @@SESSION.lock_wait_timeout");
    let stop = other.canceller();
    let replacing = thread::spawn(move || {
        let _ = attempt(
            &mut *other,
            "CREATE OR REPLACE TABLE quary_replaced AS SELECT SLEEP(20) AS id",
            &RunOptions::default(),
        );
    });
    thread::sleep(Duration::from_millis(500));
    let asked = Instant::now();
    let structure = session.table_structure_unless_locked(&ObjectRef::new(Some("quary"), "quary_replaced"));
    let took = asked.elapsed();
    stop.cancel();
    replacing.join().expect("the other session does not panic");
    let after = scalar(&mut *session, "SELECT @@SESSION.lock_wait_timeout");
    run(&mut *session, "DROP TABLE IF EXISTS quary_replaced");
    let code = structure.err().and_then(|err| err.sqlstate);
    assert_eq!(code.as_deref(), Some("55P03"));
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert_eq!(after, before, "the setting is put back");
}

#[test]
#[ignore = "needs a MariaDB server"]
fn a_table_that_is_being_made_does_not_hold_up_the_list() {
    let driver = MySqlDriver::MariaDb;
    let (Some(mut session), Some(mut other)) = (
        quary_testkit::connect(Server::MariaDb, &driver),
        quary_testkit::connect(Server::MariaDb, &driver),
    ) else {
        return;
    };
    run(&mut *session, "DROP TABLE IF EXISTS quary_in_the_making");
    let before = scalar(&mut *session, "SELECT @@SESSION.lock_wait_timeout");
    let stop = other.canceller();
    let making = thread::spawn(move || {
        let _ = attempt(
            &mut *other,
            "CREATE TABLE quary_in_the_making AS SELECT SLEEP(20) AS id",
            &RunOptions::default(),
        );
    });
    thread::sleep(Duration::from_millis(500));
    let asked = Instant::now();
    let listed = session.schema_objects(Some("quary"));
    let objects = session.objects();
    let took = asked.elapsed();
    stop.cancel();
    making.join().expect("the other session does not panic");
    let after = scalar(&mut *session, "SELECT @@SESSION.lock_wait_timeout");
    run(&mut *session, "DROP TABLE IF EXISTS quary_in_the_making");
    let listed = listed.expect("the list comes without the table's details");
    let made = listed.iter().find(|object| object.object.name == "quary_in_the_making");
    assert_eq!(made.map(|object| object.comment.as_deref()), Some(None));
    assert!(objects.is_ok_and(|objects| objects.len() > 1));
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert_eq!(after, before, "the setting is put back");
}

/// Copies everything between `client` and `server` until either of them closes.
fn join(client: TcpStream, server: TcpStream) {
    for (from, to) in [(&client, &server), (&server, &client)] {
        let (Ok(mut from), Ok(mut to)) = (from.try_clone(), to.try_clone()) else {
            return;
        };
        thread::spawn(move || {
            let _ = io::copy(&mut from, &mut to);
            let _ = to.shutdown(Shutdown::Both);
        });
    }
}

/// The server behind a door that lets the first `admitted` connections in and turns away the others, as a
/// server with no free connection does.
fn behind_a_door(server: Server, admitted: usize) -> ConnectionTarget {
    let mut parsed = parse_connection_url(&server.target().0).expect("the fixture's URL is valid");
    let at = format!(
        "{}:{}",
        parsed.config.host,
        parsed.config.port.expect("the fixture's URL has a port")
    );
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port is free");
    let door = listener.local_addr().expect("the door has an address");
    thread::spawn(move || {
        for client in listener.incoming().flatten().take(admitted) {
            if let Ok(server) = TcpStream::connect(&at) {
                join(client, server);
            }
        }
    });
    parsed.config.host = door.ip().to_string();
    parsed.config.port = Some(door.port());
    ConnectionTarget::new(format_connection_url(&parsed.config, parsed.password.as_ref()))
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_query_that_cannot_be_stopped_is_left_with_its_connection() {
    for (server, driver) in SERVERS {
        if quary_testkit::connect(server, &driver).is_none() {
            continue;
        }
        let mut session = driver
            .connect(&behind_a_door(server, 1))
            .expect("the door is open once");
        let stopper = stop_after(&*session, Duration::from_millis(300));
        let slow = run(&mut *session, "SELECT SLEEP(20)");
        let stopped = stopper.join().expect("the canceller does not panic");
        assert_eq!(slow.finish, Some(Finish::Cancelled), "{server:?}");
        assert!(stopped.elapsed() < Duration::from_secs(6), "{server:?}");
        assert!(
            slow.notices
                .iter()
                .any(|notice| notice.contains("closed the connection")),
            "{:?}",
            slow.notices
        );
        assert!(session.is_closed());
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_script_ends_when_the_row_cap_cost_it_its_connection() {
    let endless = "SELECT a.id FROM quary.big_table a CROSS JOIN quary.big_table b CROSS JOIN quary.big_table c";
    let script = ["USE information_schema", endless, "SELECT DATABASE()"];
    for (server, driver) in SERVERS {
        if quary_testkit::connect(server, &driver).is_none() {
            continue;
        }
        let mut session = driver
            .connect(&behind_a_door(server, 1))
            .expect("the door is open once");
        let (errors, values) = run_all(&mut *session, &script, &capped(1));
        assert_eq!(values.len(), 1, "{server:?}: the last statement ran: {values:?}");
        assert!(
            errors.len() == 1 && errors[0].contains("connection was closed"),
            "{server:?}: {errors:?}"
        );
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_script_goes_on_when_the_rest_of_a_capped_query_came_soon() {
    let slow = "SELECT REPEAT('x', 40000), SLEEP(0.3) FROM quary.big_table LIMIT 5";
    let script = ["USE information_schema", slow, "SELECT DATABASE()"];
    for (server, driver) in SERVERS {
        if quary_testkit::connect(server, &driver).is_none() {
            continue;
        }
        let mut session = driver
            .connect(&behind_a_door(server, 1))
            .expect("the door is open once");
        let (errors, values) = run_all(&mut *session, &script, &capped(1));
        assert!(errors.is_empty(), "{server:?}: {errors:?}");
        assert_eq!(
            values.last().map(String::as_str),
            Some("information_schema"),
            "{server:?}"
        );
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_transaction_outlives_a_stop_that_does_not_get_through() {
    for (server, driver) in SERVERS {
        if quary_testkit::connect(server, &driver).is_none() {
            continue;
        }
        let mut session = driver
            .connect(&behind_a_door(server, 1))
            .expect("the door is open once");
        run(&mut *session, "BEGIN");
        run(&mut *session, "SELECT COUNT(*) FROM orders");
        let stopper = stop_after(&*session, Duration::from_millis(200));
        let slow = run(&mut *session, "SELECT SLEEP(2)");
        stopper.join().expect("the canceller does not panic");
        assert!(
            slow.notices.iter().any(|notice| notice.contains("it ran on")),
            "{server:?}: {:?}",
            slow.notices
        );
        assert_eq!(session.transaction_state(), Transaction::Open, "{server:?}");
        run(&mut *session, "ROLLBACK");
    }
}

/// Disconnects a session while it runs a slow query in a transaction that holds a row, and returns what
/// became of it and what was left of the lock.
fn disconnected(driver: MySqlDriver, target: &ConnectionTarget, server: Server) -> (Disconnected, bool) {
    let mut watcher = driver
        .connect(&ConnectionTarget::new(server.target().0))
        .expect("the server lets another connection in");
    let mut session = driver.connect(target).expect("the server lets a connection in");
    let id = scalar(&mut *session, "SELECT CONNECTION_ID()").expect("a connection has an id");
    run(&mut *session, "BEGIN");
    rows(&mut *session, "SELECT * FROM orders WHERE id = 1 FOR UPDATE");
    let canceller = session.canceller();
    let running = thread::spawn(move || {
        let _ = session.run("DO SLEEP(6)", &RunOptions::default(), &mut |_| {});
        session.is_closed()
    });
    thread::sleep(Duration::from_millis(300));
    let (said, heard) = mpsc::channel();
    canceller.disconnect(OnDisconnected::new(move |what| {
        let _ = said.send(what);
    }));
    let what = heard
        .recv_timeout(DISCONNECT_LIMIT + Duration::from_secs(1))
        .expect("a disconnect always answers");
    let listed = format!("SELECT COUNT(*) FROM information_schema.processlist WHERE id = {id}");
    let is_listed = scalar(&mut *watcher, &listed).as_deref() == Some("1");
    assert!(
        running.join().expect("the run does not panic"),
        "{server:?}: the session is closed"
    );
    (what, is_listed)
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_disconnect_ends_the_connection_on_the_server_or_says_that_nobody_knows() {
    for (server, driver) in SERVERS {
        if quary_testkit::connect(server, &driver).is_none() {
            continue;
        }
        let direct = ConnectionTarget::new(server.target().0);
        assert_eq!(
            disconnected(driver, &direct, server),
            (Disconnected::Ended, false),
            "{server:?}"
        );
        let (what, _) = disconnected(driver, &behind_a_door(server, 1), server);
        assert_eq!(what, Disconnected::Unconfirmed, "{server:?}");
    }
}

#[test]
fn the_dialect_is_shared_by_both_drivers() {
    let name = MYSQL.quote_ident("a`b");
    for (_, driver) in SERVERS {
        assert_eq!(driver.dialect().quote_ident("a`b"), name);
    }
}
