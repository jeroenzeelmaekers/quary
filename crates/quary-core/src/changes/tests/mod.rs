mod applying;
mod clashing;
mod committing;
mod history;
mod ordering;
mod rows;
mod speed;
mod sql;
mod staging;

use super::*;
use crate::dialect::AnsiDialect;
use crate::grid::Ordinal;
use crate::query::page::query_columns;
use crate::query::{QueryColumn, RowKey};
use crate::schema::{ColumnInfo, ForeignKey, Generated, Identity, Key, ReferentialAction};
use crate::type_class::TypeClass;

fn column(name: &str, class: TypeClass) -> ColumnInfo {
    ColumnInfo {
        name: name.to_owned(),
        type_name: String::new(),
        type_class: class,
        base_type: None,
        has_equality: true,
        orderable: true,
        ties_differ: false,
        nullable: true,
        default: None,
        identity: None,
        generated: None,
        comment: None,
        enum_values: Vec::new(),
    }
}

fn names(columns: &[&str]) -> Vec<String> {
    columns.iter().map(|name| (*name).to_owned()).collect()
}

fn unique(columns: &[&str]) -> Key {
    Key {
        name: "k".to_owned(),
        columns: names(columns),
    }
}

fn items() -> ObjectRef {
    ObjectRef::new(Some("shop"), "items")
}

fn structure() -> TableStructure {
    TableStructure {
        columns: vec![
            column("id", TypeClass::Number),
            column("name", TypeClass::Text),
            column("place", TypeClass::Number),
            column("active", TypeClass::Bool),
            column("parent", TypeClass::Number),
            ColumnInfo {
                generated: Some(Generated {
                    expression: "place * 2".to_owned(),
                    stored: true,
                }),
                ..column("twice", TypeClass::Number)
            },
            ColumnInfo {
                identity: Some(Identity::Always),
                ..column("serial", TypeClass::Number)
            },
            ColumnInfo {
                identity: Some(Identity::ByDefault),
                ..column("number", TypeClass::Number)
            },
        ],
        primary_key: Some(unique(&["id"])),
        unique_keys: vec![unique(&["place"])],
        foreign_keys: vec![ForeignKey {
            name: "f".to_owned(),
            table: items(),
            columns: names(&["parent"]),
            referenced_table: items(),
            referenced_columns: names(&["id"]),
            on_update: ReferentialAction::Cascade,
            on_delete: ReferentialAction::NoAction,
        }],
        ..TableStructure::default()
    }
}

fn identity(key: &[&str]) -> RowIdentity {
    let all = query_columns(&structure());
    let named = |name: &&str| -> QueryColumn {
        let found = all.iter().find(|column| column.name == *name);
        found.expect("the column exists").clone()
    };
    RowIdentity::Key(key.iter().map(named).collect())
}

fn changes() -> ChangeSet {
    ChangeSet::new(items(), &structure(), identity(&["id"]))
}

fn key_of(identity: &RowIdentity, values: &[&str]) -> RowKey {
    let names = identity.names();
    let reader = identity
        .locate(|name| names.iter().position(|known| *known == name).map(Ordinal::in_row))
        .expect("every column is there");
    let row: Vec<Option<Box<str>>> = values.iter().map(|value| Some((*value).into())).collect();
    reader.key(&row).expect("every value is there")
}

fn key(id: &str) -> RowKey {
    key_of(&identity(&["id"]), &[id])
}

fn row(id: &str, values: &[(&str, Option<&str>)]) -> ReadRow {
    let values = values.iter().map(|(name, value)| (*name, value.map(Into::into)));
    changes().read_row(key(id), values).expect("the key fits the table")
}

fn text(value: &str) -> NewValue {
    NewValue::value(value)
}

fn edit(changes: &mut ChangeSet, row: &ReadRow, column: &str, new: NewValue) {
    changes
        .step("Edit Cell", |staged| staged.update(row, column, new))
        .expect("the cell can be edited");
}

fn delete(changes: &mut ChangeSet, row: &ReadRow) {
    changes
        .step("Delete Row", |staged| {
            staged.delete(row);
            Ok(())
        })
        .expect("the row can be deleted");
}

fn insert(changes: &mut ChangeSet, values: &[(&str, NewValue)]) -> InsertId {
    changes
        .step("Add Row", |staged| {
            staged.insert(values.iter().map(|(name, value)| (*name, value.clone())))
        })
        .expect("the row can be added")
}

fn written(changes: &ChangeSet) -> Vec<String> {
    let statements = changes.to_statements(&AnsiDialect).expect("the edits can be written");
    statements.into_iter().map(|statement| statement.sql).collect()
}
