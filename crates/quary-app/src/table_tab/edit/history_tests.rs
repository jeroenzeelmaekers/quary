use quary_core::changes::CommitError;
use quary_core::error::DbError;

use super::tests::{TAB, answer, at, columns, edit, row, run_of, showing};
use super::*;
use crate::session::TabJob;

fn titles(t: &TableTab) -> [Option<String>; 2] {
    [Walk::Undo, Walk::Redo].map(|walk| t.walk_title(walk))
}

fn value(t: &TableTab, row: usize, column: usize) -> Option<CellValue<'_>> {
    t.changed(row, column).map(|changed| changed.value)
}

/// Commits the edits, and returns the job the server is to answer.
fn sent(t: &mut TableTab) -> u64 {
    match t.start_commit(TAB).expect("there is an edit").as_slice() {
        [TabJob::Apply(apply)] => apply.job,
        _ => panic!("a commit was asked for"),
    }
}

#[test]
fn a_step_is_named_by_what_it_did_and_selects_its_cell() {
    let mut t = showing();
    assert_eq!(titles(&t), [None, None]);
    assert_eq!(t.walk(Walk::Undo), None);
    edit(&mut t, at(0, 1), "grace");
    edit(&mut t, at(1, 2), "7");
    assert_eq!(titles(&t), [Some("Undo Edit of \"total\"".to_owned()), None]);
    assert_eq!(t.walk(Walk::Undo), Some(at(1, 2)));
    assert_eq!(t.ui.selection(), Some(Selection::cell(at(1, 2))));
    assert_eq!(
        t.take_news().as_deref(),
        Some("Undone: Edit of \"total\". It is 5 again.")
    );
    assert_eq!(
        (value(&t, 1, 2), value(&t, 0, 1)),
        (None, Some(CellValue::Text("grace")))
    );
    assert_eq!(
        titles(&t),
        [
            Some("Undo Edit of \"name\"".to_owned()),
            Some("Redo Edit of \"total\"".to_owned())
        ]
    );
    assert_eq!(t.walk(Walk::Redo), Some(at(1, 2)));
    assert_eq!(value(&t, 1, 2), Some(CellValue::Text("7")));
    assert!(!t.can_walk(Walk::Redo));
}

#[test]
fn setting_or_reverting_many_cells_is_one_step() {
    let mut t = showing();
    t.ui.select(Selection::cell(at(0, 1)).extended_to(at(1, 2)));
    t.assign(Assign::Null).expect("the cells take NULL");
    assert_eq!(t.edited_rows(), 2);
    let rows = t.edited_selected();
    t.revert_rows(&rows).expect("nothing holds the edits");
    assert_eq!(titles(&t)[0].as_deref(), Some("Undo Revert Rows"));
    t.walk(Walk::Undo);
    assert_eq!(value(&t, 0, 2), Some(CellValue::Null));
    t.walk(Walk::Undo);
    assert_eq!((t.edited_rows(), titles(&t)[1].as_deref()), (0, Some("Redo Set NULL")));
}

#[test]
fn a_step_on_a_row_of_another_page_says_which_row() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    let job = run_of(&t.go(TAB, 1)).0;
    answer(&mut t, job, columns(&[]), vec![row("3", Some("alan"))]);
    let selected = t.ui.selection();
    assert_eq!(t.walk(Walk::Undo), None);
    assert_eq!((t.edited_rows(), t.ui.selection()), (0, selected));
    let said = "Undone: Edit of \"name\". Its row, id 1, is not among the rows shown.";
    assert_eq!((t.refusal(), t.is_refused()), (Some(said), false));
    assert_eq!(t.take_news().as_deref(), Some(said));
    let job = run_of(&t.go(TAB, 0)).0;
    answer(&mut t, job, columns(&[]), vec![row("2", None), row("1", Some("ada"))]);
    assert_eq!(t.refusal(), None);
    assert_eq!(t.walk(Walk::Redo), Some(at(1, 1)), "the step stays with its row");
}

#[test]
fn a_step_stays_with_its_column_when_the_page_shows_it_elsewhere() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    let job = run_of(&t.refresh(TAB)).0;
    let mut moved = columns(&[]);
    moved.swap(1, 2);
    let mut ada = row("1", Some("ada"));
    ada.swap(1, 2);
    answer(&mut t, job, moved, vec![ada]);
    assert_eq!(t.walk(Walk::Undo), Some(at(0, 2)));
    assert_eq!(t.walk(Walk::Redo), Some(at(0, 2)));
    assert_eq!(
        (value(&t, 0, 1), value(&t, 0, 2)),
        (None, Some(CellValue::Text("grace")))
    );
    t.open_preview().expect("the edit can be written");
    let sql = t.preview_mut().expect("the preview is open").sql.clone();
    assert!(sql.contains("SET \"name\" = 'grace'"), "{sql}");
}

#[test]
fn an_open_editor_has_a_history_of_its_own() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    t.edit_cell(at(1, 1), Begin::Value).expect("the cell can be edited");
    assert!(!t.can_walk(Walk::Undo) && t.walk(Walk::Undo).is_none());
    t.cancel_edit();
    assert!(t.can_walk(Walk::Undo));
}

#[test]
fn a_commit_holds_the_history_and_one_that_is_saved_empties_it() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    edit(&mut t, at(0, 2), "6");
    t.walk(Walk::Undo);
    let job = sent(&mut t);
    assert!(!t.can_walk(Walk::Undo) && !t.can_walk(Walk::Redo));
    assert!(t.walk(Walk::Undo).is_none() && t.edited_rows() == 1);
    let refused = CommitError::Unread(Box::new(DbError::new("refused")));
    t.applied(TAB, job, Err(refused));
    assert!(
        t.can_walk(Walk::Undo) && t.can_walk(Walk::Redo),
        "the edits are still there"
    );
    let job = sent(&mut t);
    t.applied(TAB, job, Ok(()));
    assert_eq!(titles(&t), [None, None]);
}

#[test]
fn nothing_is_undone_while_nobody_knows_how_a_commit_ended() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    sent(&mut t);
    t.let_commit_go();
    assert!(t.is_commit_unconfirmed() && !t.can_walk(Walk::Undo));
    t.discard(TAB);
    assert_eq!(titles(&t), [None, None], "a discard empties the history too");
}

#[test]
fn a_long_column_name_is_cut_short() {
    assert_eq!(edit_of("total"), "Edit of \"total\"");
    assert_eq!(edit_of(&"é".repeat(60)), format!("Edit of \"{}…\"", "é".repeat(40)));
}

#[test]
fn what_the_cell_holds_again_is_said_unless_it_is_long() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    edit(&mut t, at(0, 1), &"g".repeat(41));
    let mut said = |walk| {
        t.walk(walk);
        t.take_news().expect("it is said aloud")
    };
    assert_eq!(said(Walk::Undo), "Undone: Edit of \"name\". It is grace again.");
    assert_eq!(said(Walk::Redo), "Redone: Edit of \"name\"");
}

#[test]
fn a_step_on_many_rows_selects_the_first_that_is_still_shown() {
    let mut t = showing();
    t.ui.select(Selection::cell(at(0, 1)).extended_to(at(1, 1)));
    t.assign(Assign::Empty).expect("the cells take empty text");
    let job = run_of(&t.refresh(TAB)).0;
    answer(&mut t, job, columns(&[]), vec![row("7", None), row("2", None)]);
    assert_eq!(t.walk(Walk::Undo), Some(at(1, 1)));
    assert_eq!(t.take_news().as_deref(), Some("Undone: Set Empty"));
    let job = run_of(&t.go(TAB, 1)).0;
    answer(&mut t, job, columns(&[]), vec![row("8", None)]);
    assert_eq!(t.walk(Walk::Redo), None);
    let said = "Redone: Set Empty. Its 2 rows are not among the rows shown.";
    assert_eq!(t.take_news().as_deref(), Some(said));
}

#[test]
fn nothing_is_said_of_the_rows_shown_while_they_are_read_again() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    let job = run_of(&t.go(TAB, 1)).0;
    answer(&mut t, job, columns(&[]), vec![row("3", None)]);
    run_of(&t.go(TAB, 0));
    assert_eq!(t.walk(Walk::Undo), None);
    assert_eq!(t.take_news().as_deref(), Some("Undone: Edit of \"name\""));
    assert_eq!(t.refusal(), None);
}

#[test]
fn it_says_why_there_is_nothing_to_undo_now() {
    let mut t = showing();
    let why = |t: &TableTab| t.why_not(Walk::Undo);
    assert_eq!(why(&t), Some("Nothing to undo"));
    assert_eq!(t.why_not(Walk::Redo), Some("Nothing to redo"));
    edit(&mut t, at(0, 1), "grace");
    assert_eq!(why(&t), None);
    t.edit_cell(at(1, 1), Begin::Value).expect("the cell can be edited");
    assert_eq!(why(&t), Some("Finish the open edit first"));
    t.cancel_edit();
    sent(&mut t);
    assert_eq!(why(&t), Some("A commit is running"));
    t.let_commit_go();
    assert!(why(&t).is_some_and(|why| why.starts_with("Nobody knows yet")));
}

#[test]
fn a_new_row_that_is_undone_leaves_no_row_of_the_table_selected() {
    let mut t = showing();
    t.add_row().expect("a row can be added");
    assert_eq!(t.walk(Walk::Undo), None);
    assert_eq!((t.edited_rows(), t.ui.selection()), (0, None));
    assert_eq!(t.take_news().as_deref(), Some("Undone: Add Row"));
    assert_eq!(t.refusal(), None, "a row that is nowhere is not missed on this page");
    assert!(t.delete_rows().is_err() && t.edited_rows() == 0);
    assert_eq!(t.walk(Walk::Redo), Some(at(2, 0)));
}

#[test]
fn copies_come_back_selected_and_deleted_rows_are_kept_in_one_step() {
    let mut t = showing();
    t.ui.select(Selection::row(0).extended_to(at(1, 0)));
    t.duplicate_rows().expect("the rows can be copied");
    assert_eq!(titles(&t)[0].as_deref(), Some("Undo Duplicate 2 Rows"));
    assert_eq!((t.walk(Walk::Undo), t.edited_rows()), (None, 0));
    assert_eq!((t.walk(Walk::Redo), t.edited_rows()), (Some(at(2, 0)), 2));
    t.ui.select(Selection::row(0).extended_to(at(3, 0)));
    t.delete_rows().expect("the rows can be deleted");
    assert_eq!((t.staged_counts().deleted, t.staged_counts().inserted), (2, 0));
    assert!(t.walk(Walk::Undo).is_some());
    assert_eq!((t.staged_counts().deleted, t.staged_counts().inserted), (0, 2));
}

#[test]
fn undoing_an_edit_of_a_new_row_says_what_its_cell_holds_again() {
    let mut t = showing();
    t.add_row().expect("a row can be added");
    edit(&mut t, at(2, 1), "grace");
    assert_eq!(t.walk(Walk::Undo), Some(at(2, 1)));
    let said = "Undone: Edit of \"name\". It is DEFAULT again.";
    assert_eq!(t.take_news().as_deref(), Some(said));
    let job = run_of(&t.go(TAB, 1)).0;
    answer(&mut t, job, columns(&[]), vec![row("3", None)]);
    assert_eq!(t.walk(Walk::Redo), Some(at(1, 1)), "new rows are on every page");
}
