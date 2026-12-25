//! The driver conformance suite against a file and against a database in memory.
#![allow(clippy::expect_used)]

mod support;

use quary_core::capabilities::ExplainFormat;
use quary_core::driver::ConnectionTarget;
use quary_core::type_class::TypeClass;
use quary_sqlite::{SqliteDriver, shared_memory};
use quary_testkit::conformance::{Fixture, Refused, SECRET, ScriptCase, TypeCase, run};

use support::{Folder, load};

const fn types(class: TypeClass, ty: &'static str, values: &'static [&'static str]) -> TypeCase {
    TypeCase { class, ty, values }
}

const TYPES: &[TypeCase] = &[
    types(
        TypeClass::Number,
        "integer",
        &["-9223372036854775808", "0", "9223372036854775807"],
    ),
    types(
        TypeClass::Number,
        "real",
        &["0.1", "5.0", "0.30000000000000004", "1.7e308", "5e-324", "-Infinity"],
    ),
    types(
        TypeClass::Number,
        "decimal(12, 4)",
        &["7", "0.25", "-12345678.1234", "99999999.9999"],
    ),
    types(
        TypeClass::Text,
        "text",
        &["", " two  spaces ", "émoji 🦀", "5", "X'00'"],
    ),
    types(TypeClass::Text, "varchar(40)", &["O'Brien"]),
    types(TypeClass::Bool, "boolean", &["1", "0"]),
    types(TypeClass::DateTime, "date", &["2026-01-31", "9999-12-31"]),
    types(TypeClass::DateTime, "datetime", &["2026-01-31 23:59:59.123456"]),
    types(TypeClass::Json, "json", &["{\"a\":   [1, 2]}", "\"it's\""]),
    types(TypeClass::Binary, "blob", &["X''", "X'00FF'"]),
    types(TypeClass::Other, "uuid", &["6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c"]),
    types(TypeClass::Other, "any", &["text", "X'00FF'", "-7", "2.5"]),
];

const SCRIPTS: &[ScriptCase] = &[
    ScriptCase {
        name: "a trigger with a case in its body",
        sql: "CREATE TEMP TABLE quirk (n integer);\n\
              CREATE TEMP TRIGGER quirk_added AFTER INSERT ON quirk BEGIN\n  \
              UPDATE quirk SET n = CASE WHEN n > 1 THEN n * 2 ELSE 1 END; -- one; comment\n  SELECT 1;\nEND;\n\
              INSERT INTO quirk VALUES (21);\nSELECT n FROM quirk;",
        results: &[None, None, None, Some("42")],
    },
    ScriptCase {
        name: "terminators inside every kind of quote",
        sql: "SELECT 'a;''b'; /* one; */ SELECT \"c;d\" FROM (SELECT 1 AS \"c;d\");\n\
              SELECT [e;f] FROM (SELECT 2 AS [e;f]); SELECT `g;h` FROM (SELECT 3 AS `g;h`)",
        results: &[Some("a;'b"), Some("1"), Some("2"), Some("3")],
    },
];

fn check(folder: &Folder, target: ConnectionTarget) {
    std::fs::write(folder.path("notes.db"), "not a database\n".repeat(100)).expect("the file is written");
    std::fs::create_dir_all(folder.path("folder.db")).expect("the folder is made");
    let refused = |why, target, names: &str| Refused {
        why,
        target,
        names: names.to_owned(),
    };
    let fixture = Fixture {
        driver: &SqliteDriver,
        target,
        schema: Some("main"),
        scratch: Some("main"),
        prepare: Vec::new(),
        cleanup: Vec::new(),
        refused: vec![
            refused("there is no such file", folder.url("none.db", ""), "none.db"),
            refused("it is a folder", folder.url("folder.db", ""), "folder.db"),
            refused("it is no database", folder.url("notes.db", ""), "notes.db"),
            refused(
                "the option holds a key",
                folder.url("none.db", &format!("?key={SECRET}")),
                "",
            ),
        ],
        types: TYPES,
        missing_classes: &[TypeClass::Uuid, TypeClass::Enum, TypeClass::Array],
        slow_query: "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n LIMIT 1000000000) \
                     SELECT COUNT(*) FROM n",
        running: None,
        error_positions: true,
        cascades: true,
        triggers: true,
        scripts: SCRIPTS,
        create_trigger: &["CREATE TRIGGER conformance_touch BEFORE UPDATE ON {table} BEGIN SELECT 1; END"],
        explain: &[(ExplainFormat::Text, "EXPLAIN QUERY PLAN SELECT 1")],
    };
    let report = run(&fixture);
    report.assert_passed();
    assert_eq!(
        report.unchecked(),
        [
            "databases: the driver does not claim databases",
            "type classes: the database has no type of class Uuid",
            "type classes: the database has no type of class Enum",
            "type classes: the database has no type of class Array",
            "structure changes: the driver does not claim [Comment]",
        ]
    );
}

#[test]
fn a_file_passes_every_case() {
    let folder = Folder::new();
    drop(load(&folder.url("fixture.db", "?mode=rwc")));
    check(&folder, folder.url("fixture.db", ""));
}

#[test]
fn a_database_in_memory_passes_every_case() {
    let folder = Folder::new();
    let target = shared_memory("conformance");
    let _keeps_it = load(&target);
    check(&folder, target.clone());
}
