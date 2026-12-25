use quary_core::alter::{NewCheck, NewKey, Plan};
use quary_core::schema::{
    ColumnInfo, Dependent, FailingWrite, ForeignKey, Generated, Index, Key, ReferentialAction, TableStructure,
    TriggerEvent,
};
use quary_core::type_class::TypeClass;

use super::parse::Kind;
use super::*;
use crate::ddl;

const ITEMS: &str = "CREATE TABLE items(id INTEGER PRIMARY KEY AUTOINCREMENT, -- the number\n  \
     code text NOT NULL COLLATE nocase, note text DEFAULT 'x' /* why */,\n  \
     price real CHECK (price > 0), total AS (price * 2),\n  \
     parent REFERENCES items (id) DEFERRABLE INITIALLY DEFERRED,\n  \
     UNIQUE (code) CONSTRAINT short CHECK (length(note) < 9)) STRICT";

fn text(value: &str) -> String {
    value.to_owned()
}

fn texts(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| text(value)).collect()
}

/// What the driver would read of the table `create` makes in the schema `aux`.
fn read(create: &str, dependents: Vec<Dependent>) -> TableStructure {
    let sql = Text::of(create);
    let table = match parse::table(&sql) {
        Ok(table) => table,
        Err(at) => panic!("not understood at {at}: {create}"),
    };
    let keys = |kind: fn(Kind) -> bool| -> Vec<Key> {
        let found = table.every_constraint().filter(|constraint| kind(constraint.kind));
        found
            .map(|constraint| Key {
                name: constraint.name.clone(),
                columns: constraint.columns.clone(),
            })
            .collect()
    };
    let foreign = keys(|kind| kind == Kind::ForeignKey).into_iter().map(|key| ForeignKey {
        name: key.name,
        table: ObjectRef::new(Some("aux"), "items"),
        columns: key.columns,
        referenced_table: ObjectRef::new(Some("aux"), "items"),
        referenced_columns: vec![text("id")],
        on_update: ReferentialAction::NoAction,
        on_delete: ReferentialAction::NoAction,
    });
    let created = dependents
        .iter()
        .filter(|dependent| dependent.kind == DependentKind::Index);
    let indexes = created.map(|index| Index {
        name: index.name.clone(),
        columns: Vec::new(),
        unique: false,
        primary: false,
        valid: true,
        method: text("btree"),
        predicate: None,
        definition: index.sql.clone(),
    });
    TableStructure {
        columns: table
            .columns
            .iter()
            .map(|column| ColumnInfo {
                name: column.name.clone(),
                number: None,
                type_name: sql.slice(column.type_name.clone()).to_owned(),
                type_class: TypeClass::Other,
                orderable: true,
                loses_type: false,
                nullable: !column.has(Kind::NotNull)
                    && table.row_id(&sql).is_none_or(|number| number.name != column.name),
                default: column.has(Kind::Default).then(|| text("as written")),
                identity: None,
                generated: column.has(Kind::Generated).then(|| Generated {
                    expression: text("as written"),
                    stored: false,
                }),
                comment: None,
                enum_values: Vec::new(),
            })
            .collect(),
        primary_key: keys(Kind::is_primary_key).into_iter().next(),
        unique_keys: keys(|kind| kind == Kind::Unique),
        foreign_keys: foreign.collect(),
        checks: ddl::constraints(create).checks,
        indexes: indexes.collect(),
        source: Some(TableSource {
            create: text(create),
            dependents,
            failing: Vec::new(),
        }),
        ..TableStructure::default()
    }
}

fn plan_with(create: &str, dependents: Vec<Dependent>, changes: Vec<Alter>) -> Result<Plan, AlterError> {
    let mut edits = TableEdits::new(ObjectRef::new(Some("aux"), "items"), read(create, dependents));
    for change in changes {
        edits.stage(change);
    }
    edits.plan(&SqliteDialect)
}

fn plan(create: &str, changes: Vec<Alter>) -> Plan {
    match plan_with(create, Vec::new(), changes) {
        Ok(plan) => plan,
        Err(error) => panic!("it was refused: {error}"),
    }
}

fn refusal(create: &str, dependents: Vec<Dependent>, changes: Vec<Alter>) -> String {
    match plan_with(create, dependents, changes) {
        Ok(plan) => panic!("it was written: {plan:?}"),
        Err(error) => error.to_string(),
    }
}

/// The two statements that say what the new table is and what it gets, for a table `items (…)`.
fn made(columns: &str, changes: Vec<Alter>) -> [String; 2] {
    let plan = plan(&format!("CREATE TABLE items({columns})"), changes);
    let sql = |at: usize| plan.statements[at].sql.clone();
    let start = "CREATE TABLE `aux`.`quary_new_items`";
    let create = sql(0);
    [
        create.strip_prefix(start).unwrap_or(&create).to_owned(),
        sql(1)
            .replace("INSERT OR ABORT INTO `aux`.`quary_new_items` ", "")
            .replace(" FROM `aux`.`items`", ""),
    ]
}

fn dependent(kind: DependentKind, name: &str, sql: &str) -> Dependent {
    Dependent {
        kind,
        name: text(name),
        sql: text(sql),
        table: ObjectRef::new(Some("aux"), "items"),
        columns: vec![text("id")],
        own: kind != DependentKind::View,
        temporary: false,
    }
}

fn retype(column: &str, type_name: &str, using: Option<&str>) -> Alter {
    Alter::SetType {
        column: text(column),
        type_name: text(type_name),
        using: using.map(text),
    }
}

fn drop_column(column: &str) -> Alter {
    Alter::DropColumn(text(column))
}

fn rename(column: &str, name: &str) -> Alter {
    Alter::RenameColumn {
        column: text(column),
        name: text(name),
    }
}

fn set_default(column: &str, default: Option<&str>) -> Alter {
    Alter::SetDefault {
        column: text(column),
        default: default.map(text),
    }
}

fn set_nullable(column: &str, nullable: bool) -> Alter {
    Alter::SetNullable {
        column: text(column),
        nullable,
    }
}

fn key(columns: &[&str]) -> NewKey {
    NewKey {
        name: None,
        columns: columns.iter().map(|column| text(column)).collect(),
    }
}

fn new_column(name: &str, type_name: &str) -> NewColumn {
    NewColumn {
        name: text(name),
        type_name: text(type_name),
        nullable: true,
        ..NewColumn::default()
    }
}

#[test]
fn a_type_change_makes_the_table_again_and_keeps_every_word_of_it() {
    let dependents = vec![
        dependent(
            DependentKind::Index,
            "by note",
            "CREATE INDEX \"by note\" ON items (note COLLATE nocase DESC) WHERE note > 'a'",
        ),
        dependent(
            DependentKind::Trigger,
            "touched",
            "CREATE TRIGGER touched AFTER UPDATE OF note ON items BEGIN SELECT 1; END",
        ),
        dependent(DependentKind::View, "v", "CREATE VIEW v AS SELECT note FROM items"),
    ];
    let plan = match plan_with(ITEMS, dependents, vec![retype("price", "integer", None)]) {
        Ok(plan) => plan,
        Err(error) => panic!("it was refused: {error}"),
    };
    let new = ITEMS
        .replace("TABLE items(", "TABLE `aux`.`quary_new_items`(")
        .replace("price real", "price integer");
    let expected = format!(
        "PRAGMA foreign_keys = 0;
PRAGMA legacy_alter_table = 0;
BEGIN;
SAVEPOINT `quary_check_items`;
ALTER TABLE `aux`.`items` RENAME TO `quary_check_items`;
ROLLBACK TO `quary_check_items`;
RELEASE `quary_check_items`;
{new};
INSERT OR ABORT INTO `aux`.`quary_new_items` (_rowid_, `id`, `code`, `note`, `price`, `parent`) \
SELECT _rowid_, `id`, `code`, `note`, `price`, `parent` FROM `aux`.`items`;
SELECT 'Not every row could be copied' WHERE \
(SELECT count(*) FROM `aux`.`items`) <> (SELECT count(*) FROM `aux`.`quary_new_items`);
DELETE FROM `aux`.`sqlite_sequence` WHERE name = 'quary_new_items';
INSERT INTO `aux`.`sqlite_sequence` (name, seq) \
SELECT 'quary_new_items', seq FROM `aux`.`sqlite_sequence` WHERE name = 'items';
DROP TABLE `aux`.`items`;
PRAGMA legacy_alter_table = 1;
ALTER TABLE `aux`.`quary_new_items` RENAME TO `items`;
PRAGMA legacy_alter_table = 0;
CREATE INDEX `aux`.\"by note\" ON items (note COLLATE nocase DESC) WHERE note > 'a';
CREATE TRIGGER `aux`.touched AFTER UPDATE OF note ON items BEGIN SELECT 1; END;
SAVEPOINT `quary_check_items`;
ALTER TABLE `aux`.`items` RENAME TO `quary_check_items`;
ROLLBACK TO `quary_check_items`;
RELEASE `quary_check_items`;
EXPLAIN INSERT INTO `aux`.`items` DEFAULT VALUES;
EXPLAIN UPDATE `aux`.`items` SET `id` = `id`, `code` = `code`, `note` = `note`, `price` = `price`, `parent` = `parent`;
EXPLAIN DELETE FROM `aux`.`items`;
COMMIT;
-- PRAGMA foreign_keys goes back to what it was
-- PRAGMA legacy_alter_table goes back to what it was
-- Not shown: what locks the table, and what reads its structure and the settings
"
    );
    assert_eq!(plan.script(true), expected);
    let warnings: Vec<_> = plan.cautions.into_iter().map(|caution| caution.warning).collect();
    assert_eq!(warnings[..2], [Warning::Rebuilds, Warning::StoresAgain]);
}

#[test]
fn a_column_is_changed_where_it_stands() {
    let columns = "a int DEFAULT 1 NOT NULL, b -- bare\n, c text NULL DEFAULT (1 + 2) UNIQUE";
    let types = || vec![retype("a", "text", Some("a || '!'")), retype("b", "real", None)];
    let others = || {
        vec![
            set_default("a", None),
            set_nullable("a", true),
            set_default("b", Some("0.5")),
            set_nullable("b", false),
            set_default("c", Some("'z'")),
        ]
    };
    for changes in [[types(), others()].concat(), [others(), types()].concat()] {
        let [create, insert] = made(columns, changes);
        assert_eq!(
            create,
            "(a text, b real DEFAULT (0.5) NOT NULL -- bare\n, c text DEFAULT ('z') NULL UNIQUE)"
        );
        assert_eq!(insert, "(_rowid_, `a`, `b`, `c`) SELECT _rowid_, (a || '!'), `b`, `c`");
    }
}

#[test]
fn words_that_stood_apart_without_a_space_stay_apart() {
    for (columns, change, expected) in [
        (
            "a varchar(20)NOT NULL",
            retype("a", "integer", None),
            "a integer NOT NULL",
        ),
        ("a int DEFAULT(5)NOT NULL", set_default("a", None), "a int NOT NULL"),
        (
            "a text DEFAULT 'x'COLLATE nocase",
            set_default("a", None),
            "a text COLLATE nocase",
        ),
        (
            "a text CHECK(a > 1)COLLATE nocase",
            Alter::DropCheck(text("CHECK(a > 1)")),
            "a text COLLATE nocase",
        ),
        (
            "a \"my type\"UNIQUE",
            set_nullable("a", false),
            "a \"my type\" NOT NULL UNIQUE",
        ),
    ] {
        let [create, _] = made(columns, vec![change]);
        assert_eq!(create, format!("({expected})"), "{columns}");
    }
}

#[test]
fn the_number_of_the_row_keeps_its_type_as_long_as_it_is_the_key() {
    let table = "CREATE TABLE items(id INTEGER PRIMARY KEY, a)";
    let to_bigint = || retype("id", "bigint", None);
    for changes in [
        vec![to_bigint()],
        vec![to_bigint(), Alter::DropPrimaryKey, Alter::AddPrimaryKey(key(&["id"]))],
    ] {
        let refused = refusal(table, Vec::new(), changes);
        assert!(refused.contains("INTEGER already holds 64 bits"), "{refused}");
    }
    let [create, _] = made(
        "id INTEGER PRIMARY KEY, a",
        vec![set_nullable("id", true), Alter::DropPrimaryKey, to_bigint()],
    );
    assert_eq!(create, "(id bigint, a)");
    let still_the_key = refusal(table, Vec::new(), vec![set_nullable("id", true)]);
    assert!(still_the_key.contains("primary key"), "{still_the_key}");
}

#[test]
fn a_table_that_names_itself_in_a_check_is_not_made_again() {
    for columns in ["a, b CHECK (Items.a > 0)", "a, b AS (\"items\".a)"] {
        let refused = refusal(
            &format!("CREATE TABLE items({columns})"),
            Vec::new(),
            vec![set_nullable("a", false)],
        );
        assert!(refused.contains("the name of the table"), "{refused}");
    }
}

/// The tables whose foreign keys are looked at.
fn looked_at(edits: &TableEdits) -> Vec<String> {
    let plan = edits.plan(&SqliteDialect).unwrap_or_else(|error| panic!("{error}"));
    let checks = plan.checks.iter();
    let checks = checks.filter_map(|check| check.sql.split_once("pragma_foreign_key_check('"));
    let tables = checks.filter_map(|(_, rest)| rest.split_once('\''));
    tables.map(|(table, _)| text(table)).collect()
}

#[test]
fn only_the_foreign_keys_that_the_change_can_break_are_looked_at() {
    let aux = |name: &str| ObjectRef::new(Some("aux"), name);
    let reference = |table: &str, column: &str, to: &str, on: &str| ForeignKey {
        name: String::new(),
        table: aux(table),
        columns: vec![text(column)],
        referenced_table: aux(to),
        referenced_columns: vec![text(on)],
        on_update: ReferentialAction::NoAction,
        on_delete: ReferentialAction::NoAction,
    };
    let mut structure = read(
        "CREATE TABLE items(id text PRIMARY KEY, code UNIQUE, maker REFERENCES makers, other)",
        Vec::new(),
    );
    structure.foreign_keys = vec![reference("items", "maker", "makers", "id")];
    structure.referenced_by = vec![
        reference("lines", "item", "items", "id"),
        reference("labels", "code", "items", "code"),
        reference("loose", "other", "items", "other"),
    ];
    let with = |changes: Vec<Alter>| {
        let mut edits = TableEdits::new(aux("items"), structure.clone());
        for change in changes {
            edits.stage(change);
        }
        looked_at(&edits)
    };
    assert_eq!(with(vec![retype("other", "int", None)]), ["loose"]);
    assert_eq!(with(vec![set_nullable("other", false)]), [""; 0]);
    assert_eq!(with(vec![drop_column("maker"), set_nullable("other", false)]), [""; 0]);
    assert_eq!(with(vec![retype("maker", "int", None)]), ["items"]);
    assert_eq!(with(vec![retype("id", "int", None)]), ["lines"]);
    assert_eq!(with(vec![Alter::DropUnique(text("(code)"))]), ["labels"]);
    let new = Alter::AddForeignKey(NewForeignKey {
        name: None,
        columns: vec![text("other")],
        referenced_table: aux("makers"),
        referenced_columns: vec![text("id")],
        on_update: ReferentialAction::NoAction,
        on_delete: ReferentialAction::NoAction,
    });
    assert_eq!(with(vec![new]), ["items"]);
    assert_eq!(
        with(vec![
            retype("maker", "int", None),
            Alter::DropForeignKey(text("(maker) → makers"))
        ]),
        [""; 0]
    );
}

#[test]
fn keys_and_checks_come_and_go_one_by_one() {
    let columns = "a INTEGER PRIMARY KEY, b UNIQUE, c CHECK (c > 0) REFERENCES items, UNIQUE (a, b)";
    let [create, insert] = made(
        columns,
        vec![
            Alter::DropPrimaryKey,
            Alter::DropUnique(text("(a, b)")),
            Alter::DropForeignKey(text("(c) → items")),
            Alter::DropCheck(text("CHECK (c > 0)")),
            Alter::AddPrimaryKey(NewKey {
                name: Some(text("pk")),
                ..key(&["b"])
            }),
            Alter::AddCheck(NewCheck {
                name: None,
                expression: text("a <> b"),
            }),
        ],
    );
    assert_eq!(
        create,
        "(a INTEGER, b UNIQUE, c,\n  CONSTRAINT `pk` PRIMARY KEY (`b`),\n  CHECK (a <> b))"
    );
    assert_eq!(insert, "(_rowid_, `a`, `b`, `c`) SELECT _rowid_, `a`, `b`, `c`");
}

#[test]
fn what_is_dropped_takes_its_comma_along_and_leaves_the_comments() {
    let unique = || Alter::AddUnique(key(&["b"]));
    for (columns, dropped, expected) in [
        ("a, b, c PRIMARY KEY", "c", "a, b,\n  UNIQUE (`b`)"),
        ("a UNIQUE, b, c", "a", " b, c,\n  UNIQUE (`b`)"),
        ("a, c UNIQUE, b", "c", "a, b,\n  UNIQUE (`b`)"),
        (
            "a -- of a\n, b, -- of b\n c UNIQUE -- of c\n",
            "c",
            "a -- of a\n, b,\n  UNIQUE (`b`) -- of b\n -- of c\n",
        ),
        (
            "b, c UNIQUE, CHECK (b) CHECK (1)",
            "c",
            "b, CHECK (b) CHECK (1),\n  UNIQUE (`b`)",
        ),
    ] {
        let [create, _] = made(columns, vec![drop_column(dropped), unique()]);
        assert_eq!(create, format!("({expected})"), "{columns}");
    }
    let [create, _] = made("a, b, UNIQUE (a) CHECK (b)", vec![Alter::DropUnique(text("(a)"))]);
    assert_eq!(create, "(a, b, CHECK (b))");
}

#[test]
fn a_column_that_alter_table_cannot_add_is_filled_while_copying() {
    let stamped = NewColumn {
        default: Some(text("CURRENT_TIMESTAMP")),
        nullable: false,
        ..new_column("at", "text")
    };
    let filled = NewColumn {
        fill: Some(text("a + 1")),
        ..new_column("n", "int")
    };
    let [create, insert] = made(
        "a, CHECK (a)",
        vec![Alter::AddColumn(stamped), Alter::AddColumn(filled)],
    );
    assert_eq!(
        create,
        "(a,\n  `at` text DEFAULT (CURRENT_TIMESTAMP) NOT NULL,\n  `n` int, CHECK (a))"
    );
    assert_eq!(
        insert,
        "(_rowid_, `a`, `at`, `n`) SELECT _rowid_, `a`, (CURRENT_TIMESTAMP), (a + 1)"
    );
    let plain = plan("CREATE TABLE items(a)", vec![Alter::AddColumn(new_column("n", "int"))]);
    let sql: Vec<&str> = plain
        .statements
        .iter()
        .map(|statement| statement.sql.as_str())
        .collect();
    assert_eq!(sql, ["ALTER TABLE `aux`.`items` ADD COLUMN `n` int"]);
    assert!(plain.settings.is_empty());
}

#[test]
fn a_column_that_alter_table_adds_or_drops_is_checked_under_the_new_names() {
    let other = Dependent {
        own: false,
        table: ObjectRef::new(Some("aux"), "log"),
        columns: texts(&["what", "b"]),
        ..dependent(
            DependentKind::Trigger,
            "logs",
            "CREATE TRIGGER logs INSTEAD OF UPDATE ON log BEGIN INSERT INTO items (a) VALUES (1); END",
        )
    };
    let failing = FailingWrite {
        table: ObjectRef::new(Some("aux"), "items"),
        event: TriggerEvent::Delete,
        error: text("no such function: there"),
    };
    let mut structure = read("CREATE TABLE items(a, b, c, d AS (a))", vec![other]);
    if let Some(source) = &mut structure.source {
        source.failing = vec![failing];
    }
    let mut edits = TableEdits::new(ObjectRef::new(Some("aux"), "items"), structure);
    edits.stage(rename("a", "x"));
    assert_eq!(edits.plan(&SqliteDialect).map(|plan| plan.checks), Ok(Vec::new()));
    edits.stage(Alter::AddColumn(new_column("n", "int")));
    edits.stage(drop_column("b"));
    edits.stage(Alter::RenameTable(text("goods")));
    let plan = edits.plan(&SqliteDialect).unwrap_or_else(|error| panic!("{error}"));
    let checks: Vec<&str> = plan.checks.iter().map(|check| check.sql.as_str()).collect();
    assert_eq!(
        checks,
        [
            "EXPLAIN INSERT INTO `aux`.`goods` DEFAULT VALUES",
            "EXPLAIN UPDATE `aux`.`goods` SET `x` = `x`, `c` = `c`, `n` = `n`",
            "EXPLAIN UPDATE `aux`.`log` SET `what` = `what`",
        ]
    );
    let untried = plan.cautions.iter().find_map(|caution| match &caution.warning {
        Warning::Untried { table, .. } => Some((table.as_str(), caution.warning.to_string())),
        _ => None,
    });
    assert!(untried.is_some_and(|(table, words)| table == "items" && words.contains("no such function: there")));
}

#[test]
fn a_column_that_becomes_the_number_of_the_row_is_never_numbered_in_silence() {
    let [_, insert] = made("a integer, b", vec![Alter::AddPrimaryKey(key(&["a"]))]);
    assert_eq!(insert, "(_rowid_, `a`, `b`) SELECT _rowid_, coalesce(`a`, 'NULL'), `b`");
    let number = Alter::AddColumn(new_column("id", "INTEGER"));
    let [_, insert] = made("b CHECK (b)", vec![number, Alter::AddPrimaryKey(key(&["id"]))]);
    assert_eq!(insert, "(_rowid_, `b`) SELECT _rowid_, `b`");
}

#[test]
fn the_number_of_a_row_is_copied_by_a_name_that_no_column_has() {
    let change = || vec![set_nullable("a", false)];
    assert_eq!(
        made("a, _ROWID_", change())[1],
        "(rowid, `a`, `_ROWID_`) SELECT rowid, `a`, `_ROWID_`"
    );
    let hidden = refusal("CREATE TABLE items(a, _rowid_, rowid, oid)", Vec::new(), change());
    assert!(hidden.contains("number"), "{hidden}");
    let without = plan(
        "CREATE TABLE items(a PRIMARY KEY, b) WITHOUT ROWID",
        vec![set_nullable("b", false)],
    );
    assert!(without.statements[0].sql.ends_with("b NOT NULL) WITHOUT ROWID"));
    assert!(!without.statements[1].sql.contains("rowid"));
}

#[test]
fn names_change_after_the_rebuild() {
    let changes = vec![
        rename("a", "x"),
        Alter::AddUnique(key(&["x", "b"])),
        Alter::RenameTable(text("goods")),
    ];
    let plan = plan("CREATE TABLE items(a, b)", changes);
    assert!(plan.statements[0].sql.ends_with("UNIQUE (`a`, `b`))"));
    let last: Vec<&str> = plan.statements.iter().rev().take(2).map(|s| s.sql.as_str()).collect();
    assert_eq!(
        last,
        [
            "ALTER TABLE `aux`.`items` RENAME TO `goods`",
            "ALTER TABLE `aux`.`items` RENAME COLUMN `a` TO `x`"
        ]
    );
    for sql in ["x > 0", "\"X\" > 0", "[a] > 0"] {
        let check = Alter::AddCheck(NewCheck {
            name: None,
            expression: text(sql),
        });
        let refused = refusal("CREATE TABLE items(a, b)", Vec::new(), vec![rename("a", "x"), check]);
        assert!(refused.contains("renamed in the same commit"), "{refused}");
    }
}

#[test]
fn a_column_that_something_still_uses_is_not_dropped() {
    for (columns, by) in [
        (
            "a UNIQUE, b, CONSTRAINT both CHECK (\"A\" <> b)",
            "the constraint \"both\"",
        ),
        ("a UNIQUE, b AS ([a] + 1), c", "AS ([a] + 1)"),
        ("a UNIQUE, b, UNIQUE (b, a)", "UNIQUE (b, a)"),
    ] {
        let refused = refusal(
            &format!("CREATE TABLE items({columns})"),
            Vec::new(),
            vec![drop_column("a")],
        );
        assert!(refused.starts_with(by), "{refused}");
    }
    let index = dependent(DependentKind::Index, "i", "CREATE INDEX i ON items (lower(`a`))");
    let refused = refusal(
        "CREATE TABLE items(a UNIQUE, b)",
        vec![index.clone()],
        vec![drop_column("a")],
    );
    assert!(refused.contains("the index \"i\""), "{refused}");
    let along = vec![drop_column("a"), Alter::DropIndex(text("i"))];
    match plan_with("CREATE TABLE items(a UNIQUE, b)", vec![index], along) {
        Ok(plan) => assert!(plan.statements.iter().all(|s| !s.sql.contains("INDEX"))),
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn a_trigger_or_a_view_that_sqlite_would_not_check_stops_a_drop() {
    let elsewhere = Dependent {
        own: false,
        ..dependent(
            DependentKind::Trigger,
            "logs",
            "CREATE TRIGGER logs AFTER INSERT ON log BEGIN UPDATE items SET Note = 1; END",
        )
    };
    let quoted = dependent(DependentKind::View, "v", "CREATE VIEW v AS SELECT \"note\" FROM items");
    for (dependent, name) in [(elsewhere, "the trigger \"logs\""), (quoted, "the view \"v\"")] {
        let refused = refusal(
            "CREATE TABLE items(a, note)",
            vec![dependent],
            vec![drop_column("note")],
        );
        assert!(refused.starts_with(name), "{refused}");
    }
    let plain = dependent(DependentKind::View, "v", "CREATE VIEW v AS SELECT note FROM items");
    let left_to_sqlite = plan_with("CREATE TABLE items(a, note)", vec![plain], vec![drop_column("note")]);
    assert!(left_to_sqlite.is_ok());
}

#[test]
fn a_table_that_is_not_understood_or_has_a_temporary_trigger_is_left_alone() {
    let mut structure = read("CREATE TABLE items(a, b)", Vec::new());
    if let Some(source) = &mut structure.source {
        source.create = text("CREATE TABLE items(a, b) FASTER");
    }
    let mut edits = TableEdits::new(ObjectRef::new(Some("aux"), "items"), structure);
    edits.stage(set_nullable("a", false));
    let refused = edits.plan(&SqliteDialect).map_err(|error| error.to_string());
    assert!(refused.is_err_and(|error| error.contains("\"FASTER\"")));

    let temporary = Dependent {
        temporary: true,
        ..dependent(
            DependentKind::Trigger,
            "t",
            "CREATE TRIGGER t AFTER INSERT ON aux.items BEGIN SELECT 1; END",
        )
    };
    let refused = refusal("CREATE TABLE items(a)", vec![temporary], vec![set_nullable("a", false)]);
    assert!(refused.contains("the temporary trigger \"t\""), "{refused}");
}

fn order(columns: &[&str]) -> Alter {
    Alter::OrderColumns(texts(columns))
}

#[test]
fn a_moved_column_takes_its_text_along_and_every_value_goes_by_name() {
    let changes = vec![order(&["id", "parent", "note", "price", "total", "code"])];
    let plan = plan(ITEMS, changes);
    assert_eq!(
        plan.statements[0].sql,
        "CREATE TABLE `aux`.`quary_new_items`(id INTEGER PRIMARY KEY AUTOINCREMENT, -- the number\n  \
         parent REFERENCES items (id) DEFERRABLE INITIALLY DEFERRED, note text DEFAULT 'x', /* why */\n  \
         price real CHECK (price > 0), total AS (price * 2),\n  \
         code text NOT NULL COLLATE nocase,\n  \
         UNIQUE (code) CONSTRAINT short CHECK (length(note) < 9)) STRICT"
    );
    assert!(plan.statements[1].sql.ends_with(
        "(_rowid_, `id`, `code`, `note`, `price`, `parent`) \
         SELECT _rowid_, `id`, `code`, `note`, `price`, `parent` FROM `aux`.`items`"
    ));
    let warned = |warning: &Warning| plan.cautions.iter().any(|caution| caution.warning == *warning);
    assert!(warned(&Warning::Rebuilds) && warned(&Warning::ChangesOrder));
}

#[test]
fn a_column_moves_among_other_changes() {
    let [create, insert] = made(
        "a int, b UNIQUE, c, d CHECK (d), CHECK (c)",
        vec![
            order(&["d", "b", "a"]),
            drop_column("b"),
            retype("a", "text", None),
            Alter::DropCheck(text("CHECK (d)")),
            Alter::AddColumn(new_column("e", "int")),
            rename("c", "f"),
            Alter::DropUnique(text("(b)")),
        ],
    );
    assert_eq!(create, "(d, a text, c,\n  `e` int, CHECK (c))");
    assert_eq!(
        insert,
        "(_rowid_, `a`, `c`, `d`, `e`) SELECT _rowid_, `a`, `c`, `d`, NULL"
    );
}

#[test]
fn a_move_that_changes_nothing_does_not_make_the_table_again() {
    let changes = vec![order(&["b", "a"]), drop_column("b")];
    let plan = plan("CREATE TABLE items(a, b, c)", changes);
    let sql: Vec<&str> = plan.statements.iter().map(|s| s.sql.as_str()).collect();
    assert_eq!(sql, ["ALTER TABLE `aux`.`items` DROP COLUMN `b`"]);
}

#[test]
fn a_trigger_that_writes_the_columns_by_their_place_refuses_another_order() {
    let elsewhere = |kind, name, sql: &str| Dependent {
        own: false,
        ..dependent(kind, name, sql)
    };
    let trigger = |body: &str| {
        let sql = format!("CREATE TRIGGER fills AFTER INSERT ON log BEGIN {body}; END");
        elsewhere(DependentKind::Trigger, "fills", &sql)
    };
    let views = || {
        let star = elsewhere(DependentKind::View, "v", "CREATE VIEW v AS SELECT * FROM items");
        let named = elsewhere(DependentKind::View, "w", "CREATE VIEW w AS SELECT a, b FROM items");
        [star, named]
    };
    let with = |body: &str| Vec::from_iter(views().into_iter().chain([trigger(body)]));
    for body in [
        "INSERT INTO items VALUES (1, 2)",
        "REPLACE INTO \"Items\" SELECT a, b FROM log",
        "INSERT INTO main.items AS i VALUES (1, 2)",
        "INSERT INTO v VALUES (1, 2)",
        "INSERT INTO log SELECT * FROM items WHERE a = OLD.a",
        "INSERT INTO log (x, y) SELECT i.* FROM items i",
        "INSERT INTO log SELECT * FROM (SELECT * FROM v)",
    ] {
        let dropped_and_added = vec![drop_column("c"), Alter::AddColumn(new_column("d", "int"))];
        let with_a_new_table = [dropped_and_added.clone(), vec![set_nullable("a", false)]].concat();
        for changes in [vec![order(&["b"])], dropped_and_added, with_a_new_table] {
            let refused = refusal("CREATE TABLE items(a, b, c)", with(body), changes);
            assert!(
                refused.starts_with("the trigger \"fills\" may use the order"),
                "{refused}"
            );
        }
        for changes in [vec![drop_column("c")], vec![Alter::AddColumn(new_column("d", "int"))]] {
            let left_to_sqlite = plan_with("CREATE TABLE items(a, b, c)", with(body), changes);
            assert!(left_to_sqlite.is_ok(), "{left_to_sqlite:?}");
        }
    }
    let readers = |body: &str| {
        let plan = plan_with("CREATE TABLE items(a, b)", with(body), vec![order(&["b"])]);
        let plan = plan.unwrap_or_else(|error| panic!("{error}"));
        let mut named = plan.cautions.into_iter().filter_map(|caution| match caution.warning {
            Warning::ReadsByPlace(names) => Some(names),
            _ => None,
        });
        named.next().unwrap_or_default()
    };
    for body in [
        "INSERT INTO items (a, b) VALUES (1, 2 * 3)",
        "INSERT INTO items AS i (a, b) VALUES (1, 2)",
        "INSERT INTO items DEFAULT VALUES",
        "INSERT INTO log SELECT count(*) FROM items",
        "INSERT INTO w VALUES (1, 2)",
    ] {
        assert_eq!(readers(body), ["the view \"v\""], "{body}");
    }
    for body in [
        "SELECT 1, i.* FROM items i",
        "INSERT INTO log SELECT * FROM other WHERE EXISTS (SELECT * FROM items)",
        "INSERT INTO log SELECT a, b FROM (SELECT * FROM items)",
        "INSERT INTO items (a, b) SELECT * FROM other; DELETE FROM items",
    ] {
        assert_eq!(readers(body), ["the view \"v\"", "the trigger \"fills\""], "{body}");
    }
}
