//! The driver conformance suite against a file and against a database in memory.
#![allow(clippy::expect_used)]

mod support;

use quary_core::capabilities::ExplainFormat;
use quary_core::driver::ConnectionTarget;
use quary_core::type_class::TypeClass;
use quary_duckdb::{DuckDbDriver, shared_memory};
use quary_testkit::conformance::{Fixture, Refused, SECRET, ScriptCase, TypeCase, run};

use support::{Folder, load};

const fn types(class: TypeClass, ty: &'static str, values: &'static [&'static str]) -> TypeCase {
    TypeCase { class, ty, values }
}

const TYPES: &[TypeCase] = &[
    types(TypeClass::Number, "integer", &["-2147483648", "0", "2147483647"]),
    types(
        TypeClass::Number,
        "bigint",
        &["-9223372036854775808", "9223372036854775807"],
    ),
    types(
        TypeClass::Number,
        "hugeint",
        &[
            "-170141183460469231731687303715884105728",
            "170141183460469231731687303715884105727",
        ],
    ),
    types(
        TypeClass::Number,
        "uhugeint",
        &["340282366920938463463374607431768211455"],
    ),
    types(
        TypeClass::Number,
        "decimal(38, 10)",
        &["1234567890123456789012345678.0123456789", "-0.0000000001"],
    ),
    types(TypeClass::Number, "float", &["0.1", "3.4028235e+38", "-inf"]),
    types(
        TypeClass::Number,
        "double",
        &[
            "0.1",
            "0.30000000000000004",
            "1.7976931348623157e+308",
            "5e-324",
            "-0.0",
            "inf",
            "nan",
        ],
    ),
    types(
        TypeClass::Text,
        "varchar",
        &["", " two  spaces ", "émoji 🦀", "5", "NULL"],
    ),
    types(TypeClass::Text, "varchar(40)", &["O'Brien"]),
    types(TypeClass::Bool, "boolean", &["true", "false"]),
    types(
        TypeClass::DateTime,
        "date",
        &["2026-01-31", "9999-12-31", "0044-03-15 (BC)", "infinity"],
    ),
    types(TypeClass::DateTime, "time", &["23:59:59.123456"]),
    types(TypeClass::DateTime, "timetz", &["23:59:59.123456+05:30"]),
    types(TypeClass::DateTime, "timestamp", &["2026-01-31 23:59:59.123456"]),
    types(TypeClass::DateTime, "timestamp_ns", &["2026-01-31 23:59:59.123456789"]),
    types(
        TypeClass::DateTime,
        "interval",
        &["1 year 2 months 3 days 04:05:06.789", "-00:00:03"],
    ),
    types(TypeClass::Json, "json", &["{\"a\":   [1, 2]}", "\"it's\"", "null"]),
    types(TypeClass::Binary, "blob", &["", "\\x00\\xFFa", "it\\x27s"]),
    types(TypeClass::Uuid, "uuid", &["6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c"]),
    types(TypeClass::Enum, "enum ('sad', 'it''s fine')", &["it's fine", "sad"]),
    types(TypeClass::Array, "integer[]", &["[1, NULL, 3]", "[]"]),
    types(TypeClass::Array, "integer[3]", &["[1, 2, 3]"]),
    types(
        TypeClass::Array,
        "varchar[]",
        &["[a, 'it\\'s', 'x, y', '', 'NULL', NULL]"],
    ),
    types(
        TypeClass::Other,
        "struct (a integer, b varchar)",
        &["{'a': 1, 'b': x}", "{'a': NULL, 'b': 'it\\'s, {x}'}"],
    ),
    types(TypeClass::Other, "map (varchar, integer)", &["{a=1, b=NULL}", "{}"]),
    types(
        TypeClass::Other,
        "union (num integer, str varchar)",
        &[
            "union_value(\"num\" := '1')",
            "union_value(\"str\" := '1')",
            "union_value(\"str\" := NULL)",
            "union_value(\"str\" := 'NULL')",
        ],
    ),
    types(TypeClass::Other, "bit", &["0101", "1"]),
];

const SCRIPTS: &[ScriptCase] = &[
    ScriptCase {
        name: "terminators inside every kind of quote",
        sql: "SELECT 'a;''b'; /* one; /* two; */ */ SELECT \"c;d\" FROM (SELECT 1 AS \"c;d\");\n\
              SELECT $$e;f$$; SELECT $x$g;$$h$x$; SELECT E'i\\';j'",
        results: &[Some("a;'b"), Some("1"), Some("e;f"), Some("g;$$h"), Some("i';j")],
    },
    ScriptCase {
        name: "queries that start with FROM or a macro",
        sql: "CREATE TEMP MACRO twice(a) AS a * 2;\nFROM (SELECT 21 AS n) SELECT twice(n);\nFROM (VALUES (7)) t(n);",
        results: &[None, Some("42"), Some("7")],
    },
];

fn check(folder: &Folder, target: ConnectionTarget) {
    std::fs::write(folder.path("notes.duckdb"), "not a database\n".repeat(1000)).expect("the file is written");
    std::fs::create_dir_all(folder.path("folder.duckdb")).expect("the folder is made");
    let refused = |why, target, names: &str| Refused {
        why,
        target,
        names: names.to_owned(),
    };
    let fixture = Fixture {
        driver: &DuckDbDriver,
        target,
        schema: Some("main"),
        scratch: Some("main"),
        prepare: Vec::new(),
        cleanup: Vec::new(),
        refused: vec![
            refused("there is no such file", folder.url("none.duckdb", ""), "none.duckdb"),
            refused("it is a folder", folder.url("folder.duckdb", ""), "folder.duckdb"),
            refused("it is no database", folder.url("notes.duckdb", ""), "notes.duckdb"),
            refused(
                "the option holds a key",
                folder.url("none.duckdb", &format!("?key={SECRET}")),
                "",
            ),
        ],
        types: TYPES,
        missing_classes: &[],
        slow_query: "SELECT sum(a.range * b.range) FROM range(100000000000) a, range(1000) b",
        running: None,
        error_positions: true,
        cascades: false,
        triggers: false,
        scripts: SCRIPTS,
        create_trigger: &[
            "CREATE TRIGGER conformance_touch AFTER UPDATE ON {table} FOR EACH STATEMENT \
             INSERT INTO {schema}.event_log VALUES (TIMESTAMP '2026-01-01', 'info', 'changed')",
        ],
        explain: &[(ExplainFormat::Text, "EXPLAIN SELECT 1")],
    };
    let report = run(&fixture);
    report.assert_passed();
    let mut unchecked = report.unchecked();
    unchecked.sort();
    assert_eq!(
        unchecked,
        [
            "databases: the driver does not claim databases",
            "structure changes: the driver does not claim [RenameTable, AddColumn, DropColumn, RenameColumn, ColumnType, \
             ColumnNullability, ColumnDefault, ColumnOrder, PrimaryKey, UniqueKey, ForeignKey, Check, Index, Comment]",
            "table structure: the database has no ON DELETE CASCADE",
            "table structure: the database has no triggers",
        ]
    );
}

#[test]
fn a_file_passes_every_case() {
    let folder = Folder::new();
    drop(load(&folder.url("fixture.duckdb", "?mode=rwc")));
    check(&folder, folder.url("fixture.duckdb", ""));
}

#[test]
fn a_database_in_memory_passes_every_case() {
    let folder = Folder::new();
    let target = shared_memory("conformance");
    let _keeps_it = load(&target);
    check(&folder, target.clone());
}
