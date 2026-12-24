//! The driver conformance suite against Postgres, and proof that it notices a driver method that does
//! nothing. Ignored by default and skipped when the fixture server is absent:
//! `docker compose up -d --wait && cargo test -p quary-pg --test conformance -- --ignored`.

use quary_core::capabilities::{Capabilities, ExplainFormat, StructureChange};
use quary_core::dialect::Dialect;
use quary_core::driver::{
    Cancel, ConnectionTarget, Driver, DriverKind, Event, RunOptions, ServerInfo, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_core::type_class::TypeClass;
use quary_pg::PgDriver;
use quary_testkit::conformance::{
    Fixture, Refused, Running, SECRET, ScriptCase, TypeCase, case_names, run, run_only, standard_change,
};

const fn types(class: TypeClass, ty: &'static str, values: &'static [&'static str]) -> TypeCase {
    TypeCase { class, ty, values }
}

const TYPES: &[TypeCase] = &[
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
    types(TypeClass::Number, "numeric", &["0.10", "NaN"]),
    types(TypeClass::Number, "real", &["0.1", "-1.5", "3.4028235e+38"]),
    types(
        TypeClass::Number,
        "double precision",
        &["-2.25", "-0", "1e-07", "1.7e+308", "0.30000000000000004"],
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
    types(TypeClass::Json, "json", &["{\"a\":   [1, 2]}", "[]"]),
    types(TypeClass::Json, "jsonb", &["{\"b\": {\"c\": null}}", "\"it's\""]),
    types(TypeClass::Binary, "bytea", &["\\x", "\\x00ff"]),
    types(TypeClass::Uuid, "uuid", &["6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c"]),
    types(TypeClass::Enum, "{schema}.mood", &["sad", "very happy"]),
    types(TypeClass::Array, "integer[]", &["{}", "{1,2,3}"]),
    types(TypeClass::Array, "text[]", &["{\"a b\",c,\"d\\\\e\",NULL}"]),
    types(TypeClass::Other, "inet", &["10.0.0.1", "::1"]),
    types(TypeClass::Other, "point", &["(1.5,-2.5)"]),
    types(TypeClass::Other, "bit(8)", &["10101010"]),
];

const SCRIPTS: &[ScriptCase] = &[
    ScriptCase {
        name: "a dollar-quoted body",
        sql: "CREATE FUNCTION {schema}.twice(n integer) RETURNS integer LANGUAGE plpgsql AS $body$\n\
              BEGIN -- one; comment\n  RETURN n * 2;\nEND $body$;\nSELECT {schema}.twice(21);",
        results: &[None, Some("42")],
    },
    ScriptCase {
        name: "a body between begin atomic and end",
        sql: "CREATE FUNCTION {schema}.last() RETURNS integer LANGUAGE sql\n\
              BEGIN ATOMIC SELECT 1; SELECT 2; END; SELECT {schema}.last()",
        results: &[None, Some("2")],
    },
    ScriptCase {
        name: "terminators inside quotes and nested comments",
        sql: "SELECT 'a;''b'; /* one /* two; */ three; */ SELECT E'it\\'s; fine' AS \"c;d\"; SELECT $$;$$",
        results: &[Some("a;'b"), Some("it's; fine"), Some(";")],
    },
];

fn spelled(change: StructureChange) -> &'static [&'static str] {
    match change {
        StructureChange::Trigger => &[
            "CREATE FUNCTION {schema}.touch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$",
            "CREATE TRIGGER conformance_touch BEFORE UPDATE ON {table} \
             FOR EACH ROW EXECUTE FUNCTION {schema}.touch()",
        ],
        _ => standard_change(change),
    }
}

/// `url` with another database.
fn elsewhere(url: &str, database: &str) -> String {
    match url.rsplit_once('/') {
        Some((server, _)) => format!("{server}/{database}"),
        None => panic!("the server's URL names no database"),
    }
}

/// `url` with [`SECRET`] as the password.
fn with_wrong_password(url: &str) -> String {
    let parts = url
        .split_once("://")
        .and_then(|(scheme, rest)| Some((scheme, rest.rsplit_once('@')?)));
    match parts {
        Some((scheme, (login, server))) => {
            let user = login.split(':').next().unwrap_or_default();
            format!("{scheme}://{user}:{SECRET}@{server}")
        }
        None => panic!("the server's URL names no user"),
    }
}

/// The fixture for `driver` on the server at `url`, with a scratch schema of its own for each test.
fn fixture<'a>(driver: &'a dyn Driver, url: &str, scratch: &'a str) -> Fixture<'a> {
    let schema = PgDriver.dialect().quote_ident(scratch);
    let drop = format!("DROP SCHEMA IF EXISTS {schema} CASCADE");
    Fixture {
        driver,
        target: ConnectionTarget::new(url),
        schema: Some("public"),
        scratch: Some(scratch),
        prepare: vec![
            drop.clone(),
            format!("CREATE SCHEMA {schema}"),
            format!("CREATE TYPE {schema}.mood AS ENUM ('sad', 'very happy')"),
        ],
        cleanup: vec![drop],
        refused: vec![
            Refused {
                why: "the password is wrong",
                target: ConnectionTarget::new(with_wrong_password(url)),
                names: "password authentication failed".to_owned(),
            },
            Refused {
                why: "nothing listens on the port",
                target: ConnectionTarget::new(format!("postgres://nobody:{SECRET}@127.0.0.1:1/none")),
                names: String::new(),
            },
            Refused {
                why: "the database does not exist",
                target: ConnectionTarget::new(elsewhere(url, "quary_no_such_database")),
                names: "quary_no_such_database".to_owned(),
            },
            Refused {
                why: "the URL is not one",
                target: ConnectionTarget::new(format!("postgres://nobody:{SECRET}@localhost:port/none")),
                names: String::new(),
            },
        ],
        types: TYPES,
        missing_classes: &[],
        slow_query: "SELECT pg_sleep(30)",
        running: Some(Running {
            session: "SELECT pg_backend_pid()",
            count: "SELECT count(*) FROM pg_stat_activity WHERE pid = {session} AND state = 'active'",
        }),
        error_positions: true,
        cascades: true,
        triggers: true,
        scripts: SCRIPTS,
        change: spelled,
        explain: &[
            (ExplainFormat::Text, "EXPLAIN SELECT 1"),
            (ExplainFormat::Json, "EXPLAIN (FORMAT JSON) SELECT 1"),
        ],
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_postgres_driver_passes_every_case() {
    let Some(url) = quary_testkit::pg_url() else { return };
    let report = run(&fixture(&PgDriver, &url, "quary \"it\" conformance"));
    report.assert_passed();
    let nothing: [&str; 0] = [];
    assert_eq!(report.unchecked(), nothing, "Postgres claims all there is:\n{report}");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    ServerInfo,
    Databases,
    Objects,
    Schemas,
    SchemaObjects,
    TableStructure,
    Definition,
    Run,
    Canceller,
    TransactionState,
    IsClosed,
}

/// Postgres, but for one method that does nothing and answers as if all were well.
struct Stubbed(Method);

struct StubbedSession {
    postgres: Box<dyn Session>,
    stubbed: Method,
}

struct NoCancel;

impl Cancel for NoCancel {
    fn cancel(&self) {}
}

impl Driver for Stubbed {
    fn kind(&self) -> DriverKind {
        PgDriver.kind()
    }

    fn dialect(&self) -> &'static dyn Dialect {
        PgDriver.dialect()
    }

    fn capabilities(&self) -> Capabilities {
        PgDriver.capabilities()
    }

    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(StubbedSession {
            postgres: PgDriver.connect(target)?,
            stubbed: self.0,
        }))
    }
}

impl StubbedSession {
    fn or_nothing<T: Default>(
        &mut self,
        method: Method,
        ask: impl FnOnce(&mut dyn Session) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        if self.stubbed == method {
            return Ok(T::default());
        }
        ask(&mut *self.postgres)
    }
}

impl Session for StubbedSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        self.or_nothing(Method::ServerInfo, |postgres| postgres.server_info())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        self.or_nothing(Method::Databases, |postgres| postgres.databases())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        self.or_nothing(Method::Objects, |postgres| postgres.objects())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        self.or_nothing(Method::Schemas, |postgres| postgres.schemas())
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        self.or_nothing(Method::SchemaObjects, |postgres| postgres.schema_objects(schema))
    }

    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.or_nothing(Method::TableStructure, |postgres| postgres.table_structure(table))
    }

    fn definition(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        self.or_nothing(Method::Definition, |postgres| postgres.definition(object))
    }

    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        self.or_nothing(Method::Run, |postgres| postgres.run(sql, options, sink))
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        if self.stubbed == Method::Canceller {
            return Box::new(NoCancel);
        }
        self.postgres.canceller()
    }

    fn transaction_state(&self) -> Transaction {
        if self.stubbed == Method::TransactionState {
            return Transaction::Idle;
        }
        self.postgres.transaction_state()
    }

    fn is_closed(&self) -> bool {
        self.stubbed == Method::IsClosed || self.postgres.is_closed()
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_method_that_does_nothing_fails_a_case_that_says_so() {
    let Some(url) = quary_testkit::pg_url() else { return };
    let expected = [
        (Method::ServerInfo, "server info", "server_info names no database"),
        (Method::Databases, "databases", "databases lists the connected"),
        (Method::Objects, "objects", "what objects says of big_table"),
        (Method::Schemas, "schemas", "schemas lists \"public\" once"),
        (
            Method::SchemaObjects,
            "objects",
            "schema_objects lists big_table 0 times",
        ),
        (Method::TableStructure, "table structure", "the columns of customers"),
        (Method::Definition, "definitions", "the definition of customer_orders"),
        (Method::Run, "prepare", "ended without saying how it finished"),
        (Method::Canceller, "cancel a long query", "was not cancelled"),
        (
            Method::TransactionState,
            "commit and rollback",
            "the state of the transaction after BEGIN",
        ),
        (Method::IsClosed, "server info", "a new session says it is closed"),
    ];
    for (method, case, message) in expected {
        let driver = Stubbed(method);
        let stubbed = Fixture {
            slow_query: "SELECT pg_sleep(1)",
            ..fixture(&driver, &url, "quary conformance stubbed")
        };
        let cases: Vec<&str> = case_names().filter(|name| *name == case).collect();
        let report = run_only(&stubbed, &cases);
        let why = report.failures().find(|(name, _)| *name == case);
        assert!(
            why.is_some_and(|(_, why)| why.contains(message)),
            "with {method:?} stubbed, {case} should fail with \"{message}\":\n{report}"
        );
    }
}
