//! The conformance fixture of Postgres, which its relatives change where they differ.

use quary_core::capabilities::ExplainFormat;
use quary_core::driver::{ConnectionTarget, Driver};
use quary_core::type_class::TypeClass;
use quary_pg::PgDriver;
use quary_testkit::conformance::{Fixture, Refused, Running, SECRET, ScriptCase, TypeCase};

pub const fn types(class: TypeClass, ty: &'static str, values: &'static [&'static str]) -> TypeCase {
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

pub const SCRIPTS: &[ScriptCase] = &[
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

const CREATE_TRIGGER: &[&str] = &[
    "CREATE FUNCTION {schema}.touch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$",
    "CREATE TRIGGER conformance_touch BEFORE UPDATE ON {table} FOR EACH ROW EXECUTE FUNCTION {schema}.touch()",
];

/// `url` with another database.
pub fn elsewhere(url: &str, database: &str) -> String {
    match url.rsplit_once('/') {
        Some((server, _)) => format!("{server}/{database}"),
        None => panic!("the server's URL names no database"),
    }
}

/// `url` with [`SECRET`] as the password.
pub fn with_wrong_password(url: &str) -> String {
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
pub fn fixture<'a>(driver: &'a dyn Driver, url: &str, scratch: &'a str) -> Fixture<'a> {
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
        create_trigger: CREATE_TRIGGER,
        explain: &[
            (ExplainFormat::Text, "EXPLAIN SELECT 1"),
            (ExplainFormat::Json, "EXPLAIN (FORMAT JSON) SELECT 1"),
        ],
    }
}
