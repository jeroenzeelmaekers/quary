//! The driver conformance suite against MySQL and MariaDB. Ignored by default and skipped when the fixture
//! server is absent: `docker compose up -d --wait && cargo test -p quary-mysql -- --ignored`.

use quary_core::capabilities::ExplainFormat;
use quary_core::driver::{ConnectionTarget, Driver};
use quary_core::type_class::TypeClass;
use quary_mysql::MySqlDriver;
use quary_testkit::Server;
use quary_testkit::conformance::{Fixture, Refused, Running, SECRET, ScriptCase, TypeCase, run};

const fn types(class: TypeClass, ty: &'static str, values: &'static [&'static str]) -> TypeCase {
    TypeCase { class, ty, values }
}

const SHARED: [TypeCase; 21] = [
    types(TypeClass::Number, "tinyint(1)", &["0", "1", "-128"]),
    types(
        TypeClass::Number,
        "bigint",
        &["-9223372036854775808", "9223372036854775807"],
    ),
    types(TypeClass::Number, "bigint unsigned", &["0", "18446744073709551615"]),
    types(
        TypeClass::Number,
        "decimal(12, 4)",
        &["-12345678.1234", "99999999.9999"],
    ),
    types(TypeClass::Number, "float", &["0.1", "-1.5", "3.4e38"]),
    types(
        TypeClass::Number,
        "double",
        &["-2.25", "0.0000001", "1.7e308", "0.30000000000000004"],
    ),
    types(TypeClass::Number, "bit(8)", &["0", "170"]),
    types(TypeClass::Text, "text", &["", " two  spaces ", "émoji 🦀"]),
    types(TypeClass::Text, "varchar(40)", &["O'Brien", "o'brien", "a "]),
    types(TypeClass::Text, "varchar(40) CHARACTER SET latin1", &["déjà \\ vu"]),
    types(TypeClass::Text, "char(4)", &["ab", "wxyz"]),
    types(TypeClass::DateTime, "date", &["1000-01-01", "9999-12-31"]),
    types(
        TypeClass::DateTime,
        "time(6)",
        &["-838:59:59.000000", "23:59:59.123456"],
    ),
    types(TypeClass::DateTime, "datetime(6)", &["2026-01-31 23:59:59.123456"]),
    types(TypeClass::DateTime, "timestamp NULL", &["1970-01-01 00:00:01"]),
    types(TypeClass::DateTime, "year", &["1901", "2155"]),
    types(TypeClass::Json, "json", &["{\"a\": [1, 2]}", "\"it's\"", "[]"]),
    types(TypeClass::Binary, "varbinary(8)", &["0x", "0x00ff"]),
    types(
        TypeClass::Binary,
        "point",
        &["0x000000000101000000000000000000f83f00000000000004c0"],
    ),
    types(TypeClass::Enum, "enum('sad', 'very happy')", &["sad", "very happy"]),
    types(TypeClass::Other, "set('red', 'blue')", &["", "red,blue"]),
];

/// Only for MySQL: MariaDB stores `-0e0` as `0`.
const SIGNED_ZERO: TypeCase = types(TypeClass::Number, "double", &["-0"]);

const SCRIPTS: &[ScriptCase] = &[
    ScriptCase {
        name: "a body behind another delimiter",
        sql: "DELIMITER $$\nCREATE FUNCTION {schema}.twice(n integer) RETURNS integer DETERMINISTIC\n\
              BEGIN\n  RETURN n * 2; -- one; comment\nEND$$\nDELIMITER ;\nSELECT {schema}.twice(21);",
        results: &[None, Some("42")],
    },
    ScriptCase {
        name: "terminators inside quotes and comments",
        sql: "SELECT 'a;''b'; # one; two\nSELECT \"it\\'s; fine\" AS `c;d`; /* three; */ /*! SELECT 3 */",
        results: &[Some("a;'b"), Some("it's; fine"), Some("3")],
    },
];

/// The parts of a URL around its password and its database.
fn taken_apart(url: &str) -> (&str, &str, &str) {
    let parts = url.rsplit_once('/').and_then(|(server, _)| {
        let (scheme, login) = server.split_once("://")?;
        let (login, host) = login.rsplit_once('@')?;
        Some((scheme, login.split(':').next().unwrap_or_default(), host))
    });
    match parts {
        Some(parts) => parts,
        None => panic!("the server's URL names no user or database"),
    }
}

/// The fixture for `driver` on the server at `url`. The user may create databases whose names start as
/// `scratch` does.
fn fixture<'a>(driver: &'a dyn Driver, url: &str, types: &'a [TypeCase], missing: &'a [TypeClass]) -> Fixture<'a> {
    let scratch = "quary_conformance \"it\"";
    let database = driver.dialect().quote_ident(scratch);
    let drop = format!("DROP DATABASE IF EXISTS {database}");
    let (scheme, user, host) = taken_apart(url);
    let database_url = url.rsplit_once('/').map_or(url, |(server, _)| server);
    Fixture {
        driver,
        target: ConnectionTarget::new(url),
        schema: Some("quary"),
        scratch: Some(scratch),
        prepare: vec![
            drop.clone(),
            format!("CREATE DATABASE {database} CHARACTER SET utf8mb4"),
        ],
        cleanup: vec![drop],
        refused: vec![
            Refused {
                why: "the password is wrong",
                target: ConnectionTarget::new(format!("{scheme}://{user}:{SECRET}@{host}/quary")),
                names: "Access denied".to_owned(),
            },
            Refused {
                why: "nothing listens on the port",
                target: ConnectionTarget::new(format!("{scheme}://nobody:{SECRET}@127.0.0.1:1/none")),
                names: String::new(),
            },
            Refused {
                why: "the user may not use the database",
                target: ConnectionTarget::new(format!("{database_url}/quary_no_such_database")),
                names: "quary_no_such_database".to_owned(),
            },
            Refused {
                why: "the URL is not one",
                target: ConnectionTarget::new(format!("{scheme}://nobody:{SECRET}@localhost:port/none")),
                names: String::new(),
            },
        ],
        types,
        missing_classes: missing,
        slow_query: "SELECT SLEEP(30)",
        running: Some(Running {
            session: "SELECT CONNECTION_ID()",
            count: "SELECT COUNT(*) FROM information_schema.processlist WHERE id = {session} AND command = 'Query'",
        }),
        error_positions: false,
        cascades: true,
        triggers: true,
        scripts: SCRIPTS,
        create_trigger: &["CREATE TRIGGER {schema}.conformance_touch BEFORE UPDATE ON {table} \
             FOR EACH ROW SET NEW.note = NEW.label"],
        explain: &[
            (ExplainFormat::Text, "EXPLAIN SELECT 1"),
            (ExplainFormat::Json, "EXPLAIN FORMAT=JSON SELECT 1"),
        ],
    }
}

/// Runs the suite, and checks that nothing else was left out than what the server does not have.
fn conforms(server: Server, driver: MySqlDriver, own: &[TypeCase], missing: &[TypeClass]) {
    if quary_testkit::connect(server, &driver).is_none() {
        return;
    }
    let types: Vec<TypeCase> = SHARED.iter().chain(own).copied().collect();
    let report = run(&fixture(&driver, &server.target().0, &types, missing));
    report.assert_passed();
    let mut expected = vec!["error positions: the server does not say where in a statement an error is".to_owned()];
    expected.extend(
        missing
            .iter()
            .map(|class| format!("type classes: the database has no type of class {class:?}")),
    );
    expected.push("transactional ddl: the driver does not claim transactional_ddl".to_owned());
    expected
        .push("rows without a key: the dialect has no row locator, so a table without a key is read-only".to_owned());
    assert_eq!(report.unchecked(), expected, "{report}");
}

#[test]
#[ignore = "needs a MySQL server"]
fn the_driver_passes_every_case_on_mysql() {
    let missing = [TypeClass::Bool, TypeClass::Uuid, TypeClass::Array];
    conforms(Server::MySql, MySqlDriver::MySql, &[SIGNED_ZERO], &missing);
}

#[test]
#[ignore = "needs a MariaDB server"]
fn the_driver_passes_every_case_on_mariadb() {
    let own = [
        types(TypeClass::Uuid, "uuid", &["6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c"]),
        types(TypeClass::Other, "inet6", &["::1", "2001:db8::1"]),
        types(TypeClass::Json, "json", &["{\"a\":   [1, 2]}"]),
    ];
    let missing = [TypeClass::Bool, TypeClass::Array];
    conforms(Server::MariaDb, MySqlDriver::MariaDb, &own, &missing);
}
