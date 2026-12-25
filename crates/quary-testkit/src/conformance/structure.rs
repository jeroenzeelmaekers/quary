use quary_core::alter::{
    Alter, AlterError, IndexPart, NewCheck, NewColumn, NewForeignKey, NewIndex, NewKey, TableEdits, commit,
};
use quary_core::capabilities::StructureChange;
use quary_core::object::ObjectRef;
use quary_core::schema::{ReferentialAction, TableStructure};
use quary_core::type_class::TypeClass;

use super::bench::Bench;

/// Makes every change the driver claims on a table of its own that holds a row, reads the structure
/// back, and drops again what can be dropped. A change it does not claim has to be refused.
pub(super) fn changes(bench: &mut Bench<'_>) {
    let capabilities = bench.capabilities();
    let (claimed, others): (Vec<_>, Vec<_>) = StructureChange::ALL
        .into_iter()
        .partition(|change| capabilities.can_change(*change));
    if !others.is_empty() {
        bench.leave_out(format!("the driver does not claim {others:?}"));
    }
    for change in claimed {
        make(bench, change);
    }
    for change in others {
        refuse(bench, change);
    }
}

fn make(bench: &mut Bench<'_>, change: StructureChange) {
    let (parent, table) = tables(bench);
    let renamed = bench.free_name("TABLE", "renamed");
    let before = bench.structure(&table);
    if change == StructureChange::Trigger {
        create_trigger(bench, &table);
    } else {
        alter(bench, &table, asked_for(change, &parent, &renamed.name));
    }
    let now = if change == StructureChange::RenameTable {
        assert!(
            bench.session.table_structure(&table).is_err(),
            "a renamed table is still there under its old name"
        );
        renamed
    } else {
        table
    };
    let after = bench.structure(&now);
    assert!(is_made(change, &before, &after, &parent), "{change:?} left {after:#?}");
    assert_eq!(bench.count(&now), 1, "{change:?} kept the row");
    if change == StructureChange::ColumnOrder {
        let dialect = bench.dialect();
        let is = |name: &str, value: &str| {
            let value = dialect.literal(Some(value), TypeClass::Text);
            format!("{} = {value}", dialect.quote_ident(name))
        };
        let sql = format!(
            "DELETE FROM {} WHERE {} AND {} AND {}",
            dialect.qualified(&now),
            is("code", "c"),
            is("label", "l"),
            is("note", "n")
        );
        assert_eq!(bench.changed(&sql), 1, "every value went along with its column");
    }
    if let Some(drop) = dropped(change, &after) {
        alter(bench, &now, vec![drop]);
        let undone = bench.structure(&now);
        assert!(
            !is_made(change, &before, &undone, &parent),
            "{change:?} was dropped but left {undone:#?}"
        );
        assert_eq!(bench.count(&now), 1, "dropping {change:?} kept the row");
    }
}

/// A table with the primary key `id`, and one without any key that holds a row.
fn tables(bench: &mut Bench<'_>) -> (ObjectRef, ObjectRef) {
    let parent = bench.create("parent", "id integer NOT NULL PRIMARY KEY");
    let table = bench.create(
        "changed",
        "id integer NOT NULL, parent_id integer, code varchar(20) NOT NULL, label varchar(20), \
         amount integer, note varchar(20)",
    );
    bench.insert(
        &table,
        &[
            (TypeClass::Number, Some("1")),
            (TypeClass::Number, None),
            (TypeClass::Text, Some("c")),
            (TypeClass::Text, Some("l")),
            (TypeClass::Number, Some("5")),
            (TypeClass::Text, Some("n")),
        ],
    );
    (parent, table)
}

/// Commits `changes` to `table` as the structure side does.
fn alter(bench: &mut Bench<'_>, table: &ObjectRef, changes: Vec<Alter>) {
    let edits = staged(bench, table, changes);
    let driver = bench.fixture.driver;
    if let Err(error) = commit(&mut *bench.session, driver, &edits, &|| false, &mut |_| {}) {
        panic!("{:?} failed: {error}", edits.changes());
    }
}

fn staged(bench: &mut Bench<'_>, table: &ObjectRef, changes: Vec<Alter>) -> TableEdits {
    let mut edits = TableEdits::new(table.clone(), bench.structure(table));
    for change in changes {
        edits.stage(change);
    }
    edits
}

fn create_trigger(bench: &mut Bench<'_>, table: &ObjectRef) {
    let statements = bench.fixture.create_trigger;
    assert!(
        !statements.is_empty(),
        "the driver claims triggers, but the fixture does not create one"
    );
    for sql in statements {
        let sql = bench.written(sql).replace("{table}", &bench.dialect().qualified(table));
        bench.run(&sql);
    }
}

/// Checks that the dialect does not write a change the interface would never offer.
fn refuse(bench: &mut Bench<'_>, change: StructureChange) {
    let (parent, table) = tables(bench);
    let changes = asked_for(change, &parent, "renamed");
    if changes.is_empty() {
        return;
    }
    let plan = staged(bench, &table, changes).plan(bench.dialect());
    assert!(
        matches!(plan, Err(AlterError::Unsupported { .. })),
        "the driver does not claim {change:?}, but its dialect writes {plan:?}"
    );
}

/// The changes to the table of [`tables`] that show `change`, none for a trigger, which is not one of
/// them.
pub(super) fn asked_for(change: StructureChange, parent: &ObjectRef, renamed: &str) -> Vec<Alter> {
    let text = |value: &str| value.to_owned();
    let key = |name: Option<&str>, column: &str| NewKey {
        name: name.map(str::to_owned),
        columns: vec![column.to_owned()],
    };
    let asked = match change {
        StructureChange::RenameTable => Alter::RenameTable(text(renamed)),
        StructureChange::AddColumn => Alter::AddColumn(NewColumn {
            name: text("added"),
            type_name: text("integer"),
            nullable: true,
            ..NewColumn::default()
        }),
        StructureChange::DropColumn => Alter::DropColumn(text("note")),
        StructureChange::RenameColumn => Alter::RenameColumn {
            column: text("label"),
            name: text("title"),
        },
        StructureChange::ColumnType => Alter::SetType {
            column: text("amount"),
            type_name: text("varchar(40)"),
            using: None,
        },
        StructureChange::ColumnNullability => Alter::SetNullable {
            column: text("note"),
            nullable: false,
        },
        StructureChange::ColumnDefault => Alter::SetDefault {
            column: text("label"),
            default: Some(text("'new'")),
        },
        StructureChange::ColumnOrder => Alter::OrderColumns(vec![text("id"), text("label")]),
        StructureChange::PrimaryKey => Alter::AddPrimaryKey(key(None, "id")),
        StructureChange::UniqueKey => Alter::AddUnique(key(Some("conformance_code"), "code")),
        StructureChange::ForeignKey => Alter::AddForeignKey(NewForeignKey {
            name: Some(text("conformance_parent")),
            columns: vec![text("parent_id")],
            referenced_table: parent.clone(),
            referenced_columns: vec![text("id")],
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        }),
        StructureChange::Check => Alter::AddCheck(NewCheck {
            name: Some(text("conformance_amount")),
            expression: text("amount > 0"),
        }),
        StructureChange::Index => Alter::AddIndex(NewIndex {
            name: Some(text("conformance_label")),
            parts: vec![IndexPart::column("label")],
            ..NewIndex::default()
        }),
        StructureChange::Comment => Alter::TableComment(Some(text("a note"))),
        StructureChange::Trigger => return Vec::new(),
    };
    vec![asked]
}

/// What drops the key, check or index `change` made, by the name it was read with.
fn dropped(change: StructureChange, after: &TableStructure) -> Option<Alter> {
    match change {
        StructureChange::PrimaryKey => Some(Alter::DropPrimaryKey),
        StructureChange::UniqueKey => after.unique_keys.first().map(|key| Alter::DropUnique(key.handle())),
        StructureChange::ForeignKey => after
            .foreign_keys
            .first()
            .map(|key| Alter::DropForeignKey(key.handle())),
        StructureChange::Check => after.checks.first().map(|check| Alter::DropCheck(check.handle())),
        StructureChange::Index => Some(Alter::DropIndex("conformance_label".to_owned())),
        _ => None,
    }
}

fn is_made(change: StructureChange, before: &TableStructure, after: &TableStructure, parent: &ObjectRef) -> bool {
    match change {
        StructureChange::RenameTable => after.columns == before.columns,
        StructureChange::AddColumn => after.column("added").is_some_and(|c| c.type_class == TypeClass::Number),
        StructureChange::DropColumn => after.column("note").is_none() && after.columns.len() == 5,
        StructureChange::RenameColumn => after.column("label").is_none() && after.column("title").is_some(),
        StructureChange::ColumnType => after.column("amount").is_some_and(|c| c.type_class == TypeClass::Text),
        StructureChange::ColumnNullability => after.column("note").is_some_and(|c| !c.nullable),
        StructureChange::ColumnDefault => after
            .column("label")
            .and_then(|c| c.default.as_deref())
            .is_some_and(|default| default.contains("new")),
        StructureChange::ColumnOrder => {
            let names: Vec<&str> = after.columns.iter().map(|column| column.name.as_str()).collect();
            names == ["id", "label", "parent_id", "code", "amount", "note"]
                && before.columns.iter().all(|c| after.column(&c.name) == Some(c))
        }
        StructureChange::PrimaryKey => after.primary_key.as_ref().is_some_and(|key| key.columns == ["id"]),
        StructureChange::UniqueKey => after.unique_keys.iter().any(|key| key.columns == ["code"]),
        StructureChange::ForeignKey => after
            .foreign_keys
            .iter()
            .any(|key| key.columns == ["parent_id"] && key.referenced_table == *parent),
        StructureChange::Check => after.checks.len() == before.checks.len() + 1,
        StructureChange::Index => after.indexes.iter().any(|index| index.columns == ["label"]),
        StructureChange::Trigger => after.triggers.iter().any(|t| t.name == "conformance_touch"),
        StructureChange::Comment => after.comment.as_deref() == Some("a note"),
    }
}
