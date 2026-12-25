use super::*;

fn warned(changes: Vec<Alter>) -> Vec<Warning> {
    planned(changes).cautions.into_iter().map(|c| c.warning).collect()
}

#[test]
fn dropping_a_column_says_what_goes_with_it_and_what_stands_in_the_way() {
    assert_eq!(
        warned(vec![drop_column("price")]),
        [
            Warning::DeletesValues,
            Warning::TakesAlong(texts(&["items_price_check", "items_price_idx"])),
            Warning::ReadBy(texts(&["tax"])),
        ]
    );
    assert_eq!(
        warned(vec![drop_column("id")]),
        [
            Warning::DeletesValues,
            Warning::TakesAlong(texts(&["items_pkey"])),
            Warning::Referenced(vec![ObjectRef::new(Some("shop"), "lines")]),
        ]
    );
    let alone = vec![
        drop_column("tax"),
        Alter::DropCheck(text("items_price_check")),
        Alter::DropIndex(text("items_price_idx")),
        drop_column("price"),
    ];
    assert_eq!(warned(alone), [Warning::DeletesValues, Warning::DeletesValues]);
}

#[test]
fn a_key_others_reference_says_who() {
    let lines = Warning::Referenced(vec![ObjectRef::new(Some("shop"), "lines")]);
    assert_eq!(warned(vec![Alter::DropPrimaryKey]), [lines]);
    assert!(warned(vec![Alter::DropUnique(text("items_sku_key"))]).is_empty());
}

#[test]
fn a_new_column_without_values_needs_an_empty_table() {
    let bare = NewColumn {
        nullable: false,
        ..new_column("stock", "integer")
    };
    let add = |column: NewColumn| vec![Alter::AddColumn(column)];
    assert!(warned(add(bare.clone())).contains(&Warning::NeedsEmptyTable));
    let filled = NewColumn {
        fill: Some(text("0")),
        ..bare.clone()
    };
    let serial = NewColumn {
        nullable: false,
        ..new_column("stock", "serial8")
    };
    let numbered = NewColumn {
        identity: Some(Identity::Always),
        ..bare.clone()
    };
    for column in [filled, numbered, serial, new_column("stock", "integer")] {
        assert!(
            !warned(add(column.clone())).contains(&Warning::NeedsEmptyTable),
            "{column:?}"
        );
    }
    let empty = TableStructure {
        estimated_rows: Some(0),
        ..items()
    };
    let mut edits = TableEdits::new(table(), empty);
    edits.stage(Alter::AddColumn(bare));
    let plan = edits.plan(&AnsiDialect).unwrap_or_else(|error| panic!("{error}"));
    assert!(plan.cautions.iter().all(|c| c.warning != Warning::NeedsEmptyTable));
}

#[test]
fn what_locks_or_converts_is_told_once_per_change() {
    assert_eq!(
        planned(vec![
            set_nullable("price", false),
            index_on("note"),
            retype("price", "text")
        ])
        .cautions,
        [
            (2, Warning::Rewrites),
            (2, Warning::Converts),
            (2, Warning::ReadBy(texts(&["tax"]))),
            (0, Warning::Scans { reads: false }),
            (1, Warning::BuildsIndex { reads: false }),
        ]
        .map(|(change, warning)| Caution {
            change: Some(change),
            warning,
        })
    );
    assert_eq!(warned(vec![rename("note", "memo")]), [Warning::KeepsOldName]);
}

#[test]
fn a_new_column_in_the_place_of_a_dropped_one_changes_the_order() {
    let new = || Alter::AddColumn(new_column("at", "date"));
    let plan = planned(vec![drop_column("note"), new()]);
    let changed = Caution {
        change: Some(1),
        warning: Warning::ChangesOrder,
    };
    assert!(plan.cautions.contains(&changed), "{plan:?}");
    for alone in [new(), drop_column("note")] {
        assert!(!warned(vec![alone]).contains(&Warning::ChangesOrder));
    }
}

#[test]
fn a_name_that_goes_to_another_column_is_pointed_out_where_no_value_is_lost() {
    let cautioned = |change: Alter, wanted: fn(&Warning) -> bool| {
        let changes = vec![rename("sku", "note"), rename("note", "sku"), change];
        let cautions = planned(changes).cautions.into_iter();
        cautions
            .filter(|c| c.change == Some(2))
            .map(|c| c.warning)
            .filter(wanted)
            .collect::<Vec<_>>()
    };
    let traded = |change: Alter| cautioned(change, |warning| matches!(warning, Warning::MovedNames(_)));
    let through = |change: Alter| cautioned(change, |warning| matches!(warning, Warning::MayUseMovedNames(_)));
    let check = |expression: &str| {
        Alter::AddCheck(NewCheck {
            name: None,
            expression: text(expression),
        })
    };
    let index = |on: IndexOn, predicate: Option<&str>| {
        Alter::AddIndex(NewIndex {
            parts: vec![IndexPart { on, descending: false }],
            predicate: predicate.map(text),
            ..NewIndex::default()
        })
    };
    let computed = Alter::AddColumn(NewColumn {
        generated: Some(Generated {
            expression: text("upper(note)"),
            stored: true,
        }),
        ..new_column("loud", "text")
    });
    let note = || vec![Warning::MovedNames(texts(&["note"]))];
    assert_eq!(traded(check("note <> ''")), note());
    assert_eq!(traded(computed), note());
    assert_eq!(traded(index(IndexOn::Expression(text("lower(note)")), None)), note());
    assert_eq!(
        through(check("items IS NOT NULL")),
        [Warning::MayUseMovedNames(text("\"items\""))]
    );
    assert_eq!(
        through(index(IndexOn::Expression(text("lower(U&\"\\006eote\")")), None)),
        [Warning::MayUseMovedNames(text("U&\"\\006eote\""))]
    );
    assert!(
        warned(vec![check("items IS NOT NULL")])
            .iter()
            .all(|w| !matches!(w, Warning::MayUseMovedNames(_)))
    );
    assert_eq!(
        traded(index(IndexOn::Column(text("price")), Some("note <> sku"))),
        [Warning::MovedNames(texts(&["sku", "note"]))]
    );
    assert!(traded(index(IndexOn::Column(text("note")), None)).is_empty());
    assert!(traded(check("price > 0")).is_empty());
}

#[test]
fn a_table_at_the_other_end_of_a_foreign_key_is_named() {
    let read = TableStructure {
        referenced_by: Vec::new(),
        ..items()
    };
    let locked = |read: TableStructure, changes: Vec<Alter>| {
        let mut edits = TableEdits::new(table(), read);
        changes.into_iter().for_each(|change| edits.stage(change));
        let plan = edits.plan(&HELD).unwrap_or_else(|error| panic!("{error}"));
        plan.cautions
            .into_iter()
            .filter(|c| matches!(c.warning, Warning::LocksOthers { .. }))
            .map(|c| c.warning)
            .collect::<Vec<_>>()
    };
    let others = |name: &str, reads: bool| {
        vec![Warning::LocksOthers {
            tables: vec![ObjectRef::new(Some("shop"), name)],
            reads,
        }]
    };
    let add = Alter::AddForeignKey(foreign_key(&["note"], "notes", &[]));
    let to_itself = Alter::AddForeignKey(foreign_key(&["note"], "items", &["sku"]));
    let drop_key = || Alter::DropForeignKey(text("items_sku_fkey"));
    assert_eq!(locked(read.clone(), vec![add]), others("notes", true));
    assert!(locked(read.clone(), vec![to_itself]).is_empty());
    assert_eq!(locked(read.clone(), vec![drop_key()]), others("products", false));
    assert_eq!(
        locked(read.clone(), vec![drop_column("sku"), retype("sku", "varchar(9)")]),
        others("products", false)
    );
    assert_eq!(
        locked(read.clone(), vec![retype("sku", "varchar(9)")]),
        others("products", false)
    );
    assert_eq!(
        locked(read, vec![drop_key(), retype("sku", "varchar(9)")]),
        others("products", false),
        "the key is gone by the time the type changes"
    );
    assert_eq!(locked(items(), vec![retype("id", "integer")]), others("lines", false));
    assert!(
        warned(vec![drop_key()]).is_empty(),
        "not where the database locks one table"
    );
}

#[test]
fn a_sequence_that_keeps_its_limit_is_pointed_out() {
    let mut numbered = items();
    numbered.columns[0].default = Some(text("nextval('shop.items_id_seq'::regclass)"));
    let warned = |changes: Vec<Alter>| {
        let mut edits = TableEdits::new(table(), numbered.clone());
        changes.into_iter().for_each(|change| edits.stage(change));
        let plan = edits.plan(&AnsiDialect).unwrap_or_else(|error| panic!("{error}"));
        plan.cautions.iter().any(|c| c.warning == Warning::KeepsSequence)
    };
    assert!(warned(vec![retype("id", "numeric")]));
    assert!(!warned(vec![retype("id", "numeric"), set_default("id", None)]));
    assert!(!warned(vec![retype("price", "numeric")]));
}

#[test]
fn a_lock_says_whether_others_can_still_read() {
    let ends = |warning: Warning, end: &str| assert!(warning.to_string().ends_with(end), "{warning}");
    ends(
        Warning::Scans { reads: false },
        "nobody else can read or change the table.",
    );
    ends(
        Warning::BuildsIndex { reads: true },
        "nobody else can change the table.",
    );
    let tables = vec![ObjectRef::new(Some("shop"), "o")];
    assert_eq!(
        Warning::LocksOthers { tables, reads: true }.to_string(),
        "A foreign key links this to shop.o: until the commit is done, nobody else can change that either."
    );
}

#[test]
fn the_partitions_that_change_along_are_counted_once() {
    let parts = TableStructure {
        parts: ["a", "b"].map(|name| ObjectRef::new(None, name)).to_vec(),
        ..items()
    };
    let mut edits = TableEdits::new(table(), parts);
    edits.stage(set_default("note", None));
    edits.stage(set_nullable("sku", true));
    let plan = edits.plan(&AnsiDialect).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        plan.cautions,
        [Caution {
            change: None,
            warning: Warning::AlsoChanges(2),
        }]
    );
    assert_eq!(
        Warning::TakesAlong(texts(&["a", "b", "c"])).to_string(),
        "The column is part of a, b and c, which the server drops or shortens with it."
    );
}

#[test]
fn a_server_that_lets_more_pass_gets_other_words() {
    let bare = NewColumn {
        nullable: false,
        ..new_column("stock", "integer")
    };
    let changes = vec![
        rename("note", "memo"),
        drop_column("price"),
        Alter::AddColumn(bare),
        retype("tax", "bigint"),
        retype("sku", "integer"),
    ];
    let plan = staged(changes).plan(&WHOLE_COLUMNS);
    let cautions = plan.unwrap_or_else(|error| panic!("{error}")).cautions;
    let warned = |change: usize, warning: Warning| {
        cautions.contains(&Caution {
            change: Some(change),
            warning,
        })
    };
    assert!(warned(0, Warning::BreaksViews) && !warned(0, Warning::KeepsOldName));
    assert!(warned(1, Warning::BreaksViews));
    assert!(warned(2, Warning::FillsWithEmpty) && !warned(2, Warning::NeedsEmptyTable));
    assert!(warned(3, Warning::ConvertsOnly) && !warned(3, Warning::Converts));
    assert!(warned(4, Warning::Converts));
}
