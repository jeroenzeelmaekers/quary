//! The box of a foreign key and the larger editor.

use quary_core::error::DbError;
use quary_core::grid::Row;
use quary_pg::PgDialect;
use rune::{Key, KeyEvent, Mods, Runtime};

use super::field::MAX_BYTES;
use super::large::LARGE;
use super::orders::{self, ACCOUNT, DETAILS, found};
use super::reference::Reference;
use super::tests::{answer as arrive, run_of};
use super::typed_tests::{draw, drawn, focus, is_focused, press, shown, value};
use super::view::{EDITOR, SAID};
use super::*;
use crate::session::{LookupJob, RunUpdate, TabJob};
use crate::state::AppState;
use crate::table_tab::GRID;
use crate::workspace::TabId;

const TAB: TabId = TabId(3);
const ID: usize = 0;
const NOTE: usize = 2;
const DONE: &str = "large-cell/done";
const CANCEL: &str = "large-cell/cancel";
const ENLARGE: &str = "cell-enlarge";
const COMMAND_RETURN: Mods = Mods {
    cmd: true,
    ..Mods::NONE
};
const OPTION: Mods = Mods {
    alt: true,
    ..Mods::NONE
};

fn opened() -> TableTab {
    orders::orders(TAB, &PgDialect).expect("the page is there")
}

fn at(row: usize, column: usize) -> CellAt {
    CellAt::new(row, column)
}

fn text(value: &str) -> Option<CellValue<'_>> {
    Some(CellValue::Text(value))
}

fn begin_with(t: &mut TableTab, cell: CellAt, begin: Begin) {
    t.edit_cell(cell, begin).expect("the cell can be edited");
}

fn write(t: &mut TableTab, text: &str) {
    t.editor_mut().expect("the editor is open").text = text.to_owned();
}

/// The search the editor asks for.
fn asked(t: &mut TableTab) -> LookupJob {
    let Ok([TabJob::Lookup(lookup)]) = <[TabJob; 1]>::try_from(t.look_up(TAB)) else {
        panic!("the editor searches");
    };
    lookup
}

fn answer(t: &mut TableTab, job: u64, rows: &[(&str, Option<&str>)]) {
    t.looked_up(job, Ok(found(rows).expect("the accounts have an id")));
}

fn reference_of(t: &TableTab) -> &Reference {
    let reference = t.editing().and_then(|(_, field)| field.reference.as_ref());
    reference.expect("the column is a foreign key")
}

fn listed(t: &TableTab) -> Vec<&str> {
    let targets = reference_of(t).targets();
    targets.iter().map(|target| target.key.as_str()).collect()
}

#[test]
fn a_foreign_key_searches_again_for_each_text_and_stops_the_search_before() {
    let mut t = opened();
    begin_with(&mut t, at(0, ACCOUNT), Begin::Value);
    let first = asked(&mut t);
    assert_eq!((first.table.name.as_str(), first.column.as_str()), ("accounts", "id"));
    assert_eq!((first.typed.as_str(), first.lookup.is_none()), ("", true));
    assert!(t.look_up(TAB).is_empty(), "the same text is asked for once");
    write(&mut t, "Gr");
    let second = asked(&mut t);
    assert!(first.stop.is_requested() && !second.stop.is_requested());
    answer(&mut t, first.job, &[("1", Some("Ada"))]);
    assert!(listed(&t).is_empty(), "the answer to a text before is dropped");
    answer(&mut t, second.job, &[("2", Some("Grace"))]);
    assert_eq!(listed(&t), ["2"]);
    write(&mut t, "Gra");
    let third = asked(&mut t);
    assert!(third.lookup.is_some(), "the table is described once");
    t.cancel_edit();
    assert!(third.stop.is_requested(), "a closed editor searches nothing");
}

#[test]
fn return_takes_the_first_row_for_a_name_and_the_text_for_a_key() {
    let mut t = opened();
    let cell = at(0, ACCOUNT);
    begin_with(&mut t, cell, Begin::Typed("Gr".to_owned()));
    let search = asked(&mut t);
    let why = t.finish_edit(Then::Stay).expect_err("nothing was found yet");
    assert!(why.contains("not a number"), "{why}");
    answer(&mut t, search.job, &[("2", Some("Grace")), ("7", Some("Greta"))]);
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, cell), text("2"));

    begin_with(&mut t, cell, Begin::Typed("3".to_owned()));
    let search = asked(&mut t);
    answer(&mut t, search.job, &[("30", Some("Ida")), ("31", None)]);
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, cell), text("3"), "a key that is typed stays as it is");
}

#[test]
fn return_takes_no_row_that_only_contains_the_name_and_a_full_match_first() {
    let mut t = opened();
    let cell = at(1, ACCOUNT);
    let rows = [("1", Some("Joanna")), ("6", Some("Annabel")), ("7", Some("Ann"))];
    for (typed, taken) in [("ann", Some("7")), ("Anna", Some("6")), ("oan", None), ("-", None)] {
        begin_with(&mut t, cell, Begin::Typed(typed.to_owned()));
        let search = asked(&mut t);
        answer(&mut t, search.job, &rows);
        assert_eq!(t.finish_edit(Then::Stay).is_ok(), taken.is_some(), "{typed}");
        t.cancel_edit();
        assert_eq!(value(&t, cell), taken.and_then(text), "{typed}");
        if taken.is_some() {
            t.walk(Walk::Undo).expect("the edit can be undone");
        }
    }
    begin_with(&mut t, cell, Begin::Typed("oan".to_owned()));
    let search = asked(&mut t);
    answer(&mut t, search.job, &rows);
    assert!(t.step_choice(true));
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, cell), text("1"), "it was gone to");
}

#[test]
fn an_answer_that_arrives_keeps_the_row_that_was_gone_to() {
    let answers: [(&[&str], &[&str]); 2] = [
        (&["1", "10", "2"], &["1", "10", "2"]),
        (&["1", "10", "11"], &["2", "1", "10", "11"]),
    ];
    for (found, listed_then) in answers {
        let mut t = opened();
        let cell = at(2, ACCOUNT);
        begin_with(&mut t, cell, Begin::Value);
        let search = asked(&mut t);
        answer(&mut t, search.job, &[("1", None), ("2", None), ("3", None)]);
        write(&mut t, "1");
        let search = asked(&mut t);
        assert!(reference_of(&t).is_searching(), "the rows are the old ones");
        assert!(t.step_choice(true) && t.step_choice(true));
        let found: Vec<_> = found.iter().map(|&key| (key, None)).collect();
        answer(&mut t, search.job, &found);
        assert_eq!(listed(&t), listed_then);
        assert!(!reference_of(&t).is_searching());
        assert_eq!(t.finish_edit(Then::Stay), Ok(true));
        assert_eq!(value(&t, cell), text("2"));
    }
}

#[test]
fn a_click_takes_the_row_that_was_clicked_although_an_answer_came_before_it() {
    for typed in ["1", "Jo"] {
        let mut t = opened();
        let cell = at(2, ACCOUNT);
        begin_with(&mut t, cell, Begin::Value);
        let search = asked(&mut t);
        answer(&mut t, search.job, &[("2", Some("Grace"))]);
        write(&mut t, typed);
        let search = asked(&mut t);
        answer(&mut t, search.job, &[("10", Some("Joanna"))]);
        assert_eq!(t.choose("2"), Ok(true));
        assert_eq!(value(&t, cell), text("2"), "{typed}");
    }
}

#[test]
fn another_text_forgets_the_row_that_was_gone_to() {
    let mut t = opened();
    let cell = at(0, ACCOUNT);
    begin_with(&mut t, cell, Begin::Value);
    let search = asked(&mut t);
    answer(&mut t, search.job, &[("2", None)]);
    assert!(t.step_choice(true));
    write(&mut t, "3");
    asked(&mut t);
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, cell), text("3"));
}

#[test]
fn a_search_without_rows_is_said_aloud_once() {
    let mut t = opened();
    begin_with(&mut t, at(0, ACCOUNT), Begin::Value);
    let search = asked(&mut t);
    answer(&mut t, search.job, &[("2", None)]);
    assert_eq!(t.take_news(), None);
    write(&mut t, "99");
    let search = asked(&mut t);
    answer(&mut t, search.job, &[]);
    assert_eq!(t.take_news().as_deref(), Some("No such row"));
    answer(&mut t, search.job, &[]);
    assert_eq!(t.take_news(), None);
}

#[test]
fn a_row_that_was_gone_to_is_taken_and_a_click_away_takes_no_other() {
    let mut t = opened();
    let cell = at(0, ACCOUNT);
    begin_with(&mut t, cell, Begin::Value);
    let search = asked(&mut t);
    answer(&mut t, search.job, &[("1", Some("Ada")), ("2", Some("Grace"))]);
    assert!(!t.holds_edits(), "a list that is only looked at is no edit");
    assert!(t.step_choice(true) && t.step_choice(true));
    assert_eq!(t.settle_edit(), Ok(()));
    assert_eq!(value(&t, cell), text("2"));

    begin_with(&mut t, cell, Begin::Typed("Ad".to_owned()));
    let search = asked(&mut t);
    answer(&mut t, search.job, &[("1", Some("Ada"))]);
    assert!(t.settle_edit().is_err(), "a name is no key until its row is taken");
    assert_eq!(t.choose("1"), Ok(true));
    assert_eq!(value(&t, cell), None, "it points where it did when it was read");
}

#[test]
fn a_search_that_fails_leaves_the_key_to_be_typed() {
    let mut t = opened();
    let cell = at(2, ACCOUNT);
    begin_with(&mut t, cell, Begin::Typed("2".to_owned()));
    let search = asked(&mut t);
    t.looked_up(search.job, Err("permission denied for table accounts".to_owned()));
    let why = "permission denied for table accounts";
    assert_eq!(reference_of(&t).said(), Some(why));
    assert_eq!(reference_of(&t).longest(), why.len());
    assert_eq!(t.take_news().as_deref(), Some(why));
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, cell), text("2"));
}

#[test]
fn a_long_text_of_a_row_is_listed_by_the_start_of_its_first_line() {
    let mut t = opened();
    begin_with(&mut t, at(0, ACCOUNT), Begin::Value);
    let search = asked(&mut t);
    let long = format!("{}\nmore", "é".repeat(90));
    answer(&mut t, search.job, &[("1", Some(&long))]);
    let label = reference_of(&t).targets()[0].label.clone();
    assert_eq!(label, Some(format!("{}…", "é".repeat(80))));
}

#[test]
fn the_larger_editor_takes_over_what_is_typed_and_stages_it_as_it_is() {
    let mut t = opened();
    let cell = at(0, DETAILS);
    begin_with(&mut t, cell, Begin::Typed("{ \"a\" :1".to_owned()));
    begin_with(&mut t, cell, Begin::Large);
    assert!(t.is_editing_large());
    let why = t.finish_edit(Then::Stay).expect_err("the object is not closed");
    assert!(why.starts_with("Not JSON at line 1"), "{why}");
    assert!(t.is_editing_large() && t.staged_counts().updated == 0);
    write(&mut t, "{ \"a\" :1 }");
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, cell), text("{ \"a\" :1 }"));
}

/// Reads the page again and answers it with the orders `ids`, or lets it fail.
fn read_again(t: &mut TableTab, ids: Option<&[&str]>) {
    let job = run_of(&t.refresh(TAB)).0;
    let columns = t.grid.shown_columns().to_vec();
    let row = |id: &&str| -> Row { Box::new([Some((*id).into()), None, None, None]) };
    match ids {
        Some(ids) => arrive(t, job, columns, ids.iter().map(row).collect()),
        None => {
            let failed = RunUpdate::Ended(Err(DbError::new("connection closed")));
            t.apply(TAB, job, failed);
        }
    }
}

#[test]
fn a_page_never_takes_what_is_typed_in_the_larger_editor() {
    for (ids, said) in [(Some(&["12"][..]), ROW_GONE), (None, PAGE_FAILED)] {
        let mut t = opened();
        begin_with(&mut t, at(0, DETAILS), Begin::Large);
        write(&mut t, "[1");
        read_again(&mut t, ids);
        assert!(t.is_editing_large(), "{said}");
        assert_eq!(t.take_news().as_deref(), Some(said));
        let remark = t.editing().and_then(|(_, field)| field.remark());
        let remark = remark.expect("the footer says why");
        assert!(remark.starts_with(said) && remark.contains("Not JSON"), "{remark}");
        assert!(t.finish_edit(Then::Stay).is_err() && t.is_editing_large());
        write(&mut t, "[1]");
        assert_eq!(t.finish_edit(Then::Stay), Ok(true));
        assert_eq!(t.staged_counts().updated, 1);
        read_again(&mut t, Some(&["10", "11"]));
        assert_eq!(value(&t, at(0, DETAILS)), text("[1]"), "it is kept for its own row");
    }
}

#[test]
fn a_row_that_comes_back_takes_its_larger_editor_along() {
    let mut t = opened();
    begin_with(&mut t, at(0, DETAILS), Begin::Large);
    write(&mut t, "[1");
    read_again(&mut t, Some(&["12"]));
    assert_eq!(t.ui.selection(), None);
    read_again(&mut t, Some(&["9", "10"]));
    let (cell, field) = t.editing().expect("the editor stayed open");
    assert_eq!((cell, field.apart), (at(1, DETAILS), None));
}

#[test]
fn a_larger_editor_that_only_shows_its_value_closes_with_its_row() {
    let mut t = opened();
    begin_with(&mut t, at(0, DETAILS), Begin::Large);
    read_again(&mut t, Some(&["12"]));
    assert!(t.editing().is_none() && !t.holds_edits());
}

#[test]
fn only_json_and_text_have_a_larger_editor() {
    let mut t = opened();
    for (column, has) in [(ID, false), (ACCOUNT, false), (NOTE, true), (DETAILS, true)] {
        t.ui.select(Selection::cell(at(0, column)));
        assert_eq!(t.has_large_editor(), has, "column {column}");
        assert_eq!(t.edit_cell(at(0, column), Begin::Large).is_ok(), has, "column {column}");
        t.cancel_edit();
    }
}

#[test]
fn a_value_too_long_for_its_cell_opens_in_the_larger_editor() {
    let mut t = opened();
    let cell = at(0, NOTE);
    begin_with(&mut t, cell, Begin::Typed("x".repeat(MAX_BYTES + 1)));
    assert!(t.is_editing_large());
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    begin_with(&mut t, cell, Begin::Value);
    assert!(t.is_editing_large());
    t.cancel_edit();
    begin_with(&mut t, cell, Begin::Typed("short".to_owned()));
    assert!(!t.is_editing_large(), "what replaces it fits the cell");
}

/// Draws until a dialog that opens or closes has done so.
fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..10 {
        draw(rt);
    }
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let elements = rt.elements();
    let element = elements.iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
    let [x, y, width, height] = element.unwrap_or_else(|| panic!("{key} is not drawn")).rect;
    let (x, y) = (x + width / 2.0, y + height / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn is_drawn(rt: &Runtime<AppState>, key: &str) -> bool {
    let elements = rt.elements();
    elements.iter().any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn press_with(rt: &mut Runtime<AppState>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    settle(rt);
}

/// The page of orders with the cell `cell` active and the focus on the grid.
fn on_cell(cell: CellAt) -> Runtime<AppState> {
    let mut rt = drawn(orders::reference);
    on_the_table(&mut rt, move |table| {
        table.cancel_edit();
        table.ui.select(Selection::cell(cell));
    });
    focus(&mut rt, GRID);
    rt
}

fn on_the_table(rt: &mut Runtime<AppState>, change: impl FnOnce(&mut TableTab) + 'static) {
    rt.update(move |s, _| {
        let table = s.current_mut().and_then(|w| w.active_table_mut());
        change(table.expect("a table is shown"));
    });
    draw(rt);
}

#[test]
fn done_keeps_the_larger_editor_open_until_its_text_is_json() {
    let mut rt = drawn(orders::large);
    settle(&mut rt);
    let has_problem = |rt: &Runtime<AppState>| is_drawn(rt, "large-cell-problem");
    assert!(has_problem(&rt));
    click(&mut rt, DONE);
    assert!(shown(&rt).is_editing_large());
    on_the_table(&mut rt, |table| write(table, "[1]"));
    assert!(!has_problem(&rt));
    click(&mut rt, DONE);
    assert_eq!(value(shown(&rt), at(1, DETAILS)), text("[1]"));
    assert!(shown(&rt).editing().is_none() && is_focused(&rt, GRID));
}

#[test]
fn option_return_opens_the_larger_editor_from_the_cell_and_from_its_editor() {
    for is_typing in [false, true] {
        let mut rt = on_cell(at(0, NOTE));
        if is_typing {
            press(&mut rt, Key::Text("n".into()));
            assert!(is_focused(&rt, EDITOR));
        }
        press_with(&mut rt, Key::Enter, OPTION);
        assert!(is_focused(&rt, LARGE));
        let (_, field) = shown(&rt).editing().expect("the cell is edited");
        let expected = if is_typing { "n" } else { "Leave at the back door" };
        assert_eq!((field.large, field.text.text.as_str()), (true, expected));
    }
}

#[test]
fn option_return_types_no_line_where_there_is_no_larger_editor() {
    for column in [ID, ACCOUNT] {
        let mut rt = on_cell(at(0, column));
        press(&mut rt, Key::Text("7".into()));
        press_with(&mut rt, Key::Enter, OPTION);
        let (_, field) = shown(&rt).editing().expect("the editor stays open");
        assert_eq!((field.large, field.text.text.as_str()), (false, "7"), "column {column}");
    }
}

#[test]
fn the_button_in_a_cell_opens_the_larger_editor_and_stages_nothing() {
    let mut rt = on_cell(at(0, NOTE));
    press(&mut rt, Key::Text("n".into()));
    click(&mut rt, ENLARGE);
    let (_, field) = shown(&rt).editing().expect("losing the focus does not close it");
    assert_eq!((field.large, field.text.text.as_str()), (true, "n"));
    assert_eq!(shown(&rt).staged_counts().updated, 0);
    assert!(is_focused(&rt, LARGE));
}

#[test]
fn escape_and_cancel_drop_the_text_of_the_larger_editor_and_command_return_keeps_it() {
    let leave: [(fn(&mut Runtime<AppState>), Option<&str>); 3] = [
        (|rt| press_with(rt, Key::Escape, Mods::NONE), None),
        (|rt| click(rt, CANCEL), None),
        (|rt| press_with(rt, Key::Enter, COMMAND_RETURN), Some("[1]")),
    ];
    for (i, (leave, kept)) in leave.into_iter().enumerate() {
        let mut rt = on_cell(at(1, DETAILS));
        press_with(&mut rt, Key::Enter, OPTION);
        on_the_table(&mut rt, |table| write(table, "[1]"));
        leave(&mut rt);
        assert!(shown(&rt).editing().is_none(), "way {i}");
        assert_eq!(value(shown(&rt), at(1, DETAILS)), kept.and_then(text), "way {i}");
        assert!(is_focused(&rt, GRID), "way {i}");
    }
}

#[test]
fn tab_leaves_the_larger_editor_of_json() {
    let mut rt = on_cell(at(1, DETAILS));
    press_with(&mut rt, Key::Enter, OPTION);
    let before = shown(&rt).editing().map(|(_, field)| field.text.text.clone());
    press_with(&mut rt, Key::Tab, Mods::NONE);
    assert!(!is_focused(&rt, LARGE));
    let after = shown(&rt).editing().map(|(_, field)| field.text.text.clone());
    assert!(before.is_some() && before == after, "{after:?}");
}

#[test]
fn typing_in_the_box_searches_for_the_text() {
    let mut rt = drawn(orders::reference);
    focus(&mut rt, EDITOR);
    press(&mut rt, Key::Text("d".into()));
    let (_, field) = shown(&rt).editing().expect("the editor is open");
    let typed = field.text.text.as_str();
    assert!(typed.contains('d'), "{typed}");
    assert_eq!(reference_of(shown(&rt)).asked.as_deref(), Some(typed));
}

#[test]
fn the_box_says_why_it_has_no_rows_in_place_of_them() {
    let mut rt = drawn(orders::reference);
    focus(&mut rt, EDITOR);
    on_the_table(&mut rt, |table| {
        write(table, "Zed");
        let search = asked(table);
        table.looked_up(search.job, Err("permission denied for table accounts".to_owned()));
    });
    settle(&mut rt);
    assert!(is_drawn(&rt, SAID));
    assert!(!is_drawn(&rt, "cell-choices-option-1"));
}

#[test]
fn the_list_of_a_foreign_key_is_drawn_by_key_and_name() {
    let mut rt = drawn(orders::reference);
    focus(&mut rt, EDITOR);
    let elements = rt.elements();
    for name in ["Ada", "Grace", "Alan"] {
        assert!(elements.iter().any(|e| e.text.as_deref() == Some(name)), "{name}");
    }
    drop(elements);
    click(&mut rt, "cell-choices-option-3");
    assert_eq!(value(shown(&rt), at(1, ACCOUNT)), text("3"));
    assert!(is_focused(&rt, GRID));
}
