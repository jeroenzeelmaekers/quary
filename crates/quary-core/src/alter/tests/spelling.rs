use super::*;

#[test]
fn every_change_has_its_statement() {
    let golden = [
        (Alter::RenameTable(text("wares")), "RENAME TO \"wares\""),
        (Alter::TableComment(None), "COMMENT ON TABLE \"shop\".\"items\" IS NULL"),
        (Alter::AddColumn(new_column("at", "date")), "ADD COLUMN \"at\" date"),
        (drop_column("note"), "DROP COLUMN \"note\""),
        (rename("note", "a\"b"), "RENAME COLUMN \"note\" TO \"a\"\"b\""),
        (
            retype("note", "varchar(9)"),
            "ALTER COLUMN \"note\" SET DATA TYPE varchar(9)",
        ),
        (
            set_default("price", Some("0")),
            "ALTER COLUMN \"price\" SET DEFAULT (0)",
        ),
        (set_default("note", None), "ALTER COLUMN \"note\" DROP DEFAULT"),
        (set_nullable("price", false), "ALTER COLUMN \"price\" SET NOT NULL"),
        (set_nullable("sku", true), "ALTER COLUMN \"sku\" DROP NOT NULL"),
        (
            Alter::SetComment {
                column: text("note"),
                comment: Some(text("it's")),
            },
            "COMMENT ON COLUMN \"shop\".\"items\".\"note\" IS 'it''s'",
        ),
        (Alter::DropPrimaryKey, "DROP CONSTRAINT \"items_pkey\""),
        (
            Alter::AddUnique(key(&["sku", "note"])),
            "ADD UNIQUE (\"sku\", \"note\")",
        ),
        (
            Alter::DropUnique(text("items_sku_key")),
            "DROP CONSTRAINT \"items_sku_key\"",
        ),
        (
            Alter::AddForeignKey(foreign_key(&["note"], "notes", &[])),
            "ADD FOREIGN KEY (\"note\") REFERENCES \"shop\".\"notes\"",
        ),
        (
            Alter::DropForeignKey(text("items_sku_fkey")),
            "DROP CONSTRAINT \"items_sku_fkey\"",
        ),
        (
            Alter::AddCheck(NewCheck {
                name: Some(text("c")),
                expression: text("note <> '#'"),
            }),
            "ADD CONSTRAINT \"c\" CHECK (\nnote <> '#'\n)",
        ),
        (
            Alter::DropCheck(text("items_price_check")),
            "DROP CONSTRAINT \"items_price_check\"",
        ),
        (index_on("note"), "CREATE INDEX ON \"shop\".\"items\" (\"note\")"),
        (
            Alter::DropIndex(text("items_price_idx")),
            "DROP INDEX \"shop\".\"items_price_idx\"",
        ),
    ];
    for (change, sql) in golden {
        assert_eq!(written(vec![change.clone()]), [sql], "{change:?}");
    }
    assert_eq!(
        written(vec![Alter::DropPrimaryKey, Alter::AddPrimaryKey(key(&["sku"]))]),
        ["DROP CONSTRAINT \"items_pkey\"", "ADD PRIMARY KEY (\"sku\")"]
    );
}

#[test]
fn a_database_that_writes_whole_columns_gets_every_change_to_one_at_once() {
    let edits = staged(vec![
        rename("note", "memo"),
        set_nullable("note", false),
        set_default("note", Some("'y'")),
        retype("note", "varchar(9)"),
    ]);
    let plan = edits.plan(&WHOLE_COLUMNS).unwrap_or_else(|error| panic!("{error}"));
    let sql: Vec<&str> = plan.statements.iter().map(|s| s.sql.as_str()).collect();
    assert_eq!(
        sql,
        [
            "ALTER TABLE \"shop\".\"items\" RENAME COLUMN \"note\" TO \"memo\"",
            "ALTER TABLE \"shop\".\"items\" MODIFY COLUMN \"memo\" varchar(9) NOT NULL DEFAULT ('y')",
        ]
    );
}

/// The statements for `changes` where a column is only written whole, each without what they all start
/// with.
fn placed(changes: Vec<Alter>) -> Vec<String> {
    let plan = staged(changes).plan(&WHOLE_COLUMNS);
    let plan = plan.unwrap_or_else(|error| panic!("{error}"));
    let start = "ALTER TABLE \"shop\".\"items\" ";
    let sql = plan.statements.iter().map(|statement| &statement.sql);
    sql.map(|sql| sql.replacen(start, "", 1).replace("MODIFY COLUMN ", ""))
        .collect()
}

#[test]
fn the_fewest_columns_move_and_each_is_written_whole_with_its_place() {
    let note = "\"note\" text DEFAULT ('x')";
    assert_eq!(placed(vec![order(&["note"])]), [format!("{note} FIRST")]);
    assert_eq!(
        placed(vec![order(&["sku", "price", "tax", "note", "id"])]),
        ["\"id\" bigint NOT NULL AFTER \"note\""]
    );
    assert_eq!(
        placed(vec![order(&["note", "price", "sku", "id", "tax"])]),
        [format!(
            "{note} FIRST, \"sku\" text NOT NULL AFTER \"price\", \"id\" bigint NOT NULL AFTER \"sku\""
        )]
    );
}

#[test]
fn a_column_moves_once_it_is_as_it_will_be() {
    assert_eq!(
        placed(vec![
            order(&["id", "price", "tax", "note", "sku"]),
            rename("sku", "code"),
            rename("note", "memo"),
            set_nullable("note", false),
            drop_column("id"),
            Alter::AddColumn(new_column("at", "date")),
        ]),
        [
            "DROP COLUMN \"id\"",
            "RENAME COLUMN \"sku\" TO \"code\"",
            "RENAME COLUMN \"note\" TO \"memo\"",
            "\"memo\" text NOT NULL DEFAULT ('x')",
            "ADD COLUMN \"at\" date",
            "\"code\" text NOT NULL AFTER \"memo\"",
        ]
    );
    let beside_a_dropped_one = vec![drop_column("id"), order(&["sku", "id"])];
    assert_eq!(placed(beside_a_dropped_one), ["DROP COLUMN \"id\""]);
}

#[test]
fn a_column_that_is_repeated_brings_along_how_it_was_written() {
    let tax_first = || order(&["tax"]);
    assert_eq!(
        placed(vec![tax_first()]),
        ["\"tax\" numeric AS IT WAS \"price\" * 0.2 FIRST"]
    );
    let renamed = staged(vec![rename("price", "cost"), tax_first()]).plan(&WHOLE_COLUMNS);
    assert_eq!(
        renamed.map(|plan| plan.statements),
        Err(AlterError::Renamed {
            what: text("the definition of \"tax\""),
            name: text("price"),
        })
    );
    let another = vec![rename("sku", "code"), tax_first()];
    assert_eq!(placed(another).len(), 2);
}
