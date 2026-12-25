use quary_core::object::ObjectKind;
use quary_core::selection::Area;
use quary_pg::PgDialect;

use super::*;
use crate::table_tab::edit::tests::{TAB, answer, at, columns, described, row, run_of, showing};
use crate::table_tab::edit::{Walk, scenes};

fn paste(t: &mut TableTab, from: Selection, text: &str) -> Result<Option<String>, String> {
    t.ui.select(from);
    let target = t.paste_target()?;
    t.paste(target, Reading::of(text, false))
}

fn cells(t: &TableTab, rows: Range<usize>, column: usize) -> Vec<Option<String>> {
    rows.map(|row| t.cell(row, column).value().text().map(str::to_owned))
        .collect()
}

fn texts(values: &[&str]) -> Vec<Option<String>> {
    values.iter().map(|value| Some((*value).to_owned())).collect()
}

fn faults(t: &TableTab) -> &[String] {
    match &t.edits.paste {
        Some(Sheet::Refused(faults)) => &faults.listed,
        _ => panic!("a sheet lists what is wrong"),
    }
}

/// The only page of a table with one row.
fn one_row() -> TableTab {
    let (mut t, jobs) = described(ObjectKind::Table, &PgDialect, true);
    answer(&mut t, run_of(&jobs).0, columns(&[]), vec![row("1", Some("ada"))]);
    t
}

#[test]
fn a_single_value_fills_the_selection_in_one_step() {
    let mut t = showing();
    let both = Selection::cell(at(0, 1)).extended_to(at(1, 1));
    let said = paste(&mut t, both, "grace\n");
    assert_eq!(said, Ok(Some("2 cells pasted, not committed".to_owned())));
    assert_eq!(cells(&t, 0..2, 1), texts(&["grace", "grace"]));
    assert_eq!(t.ui.selection(), Some(both));
    let staged = t.edits.staged_mut().expect("the table can be edited");
    assert!(staged.undo().is_some());
    assert!(staged.is_empty(), "one step takes all of it back");
}

#[test]
fn a_block_starts_at_the_first_selected_cell_and_says_what_empty_values_became() {
    let mut t = showing();
    let said = paste(&mut t, Selection::cell(at(0, 1)), "\t7\nalan\t\n");
    let empties = "Empty values became empty text in \"name\" and NULL in \"total\".";
    assert_eq!(said, Ok(Some(format!("4 cells pasted, not committed. {empties}"))));
    assert_eq!(t.refusal(), Some(empties));
    assert!(!t.is_refused(), "it went as asked");
    assert_eq!(cells(&t, 0..2, 1), texts(&["", "alan"]));
    assert_eq!(cells(&t, 0..2, 2), [Some("7".to_owned()), None]);
    let area = Area {
        rows: 0..2,
        columns: 1..3,
    };
    assert_eq!(t.ui.area(&t.grid), Some(area));
}

#[test]
fn a_paste_with_a_fault_stages_nothing_and_lists_the_first_ones() {
    let mut t = showing();
    t.ui.select(Selection::row(1));
    t.delete_rows().expect("the row can be deleted");
    let said = paste(&mut t, Selection::cell(at(0, 0)), "\tgrace\n2\talan\n");
    assert_eq!(said, Err("Nothing was pasted: 2 problems".to_owned()));
    let Some(Sheet::Refused(faults)) = &t.edits.paste else {
        panic!("a sheet lists them");
    };
    assert_eq!(
        faults.listed,
        [
            "Pasted row 2: the row of the table is marked for deletion",
            "Pasted row 1: \"id\" cannot be empty",
        ]
    );
    assert_eq!((t.staged_counts().updated, t.has_sheet()), (0, true));
}

#[test]
fn a_long_list_of_faults_is_cut_short_but_counted() {
    let mut t = showing();
    assert!(paste(&mut t, Selection::cell(at(0, 0)), &"\tx\n".repeat(20)).is_err());
    match &t.edits.paste {
        Some(Sheet::Refused(faults)) => assert_eq!((faults.count, faults.listed.len()), (20, LISTED)),
        _ => panic!("a sheet lists them"),
    }
}

#[test]
fn columns_that_do_not_fit_or_cannot_be_edited_refuse_all_of_it() {
    let mut t = showing();
    for (column, text, why) in [
        (3, "1\t2\t3", "the text has 3 columns and only 2 fit from \"serial\" on"),
        (2, "1\t2", "in \"serial\""),
        (4, "x", "in \"plan\""),
    ] {
        let refused = paste(&mut t, Selection::cell(at(0, column)), text).expect_err("it is refused");
        assert!(refused.contains(why), "{refused}");
        assert_eq!((t.edited_rows(), t.refusal()), (0, Some(refused.as_str())));
    }
    let nothing = paste(&mut t, Selection::cell(at(0, 1)), "").expect_err("there is no text");
    assert!(nothing.contains("no text on the clipboard"), "{nothing}");
}

#[test]
fn rows_past_the_end_of_the_table_become_new_ones() {
    let mut t = one_row();
    let said = paste(&mut t, Selection::cell(at(0, 1)), "grace\nalan\nedsger\n");
    let expected = "3 cells pasted, not committed, 2 new rows added";
    assert_eq!(said, Ok(Some(expected.to_owned())));
    assert_eq!(cells(&t, 0..3, 1), texts(&["grace", "alan", "edsger"]));
    let counts = t.staged_counts();
    assert_eq!((counts.updated, counts.inserted), (1, 2));
    let said = paste(&mut t, Selection::cell(at(2, 1)), "barbara\nfrances\n");
    assert!(matches!(said, Ok(Some(_))), "a few rows are added without asking");
    assert_eq!(cells(&t, 1..4, 1), texts(&["alan", "barbara", "frances"]));
    let many = "x\n".repeat(ADDED_UNASKED + 2);
    let said = paste(&mut t, Selection::cell(at(3, 1)), &many);
    assert_eq!((said, t.has_sheet()), (Ok(None), true), "also after a new row it asks");
}

#[test]
fn a_paste_past_the_page_or_with_many_new_rows_asks_first() {
    let mut t = one_row();
    let many = "x\n".repeat(ADDED_UNASKED + 2);
    assert_eq!(paste(&mut t, Selection::cell(at(0, 1)), &many), Ok(None));
    assert_eq!((t.edited_rows(), t.has_sheet()), (0, true));
    assert!(matches!(t.confirm_paste(), Some(Ok(_))));
    assert_eq!((t.staged_counts().inserted, t.has_sheet()), (ADDED_UNASKED + 1, false));
    let mut t = showing();
    assert!(t.can_go_next(), "the page is full");
    assert_eq!(paste(&mut t, Selection::cell(at(1, 1)), "a\nb\n"), Ok(None));
    t.close_paste();
    assert_eq!((t.edited_rows(), t.confirm_paste()), (0, None));
}

#[test]
fn a_paste_does_not_go_to_another_page_than_it_was_asked_for() {
    let mut t = showing();
    let read_again = |t: &mut TableTab| {
        let job = run_of(&t.refresh(TAB)).0;
        answer(t, job, columns(&[]), vec![row("2", None), row("1", Some("ada"))]);
    };
    assert_eq!(paste(&mut t, Selection::cell(at(1, 1)), "a\nb\n"), Ok(None));
    read_again(&mut t);
    assert!(!t.has_sheet());
    assert_eq!(t.refusal(), Some("The page was read again, so nothing was pasted."));
    t.ui.select(Selection::cell(at(0, 1)));
    let target = t.paste_target().expect("a cell is selected");
    read_again(&mut t);
    assert_eq!(t.paste(target, Reading::of("a", false)), Err(PAGE_CHANGED.to_owned()));
    assert_eq!(t.edited_rows(), 0);
}

#[test]
fn lines_with_commas_are_a_column_or_csv_as_the_user_says() {
    let copied = "Smith, 12\nDoe, 7\n";
    for (split, names, totals) in [
        (Split::Lines, ["Smith, 12", "Doe, 7"], None),
        (Split::Csv, ["Smith", "Doe"], Some([" 12", " 7"])),
    ] {
        let mut t = showing();
        assert_eq!(paste(&mut t, Selection::cell(at(0, 1)), copied), Ok(None));
        assert_eq!((t.edited_rows(), t.has_sheet()), (0, true));
        assert!(matches!(t.split_paste(split), Some(Ok(Some(_)))));
        assert_eq!((cells(&t, 0..2, 1), t.has_sheet()), (texts(&names), false));
        assert_eq!(t.staged_counts().updated, 2);
        if let Some(totals) = totals {
            assert_eq!(cells(&t, 0..2, 2), texts(&totals));
        }
    }
}

#[test]
fn lines_with_commas_are_a_column_where_no_other_can_take_them() {
    let mut t = showing();
    let said = paste(&mut t, Selection::cell(at(0, 2)), "1,5\n2,5\n");
    assert_eq!(
        said,
        Err("Nothing was pasted: 2 problems".to_owned()),
        "it does not ask"
    );
    assert_eq!(
        faults(&t),
        [
            "Pasted row 1: \"total\" cannot hold \"1,5\": This is not a whole number",
            "Pasted row 2: \"total\" cannot hold \"2,5\": This is not a whole number",
        ]
    );
}

#[test]
fn a_value_the_server_would_refuse_is_a_fault_like_a_typed_one() {
    let mut t = scenes::accounts(TAB, &PgDialect).expect("the page is there");
    for (column, text, says) in [
        (scenes::ACTIVE, "maybe", "This is not a boolean"),
        (scenes::OPENED_ON, "2026-02-30", "The calendar has no such day"),
        (scenes::PLAN, "gold", "it is not in the list as it was read"),
    ] {
        assert!(paste(&mut t, Selection::cell(at(0, column)), text).is_err(), "{text}");
        let listed = faults(&t);
        assert!(listed.len() == 1 && listed[0].contains(says), "{listed:?}");
        assert_eq!(t.edited_rows(), 0);
        t.close_paste();
    }
    let labels = t
        .structure
        .as_ref()
        .map(|s| s.columns[scenes::PLAN].enum_values.clone());
    let label = labels
        .and_then(|labels| labels.first().cloned())
        .expect("the enum has values");
    for (column, text) in [(scenes::ACTIVE, "yes"), (scenes::PLAN, label.as_str())] {
        let said = paste(&mut t, Selection::cell(at(1, column)), text);
        assert!(matches!(said, Ok(Some(_))), "{said:?}");
        assert_eq!(cells(&t, 1..2, column), texts(&[text]));
    }
}

#[test]
fn a_fault_shows_the_start_of_a_long_value() {
    assert_eq!(quoted("one\ntwo"), "\"one two\"");
    assert_eq!(quoted(&"é".repeat(QUOTED)), format!("\"{}\"", "é".repeat(QUOTED)));
    assert_eq!(quoted(&"é".repeat(QUOTED + 1)), format!("\"{}…\"", "é".repeat(QUOTED)));
}

#[test]
fn more_than_two_columns_or_a_fault_are_asked_about_where_no_other_column_can_take_them() {
    for copied in ["1,5,a\n2,5,b\n", "1,\"a\nb\n"] {
        let mut t = showing();
        assert_eq!(paste(&mut t, Selection::cell(at(0, 2)), copied), Ok(None), "{copied:?}");
        assert_eq!((t.edited_rows(), t.has_sheet()), (0, true));
    }
}

#[test]
fn undoing_a_paste_takes_its_new_rows_along() {
    let mut t = one_row();
    assert!(paste(&mut t, Selection::cell(at(0, 1)), "grace\nalan\n").is_ok());
    assert_eq!(t.walk_title(Walk::Undo).as_deref(), Some("Undo Paste"));
    assert_eq!(t.walk(Walk::Undo), Some(at(0, 1)));
    assert_eq!((t.edited_rows(), t.grid.len()), (0, 1));
    t.walk(Walk::Redo);
    assert_eq!(cells(&t, 0..2, 1), texts(&["grace", "alan"]));
}

#[test]
fn csv_with_a_fault_is_staged_only_as_a_column_and_when_the_user_says_so() {
    let mut t = showing();
    let copied = "a,b\n1,2\n3\n";
    assert_eq!(paste(&mut t, Selection::cell(at(0, 1)), copied), Ok(None));
    let Some(Sheet::Splitting(commas)) = &t.edits.paste else {
        panic!("a sheet says what is wrong");
    };
    let fault = commas.csv.as_ref().expect_err("the last row is short");
    assert!(fault.to_string().contains("Row 3 of the pasted text has 1 value"));
    t.close_paste();
    assert_eq!((t.edited_rows(), t.split_paste(Split::Lines)), (0, None));
}

#[test]
fn one_value_in_more_cells_than_a_paste_takes_is_refused_before_it_is_copied() {
    let mut t = showing();
    let long = "x".repeat(quary_core::pasted::MAX_BYTES / 2 + 1);
    let both = Selection::cell(at(0, 1)).extended_to(at(1, 1));
    let refused = paste(&mut t, both, &long).expect_err("it is too much");
    assert!(refused.contains("One value in all the selected cells"), "{refused}");
    assert_eq!(t.edited_rows(), 0);
    assert!(paste(&mut t, Selection::cell(at(0, 1)), &long).is_ok());
}
