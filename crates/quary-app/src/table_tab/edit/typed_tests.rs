//! What the type of a column does to its editor: a list for a boolean and an enum, a check for the
//! others, and the commands that need a type.

use std::collections::BTreeSet;

use quary_core::form::{Form, Moment};
use quary_pg::PgDialect;
use rune::{Env, Key, KeyEvent, Mods, Runtime, Tx};

use super::commands::{EDIT_LARGE, GENERATE_UUID, SET_NOW};
use super::scenes::{self, ACTIVE, BALANCE, OPENED_ON, PLAN, SEEN_AT, TOKEN};
use super::view::EDITOR;
use super::*;
use crate::commands as registry;
use crate::session::TabJob;
use crate::source::Source;
use crate::state::AppState;
use crate::table_tab::GRID;
use crate::windows;
use crate::workspace::TabId;

const FRAME: f64 = 1.0 / 60.0;

const NOW: Moment = Moment {
    year: 2026,
    month: 12,
    day: 31,
    hour: 23,
    minute: 59,
    second: 8,
    offset: -18_000,
};

fn accounts() -> TableTab {
    scenes::accounts(TabId(3), &PgDialect).expect("the page is there")
}

fn at(row: usize, column: usize) -> CellAt {
    CellAt::new(row, column)
}

fn open(t: &mut TableTab, cell: CellAt, typed: &str) {
    t.edit_cell(cell, Begin::Typed(typed.to_owned()))
        .expect("the cell can be edited");
}

/// Types `text` over the cell and presses Return.
fn enter(t: &mut TableTab, cell: CellAt, text: &str) -> Result<bool, String> {
    open(t, cell, text);
    t.finish_edit(Then::Stay)
}

pub(super) fn value(t: &TableTab, cell: CellAt) -> Option<CellValue<'_>> {
    t.changed(cell.row, cell.column).map(|changed| changed.value)
}

fn text(value: &str) -> Option<CellValue<'_>> {
    Some(CellValue::Text(value))
}

fn assign(t: &mut TableTab, selection: Selection, what: Assign) -> Result<(), String> {
    t.ui.select(selection);
    t.assign(what)
}

/// Lets the column `column` hold no `NULL`.
fn need(t: &mut TableTab, column: usize) {
    let info = t.structure.as_mut().and_then(|s| s.columns.get_mut(column));
    info.expect("the table has the column").nullable = false;
}

#[test]
fn a_text_the_server_would_refuse_is_not_staged_and_says_why() {
    let mut t = accounts();
    for (column, typed, why) in [
        (0, "1.5", "This is not a whole number"),
        (
            0,
            "2147483648",
            "This column holds whole numbers from -2147483648 to 2147483647",
        ),
        (BALANCE, "12 apples", "This is not a number"),
        (OPENED_ON, "2026-02-30", "The calendar has no such day"),
        (SEEN_AT, "2026-02-03 25:00", "A day has no such time"),
        (
            TOKEN,
            "6f1c",
            "A UUID is 32 hexadecimal digits, with or without hyphens",
        ),
        (ACTIVE, "maybe", "This is not a boolean: use true or false"),
        (
            PLAN,
            "gold",
            "\"gold\" is not in the list as it was read. Refresh the table if it was added since.",
        ),
    ] {
        assert_eq!(enter(&mut t, at(1, column), typed), Err(why.to_owned()));
        assert_eq!((t.edited_rows(), t.refusal()), (0, Some(why)), "{typed}");
        assert_eq!(t.editing().map(|(cell, _)| cell), Some(at(1, column)), "{typed}");
        t.cancel_edit();
    }
}

#[test]
fn what_the_server_reads_is_staged_as_it_was_typed() {
    let mut t = accounts();
    for (column, typed) in [
        (BALANCE, "1.50e3"),
        (BALANCE, "NaN"),
        (OPENED_ON, "infinity"),
        (OPENED_ON, "0044-03-15 BC"),
        (OPENED_ON, "Jan 8 1999"),
        (SEEN_AT, " 2026-07-01T12:00Z "),
        (TOKEN, "{6F1C2F0E8A574F0B9D550D6F3A1F2B3C}"),
    ] {
        assert_eq!(enter(&mut t, at(1, column), typed), Ok(true), "{typed}");
        assert_eq!(value(&t, at(1, column)), text(typed));
    }
}

#[test]
fn a_domain_is_checked_as_the_type_behind_it() {
    let mut t = accounts();
    let info = t.structure.as_mut().and_then(|s| s.columns.get_mut(BALANCE));
    info.expect("the table has the column").type_name = "public.price".to_owned();
    assert!(enter(&mut t, at(1, BALANCE), "cheap").is_err());
}

#[test]
fn a_boolean_opens_with_its_value_marked_and_is_staged_as_a_word() {
    let mut t = accounts();
    t.edit_cell(at(0, ACTIVE), Begin::Value)
        .expect("the cell can be edited");
    assert_eq!(t.editor_mut().map(|edit| edit.text.clone()).as_deref(), Some("true"));
    assert!(!t.holds_edits());
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(t.edited_rows(), 0, "looking at it is no edit");

    assert_eq!(enter(&mut t, at(0, ACTIVE), "n"), Ok(true));
    assert_eq!(value(&t, at(0, ACTIVE)), text("false"));
    assert_eq!(enter(&mut t, at(0, ACTIVE), "yes"), Ok(true));
    assert_eq!(t.edited_rows(), 0, "it is what was read again");
}

#[test]
fn return_takes_the_marked_value_and_a_click_elsewhere_only_one_that_was_chosen() {
    let mut t = accounts();
    assert_eq!(enter(&mut t, at(0, PLAN), "ent"), Ok(true));
    assert_eq!(value(&t, at(0, PLAN)), text("enterprise_with_email_support"));

    open(&mut t, at(1, PLAN), "ent");
    assert!(t.settle_edit().is_err(), "half a word is no choice");
    assert_eq!(value(&t, at(1, PLAN)), None);
    assert!(t.refusal().is_some());
    assert!(t.step_choice(true));
    assert_eq!(t.settle_edit(), Ok(()));
    assert_eq!(value(&t, at(1, PLAN)), text("enterprise_with_onsite_support"));
}

#[test]
fn null_is_in_the_list_only_where_the_column_takes_it() {
    let mut t = accounts();
    assert_eq!(enter(&mut t, at(0, ACTIVE), "null"), Ok(true));
    assert_eq!(value(&t, at(0, ACTIVE)), Some(CellValue::Null));
    need(&mut t, ACTIVE);
    assert!(enter(&mut t, at(1, ACTIVE), "null").is_err());
}

#[test]
fn an_emptied_choice_is_refused_and_not_taken_for_null() {
    let mut t = accounts();
    let why = enter(&mut t, at(0, PLAN), "").expect_err("nothing is chosen");
    assert_eq!(why, "A value of the type plan cannot be empty. Use Set NULL.");
}

#[test]
fn a_chosen_value_replaces_what_was_typed() {
    let mut t = accounts();
    open(&mut t, at(0, PLAN), "e");
    assert_eq!(t.choose("0"), Ok(true));
    assert_eq!(value(&t, at(0, PLAN)), text("free"));
    assert!(t.editing().is_none());
}

#[test]
fn space_goes_through_true_false_and_null_where_all_of_them_take_it() {
    let mut t = accounts();
    let next = |t: &mut TableTab, row: usize| {
        t.ui.select(Selection::cell(at(row, ACTIVE)));
        t.next_boolean()
    };
    assert_eq!(next(&mut t, 0), Some(Assign::Bool(false)));
    assert_eq!(next(&mut t, 1), Some(Assign::Null));
    assert_eq!(next(&mut t, 2), Some(Assign::Bool(true)));
    need(&mut t, ACTIVE);
    assert_eq!(next(&mut t, 1), Some(Assign::Bool(true)));
    t.ui.select(Selection::cell(at(0, ACTIVE)).extended_to(at(1, PLAN)));
    assert_eq!(t.next_boolean(), None, "a plan is no boolean");
    t.ui.select(Selection::cell(at(0, BALANCE)));
    assert_eq!(t.next_boolean(), None);
}

#[test]
fn space_sets_every_selected_boolean_to_the_same() {
    let mut t = accounts();
    let all = Selection::cell(at(0, ACTIVE)).extended_to(at(2, ACTIVE));
    t.ui.select(all);
    let next = t.next_boolean().expect("booleans are selected");
    assert_eq!(assign(&mut t, all, next), Ok(()));
    let shown = [0, 1, 2].map(|row| match value(&t, at(row, ACTIVE)) {
        Some(CellValue::Text(text)) => Some(text.to_owned()),
        _ => None,
    });
    let same = shown[2].clone();
    assert!(same.is_some(), "the cell without a value got one");
    for (row, read) in [(0, "true"), (1, "false")] {
        let is_same = shown[row].as_deref().unwrap_or(read) == same.as_deref().unwrap_or_default();
        assert!(is_same, "row {row}: {shown:?}");
    }
}

#[test]
fn now_is_written_as_each_column_holds_it() {
    let mut t = accounts();
    let both = Selection::cell(at(0, OPENED_ON)).extended_to(at(0, SEEN_AT));
    assert_eq!(assign(&mut t, both, Assign::Now(NOW)), Ok(()));
    assert_eq!(value(&t, at(0, OPENED_ON)), text("2026-12-31"));
    assert_eq!(value(&t, at(0, SEEN_AT)), text("2026-12-31 23:59:08-05:00"));
    let wrong = Selection::cell(at(0, OPENED_ON)).extended_to(at(0, TOKEN));
    let why = assign(&mut t, wrong, Assign::Now(NOW)).expect_err("a UUID is no date");
    assert_eq!(why, "\"token\" holds no date or time");
}

#[test]
fn space_on_a_new_row_goes_on_from_what_it_was_set_to() {
    let mut t = accounts();
    t.add_row().expect("a row can be added");
    let new = at(3, ACTIVE);
    t.ui.select(Selection::cell(new));
    for next in [
        Assign::Bool(true),
        Assign::Bool(false),
        Assign::Null,
        Assign::Bool(true),
    ] {
        assert_eq!(t.next_boolean(), Some(next));
        assert_eq!(t.assign(next), Ok(()));
    }
    assert_eq!(t.cell(new.row, new.column).value(), CellValue::Text("true"));
}

#[test]
fn every_cell_gets_a_uuid_of_its_own() {
    let mut t = accounts();
    let all = Selection::cell(at(0, TOKEN)).extended_to(at(2, TOKEN));
    assert_eq!(assign(&mut t, all, Assign::Uuid), Ok(()));
    let made: BTreeSet<String> = (0..3)
        .filter_map(|row| match value(&t, at(row, TOKEN)) {
            Some(CellValue::Text(uuid)) => Some(uuid.to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(made.len(), 3);
    assert!(made.iter().all(|uuid| Form::Uuid.check(uuid).is_ok()));
    assert!(assign(&mut t, Selection::cell(at(0, 1)), Assign::Uuid).is_err());
}

/// The app with one window, on the accounts set up by `scene`.
fn shown_in_a_window(scene: fn(&mut AppState)) -> AppState {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    s.workspace_mut(id).expect("the workspace was just opened").connect();
    scene(&mut s);
    s
}

/// That window, drawn.
pub(super) fn drawn(scene: fn(&mut AppState)) -> Runtime<AppState> {
    let s = shown_in_a_window(scene);
    let mut rt = Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0));
    draw(&mut rt);
    rt
}

pub(super) fn draw(rt: &mut Runtime<AppState>) {
    for _ in 0..3 {
        rt.frame(FRAME);
    }
}

pub(super) fn press(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent { key, mods: Mods::NONE });
    draw(rt);
}

pub(super) fn focus(rt: &mut Runtime<AppState>, key: &'static str) {
    rt.update(move |_, tx| tx.focus(key, false));
    draw(rt);
}

pub(super) fn shown(rt: &Runtime<AppState>) -> &TableTab {
    let table = rt.state.current().and_then(|w| w.active_table());
    table.expect("a table is shown")
}

pub(super) fn is_focused(rt: &Runtime<AppState>, key: &str) -> bool {
    let elements = rt.elements();
    elements.iter().any(|e| e.key.as_deref() == Some(key) && e.focused)
}

#[test]
fn the_arrow_keys_go_through_the_list_and_return_takes_the_marked_value() {
    let mut rt = drawn(scenes::boolean);
    focus(&mut rt, EDITOR);
    press(&mut rt, Key::Down);
    assert_eq!(shown(&rt).ui.selection(), Some(Selection::cell(at(1, ACTIVE))));
    press(&mut rt, Key::Enter);
    let table = shown(&rt);
    assert_eq!(value(table, at(1, ACTIVE)), Some(CellValue::Null));
    assert_eq!(table.ui.selection(), Some(Selection::cell(at(2, ACTIVE))));
    assert!(is_focused(&rt, GRID));
}

#[test]
fn a_click_on_a_value_takes_it_and_gives_the_grid_the_focus() {
    let mut rt = drawn(scenes::choosing);
    focus(&mut rt, EDITOR);
    let option = rt.elements().iter().find_map(|e| {
        let is_it = e.key.as_deref() == Some("cell-choices-option-2");
        is_it.then_some(e.rect)
    });
    let [x, y, width, height] = option.expect("the list shows what holds the text");
    let (x, y) = (x + width / 2.0, y + height / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    draw(&mut rt);
    assert_eq!(value(shown(&rt), at(0, PLAN)), text("enterprise_with_email_support"));
    assert!(shown(&rt).editing().is_none() && is_focused(&rt, GRID));
}

#[test]
fn the_editor_of_a_choice_is_a_combobox_with_the_marked_value_as_its_active_option() {
    let mut rt = drawn(scenes::choosing);
    focus(&mut rt, EDITOR);
    let elements = rt.elements();
    let input = elements.iter().find(|e| e.key.as_deref() == Some(EDITOR));
    let input = input.expect("the editor is drawn");
    assert_eq!((input.role, input.expanded), ("combobox", Some(true)));
    let tree = rt.accessibility_tree();
    let active = tree.nodes.iter().find_map(|(_, node)| node.active_descendant());
    let active = active.expect("the editor has an active option");
    let option = tree.nodes.iter().find(|(id, _)| *id == active);
    let label = option.and_then(|(_, node)| node.label());
    assert_eq!(label, Some("enterprise_with_email_support"));
}

#[test]
fn the_list_goes_with_its_cell_and_comes_back_with_it() {
    let mut rt = drawn(scenes::choosing);
    let is_listed = |rt: &Runtime<AppState>| {
        let elements = rt.elements();
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some("cell-choices-option-2"))
    };
    assert!(is_listed(&rt));
    let id = shown(&rt)
        .editing()
        .map(|(_, field)| field.id)
        .expect("the editor is open");
    for seen in [false, true] {
        rt.update(move |s, _| {
            let table = s.current_mut().and_then(|w| w.active_table_mut());
            table.expect("a table is shown").editor_seen(id, seen);
        });
        assert_eq!(shown(&rt).editing().map(|(_, field)| field.seen), Some(seen));
    }
    draw(&mut rt);
    assert!(is_listed(&rt), "it is on screen again");
}

#[test]
fn a_refresh_reads_the_labels_again_also_for_an_open_editor() {
    let mut t = accounts();
    open(&mut t, at(1, PLAN), "gold");
    assert!(t.finish_edit(Then::Stay).is_err());
    let jobs = t.refresh(TabId(3));
    let [TabJob::Run(_), TabJob::Structure(asked)] = jobs.as_slice() else {
        panic!("the page and the structure are read");
    };
    let mut read = t.structure.clone().expect("the structure was read");
    read.columns[PLAN].enum_values.push("gold".to_owned());
    read.columns.remove(0);
    assert!(t.described(TabId(3), asked.job, Ok(read)).is_empty());
    let structure = t.structure.as_ref().expect("the structure is kept");
    assert_eq!(structure.columns[0].name, "id", "only the labels are taken");
    assert_eq!(t.refusal(), None);
    assert_eq!(t.finish_edit(Then::Stay), Ok(true));
    assert_eq!(value(&t, at(1, PLAN)), text("gold"));
}

#[test]
fn space_on_the_grid_sets_a_boolean_and_leaves_other_cells_alone() {
    let mut rt = drawn(scenes::refused);
    rt.update(|s, _| {
        let table = s.current_mut().and_then(|w| w.active_table_mut());
        let table = table.expect("a table is shown");
        table.cancel_edit();
        table.ui.select(Selection::cell(at(0, ACTIVE)));
    });
    focus(&mut rt, GRID);
    press(&mut rt, Key::Text(" ".into()));
    assert_eq!(value(shown(&rt), at(0, ACTIVE)), text("false"));
    for _ in 0..3 {
        rt.repeat_key(KeyEvent {
            key: Key::Text(" ".into()),
            mods: Mods::NONE,
        });
    }
    draw(&mut rt);
    assert_eq!(
        value(shown(&rt), at(0, ACTIVE)),
        text("false"),
        "a held key toggles once"
    );
    press(&mut rt, Key::Right);
    press(&mut rt, Key::Text(" ".into()));
    assert_eq!(value(shown(&rt), at(0, PLAN)), None);
    assert!(shown(&rt).editing().is_none(), "a space starts no edit");
}

#[test]
fn a_command_that_needs_a_type_says_so_on_another() {
    let mut s = shown_in_a_window(scenes::boolean);
    let select = |s: &mut AppState, column: usize| {
        let table = s.current_mut().and_then(|w| w.active_table_mut());
        let table = table.expect("a table is shown");
        table.cancel_edit();
        table.ui.select(Selection::cell(at(0, column)));
    };
    for (id, fits, other) in [(SET_NOW, SEEN_AT, TOKEN), (GENERATE_UUID, TOKEN, SEEN_AT)] {
        select(&mut s, other);
        assert!(!registry::is_enabled(&s, id) && !is_offered(&s, id), "{id}");
        assert!(registry::missing(&s, id).is_some(), "{id}");
        select(&mut s, fits);
        assert!(registry::is_enabled(&s, id) && is_offered(&s, id), "{id}");
        assert!(registry::invoke(&mut s, id, &mut Tx::default()), "{id}");
    }
    assert!(is_offered(&s, EDIT));
    assert!(!is_offered(&s, EDIT_LARGE), "a date has no larger editor");
    assert!(registry::missing(&s, EDIT_LARGE).is_some());
}
