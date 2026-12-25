//! Changes to a table's structure committed on a real server and read back, each test in a schema of
//! its own. Ignored by default and skipped when the fixture server is absent:
//! `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

use std::time::{Duration, Instant};

use quary_core::alter::{
    Alter, CommitError, IndexOn, IndexPart, Lost, NewCheck, NewColumn, NewForeignKey, NewIndex, NewKey, TableDraft,
    TableEdits, commit, commit_new, compare,
};
use quary_core::changes::Standing;
use quary_core::driver::{Driver, RunOptions, Session, Transaction};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{ColumnInfo, Generated, Identity, ReferentialAction, SchemaObject, TableStructure};
use quary_pg::PgDriver;
use quary_testkit::{rows, scalar};

/// A session and a schema that is dropped with it.
struct Scratch {
    session: Box<dyn Session>,
    schema: String,
}

impl Scratch {
    /// Runs `setup` with `{s}` standing for a new schema, `None` without a server.
    fn new(name: &str, setup: &str) -> Option<Scratch> {
        let mut scratch = Scratch {
            session: quary_testkit::pg()?,
            schema: format!("quary alter {name}"),
        };
        scratch.sql("DROP SCHEMA IF EXISTS {s} CASCADE");
        scratch.sql("CREATE SCHEMA {s}");
        scratch.sql(setup);
        Some(scratch)
    }

    fn written(&self, sql: &str) -> String {
        sql.replace("{s}", &PgDriver.dialect().quote_ident(&self.schema))
    }

    fn sql(&mut self, sql: &str) {
        let sql = self.written(sql);
        rows(&mut *self.session, &sql);
    }

    fn scalar(&mut self, sql: &str) -> Option<String> {
        let sql = self.written(sql);
        scalar(&mut *self.session, &sql)
    }

    fn table(&self, name: &str) -> ObjectRef {
        ObjectRef::new(Some(&self.schema), name)
    }

    fn read(&mut self, name: &str) -> TableStructure {
        let table = self.table(name);
        match self.session.table_structure(&table) {
            Ok(structure) => structure,
            Err(error) => panic!("{name} could not be read: {error}"),
        }
    }

    fn edits(&mut self, name: &str, changes: Vec<Alter>) -> TableEdits {
        let mut edits = TableEdits::new(self.table(name), self.read(name));
        for change in changes {
            edits.stage(change);
        }
        edits
    }

    fn commit(&mut self, edits: &TableEdits) -> Result<(), CommitError> {
        commit(&mut *self.session, &PgDriver, edits, &|| false, &mut |_| {})
    }

    /// Commits `changes` to the table `name` and reads it again.
    fn change(&mut self, name: &str, changes: Vec<Alter>) -> TableStructure {
        let edits = self.edits(name, changes);
        if let Err(error) = self.commit(&edits) {
            panic!("{:?} failed: {error}", edits.changes());
        }
        self.read(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let sql = self.written("DROP SCHEMA IF EXISTS {s} CASCADE");
        let _ = self.session.run(&sql, &RunOptions::default(), &mut |_| {});
    }
}

const ITEMS: &str = "\
    CREATE TABLE {s}.products (sku text PRIMARY KEY);
    CREATE TABLE {s}.items (id bigint PRIMARY KEY, sku text NOT NULL, price numeric(10,2), note text DEFAULT 'x');
    INSERT INTO {s}.products VALUES ('a'), ('b');
    INSERT INTO {s}.items VALUES (1, 'a', 1.50, '7'), (2, 'b', 2.25, '8')";

fn text(value: &str) -> String {
    value.to_owned()
}

fn texts(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| text(value)).collect()
}

fn column<'a>(structure: &'a TableStructure, name: &str) -> &'a ColumnInfo {
    structure
        .column(name)
        .unwrap_or_else(|| panic!("there is a column {name}"))
}

fn names(structure: &TableStructure) -> Vec<&str> {
    structure.columns.iter().map(|column| column.name.as_str()).collect()
}

fn new_column(name: &str, type_name: &str) -> NewColumn {
    NewColumn {
        name: text(name),
        type_name: text(type_name),
        nullable: true,
        ..NewColumn::default()
    }
}

fn convert(column: &str, type_name: &str, using: Option<&str>) -> Alter {
    Alter::SetType {
        column: text(column),
        type_name: text(type_name),
        using: using.map(text),
    }
}

fn rename(column: &str, name: &str) -> Alter {
    Alter::RenameColumn {
        column: text(column),
        name: text(name),
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn columns_change_together_and_keep_their_rows() {
    let Some(mut scratch) = Scratch::new("columns", ITEMS) else {
        return;
    };
    let traded = scratch.change("items", vec![rename("sku", "note"), rename("note", "sku")]);
    assert_eq!(names(&traded), ["id", "note", "price", "sku"]);
    let now = scratch.change(
        "items",
        vec![
            convert("sku", "integer", Some("sku::integer + 1")),
            Alter::SetDefault {
                column: text("sku"),
                default: Some(text("5")),
            },
            Alter::SetNullable {
                column: text("sku"),
                nullable: false,
            },
            Alter::SetNullable {
                column: text("note"),
                nullable: true,
            },
            Alter::SetComment {
                column: text("price"),
                comment: Some(text("it's \\ net")),
            },
            Alter::AddColumn(NewColumn {
                nullable: false,
                fill: Some(text("3")),
                ..new_column("stock", "integer")
            }),
            Alter::AddColumn(NewColumn {
                generated: Some(Generated {
                    expression: text("price * 2"),
                    stored: true,
                }),
                ..new_column("double", "numeric")
            }),
            Alter::AddColumn(NewColumn {
                nullable: false,
                identity: Some(Identity::ByDefault),
                ..new_column("number", "integer")
            }),
        ],
    );
    assert_eq!(names(&now), ["id", "note", "price", "sku", "stock", "number", "double"]);
    let sku = column(&now, "sku");
    assert_eq!((sku.type_name.as_str(), sku.nullable), ("integer", false));
    assert_eq!(sku.default.as_deref(), Some("5"));
    assert!(column(&now, "note").nullable);
    assert_eq!(column(&now, "price").comment.as_deref(), Some("it's \\ net"));
    let stock = column(&now, "stock");
    assert_eq!((stock.nullable, stock.default.as_deref()), (false, None));
    assert!(column(&now, "double").generated.is_some());
    assert_eq!(column(&now, "number").identity, Some(Identity::ByDefault));
    assert_eq!(
        scratch
            .scalar("SELECT string_agg(concat_ws(' ', id, note, sku, stock, double), ', ' ORDER BY id) FROM {s}.items")
            .as_deref(),
        Some("1 a 8 3 3.00, 2 b 9 3 4.50")
    );

    let now = scratch.change(
        "items",
        vec![Alter::DropColumn(text("price")), Alter::DropColumn(text("double"))],
    );
    assert_eq!(names(&now), ["id", "note", "sku", "stock", "number"]);
}

#[test]
#[ignore = "needs a Postgres server"]
fn keys_checks_and_indexes_are_added_and_dropped() {
    let Some(mut scratch) = Scratch::new("keys", ITEMS) else {
        return;
    };
    let key = |name: &str, columns: &[&str]| NewKey {
        name: Some(text(name)),
        columns: texts(columns),
    };
    let now = scratch.change(
        "items",
        vec![
            Alter::DropPrimaryKey,
            Alter::AddPrimaryKey(key("items_key", &["code", "id"])),
            Alter::AddUnique(key("items_note", &["note"])),
            Alter::AddForeignKey(NewForeignKey {
                name: Some(text("items_product")),
                columns: texts(&["code"]),
                referenced_table: scratch.table("products"),
                referenced_columns: Vec::new(),
                on_update: ReferentialAction::Cascade,
                on_delete: ReferentialAction::Restrict,
            }),
            Alter::AddCheck(NewCheck {
                name: Some(text("items_paid")),
                expression: text("price > 0"),
            }),
            Alter::AddIndex(NewIndex {
                name: Some(text("items_lower")),
                parts: vec![
                    IndexPart {
                        on: IndexOn::Expression(text("lower(code)")),
                        descending: true,
                    },
                    IndexPart::column("price"),
                ],
                unique: false,
                method: Some(text("btree")),
                predicate: Some(text("price > 1")),
            }),
            rename("sku", "code"),
            Alter::TableComment(Some(text("wares"))),
        ],
    );
    let primary = now.primary_key.as_ref().expect("a primary key");
    assert_eq!(
        (primary.name.as_str(), &primary.columns),
        ("items_key", &texts(&["code", "id"]))
    );
    assert_eq!(
        now.unique_keys.iter().map(|key| key.name.as_str()).collect::<Vec<_>>(),
        ["items_note"]
    );
    let foreign = now.foreign_keys.first().expect("a foreign key");
    assert_eq!(foreign.referenced_columns, texts(&["sku"]));
    assert_eq!(
        (foreign.on_update, foreign.on_delete),
        (ReferentialAction::Cascade, ReferentialAction::Restrict)
    );
    assert_eq!(now.checks.len(), 1);
    let index = now.indexes.iter().find(|index| index.name == "items_lower");
    let index = index.expect("the index is there");
    assert!(index.definition.contains("lower(code) DESC"), "{}", index.definition);
    assert!(index.predicate.is_some());
    assert_eq!(now.comment.as_deref(), Some("wares"));

    let now = scratch.change(
        "items",
        vec![
            Alter::DropPrimaryKey,
            Alter::DropUnique(text("items_note")),
            Alter::DropForeignKey(text("items_product")),
            Alter::DropCheck(text("items_paid")),
            Alter::DropIndex(text("items_lower")),
            Alter::TableComment(None),
        ],
    );
    assert!(now.primary_key.is_none() && now.unique_keys.is_empty() && now.foreign_keys.is_empty());
    assert!(now.checks.is_empty() && now.indexes.is_empty() && now.comment.is_none());

    let edits = scratch.edits("items", vec![Alter::RenameTable(text("wares"))]);
    assert_eq!(scratch.commit(&edits), Ok(()));
    assert_eq!(names(&scratch.read("wares")), ["id", "code", "price", "note"]);
}

#[test]
#[ignore = "needs a Postgres server"]
fn every_conversion_reads_the_row_as_it_was() {
    let setup = "\
        CREATE TABLE {s}.moments (id int PRIMARY KEY, day text, hour text, price numeric(10,2), tax numeric);
        INSERT INTO {s}.moments VALUES (1, '2026-01-01 10:30', NULL, 1.99, 0)";
    let Some(mut scratch) = Scratch::new("conversions", setup) else {
        return;
    };
    scratch.change(
        "moments",
        vec![
            convert("day", "date", Some("day::date")),
            convert("hour", "time", Some("day::timestamp::time")),
            convert("price", "integer", None),
            convert("tax", "numeric", Some("price * 0.21")),
        ],
    );
    assert_eq!(
        scratch
            .scalar("SELECT concat_ws(' ', day, hour, price, tax) FROM {s}.moments")
            .as_deref(),
        Some("2026-01-01 10:30:00 2 0.4179")
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_table_in_use_is_left_alone_after_a_short_wait() {
    let Some(mut scratch) = Scratch::new("busy", ITEMS) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    let before = scratch.read("items");
    scratch.sql("SET lock_timeout = '77s'");
    for in_the_way in ["SELECT * FROM {s}.items", "LOCK TABLE {s}.items"] {
        let edits = scratch.edits("items", vec![Alter::DropColumn(text("note"))]);
        rows(&mut *other, "BEGIN");
        rows(&mut *other, &scratch.written(in_the_way));
        let started = Instant::now();
        let result = scratch.commit(&edits);
        let waited = started.elapsed();
        rows(&mut *other, "ROLLBACK");
        assert!(matches!(result, Err(CommitError::Busy(_))), "{in_the_way}: {result:?}");
        assert!(
            waited < Duration::from_secs(20),
            "{in_the_way} held it up for {waited:?}"
        );
        assert_eq!(scratch.session.transaction_state(), Transaction::Idle);
        assert_eq!(scratch.scalar("SHOW lock_timeout").as_deref(), Some("77s"));
        assert_eq!(scratch.read("items"), before);
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_table_that_was_made_again_or_got_a_child_is_left_alone() {
    let Some(mut scratch) = Scratch::new("replaced", ITEMS) else {
        return;
    };
    let edits = scratch.edits("items", vec![Alter::DropColumn(text("note"))]);
    scratch.sql("CREATE TABLE {s}.child () INHERITS ({s}.items); INSERT INTO {s}.child VALUES (9, 'a', 1, 'theirs')");
    let result = scratch.commit(&edits);
    assert!(matches!(result, Err(CommitError::Changed(_))), "{result:?}");
    assert_eq!(scratch.scalar("SELECT note FROM {s}.child").as_deref(), Some("theirs"));

    scratch.sql("DROP TABLE {s}.child");
    let edits = scratch.edits("items", vec![Alter::DropColumn(text("note"))]);
    scratch.sql(
        "CREATE TABLE {s}.copy (LIKE {s}.items INCLUDING ALL); DROP TABLE {s}.items;
         ALTER TABLE {s}.copy RENAME TO items; ALTER INDEX {s}.copy_pkey RENAME TO items_pkey",
    );
    let result = scratch.commit(&edits);
    let Err(CommitError::Changed(now)) = result else {
        panic!("it went ahead: {result:?}");
    };
    assert_eq!(
        TableStructure {
            id: edits.read().id,
            estimated_rows: edits.read().estimated_rows,
            size_bytes: edits.read().size_bytes,
            ..*now
        },
        *edits.read(),
        "only its number tells it from the first one"
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_change_the_server_refuses_takes_the_others_back() {
    let Some(mut scratch) = Scratch::new("refused", ITEMS) else {
        return;
    };
    scratch.sql("CREATE VIEW {s}.v AS SELECT price FROM {s}.items");
    let before = scratch.read("items");
    for change in [
        Alter::DropColumn(text("price")),
        Alter::AddColumn(NewColumn {
            nullable: false,
            ..new_column("stock", "integer")
        }),
        Alter::AddCheck(NewCheck {
            name: None,
            expression: text("price > 2"),
        }),
    ] {
        let edits = scratch.edits(
            "items",
            vec![
                Alter::TableComment(Some(text("changed"))),
                rename("note", "memo"),
                change,
            ],
        );
        let result = scratch.commit(&edits);
        assert!(matches!(result, Err(CommitError::Failed { done: 0, .. })), "{result:?}");
        assert_eq!(scratch.session.transaction_state(), Transaction::Idle);
        assert_eq!(scratch.read("items"), before);
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_table_that_someone_else_changed_is_left_alone() {
    let Some(mut scratch) = Scratch::new("changed", ITEMS) else {
        return;
    };
    let edits = scratch.edits("items", vec![Alter::DropColumn(text("note"))]);
    scratch.sql("ALTER TABLE {s}.items ALTER COLUMN note SET DEFAULT 'theirs'");
    let result = scratch.commit(&edits);
    let Err(CommitError::Changed(now)) = result else {
        panic!("it went ahead: {result:?}");
    };
    assert_eq!(*now, scratch.read("items"));
    assert_eq!(scratch.session.transaction_state(), Transaction::Idle);

    let edits = scratch.edits("items", vec![Alter::DropColumn(text("note"))]);
    scratch.sql("INSERT INTO {s}.items VALUES (3, 'c', 1, 'z'); ANALYZE {s}.items");
    assert_eq!(
        scratch.commit(&edits),
        Ok(()),
        "a new row does not change the structure"
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn nobody_changes_the_table_between_the_check_and_the_commit() {
    let Some(mut scratch) = Scratch::new("held", ITEMS) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    scratch.sql("CREATE TABLE {s}.kid () INHERITS ({s}.items)");
    let read = scratch.read("items");
    let hold = PgDriver.dialect().hold_structure(&scratch.table("items"), &read);
    let hold = hold.expect("Postgres can hold a structure");
    rows(&mut *other, "SET lock_timeout = '200ms'");
    rows(&mut *scratch.session, "BEGIN");
    rows(&mut *scratch.session, &hold);
    let insert = scratch.written("INSERT INTO {s}.items VALUES (4, 'a')");
    rows(&mut *other, &insert);
    for change in [
        "ALTER TABLE {s}.items ADD COLUMN theirs int",
        "ALTER TABLE {s}.items ALTER COLUMN note SET DEFAULT 'theirs'",
        "CREATE INDEX ON {s}.items (note)",
        "ALTER TABLE {s}.items DROP CONSTRAINT items_pkey",
        "CREATE TABLE {s}.child () INHERITS ({s}.items)",
        "CREATE TABLE {s}.grandchild () INHERITS ({s}.kid)",
    ] {
        let outcome = other.run(&scratch.written(change), &RunOptions::default(), &mut |_| {});
        let error = outcome.expect_err("the table is held");
        assert_eq!(error.sqlstate.as_deref(), Some("55P03"), "{change}: {error}");
    }
    rows(&mut *scratch.session, "ROLLBACK");
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_change_reaches_the_partitions() {
    let setup = "CREATE TABLE {s}.logs (id int NOT NULL, day int) PARTITION BY RANGE (id);
         CREATE TABLE {s}.logs_a PARTITION OF {s}.logs FOR VALUES FROM (0) TO (10)";
    let Some(mut scratch) = Scratch::new("partitions", setup) else {
        return;
    };
    let primary = NewKey {
        name: None,
        columns: texts(&["id"]),
    };
    scratch.change("logs", vec![rename("day", "week"), Alter::AddPrimaryKey(primary)]);
    let part = scratch.read("logs_a");
    assert_eq!(names(&part), ["id", "week"]);
    assert!(part.primary_key.is_some());
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_new_table_is_created_and_its_create_statement_creates_it_again() {
    let Some(mut scratch) = Scratch::new("create", ITEMS) else {
        return;
    };
    let draft = TableDraft {
        columns: vec![
            NewColumn {
                nullable: false,
                identity: Some(Identity::Always),
                comment: Some(text("the key")),
                ..new_column("id", "bigint")
            },
            NewColumn {
                default: Some(text("'a'")),
                ..new_column("sku", "text")
            },
            new_column("price", "numeric(10,2)"),
        ],
        primary_key: Some(NewKey {
            name: None,
            columns: texts(&["id"]),
        }),
        checks: vec![NewCheck {
            name: Some(text("paid")),
            expression: text("price > 0 OR price IS NULL"),
        }],
        foreign_keys: vec![NewForeignKey {
            name: None,
            columns: texts(&["sku"]),
            referenced_table: scratch.table("products"),
            referenced_columns: texts(&["sku"]),
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::SetNull,
        }],
        indexes: vec![NewIndex {
            parts: vec![IndexPart::column("price")],
            ..NewIndex::default()
        }],
        comment: Some(text("a draft")),
        ..TableDraft::new(scratch.table("drafted"))
    };
    let created = commit_new(&mut *scratch.session, &PgDriver, &draft, &|| false, &mut |_| {});
    assert_eq!(created, Ok(()));
    let first = scratch.read("drafted");
    assert_eq!(names(&first), ["id", "sku", "price"]);
    assert_eq!(
        (first.indexes.len(), first.foreign_keys.len(), first.checks.len()),
        (2, 1, 1)
    );
    let drafted = SchemaObject {
        object: scratch.table("drafted"),
        kind: ObjectKind::Table,
        estimated_rows: None,
        comment: None,
        arguments: None,
    };
    let sql = match scratch.session.create_statement(&drafted) {
        Ok(sql) => sql,
        Err(error) => panic!("it could not be written: {error}"),
    };
    scratch.sql("DROP TABLE {s}.drafted");
    rows(&mut *scratch.session, &sql);
    let again = scratch.read("drafted");
    assert_eq!(
        TableStructure {
            id: first.id,
            estimated_rows: first.estimated_rows,
            size_bytes: first.size_bytes,
            ..again
        },
        first
    );
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_column_is_added_renamed_retyped_and_dropped() {
    let Some(mut scratch) = Scratch::new("scene", ITEMS) else {
        return;
    };
    let before = names(&scratch.read("items")).join(" ");
    let added = NewColumn {
        nullable: false,
        default: Some(text("'7'")),
        comment: Some(text("how many are left")),
        ..new_column("amount", "text")
    };
    let now = scratch.change("items", vec![Alter::AddColumn(added)]);
    let amount = column(&now, "amount");
    assert_eq!((amount.type_name.as_str(), amount.nullable), ("text", false));
    assert_eq!(amount.comment.as_deref(), Some("how many are left"));

    scratch.sql("UPDATE {s}.items SET amount = '12' WHERE id = 1");
    let now = scratch.change("items", vec![rename("amount", "stock left")]);
    assert!(now.column("amount").is_none());

    let edits = scratch.edits("items", vec![convert("stock left", "numeric(10,2)", None)]);
    let refused = scratch.commit(&edits);
    assert!(
        matches!(refused, Err(CommitError::Failed { done: 0, .. })),
        "{refused:?}"
    );
    let changes = vec![
        convert("stock left", "numeric(10,2)", Some("\"stock left\"::numeric")),
        Alter::SetDefault {
            column: text("stock left"),
            default: None,
        },
    ];
    let now = scratch.change("items", changes);
    assert_eq!(column(&now, "stock left").type_name, "numeric(10,2)");
    let values = "SELECT string_agg(\"stock left\"::text, ' ' ORDER BY id) FROM {s}.items";
    assert_eq!(scratch.scalar(values).as_deref(), Some("12.00 7.00"));

    let now = scratch.change("items", vec![Alter::DropColumn(text("stock left"))]);
    assert_eq!(names(&now).join(" "), before);
    assert_eq!(scratch.scalar("SELECT count(*) FROM {s}.items").as_deref(), Some("2"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_change_does_not_follow_a_name_to_another_column() {
    let Some(mut scratch) = Scratch::new("traded", ITEMS) else {
        return;
    };
    let edits = scratch.edits("items", vec![Alter::DropColumn(text("note")), rename("price", "cost")]);
    scratch.sql(
        "ALTER TABLE {s}.items RENAME sku TO spare; ALTER TABLE {s}.items RENAME note TO sku; \
         ALTER TABLE {s}.items RENAME spare TO note",
    );
    let Err(CommitError::Changed(now)) = scratch.commit(&edits) else {
        panic!("the table is another than was read")
    };
    let (left, lost) = edits.onto(*now);
    assert_eq!(lost, [(Alter::DropColumn(text("note")), Lost::Taken)]);
    if let Err(error) = scratch.commit(&left) {
        panic!("what is left can be committed: {error}");
    }
    let values = "SELECT string_agg(note || cost, ' ' ORDER BY id) FROM {s}.items";
    assert_eq!(scratch.scalar(values).as_deref(), Some("a1.50 b2.25"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_column_in_the_place_of_its_like_is_told_by_its_number() {
    let Some(mut scratch) = Scratch::new("replaced", ITEMS) else {
        return;
    };
    let like = NewColumn::from(column(&scratch.read("items"), "note"));
    let edits = scratch.edits("items", vec![Alter::DropColumn(text("note")), Alter::AddColumn(like)]);
    let compared = compare(&mut *scratch.session, &PgDriver, &edits);
    assert_eq!(compared, Ok(Standing::AsRead));
    if let Err(error) = scratch.commit(&edits) {
        panic!("it can be committed: {error}");
    }
    let compared = compare(&mut *scratch.session, &PgDriver, &edits);
    assert_eq!(compared, Ok(Standing::Changed));
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_table_tells_whether_a_commit_nobody_confirmed_was_saved() {
    let Some(mut scratch) = Scratch::new("compared", ITEMS) else {
        return;
    };
    let Some(mut other) = quary_testkit::pg() else { return };
    let edits = scratch.edits(
        "items",
        vec![
            Alter::RenameTable(text("goods")),
            rename("note", "memo"),
            convert("id", "int", None),
        ],
    );
    let mut standing = || compare(&mut *scratch.session, &PgDriver, &edits);
    assert_eq!(standing(), Ok(Standing::AsRead));
    let insert = "INSERT INTO \"quary alter compared\".items VALUES (3, 'a')";
    rows(&mut *other, insert);
    assert_eq!(standing(), Ok(Standing::AsRead), "a new row is no change");

    rows(&mut *other, "BEGIN");
    for sql in edits.plan(PgDriver.dialect()).expect("it can be written").statements {
        rows(&mut *other, &sql.sql);
    }
    assert_eq!(standing(), Ok(Standing::Busy), "the commit is still on its way");
    rows(&mut *other, "COMMIT");
    assert_eq!(standing(), Ok(Standing::Changed));
    assert_eq!(scratch.session.transaction_state(), Transaction::Idle);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_role_that_does_not_own_the_table_is_told_whose_it_is() {
    let role = "quary_no_owner";
    let setup = format!(
        "{ITEMS}; DROP ROLE IF EXISTS {role}; CREATE ROLE {role}; GRANT USAGE ON SCHEMA {{s}} TO {role}; \
         GRANT SELECT ON {{s}}.items TO {role}"
    );
    let Some(mut scratch) = Scratch::new("owner", &setup) else {
        return;
    };
    let mine = scratch.read("items").owner.expect("Postgres knows the owner");
    assert_eq!(mine.is_own, Some(true));
    scratch.sql(&format!("SET ROLE {role}"));
    let edits = scratch.edits("items", vec![rename("note", "memo")]);
    let refused = scratch.commit(&edits);
    let compared = compare(&mut *scratch.session, &PgDriver, &edits);
    scratch.sql("RESET ROLE");
    scratch.sql("DROP SCHEMA {s} CASCADE");
    scratch.sql(&format!("DROP ROLE {role}"));
    let theirs = edits.read().owner.clone().expect("Postgres knows the owner");
    assert_eq!((theirs.name, theirs.is_own), (mine.name, Some(false)));
    assert!(matches!(refused, Err(CommitError::Unheld(_))), "{refused:?}");
    assert_eq!(
        compared.err().and_then(|error| error.sqlstate).as_deref(),
        Some("42501")
    );
}
