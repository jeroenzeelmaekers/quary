use super::*;
use crate::object::ObjectKind;
use crate::query::RawWhereError;

fn unknown(name: &str) -> AlterError {
    AlterError::UnknownColumn(text(name))
}

#[test]
fn a_change_that_does_not_fit_the_table_is_refused() {
    let twice = NewColumn {
        default: Some(text("1")),
        identity: Some(Identity::Always),
        ..new_column("n", "integer")
    };
    for (changes, error) in [
        (vec![drop_column("gone")], unknown("gone")),
        (vec![Alter::DropCheck(text("gone"))], AlterError::Unknown(text("gone"))),
        (
            vec![Alter::AddColumn(new_column("sku", "text"))],
            AlterError::DuplicateColumn(text("sku")),
        ),
        (vec![rename("note", "sku")], AlterError::DuplicateColumn(text("sku"))),
        (vec![rename("note", "")], AlterError::InvalidName(String::new())),
        (vec![drop_column("note"), index_on("note")], unknown("note")),
        (vec![rename("note", "memo"), index_on("note")], unknown("note")),
        (vec![Alter::AddUnique(key(&[]))], AlterError::NoColumns),
        (vec![Alter::AddPrimaryKey(key(&["sku"]))], AlterError::SecondPrimaryKey),
        (
            vec![Alter::DropIndex(text("items_pkey"))],
            AlterError::IndexOfKey(text("items_pkey")),
        ),
        (
            vec![Alter::DropIndex(text("items_sku_key"))],
            AlterError::IndexOfKey(text("items_sku_key")),
        ),
        (
            vec![Alter::AddForeignKey(foreign_key(&["sku"], "o", &["a", "b"]))],
            AlterError::ReferencedColumns,
        ),
        (
            vec![Alter::AddForeignKey(foreign_key(&["sku"], "items", &["gone"]))],
            unknown("gone"),
        ),
        (
            vec![set_default("tax", Some("1"))],
            AlterError::ServerValue(text("tax")),
        ),
        (vec![Alter::AddColumn(twice)], AlterError::ServerValue(text("n"))),
        (vec![Alter::TableComment(Some(text("a\0b")))], AlterError::NulInComment),
    ] {
        assert_eq!(refused(changes.clone(), &AnsiDialect), error, "{changes:?}");
    }
}

#[test]
fn sql_that_would_end_its_place_in_the_statement_is_refused() {
    for type_name in [
        "",
        "text; DROP TABLE x",
        "text NOT NULL",
        "text, ADD COLUMN x int",
        "text -- why",
        "text USING note::text",
        "int DEFAULT 1",
    ] {
        let error = refused(vec![retype("note", type_name)], &AnsiDialect);
        assert!(matches!(error, AlterError::Type { .. }), "{type_name}: {error}");
    }
    for type_name in ["numeric(10, 2)", "shop.\"Mood\"[]", "timestamp(3) with time zone"] {
        assert_eq!(written(vec![retype("note", type_name)]).len(), 1, "{type_name}");
    }
    assert_eq!(
        refused(vec![set_default("note", Some("1); DROP TABLE x"))], &AnsiDialect),
        AlterError::Expression {
            what: text("the default of \"note\""),
            error: RawWhereError::UnbalancedBracket,
        }
    );
    assert_eq!(
        refused(vec![set_default("note", Some("  "))], &AnsiDialect).to_string(),
        "the default of \"note\" is empty"
    );
}

#[test]
fn a_name_the_database_would_cut_is_refused() {
    let refusal = |name: &str| staged(vec![rename("note", name)]).plan(&HELD).err();
    assert_eq!(refusal("ten_bytes_"), None);
    assert_eq!(
        refusal("elevenbytes"),
        Some(AlterError::NameTooLong {
            name: text("elevenbytes"),
            most: NameLimit::Bytes(10),
        })
    );
}

#[test]
fn what_a_database_cannot_do_writes_nothing_at_all() {
    let fits = vec![rename("note", "memo"), index_on("memo"), drop_column("price")];
    assert!(staged(fits).plan(&FEW).is_ok_and(|plan| plan.statements.len() == 3));
    for (change, what) in [
        (retype("note", "integer"), "change the type of a column"),
        (set_nullable("note", false), "change whether a column may be NULL"),
        (Alter::DropPrimaryKey, "drop a primary key"),
        (order(&["note"]), "put its columns in another order"),
        (
            Alter::AddUnique(key(&["note"])),
            "add a unique key to a table that exists",
        ),
    ] {
        assert_eq!(
            refused(vec![drop_column("price"), change], &FEW),
            AlterError::Unsupported {
                change: Some(1),
                error: Unsupported { what },
            }
        );
    }
    let draft = TableDraft {
        columns: vec![new_column("a", "text")],
        ..TableDraft::new(table())
    };
    assert_eq!(
        draft.to_statements(&FEW).map_err(|error| error.to_string()),
        Err(text("this database cannot create this table"))
    );
}

#[test]
fn a_type_change_that_cannot_be_made_is_told_from_the_ones_beside_it() {
    let changes = vec![retype("price", "integer"), convert("note", "integer", "length(note)")];
    assert_eq!(
        refused(changes, &AnsiDialect),
        AlterError::Unsupported {
            change: Some(1),
            error: Unsupported {
                what: "convert a column with an expression",
            },
        }
    );
}

#[test]
fn values_are_not_computed_from_a_name_that_goes_to_another_column() {
    let filled = |sql: &str| {
        Alter::AddColumn(NewColumn {
            fill: Some(text(sql)),
            ..new_column("copy", "text")
        })
    };
    let conversion = "the conversion of \"price\"";
    let fill = "the value for the rows of \"copy\"";
    for (changes, what, name) in [
        (
            vec![
                convert("price", "integer", "length(note)"),
                rename("note", "sku"),
                rename("sku", "note"),
            ],
            conversion,
            "note",
        ),
        (
            vec![
                drop_column("note"),
                rename("sku", "note"),
                convert("price", "integer", "length(\"note\")"),
            ],
            conversion,
            "note",
        ),
        (
            vec![
                rename("note", "memo"),
                Alter::AddColumn(new_column("note", "text")),
                convert("price", "integer", "length(NOTE)"),
            ],
            conversion,
            "note",
        ),
        (
            vec![drop_column("note"), rename("sku", "note"), filled("note || 'x'")],
            fill,
            "note",
        ),
    ] {
        let error = AlterError::MovedName {
            what: text(what),
            name: text(name),
        };
        assert_eq!(refused(changes.clone(), &AnsiDialect), error, "{changes:?}");
    }
    for changes in [
        vec![rename("note", "memo"), filled("memo")],
        vec![rename("sku", "note"), drop_column("note"), filled("'note'")],
        vec![rename("note", "sku"), rename("sku", "note"), filled("price")],
    ] {
        assert!(staged(changes.clone()).plan(&AnsiDialect).is_ok(), "{changes:?}");
    }
}

#[test]
fn values_are_not_computed_from_what_can_read_any_column_while_a_name_moves() {
    let traded = |using: &str| {
        vec![
            rename("sku", "note"),
            rename("note", "sku"),
            convert("price", "integer", using),
        ]
    };
    for (using, through) in [
        ("(to_jsonb(items)->>'note')::integer", "\"items\""),
        ("(to_jsonb(ITEMS.*)->>'note')::integer", "\"items\""),
        ("length(U&\"\\006eote\")", "U&\"\\006eote\""),
    ] {
        let error = AlterError::MayUseMovedName {
            what: text("the conversion of \"price\""),
            through: text(through),
        };
        assert_eq!(refused(traded(using), &HELD), error, "{using}");
    }
    let alone = |using: &str| vec![convert("price", "integer", using), rename("note", "memo")];
    for changes in [
        alone("(to_jsonb(items)->>'price')::integer"),
        alone("length(U&\"\\006eote\")"),
        traded("price::integer & \"tax\"::integer"),
        traded("length('items')"),
    ] {
        let plan = staged(changes.clone()).plan(&AnsiDialect);
        assert!(
            matches!(plan, Err(AlterError::Unsupported { .. })),
            "only the conversion itself is left to refuse: {changes:?}"
        );
    }
}

#[test]
fn only_a_table_can_be_changed() {
    let plan = |kind: ObjectKind| {
        let read = TableStructure {
            kind: Some(kind),
            ..items()
        };
        let mut edits = TableEdits::new(table(), read);
        edits.stage(index_on("note"));
        edits.plan(&AnsiDialect).map(|plan| plan.statements.len())
    };
    assert_eq!(plan(ObjectKind::Table), Ok(1));
    assert_eq!(plan(ObjectKind::PartitionedTable), Ok(1));
    for kind in [ObjectKind::View, ObjectKind::MaterializedView, ObjectKind::ForeignTable] {
        assert_eq!(plan(kind), Err(AlterError::NotATable), "{kind:?}");
    }
}

#[test]
fn a_draft_without_columns_or_with_a_key_on_none_is_refused() {
    let empty = TableDraft::new(table());
    assert_eq!(empty.to_statements(&AnsiDialect), Err(AlterError::NoColumns));
    let keyed = TableDraft {
        columns: vec![new_column("a", "text")],
        primary_key: Some(key(&["b"])),
        ..empty
    };
    assert_eq!(keyed.to_statements(&AnsiDialect), Err(unknown("b")));
}

#[test]
fn an_order_names_each_column_that_was_read_once_and_no_other() {
    let added = Alter::AddColumn(new_column("at", "date"));
    for name in ["none", "at"] {
        let changes = vec![added.clone(), order(&["note", name])];
        assert_eq!(refused(changes, &WHOLE_COLUMNS), unknown(name));
    }
    assert_eq!(
        refused(vec![order(&["note", "id", "note"])], &WHOLE_COLUMNS),
        Some(AlterError::DuplicateColumn(text("note")))
    );
}
