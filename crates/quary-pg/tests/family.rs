//! The servers that speak Postgres's protocol without being Postgres alone: CockroachDB, TimescaleDB,
//! and PgBouncer in transaction mode. Ignored by default and skipped when their fixture is absent:
//! `docker compose --profile family up -d --wait && cargo test -p quary-pg --test family -- --ignored`.

mod support;

use std::sync::mpsc;
use std::time::Duration;

use quary_core::capabilities::ExplainFormat;
use quary_core::driver::{
    ConnectionTarget, Disconnected, Driver, Event, Finish, OnDisconnected, RunOptions, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::page::{query_columns, stable_order};
use quary_core::query::{ReadOnly, RowIdentity, TableQuery};
use quary_core::schema::{SchemaObject, TableStructure};
use quary_core::split::{Flavor, split};
use quary_core::sql_file::{End, Mode, run_file};
use quary_core::type_class::TypeClass;
use quary_pg::{POOLER_NOTE, PgDriver};
use quary_testkit::conformance::{Fixture, Running, ScriptCase, TypeCase, run};
use quary_testkit::tls::with_options;
use quary_testkit::{Server, pg_family_url, rows, scalar};

use support::{SCRIPTS, fixture, types};

const COCKROACH_TYPES: &[TypeCase] = &[
    types(TypeClass::Number, "smallint", &["-32768", "0", "32767"]),
    types(
        TypeClass::Number,
        "bigint",
        &["-9223372036854775808", "9223372036854775807"],
    ),
    types(
        TypeClass::Number,
        "numeric(12, 4)",
        &["-12345678.1234", "99999999.9999"],
    ),
    types(TypeClass::Number, "real", &["0.1", "-1.5", "3.4028235e+38"]),
    types(
        TypeClass::Number,
        "double precision",
        &["-2.25", "-0", "1.7e+308", "0.30000000000000004"],
    ),
    types(TypeClass::Text, "text", &["", " two  spaces ", "émoji 🦀"]),
    types(TypeClass::Text, "varchar(40)", &["O'Brien"]),
    types(TypeClass::Text, "char(4)", &["ab  ", "wxyz"]),
    types(TypeClass::Bool, "boolean", &["t", "f"]),
    types(TypeClass::DateTime, "date", &["2026-01-31", "9999-12-31"]),
    types(TypeClass::DateTime, "time", &["00:00:00", "23:59:59.123456"]),
    types(
        TypeClass::DateTime,
        "timestamp",
        &["1970-01-01 00:00:00", "2026-01-31 23:59:59.123456"],
    ),
    types(
        TypeClass::DateTime,
        "interval",
        &["1 year 2 mons 3 days 04:05:06", "-1 days"],
    ),
    types(TypeClass::Json, "jsonb", &["{\"b\": {\"c\": null}}", "\"it's\""]),
    types(TypeClass::Binary, "bytea", &["\\x", "\\x00ff"]),
    types(TypeClass::Uuid, "uuid", &["6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c"]),
    types(TypeClass::Enum, "{schema}.mood", &["sad", "very happy"]),
    types(TypeClass::Array, "integer[]", &["{}", "{1,2,3}"]),
    types(TypeClass::Array, "text[]", &["{\"a b\",c,\"d\\\\e\",NULL}"]),
    types(TypeClass::Other, "inet", &["10.0.0.1", "::1"]),
    types(TypeClass::Other, "bit(8)", &["10101010"]),
];

/// CockroachDB has no `BEGIN ATOMIC` bodies.
const COCKROACH_SCRIPTS: &[ScriptCase] = &[SCRIPTS[0], SCRIPTS[2]];

#[test]
#[ignore = "needs a CockroachDB server"]
fn cockroachdb_passes_every_case() {
    let Some(url) = pg_family_url(Server::Cockroach) else {
        return;
    };
    let postgres = fixture(&PgDriver, &url, "quary \"it\" conformance");
    let refused = postgres.refused.into_iter();
    let report = run(&Fixture {
        refused: refused.filter(|r| r.why != "the database does not exist").collect(),
        types: COCKROACH_TYPES,
        running: Some(Running {
            session: "SHOW session_id",
            count: "SELECT count(*) FROM [SHOW CLUSTER STATEMENTS] WHERE session_id = '{session}'",
        }),
        error_positions: false,
        scripts: COCKROACH_SCRIPTS,
        explain: &[(ExplainFormat::Text, "EXPLAIN SELECT 1")],
        ..postgres
    });
    report.assert_passed();
    assert_eq!(
        report.unchecked(),
        [
            "error positions: the server does not say where in a statement an error is",
            "transactional ddl: the driver does not claim transactional_ddl",
            "rows without a key: the dialect has no row locator, so a table without a key is read-only",
            "structure changes: the driver does not claim structure",
        ],
        "{report}"
    );
}

#[test]
#[ignore = "needs a TimescaleDB server"]
fn timescaledb_passes_every_case() {
    let Some(url) = pg_family_url(Server::Timescale) else {
        return;
    };
    let report = run(&fixture(&PgDriver, &url, "quary \"it\" conformance"));
    report.assert_passed();
    assert_eq!(
        report.unchecked(),
        ["structure changes: the driver does not claim [ColumnOrder]"],
        "{report}"
    );
}

/// The statement of a session is found by its application name, which PgBouncer passes on, since the
/// session's backend changes.
#[test]
#[ignore = "needs a PgBouncer server"]
fn a_pooler_in_transaction_mode_passes_every_case() {
    let Some(url) = pg_family_url(Server::PgBouncer) else {
        return;
    };
    let named = with_options(&url, "application_name=quary_pooled_suite");
    let mut postgres = fixture(&PgDriver, &url, "quary \"it\" pooled");
    postgres.target = ConnectionTarget::new(named);
    for refused in &mut postgres.refused {
        if refused.why == "the password is wrong" {
            refused.names = "authentication failed".to_owned();
        }
    }
    let report = run(&Fixture {
        running: Some(Running {
            session: "SELECT 'its application name'",
            count: "SELECT count(*) FROM pg_stat_activity WHERE application_name = 'quary_pooled_suite' \
                    AND state = 'active' AND wait_event = 'PgSleep' AND '{session}' <> ''",
        }),
        ..postgres
    });
    report.assert_passed();
    assert_eq!(
        report.unchecked(),
        ["structure changes: the driver does not claim [ColumnOrder]"],
        "{report}"
    );
}

fn session(server: Server) -> Option<Box<dyn Session>> {
    quary_testkit::connect(server, &PgDriver)
}

fn attempt(session: &mut dyn Session, sql: &str) -> Result<Option<Finish>, DbError> {
    let mut finish = None;
    session.run(sql, &RunOptions::default(), &mut |event| {
        if let Event::Finished(finished) = event {
            finish = Some(finished);
        }
    })?;
    Ok(finish)
}

fn run_each(session: &mut dyn Session, script: &[&str]) {
    for sql in script {
        if let Err(err) = attempt(session, sql) {
            panic!("{sql} failed: {err}");
        }
    }
}

fn create_statement(session: &mut dyn Session, name: &str) -> String {
    let object = SchemaObject {
        object: ObjectRef::new(Some("public"), name),
        kind: ObjectKind::Table,
        estimated_rows: None,
        comment: None,
        arguments: None,
    };
    match session.create_statement(&object) {
        Ok(sql) => sql,
        Err(err) => panic!("the statement of {name} could not be read: {err}"),
    }
}

fn structure(session: &mut dyn Session, name: &str) -> TableStructure {
    match session.table_structure(&ObjectRef::new(Some("public"), name)) {
        Ok(structure) => structure,
        Err(err) => panic!("the structure of {name} could not be read: {err}"),
    }
}

#[test]
#[ignore = "needs a CockroachDB server"]
fn cockroachdb_shows_only_the_keys_and_columns_the_user_made() {
    let Some(mut session) = session(Server::Cockroach) else {
        return;
    };
    let info = session.server_info().expect("the server describes itself");
    assert!(info.version.ends_with("(CockroachDB)"), "{}", info.version);
    assert!(!info.capabilities(&PgDriver).transactional_ddl);
    assert_eq!(info.note(), None);

    let log = structure(&mut *session, "event_log");
    assert_eq!((&log.primary_key, log.indexes.len(), log.columns.len()), (&None, 0, 3));
    let identity = RowIdentity::resolve(&log, ObjectKind::Table, info.dialect(&PgDriver));
    assert_eq!(identity, Err(ReadOnly::NoIdentity));

    let sharded = structure(&mut *session, "sharded");
    assert_eq!(sharded.row_key(), Some(&["id".to_owned()][..]));
    let columns: Vec<&str> = sharded.columns.iter().map(|column| column.name.as_str()).collect();
    assert_eq!(columns, ["id", "note"]);
    assert!(sharded.checks.is_empty(), "{:?}", sharded.checks);

    for (name, code) in [("partly_unique", 3), ("unique_by_expression", 2)] {
        let shared = scalar(&mut *session, &format!("SELECT count(*) FROM {name} WHERE code = 1"));
        assert_eq!(shared, Some(code.to_string()), "{name} has rows that share a code");
        let table = structure(&mut *session, name);
        assert_eq!(table.row_key(), None, "{name}");
        let identity = RowIdentity::resolve(&table, ObjectKind::Table, info.dialect(&PgDriver));
        assert_eq!(identity, Err(ReadOnly::NoIdentity), "{name}");
    }

    let every = structure(&mut *session, "every_type");
    let unordered: Vec<&str> = every
        .columns
        .iter()
        .filter(|column| !column.orderable)
        .map(|column| column.name.as_str())
        .collect();
    assert_eq!(unordered, ["tsvector_col"]);

    let schemas = session.schemas().expect("the schemas are read");
    assert!(schemas.iter().all(|schema| schema.name != "crdb_internal"));
    let objects = session.objects().expect("the objects are read");
    assert!(
        objects
            .iter()
            .all(|o| o.object.schema.as_deref() != Some("pg_extension"))
    );
}

#[test]
#[ignore = "needs a CockroachDB server"]
fn cockroachdb_s_create_statement_makes_the_table_again() {
    let Some(mut session) = session(Server::Cockroach) else {
        return;
    };
    let drop = "DROP TABLE IF EXISTS quary_it_again";
    run_each(
        &mut *session,
        &[
            drop,
            "CREATE TABLE quary_it_again (id integer PRIMARY KEY, code varchar(20) NOT NULL UNIQUE, \
             updated_at timestamptz)",
            "CREATE TRIGGER touched BEFORE UPDATE ON quary_it_again FOR EACH ROW EXECUTE FUNCTION touch_updated_at()",
            "COMMENT ON TABLE quary_it_again IS 'it''s; one'",
            "COMMENT ON COLUMN quary_it_again.code IS 'short'",
        ],
    );
    let before = structure(&mut *session, "quary_it_again");
    let sql = create_statement(&mut *session, "quary_it_again");
    let statements: Vec<&str> = split(&sql, Flavor::Postgres)
        .iter()
        .map(|statement| statement.text(&sql))
        .collect();
    assert_eq!(statements.len(), 4, "{sql}");
    run_each(&mut *session, &[drop]);
    run_each(&mut *session, &statements);
    let after = structure(&mut *session, "quary_it_again");
    run_each(&mut *session, &[drop]);
    assert_eq!((after.triggers.len(), after.comment.as_deref()), (1, Some("it's; one")));
    assert_eq!(after.columns, before.columns);
    assert_eq!(after.unique_keys, before.unique_keys);
}

/// A compressed row has no `ctid`, and an `UPDATE` by one changes others.
#[test]
#[ignore = "needs a TimescaleDB server"]
fn a_hypertable_is_edited_by_its_key_or_not_at_all() {
    let Some(mut session) = session(Server::Timescale) else {
        return;
    };
    let info = session.server_info().expect("the server describes itself");
    assert!(info.version.contains("(TimescaleDB "), "{}", info.version);
    let dialect = info.dialect(&PgDriver);
    run_each(
        &mut *session,
        &[
            "DROP TABLE IF EXISTS quary_it_keyless, quary_it_keyed",
            "CREATE TABLE quary_it_keyless (at timestamptz NOT NULL, device integer, value float)",
            "CREATE TABLE quary_it_keyed (at timestamptz, device integer, value float, PRIMARY KEY (device, at))",
            "SELECT create_hypertable('quary_it_keyless', 'at')",
            "SELECT create_hypertable('quary_it_keyed', 'at')",
            "INSERT INTO quary_it_keyless SELECT timestamptz '2026-01-01' + n * interval '1 day', n % 3, n \
             FROM generate_series(1, 40) n",
            "ALTER TABLE quary_it_keyless SET (timescaledb.compress, timescaledb.compress_segmentby = 'device')",
            "SELECT compress_chunk(c) FROM show_chunks('quary_it_keyless') c",
        ],
    );
    let keyless = structure(&mut *session, "quary_it_keyless");
    let identity = RowIdentity::resolve(&keyless, ObjectKind::Table, dialect);
    assert_eq!(identity, Err(ReadOnly::NoIdentity));
    let sql = create_statement(&mut *session, "quary_it_keyless");
    assert!(sql.starts_with("--") && sql.contains("as a hypertable"), "{sql}");
    let order = stable_order(&keyless, ObjectKind::Table, dialect);
    assert_eq!(order.tiebreak, None);
    let query = TableQuery {
        sort: order.sort,
        tiebreak: order.tiebreak,
        limit: Some(100),
        ..TableQuery::new(
            ObjectRef::new(Some("public"), "quary_it_keyless"),
            query_columns(&keyless),
        )
    };
    let sql = query.to_sql(dialect).expect("the page can be written");
    assert_eq!(rows(&mut *session, &sql).len(), 40, "{sql}");

    let keyed = structure(&mut *session, "quary_it_keyed");
    let identity = RowIdentity::resolve(&keyed, ObjectKind::Table, dialect).expect("the key names each row");
    assert_eq!(identity.names(), ["device", "at"]);
    let objects = session.objects().expect("the objects are read");
    assert!(
        objects
            .iter()
            .all(|o| !o.object.schema.as_deref().unwrap_or_default().contains("timescaledb")),
        "the chunks are not listed"
    );
    run_each(&mut *session, &["DROP TABLE quary_it_keyless, quary_it_keyed"]);
}

fn pooled() -> Option<(Box<dyn Session>, Box<dyn Session>)> {
    session(Server::PgBouncer).zip(session(Server::PgBouncer))
}

#[test]
#[ignore = "needs a PgBouncer server"]
fn a_pooled_session_says_so_and_a_direct_one_does_not() {
    let (Some(mut pooled), Some(mut direct)) = (session(Server::PgBouncer), session(Server::Postgres)) else {
        return;
    };
    let note = |session: &mut dyn Session| session.server_info().expect("the server describes itself").note();
    assert_eq!(note(&mut *pooled), Some(POOLER_NOTE));
    assert_eq!(note(&mut *direct), None);
}

#[test]
#[ignore = "needs a Postgres and a PgBouncer server"]
fn a_target_s_own_options_stay_and_its_word_on_the_pooler_counts() {
    let (Some(pooler), Some(server)) = (pg_family_url(Server::PgBouncer), pg_family_url(Server::Postgres)) else {
        return;
    };
    let connect = |url: &str, options: &str| {
        let target = ConnectionTarget::new(with_options(url, options));
        PgDriver
            .connect(&target)
            .unwrap_or_else(|err| panic!("{options}: {err}"))
    };
    let mut told = connect(&pooler, "pooler=session");
    let info = told.server_info().expect("the server describes itself");
    assert_eq!(info.note(), None);
    let mut own = connect(&server, "options=-c%20geqo%3Doff");
    let info = own.server_info().expect("the server describes itself");
    assert_eq!(info.note(), None, "a second connection finds the server itself");
    assert_eq!(scalar(&mut *own, "SHOW geqo").as_deref(), Some("off"));
}

/// A cancelled run leaves no connection behind, which must not make a refusal look like a lost one.
#[test]
#[ignore = "needs a PgBouncer server"]
fn a_refusal_right_after_a_cancelled_run_keeps_the_session() {
    let Some(mut session) = session(Server::PgBouncer) else {
        return;
    };
    let canceller = session.canceller();
    let mut finish = None;
    let endless = "SELECT n FROM generate_series(1, 100000000) n";
    session
        .run(endless, &RunOptions::default(), &mut |event| match event {
            Event::Rows(_) => canceller.cancel(),
            Event::Finished(finished) => finish = Some(finished),
            _ => {}
        })
        .expect("a cancelled run is not a failure");
    assert_eq!(finish, Some(Finish::Cancelled));
    attempt(&mut *session, "SET DateStyle = 'German'").expect_err("a setting would stay");
    assert!(!session.is_closed(), "the session goes on after a refusal");
    assert_eq!(scalar(&mut *session, "SELECT 1").as_deref(), Some("1"));
}

#[test]
#[ignore = "needs a PgBouncer server"]
fn a_setting_of_one_pooled_session_never_reaches_another() {
    let Some((mut one, mut other)) = pooled() else { return };
    let style = "SELECT current_setting('DateStyle') || current_setting('application_name', true)";
    let before = scalar(&mut *other, style);
    let refused = attempt(&mut *one, "SET DateStyle = 'German'").expect_err("a setting would stay");
    assert!(refused.message.contains("pooler"), "{refused}");
    assert_eq!(one.transaction_state(), Transaction::Idle);
    assert!(!one.is_closed(), "the session goes on after a refusal");
    run_each(&mut *one, &["BEGIN", "SET LOCAL DateStyle = 'German'"]);
    assert_eq!(
        scalar(&mut *one, "SELECT date '2026-01-31'").as_deref(),
        Some("31.01.2026")
    );
    assert_eq!(scalar(&mut *other, style), before);
    run_each(&mut *one, &["COMMIT"]);
    for session in [&mut one, &mut other] {
        assert_eq!(
            scalar(&mut **session, "SELECT date '2026-01-31'").as_deref(),
            Some("2026-01-31")
        );
    }
}

#[test]
#[ignore = "needs a PgBouncer server"]
fn a_sql_file_leaves_no_setting_in_a_pooled_session() {
    let Some((mut one, mut other)) = pooled() else { return };
    let run = |session: &mut dyn Session, sql: &str| {
        let mode = Mode::SingleTransaction;
        let flavor = Flavor::Postgres.into();
        run_file(
            session,
            sql.as_bytes(),
            flavor,
            mode,
            &|| false,
            &|| Ok(()),
            &mut |_| {},
        )
        .end
    };
    match run(&mut *one, "SELECT 1;\nSET DateStyle = 'German';\nSELECT 2;") {
        End::Stopped(fault) => assert!(fault.error.message.contains("pooler"), "{fault:?}"),
        end => panic!("the setting was let through: {end:?}"),
    }
    assert!(!one.is_closed(), "the session goes on after a refusal");
    let style = "SELECT date '2026-01-31'";
    for session in [&mut one, &mut other] {
        assert_eq!(scalar(&mut **session, style).as_deref(), Some("2026-01-31"));
    }
    let ran = run(&mut *one, "SET LOCAL DateStyle = 'German';\nSELECT 2;");
    assert!(matches!(ran, End::Completed), "{ran:?}");
}

#[test]
#[ignore = "needs a PgBouncer server"]
fn the_transaction_of_one_pooled_session_is_not_the_other_s() {
    let Some((mut one, mut other)) = pooled() else { return };
    run_each(
        &mut *one,
        &[
            "DROP TABLE IF EXISTS quary_it_pooled",
            "CREATE TABLE quary_it_pooled (n integer)",
            "BEGIN",
            "INSERT INTO quary_it_pooled VALUES (1)",
        ],
    );
    let count = "SELECT count(*) FROM quary_it_pooled";
    assert_eq!(scalar(&mut *one, count).as_deref(), Some("1"));
    assert_eq!(scalar(&mut *other, count).as_deref(), Some("0"));
    assert_eq!(other.transaction_state(), Transaction::Idle);
    run_each(&mut *other, &["INSERT INTO quary_it_pooled VALUES (2) RETURNING n"]);
    assert_eq!(other.transaction_state(), Transaction::Idle);
    run_each(&mut *one, &["ROLLBACK"]);
    assert_eq!(scalar(&mut *one, "SELECT n FROM quary_it_pooled").as_deref(), Some("2"));
    run_each(&mut *one, &["DROP TABLE quary_it_pooled"]);
}

/// Runs `sql` while another thread stops it after 300 ms, and returns what it heard.
fn disconnected_during(session: &mut dyn Session, sql: &str) -> Disconnected {
    let canceller = session.canceller();
    let (told, heard) = mpsc::channel();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.disconnect(OnDisconnected::new(move |what| {
            let _ = told.send(what);
        }));
    });
    let _ = attempt(session, sql);
    assert!(stopper.join().is_ok(), "the other thread does not panic");
    match heard.recv_timeout(Duration::from_secs(5)) {
        Ok(what) => what,
        Err(err) => panic!("a disconnect was not answered: {err}"),
    }
}

/// The other session's transaction stays on the backend it has, and the backend a statement outside a
/// transaction ran on goes back to the pool alive.
#[test]
#[ignore = "needs a PgBouncer server"]
fn disconnecting_a_pooled_session_leaves_the_other_client_s_alone() {
    for sql in [["BEGIN", "SELECT pg_sleep(20)"], ["SELECT 1", "SELECT pg_sleep(20)"]] {
        let Some((mut one, mut other)) = pooled() else { return };
        run_each(&mut *other, &["BEGIN"]);
        let backend = scalar(&mut *other, "SELECT pg_backend_pid()");
        run_each(&mut *one, &sql[..1]);
        assert_eq!(disconnected_during(&mut *one, sql[1]), Disconnected::Ended, "{sql:?}");
        assert!(one.is_closed());
        assert_eq!(other.transaction_state(), Transaction::Open, "{sql:?}");
        assert_eq!(scalar(&mut *other, "SELECT pg_backend_pid()"), backend, "{sql:?}");
        let committed = attempt(&mut *other, "COMMIT").expect("the other client commits");
        assert!(matches!(committed, Some(Finish::Changed(..))), "{committed:?}");
    }
}

#[test]
#[ignore = "needs a PgBouncer server"]
fn cancelling_a_pooled_session_does_not_reach_the_other_one() {
    let Some((mut one, mut other)) = pooled() else { return };
    let canceller = one.canceller();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
    });
    let running = std::thread::spawn(move || attempt(&mut *other, "SELECT pg_sleep(1)"));
    let cancelled = attempt(&mut *one, "SELECT pg_sleep(20)").expect("a cancelled run is not a failure");
    assert_eq!(cancelled, Some(Finish::Cancelled));
    assert!(stopper.join().is_ok(), "the other thread does not panic");
    let finished = running.join().expect("the other thread does not panic");
    assert!(matches!(finished, Ok(Some(Finish::Done(_)))), "{finished:?}");
}

#[test]
#[ignore = "needs a PgBouncer server"]
fn an_introspected_table_leaves_no_statement_in_the_pooled_session() {
    let Some((mut one, mut other)) = pooled() else { return };
    let every = ObjectRef::new(Some("public"), "every_type");
    for _ in 0..2 {
        assert!(one.table_structure(&every).is_ok());
        assert!(!rows(&mut *one, "SELECT * FROM every_type").is_empty());
    }
    let left = scalar(&mut *other, "SELECT count(*) FROM pg_prepared_statements");
    assert_eq!(left.as_deref(), Some("0"));
}
