//! Committing and discarding rows that were added or deleted.

use quary_core::changes::Change;
use quary_core::grid::Row;
use quary_core::object::ObjectRef;
use quary_core::schema::{ForeignKey, ReferentialAction};

use super::tests::{apply_of, refused};
use super::*;
use crate::table_tab::edit::tests::{TAB, answer, at, columns, edit, row, run_of, showing};

/// The first row deleted and a new one added, sent to the server as the job returned.
fn sent_rows() -> (TableTab, u64) {
    let mut t = showing();
    t.ui.select(Selection::row(0));
    t.delete_rows().expect("the row can be deleted");
    t.add_row().expect("a row can be added");
    edit(&mut t, at(2, 0), "3");
    let job = apply_of(&t.start_commit(TAB).expect("there is something to commit")).job;
    (t, job)
}

#[test]
fn rows_are_neither_added_nor_deleted_while_a_commit_runs() {
    let (mut t, _) = sent_rows();
    t.ui.select(Selection::row(1));
    for changed in [t.add_row(), t.duplicate_rows(), t.delete_rows()] {
        assert_eq!(changed, Err("A commit is running".to_owned()));
    }
    assert_eq!((t.grid.len(), t.edited_rows()), (3, 2));
}

#[test]
fn a_committed_row_is_one_of_the_table_and_the_selection_goes_with_it() {
    let (mut t, job) = sent_rows();
    t.ui.select(Selection::cell(at(2, 1)));
    let jobs = t.applied(TAB, job, Ok(()));
    assert_eq!(t.take_news().as_deref(), Some("Committed: 1 row added, 1 deleted"));
    assert_eq!(
        (t.edited_rows(), t.grid.len()),
        (0, 2),
        "the deleted row is gone at once"
    );
    assert_eq!((t.row_mark(1), t.grid.value(1, 0)), (None, Some("3")));
    assert_eq!(t.ui.selection().map(|s| s.active()), Some(at(1, 1)));
    let rows = vec![row("2", None), row("3", None)];
    answer(&mut t, run_of(&jobs).0, columns(&[]), rows);
    assert_eq!(t.grid.len(), 2);
    assert_eq!(t.ui.selection().map(|s| s.active()), Some(at(1, 1)));
}

#[test]
fn a_refused_new_row_is_named_and_marked() {
    let (mut t, job) = sent_rows();
    t.applied(TAB, job, refused(1, DbError::new("duplicate key value")));
    assert!(t.is_failed_row(2) && !t.is_failed_row(0));
    let line = t.commit_line().expect("the tab says why");
    assert!(line.starts_with("Nothing was committed. new row"), "{line}");
}

/// The first row deleted and the second edited, whose commit missed the deleted one or the edited one,
/// which now `holds` that.
fn missed(is_deletion: bool, holds: Option<Row>) -> TableTab {
    let mut t = showing();
    t.ui.select(Selection::row(0));
    t.delete_rows().expect("the row can be deleted");
    edit(&mut t, at(1, 1), "grace");
    let jobs = t.start_commit(TAB).expect("there is something to commit");
    let apply = apply_of(&jobs);
    let mut statements = apply.commit.statements.iter();
    let index = statements.position(|s| matches!(s.change, Change::Delete(_)) == is_deletion);
    let index = index.expect("there is one of each");
    let error = ApplyError::WrongRowCount {
        index,
        change: apply.commit.statements[index].change.clone(),
        rows: 0,
        expected: 1,
    };
    let jobs = t.applied(TAB, apply.job, Err(CommitError::Failed(error)));
    let [TabJob::Look(look)] = jobs.as_slice() else {
        panic!("the row is read again")
    };
    t.looked(look.job, Ok(holds));
    t
}

#[test]
fn a_missed_row_is_explained_by_whether_it_was_deleted_or_edited() {
    let changed = missed(true, Some(row("1", Some("alan"))));
    let gone = missed(true, None);
    let edit_beside_a_deletion = missed(false, Some(row("2", None)));
    let only_deletion = missed(true, Some(row("1", Some("ada"))));
    for (t, says) in [
        (&changed, "Keep My Edit deletes the row all the same"),
        (&gone, "nothing left to delete"),
        (&edit_beside_a_deletion, "take the deletions back"),
    ] {
        let line = t.commit_line().expect("the tab says why");
        assert!(line.contains(says), "{line}");
    }
    let line = only_deletion.commit_line().expect("the tab says why");
    assert!(!line.contains("take the deletions back"), "{line}");
}

#[test]
fn discarding_takes_new_rows_away_and_keeps_deleted_ones() {
    let mut t = showing();
    t.ui.select(Selection::row(0));
    t.delete_rows().expect("the row can be deleted");
    t.add_row().expect("a row can be added");
    assert!(t.discard(TAB).is_empty());
    assert_eq!((t.grid.len(), t.edited_rows()), (2, 0));
    assert_eq!((t.row_mark(0), t.row_mark(1)), (None, None));
    assert_eq!(t.ui.selection(), None, "the row that was selected is gone");
}

#[test]
fn the_kinds_of_edits_are_counted_and_named() {
    let label = |inserted, deleted, updated| {
        changes_label(Counts {
            updated,
            inserted,
            deleted,
        })
    };
    assert_eq!(label(1, 2, 3), "1 row added, 2 deleted, 3 changed");
    assert_eq!(label(0, 1_200, 0), "1,200 rows deleted");
    assert_eq!(label(0, 1, 2), "1 row deleted, 2 changed");
}

#[test]
fn deletions_that_reach_other_tables_say_so_until_they_are_committed() {
    let mut t = showing();
    if let Some(structure) = &mut t.structure {
        structure.referenced_by = vec![ForeignKey {
            name: "lines_item_fkey".to_owned(),
            table: ObjectRef::new(Some("public"), "lines"),
            columns: vec!["item".to_owned()],
            referenced_table: t.object.clone(),
            referenced_columns: vec!["id".to_owned()],
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::Cascade,
        }];
    }
    let also = "Deleting can also delete rows of lines, and can go further from there.";
    edit(&mut t, at(1, 1), "grace");
    assert_eq!(t.deletes_also(), None);
    t.ui.select(Selection::row(0));
    let said = t.delete_rows().expect("the row can be deleted");
    assert_eq!(said, format!("1 row deleted, not committed. {also}"));
    assert_eq!(t.refusal(), Some(also));
    let rows = t.edited_selected();
    t.revert_rows(&rows).expect("the deletion can be taken back");
    assert_eq!((t.refusal(), t.deletes_also()), (None, None));
    t.delete_rows().expect("the row can be deleted");
    let job = apply_of(&t.start_commit(TAB).expect("there is something to commit")).job;
    t.applied(TAB, job, Ok(()));
    let said = format!("Committed: 1 row deleted, 1 changed. {also}");
    assert_eq!(t.take_news(), Some(said));
}
