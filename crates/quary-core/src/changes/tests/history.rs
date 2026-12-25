use super::*;

fn named(id: &str) -> ReadRow {
    row(id, &[("name", Some("a"))])
}

fn cell(changes: &ChangeSet, id: &str) -> Option<NewValue> {
    changes.cell(&RowRef::Read(key(id)), "name").cloned()
}

#[test]
fn undo_and_redo_walk_through_the_steps() {
    let mut changes = changes();
    edit(&mut changes, &named("1"), "name", text("b"));
    edit(&mut changes, &named("1"), "name", text("c"));
    delete(&mut changes, &named("2"));
    assert_eq!(changes.next_undo().map(|step| step.name.as_str()), Some("Delete Row"));
    let undone = changes.undo().cloned().expect("a step to undo");
    assert_eq!(undone.name, "Delete Row");
    assert_eq!(
        undone.place,
        Some(Place {
            row: RowRef::Read(key("2")),
            column: None
        })
    );
    assert_eq!(changes.counts().deleted, 0);
    let undone = changes.undo().cloned().expect("a step to undo");
    assert_eq!(undone.place.and_then(|place| place.column).as_deref(), Some("name"));
    assert_eq!(cell(&changes, "1"), Some(text("b")));
    changes.undo();
    assert!(changes.is_empty());
    assert_eq!(changes.undo(), None);
    assert_eq!(changes.redo().map(|step| step.name.as_str()), Some("Edit Cell"));
    assert_eq!(cell(&changes, "1"), Some(text("b")));
    changes.redo();
    changes.redo();
    assert_eq!(changes.redo(), None);
    assert_eq!(cell(&changes, "1"), Some(text("c")));
    assert_eq!(changes.counts().deleted, 1);
}

#[test]
fn a_new_step_drops_what_could_be_redone() {
    let mut changes = changes();
    edit(&mut changes, &named("1"), "name", text("b"));
    changes.undo();
    assert!(changes.next_redo().is_some());
    edit(&mut changes, &named("2"), "name", text("c"));
    assert_eq!(changes.next_redo(), None);
}

#[test]
fn a_step_of_many_edits_is_undone_at_once() {
    let mut changes = changes();
    changes
        .step("Paste", |staged| {
            for id in ["1", "2", "3"] {
                staged.update(&named(id), "name", text("pasted"))?;
            }
            staged.insert([("name", text("pasted"))])
        })
        .expect("the paste is staged");
    assert_eq!(changes.counts().total(), 4);
    changes.undo();
    assert!(changes.is_empty());
}

#[test]
fn a_step_that_fails_stages_nothing() {
    let mut changes = changes();
    edit(&mut changes, &named("1"), "name", text("b"));
    changes.undo();
    let failed = changes.step("Paste", |staged| {
        staged.update(&named("1"), "name", text("pasted"))?;
        staged.update(&named("2"), "twice", text("pasted"))
    });
    assert!(failed.is_err());
    assert!(changes.is_empty());
    assert_eq!(changes.next_undo(), None);
    assert!(changes.next_redo().is_some());
}

#[test]
fn a_step_that_changes_nothing_is_not_kept() {
    let mut changes = changes();
    edit(&mut changes, &named("1"), "name", text("a"));
    assert_eq!(changes.next_undo(), None);
    edit(&mut changes, &named("1"), "name", text("b"));
    edit(&mut changes, &named("1"), "name", text("b"));
    changes.undo();
    assert_eq!(changes.next_undo(), None);
}

#[test]
fn setting_a_cell_back_can_itself_be_undone() {
    let mut changes = changes();
    edit(&mut changes, &named("1"), "name", text("b"));
    edit(&mut changes, &named("1"), "name", text("a"));
    assert!(changes.is_empty());
    changes.undo();
    assert_eq!(cell(&changes, "1"), Some(text("b")));
}

#[test]
fn clearing_drops_the_edits_and_the_history() {
    let mut changes = changes();
    edit(&mut changes, &named("1"), "name", text("b"));
    insert(&mut changes, &[]);
    changes.undo();
    changes.clear();
    assert!(changes.is_empty());
    assert_eq!((changes.next_undo(), changes.next_redo()), (None, None));
}

#[test]
fn the_place_of_a_step_is_the_first_cell_it_changed() {
    let mut changes = changes();
    changes
        .step("Paste", |staged| {
            staged.update(&named("1"), "name", text("a"))?;
            staged.update(&named("2"), "name", text("b"))?;
            staged.update(&named("3"), "name", text("c"))
        })
        .expect("the paste is staged");
    let step = changes.next_undo().cloned().expect("a step to undo");
    assert_eq!((step.rows, step.is_one_cell), (2, false));
    assert_eq!(step.place.map(|place| place.row), Some(RowRef::Read(key("2"))));
}

#[test]
fn a_step_knows_its_rows_and_whether_it_is_one_cell() {
    let mut changes = changes();
    let row = |id: &str| RowRef::Read(key(id));
    delete(&mut changes, &named("2"));
    assert!(changes.next_undo().is_some_and(|step| !step.is_one_cell));
    edit(&mut changes, &named("1"), "name", text("b"));
    assert!(
        changes
            .next_undo()
            .is_some_and(|step| step.is_one_cell && step.rows == 1)
    );
    assert!(changes.undo_changes(&row("1")) && !changes.undo_changes(&row("2")));
    assert!(!changes.redo_changes(&row("1")));
    changes.undo();
    assert!(changes.redo_changes(&row("1")) && changes.undo_changes(&row("2")));
    assert!(changes.next_redo().is_some_and(|step| step.is_one_cell));
}

#[test]
fn an_insert_and_its_removal_can_be_undone_and_redone() {
    let mut changes = changes();
    let first = insert(&mut changes, &[("name", text("a"))]);
    let second = insert(&mut changes, &[]);
    changes
        .step("Delete Row", |staged| staged.remove_inserted(first))
        .expect("removed");
    changes.undo();
    assert_eq!(changes.inserted().collect::<Vec<_>>(), [first, second]);
    assert_eq!(changes.cell(&RowRef::Inserted(first), "name"), Some(&text("a")));
    changes.undo();
    changes.undo();
    assert!(changes.is_empty());
    changes.redo();
    assert_eq!(changes.inserted().collect::<Vec<_>>(), [first]);
}

#[test]
fn an_id_is_never_given_to_a_second_new_row() {
    let mut changes = changes();
    let first = insert(&mut changes, &[]);
    changes.undo();
    assert_ne!(insert(&mut changes, &[]), first);
}

#[test]
fn a_change_taken_back_within_its_step_is_no_change() {
    let mut changes = changes();
    edit(&mut changes, &named("2"), "name", text("b"));
    changes
        .step("Nothing", |staged| {
            staged.update(&named("1"), "name", text("b"))?;
            staged.update(&named("1"), "name", text("a"))?;
            let id = staged.insert([])?;
            staged.remove_inserted(id)
        })
        .expect("the step works");
    assert_eq!(changes.next_undo().map(|step| step.name.as_str()), Some("Edit Cell"));
    assert_eq!(changes.counts().total(), 1);
}

#[test]
fn a_step_holds_only_the_rows_it_changed() {
    let mut changes = changes();
    changes
        .step("Paste", |staged| {
            for id in 0..500 {
                staged.update(&named(&id.to_string()), "name", text("b"))?;
            }
            Ok(())
        })
        .expect("the paste is staged");
    edit(&mut changes, &named("7"), "name", text("c"));
    let held: Vec<usize> = changes.past.iter().map(|snapshot| snapshot.touched.len()).collect();
    assert_eq!(held, [500, 1]);
}

#[test]
fn the_oldest_steps_are_forgotten_first() {
    let mut changes = changes();
    for new in ["b", "c", "d", "e"] {
        edit(&mut changes, &named("1"), "name", text(new));
    }
    changes.forget_oldest(3, 100);
    assert_eq!(changes.past.len(), 3);
    changes.forget_oldest(3, 2);
    assert_eq!(changes.past.len(), 2);
    changes.forget_oldest(3, 0);
    assert_eq!(changes.past.len(), 1);
    changes.undo();
    assert_eq!(cell(&changes, "1"), Some(text("d")));
    assert_eq!(changes.undo(), None);
}
