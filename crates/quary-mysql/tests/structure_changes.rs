//! Changes to the structure of a table on MySQL and MariaDB, where each statement commits by itself and a
//! column is repeated whole.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use quary_core::alter::{Alter, AlterError, CommitError, NewCheck, NewColumn, TableEdits, commit, compare};
use quary_core::changes::Standing;
use quary_core::driver::{RunOptions, Session};
use quary_core::object::ObjectRef;
use quary_mysql::MySqlDriver;
use quary_testkit::{Server, scalar};

const SERVERS: [(Server, MySqlDriver); 2] = [
    (Server::MySql, MySqlDriver::MySql),
    (Server::MariaDb, MySqlDriver::MariaDb),
];

fn connect(server: Server, driver: &MySqlDriver) -> Option<Box<dyn Session>> {
    quary_testkit::connect(server, driver)
}

fn play(session: &mut dyn Session, statements: &[&str]) {
    for sql in statements {
        let ran = session.run(sql, &RunOptions::default(), &mut |_| {});
        ran.unwrap_or_else(|err| panic!("{sql} failed: {err}"));
    }
}

fn text(value: &str) -> String {
    value.to_owned()
}

fn table(name: &str) -> ObjectRef {
    ObjectRef::new(Some("quary"), name)
}

fn staged(session: &mut dyn Session, name: &str, changes: Vec<Alter>) -> TableEdits {
    let read = session.table_structure(&table(name)).expect("the structure is read");
    let mut edits = TableEdits::new(table(name), read);
    for change in changes {
        edits.stage(change);
    }
    edits
}

fn change(session: &mut dyn Session, driver: MySqlDriver, name: &str, changes: Vec<Alter>) -> Result<(), CommitError> {
    let edits = staged(session, name, changes);
    commit(session, &driver, &edits, &|| false, &mut |_| {})
}

/// The definitions of the table's columns as the server writes them.
fn definitions(session: &mut dyn Session, name: &str) -> Vec<String> {
    let structure = session.table_structure(&table(name)).expect("the structure is read");
    let create = structure.source.expect("the user may see the whole table").create;
    let lines = create.lines().map(|line| line.trim().trim_end_matches(','));
    lines.filter(|line| line.starts_with('`')).map(text).collect()
}

fn retype(column: &str, type_name: &str) -> Alter {
    Alter::SetType {
        column: text(column),
        type_name: text(type_name),
        using: None,
    }
}

fn set_default(column: &str, default: &str) -> Alter {
    Alter::SetDefault {
        column: text(column),
        default: Some(text(default)),
    }
}

fn not_null(column: &str) -> Alter {
    Alter::SetNullable {
        column: text(column),
        nullable: false,
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_changed_or_moved_column_keeps_what_the_structure_does_not_show() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_keeps",
                "CREATE TABLE quary_keeps (id int NOT NULL AUTO_INCREMENT PRIMARY KEY, \
                 code varchar(20) CHARACTER SET latin1 COLLATE latin1_bin DEFAULT 'a, (b', \
                 changed timestamp(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3), \
                 hidden int DEFAULT 5 INVISIBLE, doc json, twice int GENERATED ALWAYS AS (hidden * 2) STORED)",
                "INSERT INTO quary_keeps (code, doc) VALUES ('x', '[1]')",
            ],
        );
        let before = definitions(session, "quary_keeps");
        let comment = |column: &str, comment: Option<&str>| Alter::SetComment {
            column: text(column),
            comment: comment.map(text),
        };
        let all = ["id", "code", "changed", "hidden", "doc", "twice"];
        let commented = all.iter().map(|column| comment(column, Some("it's a \\ b"))).collect();
        change(session, driver, "quary_keeps", commented).expect("every column takes a comment");
        let structure = session
            .table_structure(&table("quary_keeps"))
            .expect("the structure is read");
        assert!(
            structure
                .columns
                .iter()
                .all(|c| c.comment.as_deref() == Some("it's a \\ b"))
        );
        let plain = all.iter().map(|column| comment(column, None)).collect();
        change(session, driver, "quary_keeps", plain).expect("every comment goes");
        assert_eq!(definitions(session, "quary_keeps"), before, "{server:?}");

        let order = |columns: [&str; 6]| Alter::OrderColumns(columns.map(text).to_vec());
        let reversed = order(["twice", "doc", "hidden", "changed", "code", "id"]);
        change(session, driver, "quary_keeps", vec![reversed]).expect("the columns change places");
        let mut moved = definitions(session, "quary_keeps");
        moved.reverse();
        assert_eq!(moved, before, "{server:?}");
        change(session, driver, "quary_keeps", vec![order(all)]).expect("the columns go back");

        let changes = vec![retype("code", "varchar(40)"), not_null("code"), not_null("hidden")];
        change(session, driver, "quary_keeps", changes).expect("the values fit");
        let now = definitions(session, "quary_keeps");
        assert!(now[1].starts_with("`code` varchar(40) CHARACTER SET latin1 COLLATE latin1_bin NOT NULL"));
        assert!(
            now[3].contains("NOT NULL") && now[3].contains("INVISIBLE"),
            "{}",
            now[3]
        );
        assert_eq!(scalar(session, "SELECT code FROM quary_keeps").as_deref(), Some("x"));
        play(session, &["DROP TABLE quary_keeps"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_value_that_does_not_fit_stops_the_change_and_what_came_before_stays() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "SET SESSION sql_mode = 'ANSI_QUOTES'",
                "DROP TABLE IF EXISTS quary_strict",
                "CREATE TABLE quary_strict (a varchar(20), b int)",
                "INSERT INTO quary_strict VALUES ('longer than five', NULL)",
            ],
        );
        for refused in [retype("a", "varchar(5)"), retype("a", "int"), not_null("b")] {
            let outcome = change(session, driver, "quary_strict", vec![refused]);
            assert!(
                matches!(outcome, Err(CommitError::Failed { done: 0, .. })),
                "{outcome:?}"
            );
        }
        assert_eq!(
            scalar(session, "SELECT a FROM quary_strict").as_deref(),
            Some("longer than five")
        );
        let rename = Alter::RenameColumn {
            column: text("a"),
            name: text("title"),
        };
        let outcome = change(session, driver, "quary_strict", vec![rename, not_null("b")]);
        assert!(
            matches!(outcome, Err(CommitError::Failed { done: 1, .. })),
            "{outcome:?}"
        );
        assert!(definitions(session, "quary_strict")[0].starts_with("`title`"));
        assert_eq!(
            scalar(session, "SELECT @@SESSION.sql_mode").as_deref(),
            Some("ANSI_QUOTES"),
            "the mode is put back"
        );
        play(session, &["DROP TABLE quary_strict"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_table_that_someone_uses_is_not_waited_for_long() {
    for (server, driver) in SERVERS {
        let (Some(mut session), Some(mut other)) = (connect(server, &driver), connect(server, &driver)) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_used",
                "CREATE TABLE quary_used (a int)",
                "SET SESSION lock_wait_timeout = 1234",
            ],
        );
        play(&mut *other, &["START TRANSACTION", "SELECT * FROM quary_used"]);
        let added = NewColumn {
            name: text("b"),
            type_name: text("int"),
            nullable: true,
            ..NewColumn::default()
        };
        let asked = Instant::now();
        let outcome = change(session, driver, "quary_used", vec![Alter::AddColumn(added.clone())]);
        assert!(asked.elapsed() < Duration::from_secs(15));
        assert!(matches!(outcome, Err(CommitError::Busy(_))), "{outcome:?}");
        assert_eq!(
            scalar(session, "SELECT @@SESSION.lock_wait_timeout").as_deref(),
            Some("1234")
        );
        play(&mut *other, &["ROLLBACK"]);
        change(session, driver, "quary_used", vec![Alter::AddColumn(added)]).expect("nobody uses the table");
        play(session, &["DROP TABLE quary_used"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_change_by_someone_else_that_the_structure_does_not_show_is_seen() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_seen",
                "CREATE TABLE quary_seen (id int NOT NULL AUTO_INCREMENT PRIMARY KEY, a varchar(9))",
            ],
        );
        let edits = staged(session, "quary_seen", vec![not_null("a")]);
        play(session, &["INSERT INTO quary_seen (a) VALUES ('x'), ('y')"]);
        let mut attempt = |edits: &TableEdits| commit(session, &driver, edits, &|| false, &mut |_| {});
        assert_eq!(attempt(&edits), Ok(()), "more rows are no change");
        let edits = staged(session, "quary_seen", vec![retype("a", "varchar(20)")]);
        play(
            session,
            &["ALTER TABLE quary_seen MODIFY COLUMN a varchar(9) COLLATE utf8mb4_bin NOT NULL"],
        );
        let outcome = commit(session, &driver, &edits, &|| false, &mut |_| {});
        assert!(matches!(outcome, Err(CommitError::Changed(_))), "{outcome:?}");
        play(session, &["DROP TABLE quary_seen"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_default_that_the_server_prints_with_a_question_mark_is_not_written_back() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_marks",
                "CREATE TABLE quary_marks (a varchar(9) DEFAULT 'why?' COMMENT 'why?', b int COMMENT 'why?')",
            ],
        );
        let before = definitions(session, "quary_marks");
        let refused = change(session, driver, "quary_marks", vec![not_null("a")]);
        assert!(
            matches!(refused, Err(CommitError::Unwritten(AlterError::Unsupported { .. }))),
            "{refused:?}"
        );
        assert_eq!(definitions(session, "quary_marks"), before);
        change(session, driver, "quary_marks", vec![not_null("b")]).expect("a comment is printed as it is");
        assert!(definitions(session, "quary_marks")[1].ends_with("COMMENT 'why?'"));
        play(session, &["DROP TABLE quary_marks"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_timestamp_gets_no_default_that_nobody_wrote() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_moments",
                "CREATE TABLE quary_moments (a int, seen timestamp NULL)",
                "SET SESSION explicit_defaults_for_timestamp = 0",
            ],
        );
        change(session, driver, "quary_moments", vec![not_null("seen")]).expect("there are no rows");
        let seen = definitions(session, "quary_moments")[1].to_ascii_uppercase();
        assert!(
            seen.contains("NOT NULL") && !seen.contains("CURRENT_TIMESTAMP"),
            "{server:?}: {seen}"
        );
        assert_eq!(
            scalar(session, "SELECT @@SESSION.explicit_defaults_for_timestamp").as_deref(),
            Some("0"),
            "it is put back"
        );
        play(session, &["DROP TABLE quary_moments"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_refused_type_leaves_all_of_the_column_as_it_was() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_whole",
                "CREATE TABLE quary_whole (a varchar(20) DEFAULT 'old', b int)",
                "INSERT INTO quary_whole VALUES ('no number', 1)",
            ],
        );
        let before = definitions(session, "quary_whole");
        let comment = Alter::SetComment {
            column: text("b"),
            comment: Some(text("new")),
        };
        let changes = vec![retype("a", "int"), set_default("a", "7"), comment];
        let refused = change(session, driver, "quary_whole", changes);
        assert!(
            matches!(refused, Err(CommitError::Failed { done: 0, .. })),
            "{refused:?}"
        );
        assert_eq!(definitions(session, "quary_whole"), before, "{server:?}");
        play(session, &["DROP TABLE quary_whole"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_check_goes_in_the_words_of_each_server() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_checked",
                "CREATE TABLE quary_checked (a int CHECK (a > 0), b int, CONSTRAINT quary_most CHECK (b < 9))",
            ],
        );
        let drop = |name: &str| vec![Alter::DropCheck(text(name))];
        change(session, driver, "quary_checked", drop("quary_most")).expect("the check goes");
        let read = session
            .table_structure(&table("quary_checked"))
            .expect("the structure is read");
        assert_eq!(read.checks.len(), 1);
        let own = change(session, driver, "quary_checked", drop(&read.checks[0].name));
        if server == Server::MariaDb {
            let is_refused = matches!(own, Err(CommitError::Unwritten(AlterError::Unsupported { .. })));
            assert!(is_refused, "{own:?}");
        } else {
            assert_eq!(own, Ok(()));
        }
        play(session, &["DROP TABLE quary_checked"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn typed_sql_means_what_it_does_in_the_session() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_modes",
                "CREATE TABLE quary_modes (a varchar(9), b varchar(9) DEFAULT 'x')",
                "INSERT INTO quary_modes (a) VALUES ('one')",
                "SET SESSION sql_mode = 'ANSI_QUOTES,PIPES_AS_CONCAT'",
            ],
        );
        let mode = scalar(session, "SELECT @@SESSION.sql_mode");
        let check = Alter::AddCheck(NewCheck {
            name: Some(text("quary_joined")),
            expression: text("\"a\" || 'x' = 'onex'"),
        });
        change(session, driver, "quary_modes", vec![check]).expect("the row holds to it");
        let other = session.run(
            "INSERT INTO quary_modes (a) VALUES ('two')",
            &RunOptions::default(),
            &mut |_| {},
        );
        assert!(other.is_err(), "{server:?}: the check joins texts");
        assert_eq!(scalar(session, "SELECT @@SESSION.sql_mode"), mode);

        play(session, &["SET SESSION sql_mode = 'NO_BACKSLASH_ESCAPES'"]);
        let typed = change(session, driver, "quary_modes", vec![set_default("b", "'a\\b'")]);
        assert!(matches!(typed, Err(CommitError::Unwritten(_))), "{typed:?}");
        change(session, driver, "quary_modes", vec![set_default("b", "'ab'")]).expect("it has no backslash");
        assert_eq!(
            scalar(session, "SELECT @@SESSION.sql_mode").as_deref(),
            Some("NO_BACKSLASH_ESCAPES")
        );
        play(session, &["DROP TABLE quary_modes"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_new_column_fills_the_rows_and_keeps_its_own_default() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_filled",
                "CREATE TABLE quary_filled (a int)",
                "INSERT INTO quary_filled VALUES (1)",
            ],
        );
        let added = NewColumn {
            name: text("b"),
            type_name: text("int"),
            fill: Some(text("7")),
            default: Some(text("8")),
            ..NewColumn::default()
        };
        change(session, driver, "quary_filled", vec![Alter::AddColumn(added)]).expect("the row gets a value");
        play(session, &["INSERT INTO quary_filled (a) VALUES (2)"]);
        let values = scalar(session, "SELECT GROUP_CONCAT(b ORDER BY a) FROM quary_filled");
        assert_eq!(values.as_deref(), Some("7,8"), "{server:?}");
        play(session, &["DROP TABLE quary_filled"]);
    }
}

#[test]
#[ignore = "needs a MariaDB server"]
fn a_reference_system_that_the_server_does_not_print_stays() {
    let (server, driver) = (Server::MariaDb, MySqlDriver::MariaDb);
    let Some(mut session) = connect(server, &driver) else {
        return;
    };
    let session = &mut *session;
    play(
        session,
        &[
            "DROP TABLE IF EXISTS quary_shapes",
            "CREATE TABLE quary_shapes (a int, p point REF_SYSTEM_ID=4326 NOT NULL)",
        ],
    );
    let nullable = Alter::SetNullable {
        column: text("p"),
        nullable: true,
    };
    change(session, driver, "quary_shapes", vec![nullable]).expect("there are no rows");
    let system = scalar(
        session,
        "SELECT srid FROM information_schema.geometry_columns WHERE f_table_schema = DATABASE() \
         AND f_table_name = 'quary_shapes'",
    );
    assert_eq!(system.as_deref(), Some("4326"));
    play(session, &["DROP TABLE quary_shapes"]);
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_look_at_a_table_that_someone_uses_waits_shortly_and_puts_the_limit_back() {
    for (server, driver) in SERVERS {
        let (Some(mut session), Some(mut other)) = (connect(server, &driver), connect(server, &driver)) else {
            continue;
        };
        let session = &mut *session;
        play(
            session,
            &[
                "DROP TABLE IF EXISTS quary_looked",
                "CREATE TABLE quary_looked (a int)",
                "SET SESSION lock_wait_timeout = 1234",
            ],
        );
        let edits = staged(session, "quary_looked", vec![not_null("a")]);
        play(&mut *other, &["LOCK TABLES quary_looked WRITE"]);
        let asked = Instant::now();
        let seen = compare(session, &driver, &edits);
        assert!(asked.elapsed() < Duration::from_secs(30));
        assert!(matches!(seen, Ok(Standing::Busy) | Err(_)), "{server:?}: {seen:?}");
        play(&mut *other, &["UNLOCK TABLES"]);
        assert_eq!(
            scalar(session, "SELECT @@SESSION.lock_wait_timeout").as_deref(),
            Some("1234")
        );
        play(session, &["DROP TABLE quary_looked"]);
    }
}

#[test]
#[ignore = "needs a MySQL and a MariaDB server"]
fn a_new_type_in_long_words_and_a_typed_reference_system_do_what_they_say() {
    for (server, driver) in SERVERS {
        let Some(mut session) = connect(server, &driver) else {
            continue;
        };
        let session = &mut *session;
        let (written, typed) = match server {
            Server::MariaDb => ("REF_SYSTEM_ID=4326", "point REF_SYSTEM_ID=3857"),
            _ => ("SRID 4326", "point SRID 3857"),
        };
        let create = format!(
            "CREATE TABLE quary_words (a varchar(9) CHARACTER SET latin1 COLLATE latin1_bin, p point {written} NOT NULL)"
        );
        play(session, &["DROP TABLE IF EXISTS quary_words", &create]);
        let changes = vec![retype("a", "character varying(40)"), retype("p", typed)];
        change(session, driver, "quary_words", changes).expect("there are no rows");
        let now = definitions(session, "quary_words");
        assert!(
            now[0].starts_with("`a` varchar(40) CHARACTER SET latin1 COLLATE latin1_bin"),
            "{now:?}"
        );
        assert!(now[1].contains("3857") && !now[1].contains("4326"), "{now:?}");
        play(session, &["DROP TABLE quary_words"]);
    }
}
