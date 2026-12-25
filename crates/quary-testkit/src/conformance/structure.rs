use quary_core::capabilities::StructureChange;
use quary_core::object::ObjectRef;
use quary_core::schema::TableStructure;
use quary_core::type_class::TypeClass;

use super::bench::Bench;

/// Makes every change the driver claims on a table of its own that holds a row, and reads the
/// structure back.
pub(super) fn changes(bench: &mut Bench<'_>) {
    let capabilities = bench.fixture.driver.capabilities();
    let (claimed, others): (Vec<_>, Vec<_>) = StructureChange::ALL
        .into_iter()
        .partition(|change| capabilities.can_change(*change));
    if !others.is_empty() {
        bench.leave_out(format!("the driver does not claim {others:?}"));
    }
    for change in claimed {
        make(bench, change);
    }
}

fn make(bench: &mut Bench<'_>, change: StructureChange) {
    let dialect = bench.dialect();
    let statements = (bench.fixture.change)(change);
    assert!(
        !statements.is_empty(),
        "the driver claims {change:?}, but the fixture has no statement for it"
    );
    let parent = bench.create("parent", "id integer NOT NULL PRIMARY KEY");
    let table = bench.create(
        "changed",
        "id integer NOT NULL, parent_id integer, code varchar(20) NOT NULL, label varchar(20), \
         amount integer, note varchar(20)",
    );
    let renamed = bench.free_name("TABLE", "renamed");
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
    let before = bench.structure(&table);
    for sql in statements {
        let sql = bench
            .written(sql)
            .replace("{table}", &dialect.qualified(&table))
            .replace("{table_name}", &dialect.quote_ident(&table.name))
            .replace("{parent}", &dialect.qualified(&parent))
            .replace("{parent_name}", &dialect.quote_ident(&parent.name))
            .replace("{renamed}", &dialect.quote_ident(&renamed.name));
        bench.run(&sql);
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
