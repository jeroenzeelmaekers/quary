use super::*;
use crate::schema::Index;

fn insert_key(name: &str, columns: &[&str], structure: &mut TableStructure) {
    structure.unique_keys.push(Key {
        name: name.to_owned(),
        columns: names(columns),
    });
}

fn plan(structure: &TableStructure) -> CopyPlan {
    CopyPlan::new(structure, &AnsiDialect)
}

fn duplicate(changes: &mut ChangeSet, rows: &[AnyRow], plan: &CopyPlan) -> Vec<Vec<String>> {
    let repeated = changes.step("Duplicate Row", |staged| staged.duplicate(rows, plan));
    let repeated = repeated.expect("the rows can be copied");
    repeated.into_iter().map(<[String]>::to_vec).collect()
}

fn shown(changes: &ChangeSet, id: InsertId, columns: &[&str]) -> Vec<NewValue> {
    let cell = |name: &&str| changes.cell(&RowRef::Inserted(id), name).cloned();
    columns.iter().filter_map(cell).collect()
}

fn last(changes: &ChangeSet) -> InsertId {
    changes.inserted().last().expect("a row was added")
}

fn full_row() -> ReadRow {
    row(
        "1",
        &[
            ("id", Some("1")),
            ("name", Some("desk")),
            ("place", Some("4")),
            ("active", None),
            ("twice", Some("8")),
            ("serial", Some("1")),
            ("number", Some("1")),
        ],
    )
}

#[test]
fn a_copy_takes_what_is_shown_and_leaves_out_what_the_server_fills_in() {
    let mut changes = changes();
    let read = full_row();
    edit(&mut changes, &read, "name", text("table"));
    let repeated = duplicate(&mut changes, &[AnyRow::Read(read)], &plan(&structure()));
    assert_eq!(repeated, [names(&["id"]), names(&["place"])]);
    let columns = ["id", "name", "place", "active", "twice", "serial", "number"];
    assert_eq!(
        shown(&changes, last(&changes), &columns),
        [
            text("1"),
            text("table"),
            text("4"),
            NewValue::Null,
            NewValue::Default,
            NewValue::Default,
            NewValue::Default,
        ]
    );
    assert_eq!((changes.counts().inserted, changes.counts().updated), (1, 1));
    changes.undo();
    assert_eq!(changes.counts().inserted, 0);
}

#[test]
fn a_column_whose_text_does_not_say_its_type_is_neither_edited_nor_copied() {
    let mut structure = structure();
    let name = structure.columns.iter_mut().find(|column| column.name == "name");
    name.expect("the table has a name").loses_type = true;
    let mut changes = ChangeSet::new(items(), &structure, identity(&["id"]));
    let read = full_row();
    let edited = changes.step("Edit", |staged| staged.update(&read, "name", text("table")));
    assert_eq!(edited.err(), Some(ChangeError::LosesType("name".to_owned())));
    duplicate(&mut changes, &[AnyRow::Read(read)], &plan(&structure));
    assert_eq!(shown(&changes, last(&changes), &["name"]), [NewValue::Default]);
}

#[test]
fn a_key_with_a_new_default_for_each_row_is_not_copied_and_repeats_nothing() {
    let mut structure = structure();
    structure.primary_key = Some(unique(&["parent", "id"]));
    structure.columns[0].default = Some("gen_random_uuid()".to_owned());
    insert_key("n", &["id", "name"], &mut structure);
    let mut changes = changes();
    let repeated = duplicate(&mut changes, &[AnyRow::Read(full_row())], &plan(&structure));
    assert_eq!(repeated, [names(&["place"])]);
    assert_eq!(
        shown(&changes, last(&changes), &["id", "name"]),
        [NewValue::Default, text("desk")]
    );
}

#[test]
fn a_copy_keeps_the_part_of_a_key_that_another_part_makes_unique() {
    for numbered in ["nextval('items_id_seq'::regclass)", "public.uuid_generate_v4()"] {
        let mut structure = structure();
        structure.primary_key = Some(unique(&["id", "name"]));
        structure.columns[0].default = Some(numbered.to_owned());
        let name = structure.columns.iter_mut().find(|c| c.name == "name");
        name.expect("there is a name").default = Some("current_setting('app.tenant')".to_owned());
        let mut changes = changes();
        duplicate(&mut changes, &[AnyRow::Read(full_row())], &plan(&structure));
        assert_eq!(
            shown(&changes, last(&changes), &["id", "name"]),
            [NewValue::Default, text("desk")],
            "{numbered}"
        );
        structure.columns[0].default = None;
        let repeated = duplicate(&mut changes, &[AnyRow::Read(full_row())], &plan(&structure));
        assert!(!repeated.contains(&names(&["id", "name"])));
        assert_eq!(
            shown(&changes, last(&changes), &["id", "name"]),
            [text("1"), NewValue::Default]
        );
    }
}

#[test]
fn a_column_the_server_numbers_is_not_copied_outside_a_key_either() {
    let mut structure = structure();
    let name = structure.columns.iter_mut().find(|c| c.name == "name");
    name.expect("there is a name").default = Some("nextval('names'::regclass)".to_owned());
    let mut changes = changes();
    duplicate(&mut changes, &[AnyRow::Read(full_row())], &plan(&structure));
    assert_eq!(shown(&changes, last(&changes), &["name"]), [NewValue::Default]);
}

#[test]
fn a_partial_index_is_not_said_to_repeat() {
    let mut structure = structure();
    let index = |predicate: Option<&str>| Index {
        name: "active_name".to_owned(),
        columns: names(&["name"]),
        unique: true,
        primary: false,
        valid: true,
        method: "btree".to_owned(),
        predicate: predicate.map(str::to_owned),
        definition: String::new(),
    };
    for (predicate, is_said) in [(Some("active"), false), (None, true)] {
        structure.indexes = vec![index(predicate)];
        let repeated = duplicate(&mut changes(), &[AnyRow::Read(full_row())], &plan(&structure));
        assert_eq!(repeated.contains(&names(&["name"])), is_said, "{predicate:?}");
    }
}

#[test]
fn deleting_names_the_tables_it_reaches_and_what_happens_there() {
    let to_items = |schema: &str, name: &str, on_delete| ForeignKey {
        name: format!("{name}_item_fkey"),
        table: ObjectRef::new(Some(schema), name),
        columns: names(&["item"]),
        referenced_table: ObjectRef::new(Some("public"), "items"),
        referenced_columns: names(&["id"]),
        on_update: ReferentialAction::NoAction,
        on_delete,
    };
    let items = ObjectRef::new(Some("public"), "items");
    let mut structure = structure();
    structure.foreign_keys = Vec::new();
    structure.referenced_by = vec![
        to_items("public", "orders", ReferentialAction::Restrict),
        to_items("public", "payments", ReferentialAction::NoAction),
    ];
    assert_eq!(Spread::of(&items, &structure), None);
    structure.referenced_by.extend([
        to_items("public", "order_lines", ReferentialAction::Cascade),
        to_items("public", "order_lines", ReferentialAction::Cascade),
        to_items("audit", "events", ReferentialAction::Cascade),
        to_items("public", "notes", ReferentialAction::SetNull),
    ]);
    let said = Spread::of(&items, &structure).map(|spread| spread.to_string());
    assert_eq!(
        said.as_deref(),
        Some(
            "Deleting can also delete rows of order_lines and audit.events and change references in notes, and can go \
             further from there."
        )
    );
    structure.referenced_by = Vec::new();
    structure.foreign_keys = vec![to_items("public", "items", ReferentialAction::Cascade)];
    let said = Spread::of(&items, &structure).map(|spread| spread.to_string());
    assert_eq!(
        said.as_deref(),
        Some("Deleting can also delete rows of this table, and can go further from there.")
    );
    structure.foreign_keys = Vec::new();
    structure.referenced_by = (0..7)
        .map(|n| to_items("public", &format!("t{n}"), ReferentialAction::SetDefault))
        .collect();
    let said = Spread::of(&items, &structure).map(|spread| spread.to_string());
    let said = said.unwrap_or_default();
    assert!(said.contains("references in t0, t1, t2, t3, t4 and 2 more,"), "{said}");
}

#[test]
fn a_key_that_holds_a_null_or_a_default_is_not_said_to_repeat() {
    let mut changes = changes();
    let read = row("1", &[("id", Some("1")), ("place", None)]);
    let plan = plan(&structure());
    assert_eq!(duplicate(&mut changes, &[AnyRow::Read(read)], &plan), [names(&["id"])]);
    let new = insert(&mut changes, &[("name", text("lamp"))]);
    let repeated = duplicate(&mut changes, &[AnyRow::Inserted(new)], &plan);
    assert!(repeated.is_empty(), "{repeated:?}");
    assert_eq!(
        shown(&changes, last(&changes), &["id", "name"]),
        [NewValue::Default, text("lamp")]
    );
}

#[test]
fn a_copy_of_a_deleted_row_has_the_values_that_were_read() {
    let mut changes = changes();
    let read = full_row();
    edit(&mut changes, &read, "name", text("table"));
    delete(&mut changes, &read);
    duplicate(&mut changes, &[AnyRow::Read(read)], &plan(&structure()));
    assert_eq!(shown(&changes, last(&changes), &["name"]), [text("desk")]);
}

#[test]
fn a_cell_is_set_in_a_row_of_either_kind() {
    let mut changes = changes();
    let (read, new) = (full_row(), insert(&mut changes, &[]));
    let set = changes.step("Set NULL", |staged| {
        staged.set(&AnyRow::Read(read.clone()), "name", NewValue::Null)?;
        staged.set(&AnyRow::Inserted(new), "name", NewValue::Null)
    });
    assert_eq!(set, Ok(()));
    let read = RowRef::Read(read.key().clone());
    for row in [read, RowRef::Inserted(new)] {
        assert_eq!(changes.cell(&row, "name"), Some(&NewValue::Null));
    }
}
