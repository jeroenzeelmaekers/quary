use super::*;
use crate::changes::Change;

#[test]
fn what_goes_makes_room_before_anything_comes() {
    let stock = NewColumn {
        nullable: false,
        fill: Some(text("0")),
        ..new_column("stock", "integer")
    };
    let changes = vec![
        index_on("cost"),
        Alter::AddUnique(key(&["code"])),
        Alter::AddColumn(stock),
        rename("sku", "code"),
        rename("price", "cost"),
        drop_column("note"),
        Alter::DropUnique(text("items_sku_key")),
        Alter::DropIndex(text("items_price_idx")),
        Alter::DropForeignKey(text("items_sku_fkey")),
    ];
    assert_eq!(
        written(changes),
        [
            "DROP CONSTRAINT \"items_sku_fkey\"",
            "DROP INDEX \"shop\".\"items_price_idx\"",
            "DROP CONSTRAINT \"items_sku_key\"",
            "DROP COLUMN \"note\"",
            "RENAME COLUMN \"sku\" TO \"code\"",
            "RENAME COLUMN \"price\" TO \"cost\"",
            "ADD COLUMN \"stock\" integer DEFAULT (0) NOT NULL",
            "ALTER COLUMN \"stock\" DROP DEFAULT",
            "ADD UNIQUE (\"code\")",
            "CREATE INDEX ON \"shop\".\"items\" (\"cost\")",
        ]
    );
}

#[test]
fn each_statement_names_the_change_it_is_for() {
    let plan = planned(vec![Alter::RenameTable(text("wares")), drop_column("note")]);
    let changes: Vec<&Change> = plan.statements.iter().map(|s| &s.change).collect();
    assert_eq!(changes, [&Change::Alter(vec![1]), &Change::Alter(vec![0])]);
}

#[test]
fn columns_that_trade_names_go_by_way_of_a_third() {
    assert_eq!(
        written(vec![rename("sku", "note"), rename("note", "sku")]),
        [
            "RENAME COLUMN \"sku\" TO \"quary_renamed_1\"",
            "RENAME COLUMN \"note\" TO \"sku\"",
            "RENAME COLUMN \"quary_renamed_1\" TO \"note\"",
        ]
    );
    let taken = Alter::AddColumn(new_column("quary_renamed_1", "text"));
    assert_eq!(
        written(vec![
            rename("sku", "price"),
            rename("price", "note"),
            rename("note", "sku"),
            taken,
        ])[..4],
        [
            "RENAME COLUMN \"sku\" TO \"quary_renamed_2\"",
            "RENAME COLUMN \"note\" TO \"sku\"",
            "RENAME COLUMN \"price\" TO \"note\"",
            "RENAME COLUMN \"quary_renamed_2\" TO \"price\"",
        ]
    );
}

#[test]
fn a_name_is_taken_once_the_column_that_had_it_gave_it_up() {
    assert_eq!(
        written(vec![rename("sku", "note"), rename("note", "memo")]),
        [
            "RENAME COLUMN \"note\" TO \"memo\"",
            "RENAME COLUMN \"sku\" TO \"note\""
        ]
    );
    assert_eq!(
        written(vec![rename("sku", "note"), drop_column("note")]),
        ["DROP COLUMN \"note\"", "RENAME COLUMN \"sku\" TO \"note\""]
    );
    assert_eq!(
        written(vec![
            Alter::AddColumn(new_column("note", "date")),
            rename("note", "memo")
        ]),
        ["RENAME COLUMN \"note\" TO \"memo\"", "ADD COLUMN \"note\" date"]
    );
}

#[test]
fn a_type_changes_between_its_old_default_and_its_new_one() {
    assert_eq!(
        written(vec![set_default("note", Some("7")), retype("note", "integer")]),
        [
            "ALTER COLUMN \"note\" DROP DEFAULT",
            "ALTER COLUMN \"note\" SET DATA TYPE integer",
            "ALTER COLUMN \"note\" SET DEFAULT (7)",
        ]
    );
    assert_eq!(
        written(vec![
            set_nullable("price", false),
            retype("price", "integer"),
            set_nullable("sku", true),
        ]),
        [
            "ALTER COLUMN \"sku\" DROP NOT NULL",
            "ALTER COLUMN \"price\" SET DATA TYPE integer",
            "ALTER COLUMN \"price\" SET NOT NULL",
        ]
    );
}

#[test]
fn all_types_change_in_one_statement_after_every_default_that_goes() {
    let plan = planned(vec![
        retype("note", "integer"),
        set_default("note", None),
        retype("price", "integer"),
    ]);
    let sql: Vec<&str> = plan.statements.iter().map(|s| s.sql.as_str()).collect();
    assert_eq!(
        sql,
        [
            "ALTER TABLE \"shop\".\"items\" ALTER COLUMN \"note\" DROP DEFAULT",
            "ALTER TABLE \"shop\".\"items\" ALTER COLUMN \"price\" SET DATA TYPE integer, \
             ALTER COLUMN \"note\" SET DATA TYPE integer",
        ]
    );
    assert_eq!(plan.statements[1].change, Change::Alter(vec![2, 0]));
    let rewrites = plan.cautions.iter().filter(|c| c.warning == Warning::Rewrites);
    assert_eq!(rewrites.map(|c| c.change).collect::<Vec<_>>(), [Some(2), Some(0)]);
}

#[test]
fn computed_columns_go_before_and_come_after_those_they_read() {
    let gross = NewColumn {
        generated: Some(Generated {
            expression: text("net * 2"),
            stored: true,
        }),
        ..new_column("gross", "integer")
    };
    assert_eq!(
        written(vec![
            drop_column("price"),
            drop_column("tax"),
            Alter::AddColumn(gross),
            Alter::AddColumn(new_column("net", "integer")),
        ]),
        [
            "DROP COLUMN \"tax\"",
            "DROP COLUMN \"price\"",
            "ADD COLUMN \"net\" integer",
            "ADD COLUMN \"gross\" integer GENERATED ALWAYS AS (net * 2) STORED",
        ]
    );
}

#[test]
fn a_dropped_column_takes_its_other_changes_and_its_key_with_it() {
    let changes = vec![
        rename("id", "number"),
        retype("id", "integer"),
        drop_column("id"),
        Alter::AddPrimaryKey(key(&["sku"])),
    ];
    assert_eq!(written(changes), ["DROP COLUMN \"id\"", "ADD PRIMARY KEY (\"sku\")"]);
}

#[test]
fn a_change_takes_the_place_of_the_one_before_and_goes_when_set_back() {
    let mut edits = staged(vec![rename("sku", "a"), set_nullable("sku", true), rename("sku", "b")]);
    assert_eq!(edits.changes(), [rename("sku", "b"), set_nullable("sku", true)]);
    edits.stage(rename("sku", "sku"));
    edits.stage(set_nullable("sku", false));
    assert!(edits.is_empty());
    edits.stage(set_default("note", Some("'x'")));
    edits.stage(Alter::TableComment(Some(text("stock"))));
    assert!(edits.is_empty(), "it is what was read");
    edits.stage(drop_column("note"));
    edits.stage(drop_column("note"));
    assert_eq!(edits.changes().len(), 1);
    assert_eq!(edits.remove(1), None);
    assert_eq!(edits.remove(0), Some(drop_column("note")));
    edits.stage(Alter::AddColumn(new_column("a", "text")));
    if let Some(Alter::AddColumn(column)) = edits.change_mut(0) {
        column.name = text("b");
    }
    assert_eq!(edits.changes(), [Alter::AddColumn(new_column("b", "text"))]);
    edits.clear();
    assert!(edits.is_empty() && edits.plan(&AnsiDialect).is_ok_and(|plan| plan == Plan::default()));
}

#[test]
fn an_order_replaces_the_one_before_and_goes_when_it_is_what_was_read() {
    let mut edits = staged(vec![order(&["price", "id"]), rename("note", "memo")]);
    assert_eq!(edits.order(), Ok(vec!["price", "id", "sku", "tax", "note"]));
    edits.stage(order(&["note", "id", "sku", "price", "tax"]));
    assert_eq!(edits.changes().len(), 2);
    assert_eq!(edits.order(), Ok(vec!["note", "id", "sku", "price", "tax"]));
    edits.stage(order(&["id", "sku", "price", "tax", "note"]));
    assert_eq!(edits.changes(), [rename("note", "memo")]);
}

#[test]
fn an_order_that_was_made_in_part_asks_for_the_rest_on_what_is_there_now() {
    let wanted = order(&["price", "sku", "id"]);
    let mut read = items();
    read.columns.swap(0, 2);
    read.columns.swap(1, 2);
    let mut edits = TableEdits::new(table(), read);
    edits.stage(wanted);
    let plan = edits.plan(&WHOLE_COLUMNS).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(plan.statements.len(), 1);
    assert!(plan.statements[0].sql.ends_with("AFTER \"sku\""), "{plan:?}");
}

#[test]
fn another_order_is_warned_about_once() {
    let plan = staged(vec![rename("note", "memo"), order(&["note", "tax", "price"])])
        .plan(&WHOLE_COLUMNS)
        .unwrap_or_else(|error| panic!("{error}"));
    let warned = plan
        .cautions
        .iter()
        .filter(|caution| caution.warning == Warning::ChangesOrder);
    assert_eq!(warned.map(|caution| caution.change).collect::<Vec<_>>(), [Some(1)]);
    let changes: Vec<&Change> = plan.statements.iter().map(|s| &s.change).collect();
    assert_eq!(changes, [&Change::Alter(vec![0]), &Change::Alter(vec![1])]);
}
