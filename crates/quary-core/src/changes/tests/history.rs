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
