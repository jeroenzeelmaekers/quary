//! Changes to the structure of a table, most of which make the table again: nothing may be lost.
#![allow(clippy::expect_used)]

mod support;

use quary_core::alter::{
    Alter, AlterError, CommitError, IndexPart, NewCheck, NewColumn, NewForeignKey, NewIndex, NewKey, TableDraft,
    TableEdits, Warning, commit, commit_new,
};
use quary_core::driver::{Driver, Session, Transaction};
use quary_core::object::ObjectRef;
use quary_core::schema::ReferentialAction;
use quary_sqlite::{SqliteDriver, shared_memory};
use quary_testkit::{rows, scalar};

use support::{Folder, load, open, play};

const SHOP: &str = "
CREATE TABLE makers (id INTEGER PRIMARY KEY, name text);
CREATE TABLE items (
    id INTEGER PRIMARY KEY AUTOINCREMENT, -- the number
    code text NOT NULL COLLATE nocase UNIQUE,
    note text DEFAULT 'none' /* why not */,
    price CHECK (price > 0),
    double AS (price * 2),
    maker REFERENCES makers (id) ON DELETE SET NULL,
    parent REFERENCES items (id) DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE lines (item REFERENCES items ON DELETE CASCADE, amount);
CREATE TABLE log (what);
CREATE INDEX \"by note\" ON items (note COLLATE nocase DESC) WHERE note <> '';
CREATE TRIGGER priced AFTER UPDATE OF price ON items BEGIN INSERT INTO log VALUES ('price of ' || NEW.code); END;
CREATE TRIGGER sold AFTER INSERT ON lines BEGIN UPDATE items SET note = 'sold' WHERE id = NEW.item; END;
CREATE VIEW cheap AS SELECT code FROM items WHERE price < 10;
INSERT INTO makers VALUES (1, 'Ada');
INSERT INTO items (id, code, price, maker, parent) VALUES (3, 'a', '007', 1, NULL), (9, 'b', 20, NULL, 3), (50, 'z', 1, 1, 3);
INSERT INTO lines VALUES (3, 1), (9, 2);
DELETE FROM items WHERE id = 50;
DELETE FROM log;
";

fn shop(name: &str) -> Box<dyn Session> {
    let mut session = open(&shared_memory(name));
    play(&mut *session, SHOP);
    session
}

fn main_table(name: &str) -> ObjectRef {
    ObjectRef::new(Some("main"), name)
}

fn change_in(session: &mut dyn Session, table: &ObjectRef, changes: Vec<Alter>) -> Result<(), CommitError> {
    let read = session.table_structure(table).expect("the table is there");
    let mut edits = TableEdits::new(table.clone(), read);
    for change in changes {
        edits.stage(change);
    }
    commit(session, &SqliteDriver, &edits, &|| false, &mut |_| {})
}

fn change(session: &mut dyn Session, table: &str, changes: Vec<Alter>) -> Result<(), CommitError> {
    change_in(session, &main_table(table), changes)
}

fn refusal(session: &mut dyn Session, table: &str, changes: Vec<Alter>) -> String {
    match change(session, table, changes) {
        Ok(()) => panic!("it was committed"),
        Err(error) => error.to_string(),
    }
}

/// Everything the database says of itself, with the rows of the tables of the shop.
fn everything(session: &mut dyn Session) -> Vec<String> {
    let mut all = Vec::new();
    for sql in [
        "SELECT type || name || coalesce(sql, '') FROM sqlite_schema ORDER BY type, name",
        "SELECT id || code || note || typeof(price) || price || coalesce(parent, '-') FROM items ORDER BY id",
        "SELECT item || ':' || amount FROM lines ORDER BY item",
        "SELECT name || seq FROM sqlite_sequence",
    ] {
        all.extend(column(session, sql));
    }
    all
}

fn column(session: &mut dyn Session, sql: &str) -> Vec<String> {
    let found = rows(session, sql).into_iter();
    found
        .map(|row| {
            row.first()
                .and_then(|value| value.as_deref())
                .unwrap_or("NULL")
                .to_owned()
        })
        .collect()
}

fn sql_of(session: &mut dyn Session, name: &str) -> String {
    scalar(session, &format!("SELECT sql FROM sqlite_schema WHERE name = '{name}'")).unwrap_or_default()
}

fn foreign_keys(session: &mut dyn Session) -> Option<String> {
    scalar(session, "PRAGMA foreign_keys")
}

fn text(value: &str) -> String {
    value.to_owned()
}

fn retype(column: &str, type_name: &str) -> Alter {
    Alter::SetType {
        column: text(column),
        type_name: text(type_name),
        using: None,
    }
}

fn required(column: &str) -> Alter {
    Alter::SetNullable {
        column: text(column),
        nullable: false,
    }
}

fn key(columns: &[&str]) -> NewKey {
    NewKey {
        name: None,
        columns: columns.iter().map(|column| text(column)).collect(),
    }
}

#[test]
fn a_table_made_again_loses_nothing() {
    let mut session = shop("rebuild-keeps");
    let before = everything(&mut *session);
    change(&mut *session, "items", vec![retype("price", "integer")]).expect("the type changes");

    let after = everything(&mut *session);
    let expected: Vec<String> = before
        .iter()
        .map(|line| {
            line.replace("CREATE TABLE items (", "CREATE TABLE \"items\" (")
                .replace("price CHECK", "price integer CHECK")
                .replace("text007", "integer7")
        })
        .collect();
    assert_eq!(after, expected);
    assert_eq!(foreign_keys(&mut *session).as_deref(), Some("1"));
    assert_eq!(scalar(&mut *session, "PRAGMA integrity_check").as_deref(), Some("ok"));
    assert_eq!(session.transaction_state(), Transaction::Idle);

    play(
        &mut *session,
        "INSERT INTO items (code, price) VALUES ('new', 5); UPDATE items SET price = 6 WHERE code = 'a';",
    );
    assert_eq!(
        scalar(&mut *session, "SELECT id FROM items WHERE code = 'new'").as_deref(),
        Some("51"),
        "the numbers go on where they were"
    );
    assert_eq!(column(&mut *session, "SELECT what FROM log"), ["price of a"]);
    play(&mut *session, "DELETE FROM items WHERE code = 'b';");
    assert_eq!(
        column(&mut *session, "SELECT item FROM lines"),
        ["3"],
        "the key still cascades"
    );
    assert_eq!(
        column(&mut *session, "SELECT code FROM cheap ORDER BY code"),
        ["a", "new"]
    );
}

#[test]
fn columns_in_another_order_keep_their_rows_and_all_that_belongs_to_them() {
    let mut session = shop("rebuild-order");
    let before = everything(&mut *session);
    let table = main_table("items");
    let read = session.table_structure(&table).expect("the table is there");
    let order = Alter::OrderColumns(vec![
        text("price"),
        text("note"),
        text("code"),
        text("double"),
        text("maker"),
        text("parent"),
    ]);
    change(&mut *session, "items", vec![order]).expect("the columns change places");

    let now = session.table_structure(&table).expect("the table is there");
    let names: Vec<&str> = now.columns.iter().map(|column| column.name.as_str()).collect();
    assert_eq!(names, ["price", "note", "code", "double", "maker", "parent", "id"]);
    for column in &read.columns {
        assert_eq!(now.column(&column.name), Some(column));
    }
    assert_eq!(now.primary_key, read.primary_key);
    assert_eq!(now.unique_keys, read.unique_keys);
    assert_eq!(now.referenced_by, read.referenced_by);
    assert_eq!(now.triggers.len(), read.triggers.len());
    assert!(sql_of(&mut *session, "items").contains("id INTEGER PRIMARY KEY AUTOINCREMENT -- the number"));

    let but_the_table = |all: Vec<String>| -> Vec<String> {
        let lines = all.into_iter();
        lines.filter(|line| !line.starts_with("tableitems")).collect()
    };
    assert_eq!(but_the_table(everything(&mut *session)), but_the_table(before));
    assert_eq!(scalar(&mut *session, "PRAGMA integrity_check").as_deref(), Some("ok"));
    assert_eq!(column(&mut *session, "SELECT * FROM pragma_foreign_key_check"), [""; 0]);
}

#[test]
fn many_changes_go_in_one_commit() {
    let mut session = shop("rebuild-many");
    let changes = vec![
        Alter::SetType {
            column: text("price"),
            type_name: text("text"),
            using: Some(text("'EUR ' || price")),
        },
        Alter::DropCheck(text("CHECK (price > 0)")),
        Alter::DropColumn(text("double")),
        Alter::SetDefault {
            column: text("note"),
            default: None,
        },
        Alter::AddColumn(NewColumn {
            name: text("added_at"),
            type_name: text("datetime"),
            nullable: false,
            default: Some(text("CURRENT_TIMESTAMP")),
            ..NewColumn::default()
        }),
        Alter::RenameColumn {
            column: text("maker"),
            name: text("made_by"),
        },
        Alter::AddUnique(key(&["made_by", "code"])),
        Alter::AddIndex(NewIndex {
            name: Some(text("by_maker")),
            parts: vec![IndexPart::column("made_by")],
            ..NewIndex::default()
        }),
        Alter::RenameTable(text("goods")),
    ];
    change(&mut *session, "items", changes).expect("the changes are made");

    let goods = session
        .table_structure(&main_table("goods"))
        .expect("the table is there");
    let names: Vec<&str> = goods.columns.iter().map(|column| column.name.as_str()).collect();
    assert_eq!(names, ["id", "code", "note", "price", "made_by", "parent", "added_at"]);
    assert!(goods.checks.is_empty());
    assert!(goods.unique_keys.iter().any(|key| key.columns == ["made_by", "code"]));
    assert!(goods.indexes.iter().any(|index| index.name == "by_maker"));
    assert_eq!(goods.column("note").and_then(|column| column.default.clone()), None);
    assert_eq!(
        column(
            &mut *session,
            "SELECT price FROM goods WHERE added_at > '2000' ORDER BY id"
        ),
        ["EUR 007", "EUR 20"]
    );
    assert!(
        sql_of(&mut *session, "lines").contains("goods"),
        "the key follows the new name"
    );
    assert_eq!(column(&mut *session, "SELECT * FROM pragma_foreign_key_check"), [""; 0]);
}

#[test]
fn a_failure_changes_nothing_and_foreign_keys_are_on_again() {
    let mut session = shop("rebuild-fails");
    play(
        &mut *session,
        "CREATE TABLE strange (a, b); INSERT INTO strange VALUES (NULL, 1), (1, 5), (1, 6);
         CREATE VIEW names AS SELECT note FROM items;",
    );
    let before = everything(&mut *session);
    let foreign = |columns: &str, on: &str| {
        Alter::AddForeignKey(NewForeignKey {
            name: None,
            columns: vec![text(columns)],
            referenced_table: main_table("makers"),
            referenced_columns: vec![text(on)],
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        })
    };
    for (table, changes, names) in [
        ("strange", vec![required("a")], "NOT NULL constraint failed: strange.a"),
        ("strange", vec![Alter::AddPrimaryKey(key(&["a"]))], "UNIQUE"),
        (
            "strange",
            vec![retype("a", "integer"), Alter::AddPrimaryKey(key(&["a"]))],
            "datatype",
        ),
        ("strange", vec![foreign("b", "id")], "makers"),
        (
            "strange",
            vec![Alter::SetType {
                column: text("b"),
                type_name: text("int"),
                using: Some(text("max(b)")),
            }],
            "Not every row",
        ),
        ("items", vec![Alter::DropPrimaryKey], "foreign key mismatch"),
        (
            "items",
            vec![
                Alter::DropColumn(text("note")),
                Alter::DropIndex(text("by note")),
                required("price"),
            ],
            "sold",
        ),
        ("items", vec![Alter::DropColumn(text("code"))], "priced"),
        (
            "makers",
            vec![
                Alter::DropColumn(text("name")),
                Alter::AddCheck(NewCheck {
                    name: None,
                    expression: text("nope"),
                }),
            ],
            "nope",
        ),
    ] {
        let refused = refusal(&mut *session, table, changes);
        assert!(refused.contains(names), "{refused}");
        assert_eq!(everything(&mut *session), before, "after {refused}");
        assert_eq!(foreign_keys(&mut *session).as_deref(), Some("1"), "after {refused}");
        assert_eq!(scalar(&mut *session, "PRAGMA legacy_alter_table").as_deref(), Some("0"));
        assert_eq!(session.transaction_state(), Transaction::Idle);
    }
}

#[test]
fn a_view_that_no_longer_fits_stops_the_change_by_its_name() {
    let mut session = open(&shared_memory("rebuild-view"));
    play(
        &mut *session,
        "CREATE TABLE t (a, b UNIQUE); CREATE VIEW \"uses b\" AS SELECT b FROM t; INSERT INTO t VALUES (1, 2);",
    );
    let refused = refusal(&mut *session, "t", vec![Alter::DropColumn(text("b"))]);
    assert!(refused.contains("uses b"), "{refused}");
    assert_eq!(scalar(&mut *session, "SELECT b FROM t").as_deref(), Some("2"));
}

/// Changes a column of `t` that nothing depends on.
fn unrelated() -> Vec<Alter> {
    vec![required("a")]
}

#[test]
fn what_was_broken_before_is_told_apart_from_what_the_change_breaks() {
    let mut session = open(&shared_memory("rebuild-broken-before"));
    play(
        &mut *session,
        "CREATE TABLE t (a, b UNIQUE); INSERT INTO t VALUES (1, 2); CREATE TABLE gone (c); CREATE TABLE m (x, y);
         CREATE VIEW old AS SELECT c FROM gone; PRAGMA legacy_alter_table = 1; DROP TABLE gone;
         PRAGMA legacy_alter_table = 0;",
    );
    let refused = refusal(&mut *session, "t", unrelated());
    assert!(refused.starts_with("Repair or drop"), "{refused}");
    assert!(refused.contains("view old"), "{refused}");

    play(&mut *session, "DROP VIEW old;");
    change(&mut *session, "t", unrelated()).expect("nothing is broken any more");
}

/// The cautions that say a table cannot be written to from here.
fn untried(session: &mut dyn Session, table: &str, changes: Vec<Alter>) -> Vec<String> {
    let table = main_table(table);
    let read = session.table_structure(&table).expect("the table is there");
    let mut edits = TableEdits::new(table, read);
    for change in changes {
        edits.stage(change);
    }
    let plan = edits.plan(SqliteDriver.dialect()).expect("the changes can be written");
    let cautions = plan.cautions.into_iter();
    let untried = cautions.filter(|caution| matches!(caution.warning, Warning::Untried { .. }));
    untried.map(|caution| caution.warning.to_string()).collect()
}

#[test]
fn a_trigger_that_only_works_in_another_program_is_named_and_does_not_refuse() {
    let mut session = open(&shared_memory("rebuild-foreign-triggers"));
    play(
        &mut *session,
        "CREATE TABLE t (a, b); INSERT INTO t VALUES (1, 2); CREATE TABLE m (x, y);
         CREATE TRIGGER shapes AFTER INSERT ON t WHEN st_isempty(NEW.a) BEGIN SELECT 1; END;
         CREATE TRIGGER sorts AFTER UPDATE ON m BEGIN DELETE FROM t WHERE a = NEW.x COLLATE icu; END;",
    );
    let one_more = || {
        vec![Alter::AddColumn(NewColumn {
            name: text("c"),
            nullable: true,
            type_name: text("int"),
            ..NewColumn::default()
        })]
    };
    for changes in [unrelated(), one_more()] {
        let cautions = untried(&mut *session, "t", changes.clone());
        assert_eq!(cautions.len(), 2, "{cautions:?}");
        assert!(cautions[0].contains("st_isempty") && cautions[0].contains("shapes"));
        assert!(cautions[1].contains("icu") && cautions[1].contains("sorts"));
        change(&mut *session, "t", changes).expect("the triggers are not ours to judge");
    }
    let sql = sql_of(&mut *session, "shapes");
    assert!(sql.contains("st_isempty"), "{sql}");
}

#[test]
fn a_trigger_elsewhere_that_would_stop_working_refuses_the_change() {
    let mut session = open(&shared_memory("rebuild-triggers"));
    play(
        &mut *session,
        "CREATE TABLE t (a UNIQUE, b DEFAULT 0, c); CREATE TABLE m (x, y); CREATE TABLE n (x);
         CREATE VIEW v AS SELECT x FROM n;
         CREATE TRIGGER merges AFTER INSERT ON m BEGIN
             INSERT INTO t (a) VALUES (NEW.x) ON CONFLICT (a) DO UPDATE SET b = b + 1; END;
         CREATE TRIGGER fills INSTEAD OF INSERT ON v BEGIN INSERT INTO t VALUES (NEW.x, 1, 2); END;",
    );
    let refused = refusal(&mut *session, "t", vec![Alter::DropUnique(text("(a)"))]);
    assert!(refused.contains("Writing to m would fail"), "{refused}");
    assert!(
        refused.contains("merges") && refused.contains("ON CONFLICT"),
        "{refused}"
    );
    let one_more = Alter::AddColumn(NewColumn {
        name: text("d"),
        type_name: text("text"),
        nullable: false,
        default: Some(text("CURRENT_TIMESTAMP")),
        ..NewColumn::default()
    });
    let refused = refusal(&mut *session, "t", vec![one_more]);
    assert!(refused.contains("Writing to v would fail"), "{refused}");
    assert!(refused.contains("fills"), "{refused}");
    change(&mut *session, "t", vec![retype("c", "integer")]).expect("the triggers still work");
    play(
        &mut *session,
        "INSERT INTO m VALUES (5, 5); INSERT INTO m VALUES (5, 5); INSERT INTO v VALUES (6);",
    );
    assert_eq!(column(&mut *session, "SELECT b FROM t ORDER BY a"), ["1", "1"]);
}

#[test]
fn a_column_that_is_only_added_or_dropped_does_not_break_a_trigger_either() {
    let mut session = open(&shared_memory("plain-triggers"));
    play(
        &mut *session,
        "CREATE TABLE t (a, b, c); INSERT INTO t VALUES (1, 2, 3); CREATE TABLE m (x); CREATE TABLE log (a, b, c);
         CREATE VIEW all_of_t AS SELECT * FROM t; CREATE VIEW again AS SELECT * FROM all_of_t;
         CREATE TRIGGER fills AFTER INSERT ON m BEGIN INSERT INTO t VALUES (NEW.x, 1, 2); END;",
    );
    let one_more = || {
        Alter::AddColumn(NewColumn {
            name: text("d"),
            nullable: true,
            type_name: text("int"),
            ..NewColumn::default()
        })
    };
    let refused = refusal(&mut *session, "t", vec![one_more()]);
    assert!(
        refused.contains("Writing to m would fail") && refused.contains("fills"),
        "{refused}"
    );
    assert_eq!(
        session.table_structure(&main_table("t")).map(|t| t.columns.len()),
        Ok(3)
    );

    play(
        &mut *session,
        "DROP TRIGGER fills; CREATE TRIGGER copies AFTER DELETE ON m BEGIN INSERT INTO log SELECT * FROM again; END;",
    );
    for change in [one_more(), Alter::DropColumn(text("c"))] {
        let refused = refusal(&mut *session, "t", vec![change]);
        assert!(
            refused.contains("Writing to m would fail") && refused.contains("copies"),
            "{refused}"
        );
    }
    play(&mut *session, "DROP TRIGGER copies;");
    let changes = vec![one_more(), Alter::DropColumn(text("c")), Alter::RenameTable(text("u"))];
    change(&mut *session, "t", changes).expect("nothing depends on the number of columns");
    assert_eq!(column(&mut *session, "SELECT b FROM u WHERE d IS NULL"), ["2"]);
}

#[test]
fn only_rows_that_find_nothing_after_the_change_of_their_key_stop_it() {
    let mut session = open(&shared_memory("rebuild-orphans"));
    play(
        &mut *session,
        "PRAGMA foreign_keys = 0;
         CREATE TABLE p (id text PRIMARY KEY); INSERT INTO p VALUES ('01'), ('2');
         CREATE TABLE c (p REFERENCES p, q REFERENCES nowhere, a, r REFERENCES p);
         INSERT INTO c VALUES ('9', 1, 1, '01');
         CREATE TABLE n (id int PRIMARY KEY); INSERT INTO n VALUES (1);
         CREATE TABLE k (n REFERENCES n); INSERT INTO k VALUES ('01');
         CREATE TABLE typeless (id PRIMARY KEY); INSERT INTO typeless VALUES ('1');
         CREATE TABLE child (id integer REFERENCES typeless, lost REFERENCES typeless); INSERT INTO child VALUES (1, 7);
         CREATE TABLE loose (z); CREATE TABLE d (p REFERENCES p, z REFERENCES loose (z)); INSERT INTO d VALUES ('01', 1);",
    );
    change(&mut *session, "c", unrelated()).expect("the key is not touched");
    let refused = refusal(&mut *session, "c", vec![retype("p", "integer")]);
    assert!(
        refused.contains("Some rows of c, perhaps from before this change, have a foreign key (p)"),
        "{refused}"
    );
    let refused = refusal(&mut *session, "c", vec![retype("r", "integer")]);
    assert!(refused.contains("have a foreign key (r)"), "{refused}");
    let refused = refusal(&mut *session, "n", vec![retype("id", "text")]);
    assert!(
        refused.contains("have a foreign key (n)") && refused.contains("of k"),
        "{refused}"
    );
    change(&mut *session, "child", vec![Alter::DropColumn(text("lost"))]).expect("the key goes with its column");
    let found = column(&mut *session, "SELECT * FROM pragma_foreign_key_check('child')");
    assert_eq!(found, ["child"], "the number does not equal the text");
    change(&mut *session, "typeless", vec![retype("id", "integer")]).expect("this repairs the row");
    let found = column(&mut *session, "SELECT * FROM pragma_foreign_key_check('child')");
    assert_eq!(found, [""; 0]);
    let refused = refusal(&mut *session, "d", vec![retype("p", "text")]);
    assert!(refused.contains("foreign keys of d cannot be checked"), "{refused}");
}

#[test]
fn a_trigger_on_a_table_of_the_same_name_elsewhere_is_not_its_own() {
    let mut session = open(&shared_memory("rebuild-namesake"));
    play(
        &mut *session,
        "CREATE TABLE t (a, b); INSERT INTO t VALUES (1, 2); CREATE TEMP TABLE t (z);
         CREATE TEMP TRIGGER watch AFTER INSERT ON t BEGIN SELECT 1; END;",
    );
    change(&mut *session, "t", unrelated()).expect("the trigger is on the temporary table");
    play(
        &mut *session,
        "CREATE TEMP TRIGGER also AFTER INSERT ON main.t BEGIN SELECT 1; END;",
    );
    let refused = refusal(&mut *session, "t", vec![required("b")]);
    assert!(refused.contains("also"), "{refused}");
}

#[test]
fn a_session_that_had_foreign_keys_off_keeps_them_off() {
    let mut session = shop("rebuild-off");
    play(&mut *session, "PRAGMA foreign_keys = off;");
    change(&mut *session, "items", vec![required("price")]).expect("the column changes");
    assert_eq!(foreign_keys(&mut *session).as_deref(), Some("0"));
}

#[test]
fn a_stop_leaves_the_table_and_the_settings_as_they_were() {
    let mut session = shop("rebuild-stop");
    let before = everything(&mut *session);
    let table = main_table("items");
    let mut edits = TableEdits::new(
        table.clone(),
        session.table_structure(&table).expect("the table is there"),
    );
    edits.stage(retype("price", "integer"));
    for allowed in 0..200 {
        let asked = std::cell::Cell::new(0);
        let stopped = || {
            asked.set(asked.get() + 1);
            asked.get() > allowed
        };
        if commit(&mut *session, &SqliteDriver, &edits, &stopped, &mut |_| {}).is_ok() {
            assert!(allowed > 10, "it asked {allowed} times");
            return;
        }
        assert_eq!(everything(&mut *session), before);
        assert_eq!(foreign_keys(&mut *session).as_deref(), Some("1"));
        assert_eq!(scalar(&mut *session, "PRAGMA legacy_alter_table").as_deref(), Some("0"));
    }
    panic!("it never got to the commit");
}

#[test]
fn the_rows_keep_their_numbers_in_every_kind_of_table() {
    let mut session = open(&shared_memory("rebuild-kinds"));
    play(
        &mut *session,
        "CREATE TABLE plain (a, rowid); INSERT INTO plain (_rowid_, a) VALUES (7, 'x'), (-3, 'y');
         CREATE TABLE keyed (a text PRIMARY KEY, b) WITHOUT ROWID; INSERT INTO keyed VALUES ('x', 1);
         CREATE TABLE strict (a int, b text) STRICT; INSERT INTO strict VALUES (1, 'z');
         CREATE TABLE lenient (a UNIQUE ON CONFLICT REPLACE, b NOT NULL ON CONFLICT IGNORE);
         INSERT INTO lenient VALUES (1, 'p'), ('1', 'q');",
    );
    for table in ["plain", "keyed", "strict"] {
        let column = if table == "plain" { "a" } else { "b" };
        change(&mut *session, table, vec![required(column)]).expect("the column changes");
    }
    assert_eq!(
        column(&mut *session, "SELECT _rowid_ FROM plain ORDER BY 1"),
        ["-3", "7"]
    );
    assert!(sql_of(&mut *session, "keyed").ends_with("WITHOUT ROWID"));
    assert!(sql_of(&mut *session, "strict").ends_with("STRICT"));
    let refused = refusal(&mut *session, "lenient", vec![retype("a", "integer")]);
    assert!(refused.contains("UNIQUE"), "{refused}");
    assert_eq!(
        scalar(&mut *session, "SELECT count(*) FROM lenient").as_deref(),
        Some("2")
    );
}

#[test]
fn a_table_of_an_attached_or_the_temporary_database_is_made_again_there() {
    let folder = Folder::new();
    drop(load(&folder.url("other.db", "?mode=rwc")));
    let mut session = open(&folder.url("main.db", "?mode=rwc"));
    let attach = format!("ATTACH '{}' AS other;", folder.path("other.db").display());
    play(&mut *session, &attach);
    play(
        &mut *session,
        "CREATE TABLE orders (a); INSERT INTO orders VALUES (1);
         CREATE TEMP TABLE notes (a, b); CREATE INDEX temp.mine ON notes (b);",
    );
    let other = ObjectRef::new(Some("other"), "orders");
    let orders = session.table_structure(&other).expect("the table is there");
    change_in(&mut *session, &other, vec![retype("status", "text")]).expect("the type changes");
    let after = session.table_structure(&other).expect("the table is there");
    assert_eq!(after.triggers, orders.triggers);
    assert_eq!(after.indexes, orders.indexes);
    assert_eq!(after.foreign_keys, orders.foreign_keys);
    assert_eq!(after.referenced_by, orders.referenced_by);
    assert_eq!(
        scalar(&mut *session, "SELECT count(*) FROM other.orders").as_deref(),
        Some("3")
    );
    assert_eq!(
        scalar(&mut *session, "SELECT count(*) FROM main.orders").as_deref(),
        Some("1")
    );

    let notes = ObjectRef::new(Some("temp"), "notes");
    change_in(&mut *session, &notes, vec![required("a")]).expect("the column changes");
    let notes = session.table_structure(&notes).expect("the table is there");
    assert_eq!(notes.indexes.len(), 1);
    assert!(notes.column("a").is_some_and(|column| !column.nullable));
}

#[test]
fn a_virtual_table_and_one_with_a_temporary_trigger_are_left_alone() {
    let mut session = shop("rebuild-refused");
    play(
        &mut *session,
        "CREATE VIRTUAL TABLE found USING fts5(body);
         CREATE TEMP TRIGGER watch AFTER INSERT ON main.items BEGIN SELECT 1; END;",
    );
    let refused = refusal(&mut *session, "found", vec![retype("body", "integer")]);
    assert!(refused.contains("cannot change the type"), "{refused}");
    let refused = refusal(&mut *session, "items", vec![required("price")]);
    assert!(refused.contains("watch"), "{refused}");
}

#[test]
fn a_table_changed_by_someone_else_is_not_made_again() {
    let mut session = shop("rebuild-changed");
    let table = main_table("items");
    let mut edits = TableEdits::new(
        table.clone(),
        session.table_structure(&table).expect("the table is there"),
    );
    edits.stage(required("price"));
    play(&mut *session, "CREATE VIEW late AS SELECT * FROM items;");
    let changed = commit(&mut *session, &SqliteDriver, &edits, &|| false, &mut |_| {});
    assert!(matches!(changed, Err(CommitError::Changed(_))));
}

#[test]
fn a_new_table_is_created_in_its_schema() {
    let mut session = shop("new-table");
    let draft = TableDraft {
        columns: vec![NewColumn {
            name: text("item"),
            type_name: text("integer"),
            nullable: true,
            ..NewColumn::default()
        }],
        foreign_keys: vec![NewForeignKey {
            name: None,
            columns: vec![text("item")],
            referenced_table: main_table("items"),
            referenced_columns: vec![text("id")],
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::Cascade,
        }],
        ..TableDraft::new(main_table("photos"))
    };
    commit_new(&mut *session, &SqliteDriver, &draft, &|| false, &mut |_| {}).expect("the table is created");
    let photos = session
        .table_structure(&main_table("photos"))
        .expect("the table is there");
    assert_eq!(photos.foreign_keys[0].referenced_table, main_table("items"));
}

#[test]
fn a_comment_is_refused_since_sqlite_keeps_none() {
    let mut session = shop("no-comments");
    let refused = change(&mut *session, "items", vec![Alter::TableComment(Some(text("stock")))]);
    assert!(matches!(
        refused,
        Err(CommitError::Unwritten(AlterError::Unsupported { .. }))
    ));
}
