use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{Event, Finish};
use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{Identity, Key};
use quary_core::selection::{Area, GridSize};
use quary_core::type_class::TypeClass;
use quary_pg::PgDialect;

use super::large::MAX_BYTES as LARGEST;
use super::*;
use crate::session::{RunUpdate, TabJob};
use crate::workspace::TabId;

pub(in crate::table_tab) const TAB: TabId = TabId(3);

const COLUMNS: [(&str, &str, TypeClass); 5] = [
    ("id", "int4", TypeClass::Number),
    ("name", "text", TypeClass::Text),
    ("total", "int4", TypeClass::Number),
    ("serial", "int4", TypeClass::Number),
    ("plan", "pg_node_tree", TypeClass::Other),
];

fn structure(keyed: bool) -> TableStructure {
    TableStructure {
        columns: COLUMNS
            .iter()
            .map(|&(name, ty, class)| ColumnInfo {
                name: name.to_owned(),
                type_name: ty.to_owned(),
                type_class: class,
                base_type: None,
                has_equality: true,
                orderable: true,
                ties_differ: false,
                nullable: name != "id",
                default: None,
                identity: (name == "serial").then_some(Identity::Always),
                generated: None,
                comment: None,
                enum_values: Vec::new(),
            })
            .collect(),
        primary_key: keyed.then(|| Key {
            name: "items_pkey".into(),
            columns: vec!["id".into()],
        }),
        ..TableStructure::default()
    }
}

pub(in crate::table_tab) fn row(id: &str, name: Option<&str>) -> Row {
    let text = |value: Option<&str>| value.map(Box::from);
    Box::from([text(Some(id)), text(name), text(Some("5")), text(Some("1")), None])
}

pub(in crate::table_tab) fn run_of(jobs: &[TabJob]) -> (u64, &str) {
    match jobs.first() {
        Some(TabJob::Run(run)) => (run.job, &run.sql),
        _ => panic!("a page was asked for"),
    }
}

/// Answers the page asked for as `job` with `rows` in `columns`.
pub(in crate::table_tab) fn answer(t: &mut TableTab, job: u64, columns: Vec<Column>, rows: Vec<Row>) {
    for event in [
        Event::Begin(columns),
        Event::Rows(rows),
        Event::Finished(Finish::Done(std::time::Duration::ZERO)),
    ] {
        t.apply(TAB, job, RunUpdate::Event(event));
    }
    t.apply(TAB, job, RunUpdate::Ended(Ok(())));
}

pub(in crate::table_tab) fn columns(extra: &[&str]) -> Vec<Column> {
    let own = COLUMNS.iter().map(|&(name, ty, class)| (name, ty, class));
    own.chain(extra.iter().map(|&name| (name, "tid", TypeClass::Other)))
        .enumerate()
        .map(|(i, (name, ty, class))| Column::new(i, name, ty, class))
        .collect()
}

fn page(t: &mut TableTab, job: u64, rows: Vec<Row>) {
    answer(t, job, columns(&[]), rows);
}

/// A table tab whose structure was read, with the job for its first page.
pub(in crate::table_tab) fn described(
    kind: ObjectKind,
    dialect: &'static dyn Dialect,
    keyed: bool,
) -> (TableTab, Vec<TabJob>) {
    let mut t = TableTab::new(kind, ObjectRef::new(Some("public"), "items"), dialect, 2);
    let jobs = t.open(TAB);
    let Some(TabJob::Structure(asked)) = jobs.first() else {
        panic!("the structure was asked for");
    };
    let jobs = t.described(TAB, asked.job, Ok(structure(keyed)));
    (t, jobs)
}

/// A table with a primary key, showing the rows `1` named `ada` and `2` without a name.
pub(in crate::table_tab) fn showing() -> TableTab {
    let (mut t, jobs) = described(ObjectKind::Table, &PgDialect, true);
    page(&mut t, run_of(&jobs).0, vec![row("1", Some("ada")), row("2", None)]);
    t
}

pub(in crate::table_tab) fn at(row: usize, column: usize) -> CellAt {
    CellAt::new(row, column)
}

/// Types `text` over the cell and presses Return.
pub(in crate::table_tab) fn edit(t: &mut TableTab, cell: CellAt, text: &str) {
    t.edit_cell(cell, Begin::Typed(text.to_owned()))
        .expect("the cell can be edited");
    assert_eq!(t.finish_edit(Then::Down), Ok(true));
}

fn assign(t: &mut TableTab, cell: CellAt, what: Assign) -> Result<(), String> {
    t.ui.select(Selection::cell(cell));
    t.assign(what)
}

fn value(t: &TableTab, row: usize, column: usize) -> Option<CellValue<'_>> {
    t.changed(row, column).map(|changed| changed.value)
}

#[test]
fn an_edit_is_staged_and_shown_over_the_value_that_was_read() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    assert_eq!(
        t.changed(0, 1),
        Some(Changed {
            value: CellValue::Text("grace"),
            was: CellValue::Text("ada"),
        })
    );
    assert_eq!(t.grid.value(0, 1), Some("ada"));
    assert_eq!((t.edited_rows(), t.changed(1, 1)), (1, None));
    assert_eq!(t.ui.selection(), Some(Selection::cell(at(1, 1))));
    assert!(t.holds_edits() && t.editing().is_none());
}

#[test]
fn an_edit_stays_with_its_row_when_pages_come_and_go() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    let job = run_of(&t.go(TAB, 1)).0;
    page(&mut t, job, vec![row("3", Some("alan")), row("4", None)]);
    assert_eq!((t.edited_rows(), t.changed(0, 1)), (1, None));
    let job = run_of(&t.go(TAB, 0)).0;
    page(&mut t, job, vec![row("9", Some("new")), row("1", Some("ada"))]);
    assert_eq!(t.changed(0, 1), None);
    assert_eq!(value(&t, 1, 1), Some(CellValue::Text("grace")));
}

#[test]
fn a_page_read_again_leaves_the_editor_open_and_moves_it_with_its_row() {
    let mut t = showing();
    let job = run_of(&t.refresh(TAB)).0;
    t.edit_cell(at(0, 1), Begin::Typed("gra".into()))
        .expect("the cell can be edited");
    page(&mut t, job, vec![row("2", None), row("1", Some("ada"))]);
    let open = t.editing().map(|(cell, field)| (cell, field.text.text.as_str()));
    assert_eq!(open, Some((at(1, 1), "gra")));
    assert_eq!(t.ui.selection(), Some(Selection::cell(at(1, 1))));
    assert_eq!((t.edited_rows(), t.refusal()), (0, None), "half a value is not staged");
    assert_eq!([0, 1].map(|i| t.row_key(i)), [1, 0], "its row keeps the key it had");
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!((value(&t, 0, 1), value(&t, 1, 1)), (None, Some(CellValue::Text("gra"))));
    assert_eq!([0, 1].map(|i| t.row_key(i)), [0, 1]);
}

#[test]
fn an_editor_whose_row_is_gone_settles_as_one_whole_and_says_so() {
    let mut t = showing();
    let job = run_of(&t.refresh(TAB)).0;
    t.edit_cell(at(0, 1), Begin::Typed("grace".into()))
        .expect("the cell can be edited");
    page(&mut t, job, vec![row("2", None)]);
    assert!(t.editing().is_none() && t.ui.selection().is_none());
    assert_eq!((t.edited_rows(), value(&t, 0, 1)), (1, None));
    assert_eq!(
        t.refusal(),
        Some("The row you were editing is no longer on this page. Its edit is kept.")
    );
    let job = run_of(&t.refresh(TAB)).0;
    assert_eq!(t.refusal(), None);
    page(&mut t, job, vec![row("1", Some("ada"))]);
    assert_eq!(value(&t, 0, 1), Some(CellValue::Text("grace")));
}

#[test]
fn asking_for_another_page_settles_the_editor_and_opens_none_until_it_is_there() {
    let mut t = showing();
    t.edit_cell(at(0, 1), Begin::Typed("grace".into()))
        .expect("the cell can be edited");
    let job = run_of(&t.go(TAB, 1)).0;
    assert!(t.editing().is_none());
    assert_eq!(value(&t, 0, 1), Some(CellValue::Text("grace")));
    let refused = t.edit_cell(at(0, 1), Begin::Typed("d".into()));
    assert_eq!(refused, Err("Another page is loading".to_owned()));
    page(&mut t, job, vec![row("3", None)]);
    assert_eq!(t.refusal(), None);
    t.edit_cell(at(0, 1), Begin::Value).expect("the cell can be edited");
}

#[test]
fn an_emptied_number_is_refused_and_keeps_the_editor_open() {
    let mut t = showing();
    let empty = |t: &mut TableTab| {
        t.edit_cell(at(0, 2), Begin::Value).expect("the cell can be edited");
        *t.editor_mut().expect("the editor is open") = TextEdit::new("");
    };
    empty(&mut t);
    let why = "A number cannot be empty. Use Set NULL.";
    assert_eq!(t.finish_edit(Then::Down), Err(why.to_owned()));
    assert_eq!(t.settle_edit(), Err(why.to_owned()));
    assert!(t.edit_cell(at(1, 1), Begin::Value).is_err(), "it is not left behind");
    assert_eq!(t.editing().map(|(cell, _)| cell), Some(at(0, 2)));
    assert_eq!((t.edited_rows(), t.refusal()), (0, Some(why)));
    *t.editor_mut().expect("the editor is open") = TextEdit::new("7");
    assert_eq!(t.refusal(), None, "the text is no longer empty");
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, 0, 2), Some(CellValue::Text("7")));
    empty(&mut t);
    t.go(TAB, 1);
    assert_eq!(value(&t, 0, 2), Some(CellValue::Text("7")));
    assert_eq!(
        t.refusal(),
        Some("A number cannot be empty. Use Set NULL. The edit was dropped.")
    );
}

#[test]
fn an_emptied_number_can_be_set_to_null_or_left() {
    let mut t = showing();
    let emptied = |t: &mut TableTab, row: usize| {
        t.edit_cell(at(row, 2), Begin::Value).expect("the cell can be edited");
        *t.editor_mut().expect("the editor is open") = TextEdit::new("");
        assert!(t.finish_edit(Then::Down).is_err());
    };
    emptied(&mut t, 0);
    assert_eq!(t.assign(Assign::Null), Ok(()));
    emptied(&mut t, 1);
    t.cancel_edit();
    assert!(t.editing().is_none() && t.refusal().is_none());
    assert_eq!((value(&t, 0, 2), value(&t, 1, 2)), (Some(CellValue::Null), None));
}

#[test]
fn a_page_that_fails_closes_the_editor_and_says_what_became_of_its_text() {
    let failed = |typed: &str| {
        let mut t = showing();
        let job = run_of(&t.refresh(TAB)).0;
        t.edit_cell(at(0, 2), Begin::Value).expect("the cell can be edited");
        *t.editor_mut().expect("the editor is open") = TextEdit::new(typed);
        t.apply(TAB, job, RunUpdate::Ended(Err(DbError::new("connection closed"))));
        assert!(t.editing().is_none());
        (t.edited_rows(), t.refusal().map(str::to_owned), t.take_news())
    };
    let said = |what: &str| Some(what.to_owned());
    let kept = said("The page could not be read. The edit is kept as far as it was typed.");
    assert_eq!(failed("7"), (1, kept.clone(), kept));
    let dropped = said("The page could not be read. A number cannot be empty. Use Set NULL. The edit was dropped.");
    assert_eq!(failed(""), (0, dropped.clone(), dropped));
    assert_eq!(failed("5"), (0, None, None));
}

#[test]
fn what_became_of_an_edit_left_behind_is_not_replaced_by_the_next_refusal() {
    let mut t = showing();
    t.edit_cell(at(0, 2), Begin::Value).expect("the cell can be edited");
    *t.editor_mut().expect("the editor is open") = TextEdit::new("");
    t.go(TAB, 1);
    let dropped = "A number cannot be empty. Use Set NULL. The edit was dropped.";
    assert_eq!(t.take_news().as_deref(), Some(dropped));
    assert!(t.edit_cell(at(0, 1), Begin::Typed("d".into())).is_err());
    assert_eq!(t.refusal(), Some(dropped));
    assert_eq!(t.take_news(), None, "it is said once");
}

#[test]
fn setting_another_cell_does_not_drop_a_refused_text() {
    let mut t = showing();
    t.edit_cell(at(0, 2), Begin::Value).expect("the cell can be edited");
    *t.editor_mut().expect("the editor is open") = TextEdit::new("");
    let why = "A number cannot be empty. Use Set NULL.";
    assert_eq!(assign(&mut t, at(1, 1), Assign::Empty), Err(why.to_owned()));
    assert_eq!(t.editing().map(|(cell, _)| cell), Some(at(0, 2)));
    assert_eq!((t.edited_rows(), t.refused_at()), (0, Some(at(0, 2))));
}

#[test]
fn a_domain_takes_empty_text_only_when_the_type_behind_it_does() {
    let mut t = showing();
    let name = t.structure.as_mut().and_then(|s| s.columns.get_mut(1));
    name.expect("the table has the column").type_name = "public.host".to_owned();
    for (behind, takes) in [("text", true), ("inet", false)] {
        let mut read = columns(&[]);
        (read[1].class, read[1].ty) = (TypeClass::Other, behind.to_owned());
        let job = run_of(&t.refresh(TAB)).0;
        answer(&mut t, job, read, vec![row("1", Some("ada"))]);
        assert_eq!(assign(&mut t, at(0, 1), Assign::Empty).is_ok(), takes, "{behind}");
    }
}

#[test]
fn text_left_as_it_was_is_no_edit() {
    let mut t = showing();
    for (cell, typed) in [(at(0, 1), "ada"), (at(1, 1), "")] {
        t.edit_cell(cell, Begin::Value).expect("the cell can be edited");
        assert_eq!(t.editor_mut().map(|edit| edit.text.clone()).as_deref(), Some(typed));
        assert!(!t.holds_edits());
        assert_eq!(t.finish_edit(Then::Right), Ok(true));
        edit(&mut t, cell, typed);
    }
    assert_eq!(t.edited_rows(), 0);
}

#[test]
fn typing_the_value_that_was_read_takes_the_edit_back() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    edit(&mut t, at(0, 1), "ada");
    assert_eq!((t.edited_rows(), t.holds_edits()), (0, false));
}

#[test]
fn null_empty_text_and_a_default_are_told_apart() {
    let mut t = showing();
    assert_eq!(assign(&mut t, at(0, 1), Assign::Null), Ok(()));
    assert_eq!(value(&t, 0, 1), Some(CellValue::Null));
    t.edit_cell(at(0, 1), Begin::Value).expect("the cell can be edited");
    assert_eq!(t.editing().map(|(_, field)| field.word), Some("NULL"));
    assert_eq!(assign(&mut t, at(0, 1), Assign::Empty), Ok(()));
    assert!(t.editing().is_none(), "a command closes the editor");
    assert_eq!(value(&t, 0, 1), Some(CellValue::Text("")));
    assert_eq!(assign(&mut t, at(0, 1), Assign::Default), Ok(()));
    assert_eq!(value(&t, 0, 1), Some(CellValue::Default));
    edit(&mut t, at(1, 1), "NULL");
    assert_eq!(value(&t, 1, 1), Some(CellValue::Text("NULL")));
}

#[test]
fn clearing_a_text_makes_it_empty_and_not_null() {
    let mut t = showing();
    t.edit_cell(at(0, 1), Begin::Value).expect("the cell can be edited");
    *t.editor_mut().expect("the editor is open") = TextEdit::new("");
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, 0, 1), Some(CellValue::Text("")));
}

#[test]
fn reverting_takes_back_only_the_selected_cells() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    edit(&mut t, at(0, 2), "7");
    t.ui.select(Selection::cell(at(1, 1)));
    assert!(!t.has_edit_selected());
    t.ui.select(Selection::cell(at(0, 3)).extended_to(at(1, 4)));
    assert!(!t.has_edit_selected(), "the row has edits, the columns do not");
    t.ui.select(Selection::cell(at(0, 1)));
    assert!(t.has_edit_selected());
    assert_eq!(t.assign(Assign::Read), Ok(()));
    assert_eq!((value(&t, 0, 1), value(&t, 0, 2)), (None, Some(CellValue::Text("7"))));
}

#[test]
fn a_command_sets_every_selected_cell_or_none() {
    let mut t = showing();
    t.ui.select(Selection::cell(at(0, 1)).extended_to(at(1, 2)));
    assert_eq!(t.assign(Assign::Null), Ok(()));
    assert_eq!(t.edited_rows(), 2);
    assert_eq!(value(&t, 1, 1), None, "it was NULL already");
    assert_eq!(value(&t, 1, 2), Some(CellValue::Null));
    let mut t = showing();
    t.ui.select(Selection::cell(at(0, 1)).extended_to(at(1, 3)));
    let why = t
        .assign(Assign::Default)
        .expect_err("one column is the server's to number");
    assert!(why.contains("\"serial\" is always numbered by the server"), "{why}");
    assert_eq!((t.edited_rows(), t.refusal()), (0, Some(why.as_str())));
}

#[test]
fn a_value_the_column_cannot_have_is_refused() {
    let mut t = showing();
    assert_eq!(
        assign(&mut t, at(0, 0), Assign::Null),
        Err("\"id\" cannot be NULL".into())
    );
    assert_eq!(
        assign(&mut t, at(0, 2), Assign::Empty),
        Err("\"total\" cannot be empty text".into())
    );
    assert_eq!(t.edited_rows(), 0);
}

#[test]
fn what_cannot_be_edited_says_why_until_another_cell_is_chosen() {
    let mut t = showing();
    for (cell, reason) in [
        (at(0, 3), "always numbered by the server"),
        (at(0, 4), "does not take a pg_node_tree as text"),
    ] {
        let why = t.edit_cell(cell, Begin::Value).expect_err("the cell cannot be edited");
        assert!(why.contains(reason), "{why}");
        assert_eq!(t.refusal(), Some(why.as_str()));
        t.ui.select(Selection::cell(at(0, 1)));
        assert_eq!(t.refusal(), None);
    }
    assert!(t.editing().is_none() && !t.holds_edits());
}

#[test]
fn a_value_too_large_for_the_larger_editor_is_not_opened() {
    let (mut t, jobs) = described(ObjectKind::Table, &PgDialect, true);
    let large = "x".repeat(LARGEST + 1);
    page(&mut t, run_of(&jobs).0, vec![row("1", Some(&large))]);
    let why = t.edit_cell(at(0, 1), Begin::Value).expect_err("the value is too large");
    assert_eq!(why, "The value is too large to edit here: 257 KB");
}

#[test]
fn a_table_whose_rows_nothing_tells_apart_is_read_only() {
    for (kind, dialect, reason) in [
        (ObjectKind::Table, &AnsiDialect as &dyn Dialect, "no primary key"),
        (ObjectKind::View, &PgDialect as &dyn Dialect, "a view has no key"),
    ] {
        let (mut t, jobs) = described(kind, dialect, false);
        page(&mut t, run_of(&jobs).0, vec![row("1", Some("ada"))]);
        assert!(!t.is_editable());
        let why = t.edit_cell(at(0, 1), Begin::Value).expect_err("the rows are read-only");
        assert!(why.starts_with("Read-only: ") && why.contains(reason), "{why}");
        assert_eq!(assign(&mut t, at(0, 1), Assign::Null), Err(why));
    }
}

#[test]
fn a_table_without_a_key_selects_what_addresses_its_rows_and_does_not_show_it() {
    let (mut t, jobs) = described(ObjectKind::Table, &PgDialect, false);
    let (job, sql) = run_of(&jobs);
    assert!(sql.contains("ctid") && sql.contains("quary_filenode"), "{sql}");
    let place = |ctid: &str, name: &str| -> Row {
        let own = row("1", Some(name)).into_vec();
        let hidden = ["16384", ctid, "700", "16384"].map(|value| Some(Box::from(value)));
        own.into_iter().chain(hidden).collect()
    };
    let hidden = ["tableoid", "ctid", "xmin", "quary_filenode"];
    answer(
        &mut t,
        job,
        columns(&hidden),
        vec![place("(0,1)", "ada"), place("(0,2)", "alan")],
    );
    assert_eq!(t.grid.size(), GridSize::new(2, COLUMNS.len()));
    let shown = t.sql().expect("the page has SQL");
    assert!(!shown.contains("quary_filenode") && !shown.contains("xmin"), "{shown}");
    edit(&mut t, at(1, 1), "grace");
    assert_eq!(
        (value(&t, 0, 1), value(&t, 1, 1)),
        (None, Some(CellValue::Text("grace")))
    );
}

#[test]
fn editing_keeps_a_preview_tab_open() {
    let mut t = showing();
    t.preview = true;
    assert!(t.edit_cell(at(0, 3), Begin::Value).is_err());
    assert!(t.preview, "a refused edit leaves it a preview");
    t.edit_cell(at(0, 1), Begin::Value).expect("the cell can be edited");
    assert!(!t.preview);
}

#[test]
fn what_is_typed_and_not_staged_yet_counts_as_an_edit() {
    let mut t = showing();
    t.edit_cell(at(0, 1), Begin::Typed("g".into()))
        .expect("the cell can be edited");
    assert_eq!((t.edited_rows(), t.holds_edits()), (0, true));
    t.cancel_edit();
    assert!(!t.holds_edits() && t.editing().is_none());
}

#[test]
fn copying_takes_the_edits_as_they_are_shown() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    assign(&mut t, at(1, 2), Assign::Default).expect("the cell can be set");
    let area = Area {
        rows: 0..2,
        columns: 1..3,
    };
    let mut rows = t.grid.snapshot(&area);
    t.put_edits(&area, &mut rows);
    let cells: Vec<Vec<Option<&str>>> = rows.rows().map(Iterator::collect).collect();
    assert_eq!(cells, [[Some("grace"), Some("5")], [None, None]]);
}

fn cell(t: &TableTab, row: usize, column: usize) -> CellState<'_> {
    t.cell(row, column)
}

fn select_rows(t: &mut TableTab, first: usize, last: usize) {
    t.ui.select(Selection::row(first).extended_to(at(last, 0)));
}

fn marks(t: &TableTab) -> Vec<Option<RowMark>> {
    (0..t.grid.len()).map(|row| t.row_mark(row)).collect()
}

const NEW: Option<RowMark> = Some(RowMark::New);
const DELETED: Option<RowMark> = Some(RowMark::Deleted);

#[test]
fn an_added_row_comes_last_with_defaults_and_its_first_cell_selected() {
    let mut t = showing();
    t.preview = true;
    assert_eq!(t.add_row(), Ok("New row added, not committed".to_owned()));
    assert_eq!(marks(&t), [None, None, NEW]);
    assert_eq!(cell(&t, 2, 1), CellState::New(CellValue::Default));
    assert_eq!(t.ui.selection(), Some(Selection::cell(at(2, 0))));
    assert_eq!((t.edited_rows(), t.holds_edits(), t.preview), (1, true, false));
    edit(&mut t, at(2, 1), "grace");
    assert_eq!(assign(&mut t, at(2, 2), Assign::Null), Ok(()));
    assert_eq!(cell(&t, 2, 1), CellState::New(CellValue::Text("grace")));
    assert_eq!(cell(&t, 2, 2), CellState::New(CellValue::Null));
    assert_eq!(t.edited_rows(), 1);
    assert_eq!(assign(&mut t, at(2, 1), Assign::Read), Ok(()));
    assert_eq!(cell(&t, 2, 1), CellState::New(CellValue::Default));
}

#[test]
fn a_row_can_be_added_to_a_table_that_has_none() {
    let (mut t, jobs) = described(ObjectKind::Table, &PgDialect, true);
    page(&mut t, run_of(&jobs).0, Vec::new());
    assert!(t.grid.is_empty());
    assert!(t.add_row().is_ok());
    assert_eq!(
        (marks(&t), t.ui.selection()),
        (vec![NEW], Some(Selection::cell(at(0, 0))))
    );
}

#[test]
fn duplicates_leave_out_what_the_server_numbers_and_say_which_key_they_repeat() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    select_rows(&mut t, 0, 1);
    let said = t.duplicate_rows().expect("the rows can be copied");
    let clash = "The copies repeat \"id\", which has to be unique. Change it in the new row.";
    assert_eq!(said, format!("2 rows duplicated, not committed. {clash}"));
    assert_eq!(t.refusal(), Some(clash));
    assert_eq!(marks(&t), [None, None, NEW, NEW]);
    assert_eq!(cell(&t, 2, 0), CellState::New(CellValue::Text("1")));
    assert_eq!(cell(&t, 2, 1), CellState::New(CellValue::Text("grace")));
    assert_eq!(cell(&t, 3, 1), CellState::New(CellValue::Null));
    for column in [3, 4] {
        assert_eq!(
            cell(&t, 2, column),
            CellState::New(CellValue::Default),
            "column {column}"
        );
    }
    assert_eq!(
        t.ui.area(&t.grid).map(|area| area.rows),
        Some(2..4),
        "the copies are selected"
    );
}

#[test]
fn deleted_rows_stay_in_sight_and_deleting_them_again_keeps_them() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    select_rows(&mut t, 0, 1);
    assert_eq!(t.delete_rows(), Ok("2 rows deleted, not committed".to_owned()));
    assert_eq!(marks(&t), [DELETED, DELETED]);
    assert_eq!(cell(&t, 0, 1), CellState::Deleted(CellValue::Text("ada")));
    let why = t.edit_cell(at(0, 1), Begin::Value).expect_err("the row is to go");
    assert!(why.contains("deletion"), "{why}");
    assert_eq!(t.edited_rows(), 2);

    select_rows(&mut t, 0, 1);
    assert!(t.has_only_deleted_selected());
    assert_eq!(t.delete_rows(), Ok("2 rows restored".to_owned()));
    assert_eq!(marks(&t), [None, None]);
    assert_eq!((value(&t, 0, 1), t.edited_rows()), (Some(CellValue::Text("grace")), 1));
}

#[test]
fn deleting_a_mixed_selection_deletes_the_rest_and_a_new_row_just_goes() {
    let mut t = showing();
    t.add_row().expect("a row can be added");
    t.ui.select(Selection::cell(at(0, 0)));
    t.delete_rows().expect("the row can be deleted");
    select_rows(&mut t, 0, 2);
    let said = t.delete_rows();
    assert_eq!(said, Ok("2 rows deleted, not committed, 1 new row removed".to_owned()));
    assert_eq!(marks(&t), [DELETED, DELETED]);
    assert_eq!(t.ui.area(&t.grid).map(|area| area.rows), Some(0..2));
}

#[test]
fn taking_a_new_row_away_never_leaves_a_row_of_the_table_selected() {
    let mut t = showing();
    t.add_row().expect("a row can be added");
    t.add_row().expect("a row can be added");
    let selected = |t: &TableTab| t.ui.area(&t.grid).map(|area| area.rows);
    t.ui.select(Selection::cell(at(2, 1)));
    assert_eq!(t.delete_rows(), Ok("1 new row removed".to_owned()));
    assert_eq!(selected(&t), Some(2..3), "the next new row is selected");
    assert_eq!(t.delete_rows(), Ok("1 new row removed".to_owned()));
    assert_eq!(selected(&t), None);
    assert!(t.delete_rows().is_err(), "there is nothing left to delete");
    for _ in 0..5 {
        t.add_row().expect("a row can be added");
    }
    t.ui.select(Selection::row(2).extended_to(at(3, 0)));
    assert_eq!(t.delete_rows(), Ok("2 new rows removed".to_owned()));
    assert_eq!(t.ui.selection(), Some(Selection::cell(at(2, 0))), "one row, not two");
    t.discard(TAB);
    assert_eq!((marks(&t), t.edited_rows()), (vec![None, None], 0));

    t.add_row().expect("a row can be added");
    let rows = t.edited_selected();
    assert_eq!(t.revert_rows(&rows), Ok(()));
    assert_eq!(selected(&t), None);
}

#[test]
fn reverting_restores_a_deleted_row_and_takes_a_new_one_away() {
    let mut t = showing();
    t.ui.select(Selection::cell(at(0, 1)));
    t.delete_rows().expect("the row can be deleted");
    assert!(t.has_edit_selected() && t.has_edited_row_selected());
    assert_eq!(t.assign(Assign::Read), Ok(()));
    assert_eq!((marks(&t), t.edited_rows()), (vec![None, None], 0));
    t.delete_rows().expect("the row can be deleted");
    t.add_row().expect("a row can be added");
    select_rows(&mut t, 0, 2);
    let rows = t.edited_selected();
    assert_eq!(t.revert_rows(&rows), Ok(()));
    assert_eq!((marks(&t), t.edited_rows()), (vec![None, None], 0));
}

#[test]
fn new_and_deleted_rows_stay_while_pages_come_and_go() {
    let mut t = showing();
    t.ui.select(Selection::cell(at(0, 0)));
    t.delete_rows().expect("the row can be deleted");
    t.add_row().expect("a row can be added");
    edit(&mut t, at(2, 1), "grace");
    let job = run_of(&t.go(TAB, 1)).0;
    assert_eq!(t.add_row(), Err(PAGE_COMING.to_owned()));
    page(&mut t, job, vec![row("3", Some("alan"))]);
    assert_eq!(marks(&t), [None, NEW]);
    assert_eq!(cell(&t, 1, 1), CellState::New(CellValue::Text("grace")));
    let job = run_of(&t.go(TAB, 0)).0;
    page(&mut t, job, vec![row("9", None), row("2", None), row("1", Some("ada"))]);
    assert_eq!(marks(&t), [None, None, DELETED, NEW]);
}

#[test]
fn an_editor_on_a_new_row_moves_with_it_when_the_page_is_read_again() {
    let mut t = showing();
    t.add_row().expect("a row can be added");
    let job = run_of(&t.refresh(TAB)).0;
    t.edit_cell(at(2, 1), Begin::Typed("gra".into()))
        .expect("the cell can be edited");
    page(&mut t, job, vec![row("1", Some("ada"))]);
    let open = t.editing().map(|(cell, field)| (cell, field.text.text.as_str()));
    assert_eq!(open, Some((at(1, 1), "gra")));
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(cell(&t, 1, 1), CellState::New(CellValue::Text("gra")));
}

#[test]
fn whole_columns_are_no_rows_to_delete_or_to_copy() {
    let mut t = showing();
    t.ui.select(Selection::cell(at(0, 1)).whole_columns());
    assert_eq!(t.delete_rows(), Err("Select rows to delete them".to_owned()));
    assert_eq!(t.duplicate_rows(), Err("Select rows to duplicate them".to_owned()));
    assert!(!t.has_only_deleted_selected());
    assert_eq!(t.edited_rows(), 0);
}

#[test]
fn a_table_whose_rows_nothing_tells_apart_takes_no_new_rows_and_loses_none() {
    let (mut t, jobs) = described(ObjectKind::Table, &AnsiDialect, false);
    page(&mut t, run_of(&jobs).0, vec![row("1", Some("ada"))]);
    t.ui.select(Selection::row(0));
    for changed in [t.add_row(), t.duplicate_rows(), t.delete_rows()] {
        let why = changed.expect_err("the rows are read-only");
        assert!(why.starts_with("Read-only: "), "{why}");
    }
    assert_eq!(marks(&t), [None]);
}

#[test]
fn a_refused_text_stays_open_and_holds_a_new_row_back() {
    let mut t = showing();
    t.edit_cell(at(0, 2), Begin::Value).expect("the cell can be edited");
    *t.editor_mut().expect("the editor is open") = TextEdit::new("");
    assert!(t.add_row().is_err());
    assert_eq!((t.grid.len(), t.edited_rows()), (2, 0));
    assert_eq!(t.editing().map(|(cell, _)| cell), Some(at(0, 2)));
}

#[test]
fn a_new_row_is_copied_as_it_is_shown_with_its_defaults() {
    let mut t = showing();
    t.add_row().expect("a row can be added");
    edit(&mut t, at(2, 1), "grace");
    let area = Area {
        rows: 1..3,
        columns: 1..3,
    };
    let mut rows = t.grid.snapshot(&area);
    t.put_edits(&area, &mut rows);
    let cells: Vec<Vec<Option<&str>>> = rows.rows().map(Iterator::collect).collect();
    assert_eq!(cells, [[None, Some("5")], [Some("grace"), None]]);
    let cells: Vec<Vec<CellValue<'_>>> = rows.cells().map(Iterator::collect).collect();
    assert_eq!(
        cells,
        [
            [CellValue::Null, CellValue::Text("5")],
            [CellValue::Text("grace"), CellValue::Default]
        ]
    );
}
