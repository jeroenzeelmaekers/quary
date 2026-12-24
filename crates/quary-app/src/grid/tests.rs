use quary_core::selection::{CellAt, GridSize, Move, Selection};
use rune::{Key, KeyEvent, Mods, Tx};

use super::commands::{COPY, COPY_HEADERS, SELECT_COLUMN, SELECT_ROW};
use super::copy::{Copied, column_names, job};
use super::keys::{self, Press};
use super::layout::Hit;
use super::*;
use crate::commands as registry;
use crate::source::Source;
use crate::windows;

const SIZE: GridSize = GridSize { rows: 100, columns: 5 };
const PAGE: usize = 20;
const SHIFT: Mods = Mods {
    shift: true,
    ..Mods::NONE
};
const CMD: Mods = Mods {
    cmd: true,
    ..Mods::NONE
};

fn cell(row: usize, column: usize) -> Selection {
    Selection::cell(CellAt::new(row, column))
}

fn ui(selection: Option<Selection>) -> GridUi {
    GridUi {
        selection,
        ..GridUi::default()
    }
}

fn press(selection: Option<Selection>, key: Key, mods: Mods) -> Option<Press> {
    keys::pressed(&ui(selection), SIZE, PAGE, &KeyEvent { key, mods })
}

fn selected(selection: Selection, key: Key, mods: Mods) -> Option<Selection> {
    match press(Some(selection), key, mods) {
        Some(Press::Select { selection, .. }) => Some(selection),
        _ => None,
    }
}

/// The demo with a table of order lines open and `selection` made on its first page.
fn demo(selection: Selection) -> AppState {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    if let Some(w) = s.current_mut() {
        let lines = w.tables.iter().find(|t| t.object.name == "order_lines").cloned();
        let lines = lines.expect("the demo has order lines");
        w.open_object_in_new_tab(lines.kind, &lines.object);
    }
    let at = active(&s).expect("the table's tab is active");
    let (_, ui) = shown_mut(&mut s, at).expect("a page is shown");
    ui.select(selection);
    s
}

fn text(s: &AppState, what: Copied) -> String {
    job(s, what).expect("something is selected").text()
}

fn now(s: &AppState) -> Option<Selection> {
    shown(s, active(s)?)?.ui.selection()
}

#[test]
fn arrows_move_the_active_cell_and_shift_extends_from_it() {
    assert_eq!(selected(cell(3, 1), Key::Down, Mods::NONE), Some(cell(4, 1)));
    assert_eq!(selected(cell(3, 1), Key::Left, Mods::NONE), Some(cell(3, 0)));
    assert_eq!(
        selected(cell(3, 1), Key::Right, SHIFT),
        Some(cell(3, 1).extended_to(CellAt::new(3, 2)))
    );
    assert_eq!(selected(cell(3, 1), Key::Down, CMD), Some(cell(99, 1)));
    assert_eq!(
        selected(cell(3, 1), Key::Right, Mods { shift: true, ..CMD }),
        Some(cell(3, 1).extended_to(CellAt::new(3, 4)))
    );
}

#[test]
fn home_end_and_the_page_keys_move_by_row_and_by_page() {
    assert_eq!(selected(cell(30, 2), Key::Home, Mods::NONE), Some(cell(30, 0)));
    assert_eq!(selected(cell(30, 2), Key::End, Mods::NONE), Some(cell(30, 4)));
    assert_eq!(selected(cell(30, 2), Key::Home, CMD), Some(cell(0, 0)));
    assert_eq!(selected(cell(30, 2), Key::End, CMD), Some(cell(99, 4)));
    assert_eq!(selected(cell(30, 2), Key::PageUp, Mods::NONE), Some(cell(10, 2)));
    assert_eq!(
        selected(cell(30, 2), Key::PageDown, SHIFT),
        Some(cell(30, 2).extended(Move::PageDown(PAGE), SIZE))
    );
}

#[test]
fn tab_goes_through_the_cells_and_leaves_the_grid_after_the_last() {
    assert_eq!(selected(cell(3, 4), Key::Tab, Mods::NONE), Some(cell(4, 0)));
    assert_eq!(selected(cell(3, 0), Key::Tab, SHIFT), Some(cell(2, 4)));
    assert_eq!(press(Some(cell(99, 4)), Key::Tab, Mods::NONE), None);
    assert_eq!(press(None, Key::Tab, Mods::NONE), None);
    let switch_tabs = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    assert_eq!(press(Some(cell(3, 1)), Key::Tab, switch_tabs), None);
}

#[test]
fn space_widens_to_rows_and_columns_and_escape_narrows_to_the_active_cell() {
    let ctrl = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    let range = cell(3, 1).extended_to(CellAt::new(5, 2));
    let space = || Key::Text(" ".into());
    assert_eq!(selected(range, space(), SHIFT), Some(range.whole_rows()));
    assert_eq!(selected(range, space(), ctrl), Some(range.whole_columns()));
    assert_eq!(press(Some(range), space(), Mods::NONE), None);
    assert_eq!(selected(range, Key::Escape, Mods::NONE), Some(cell(3, 1)));
    assert_eq!(press(Some(cell(3, 1)), Key::Escape, Mods::NONE), None);
}

#[test]
fn the_first_arrow_selects_the_first_cell_and_an_empty_grid_takes_no_keys() {
    let first = Press::Select {
        selection: cell(0, 0),
        reveal: true,
    };
    assert_eq!(press(None, Key::Down, Mods::NONE), Some(first));
    let down = KeyEvent {
        key: Key::Down,
        mods: Mods::NONE,
    };
    assert_eq!(keys::pressed(&ui(None), GridSize::new(0, 5), PAGE, &down), None);
}

#[test]
fn command_a_selects_every_row_and_command_c_needs_a_selection() {
    assert_eq!(selected(cell(3, 1), Key::Command('a'), CMD), Selection::all(SIZE));
    assert_eq!(press(Some(cell(3, 1)), Key::Command('c'), CMD), Some(Press::Copy));
    assert_eq!(press(None, Key::Command('c'), CMD), None);
    assert_eq!(press(Some(cell(3, 1)), Key::Command('r'), CMD), None);
}

#[test]
fn a_press_selects_what_is_under_it_and_shift_extends_to_it() {
    let press = |before, hit, extend| pointer::pressed(before, hit, extend, SIZE);
    let at = CellAt::new(6, 3);
    assert_eq!(press(Some(cell(1, 1)), Hit::Cell(at), false), Some(cell(6, 3)));
    assert_eq!(
        press(Some(cell(1, 1)), Hit::Cell(at), true),
        Some(cell(1, 1).extended_to(at))
    );
    assert_eq!(press(None, Hit::Cell(at), true), Some(cell(6, 3)));
    assert_eq!(press(None, Hit::RowNumber(4), false), Some(Selection::row(4)));
    assert_eq!(press(None, Hit::Header(2), false), Some(Selection::column(2)));
    assert_eq!(press(None, Hit::Corner, false), Selection::all(SIZE));
    let rows = press(Some(Selection::row(4)), Hit::RowNumber(7), true).and_then(|s| s.area(SIZE));
    assert_eq!(rows.map(|a| (a.rows, a.columns)), Some((4..8, 0..5)));
}

#[test]
fn copying_cells_gives_the_value_of_one_and_a_table_of_several() {
    let s = demo(cell(0, 0));
    let first = text(&s, Copied::Cells);
    assert!(!first.is_empty() && !first.contains(['\t', '\n']));
    let s = demo(cell(0, 0).extended_to(CellAt::new(2, 1)));
    let lines = text(&s, Copied::Cells);
    assert_eq!(lines.lines().count(), 3);
    assert!(lines.starts_with(&format!("{first}\t")));
}

#[test]
fn the_headers_setting_applies_to_the_copy_as_formats() {
    let mut s = demo(cell(0, 0).extended_to(CellAt::new(1, 1)));
    assert!(text(&s, Copied::Csv).starts_with("id,order_id\n"));
    assert!(
        text(&s, Copied::Insert).starts_with("INSERT INTO \"public\".\"order_lines\" (\"id\", \"order_id\") VALUES")
    );
    assert_eq!(registry::checked(&s, COPY_HEADERS), Some(true));
    assert!(registry::invoke(&mut s, COPY_HEADERS, &mut Tx::default()));
    assert_eq!(registry::checked(&s, COPY_HEADERS), Some(false));
    assert_eq!(text(&s, Copied::Csv).lines().count(), 2);
    assert!(text(&s, Copied::Insert).starts_with("INSERT INTO \"public\".\"order_lines\" VALUES"));
    assert!(text(&s, Copied::Json).starts_with("[\n  ["));
}

#[test]
fn a_row_copies_as_one_object_and_several_as_an_array_of_whole_rows() {
    let s = demo(cell(2, 3));
    let one = text(&s, Copied::RowJson);
    assert!(one.starts_with("{\"id\": ") && one.contains("\"metadata\": "));
    let s = demo(cell(2, 3).extended_to(CellAt::new(3, 3)));
    let several = text(&s, Copied::RowJson);
    assert!(several.starts_with("[\n  {\"id\": "));
    assert_eq!(several.matches("\"metadata\": ").count(), 2);
}

#[test]
fn column_names_are_those_of_the_selected_columns() {
    assert_eq!(column_names(&demo(cell(2, 0))).as_deref(), Some("id"));
    let s = demo(cell(2, 0).extended_to(CellAt::new(3, 2)));
    assert_eq!(column_names(&s).as_deref(), Some("id, order_id, sku"));
}

#[test]
fn the_commands_need_a_selection_and_widen_it() {
    let mut s = demo(cell(2, 3));
    assert!(registry::is_enabled(&s, COPY));
    assert!(registry::invoke(&mut s, SELECT_ROW, &mut Tx::default()));
    assert_eq!(now(&s), Some(cell(2, 3).whole_rows()));
    assert!(registry::invoke(&mut s, SELECT_COLUMN, &mut Tx::default()));
    assert_eq!(now(&s), Some(cell(2, 3).whole_columns()));
    let at = active(&s).expect("the table's tab is active");
    if let Some((_, ui)) = shown_mut(&mut s, at) {
        ui.clear();
    }
    assert!(!registry::is_enabled(&s, COPY));
}

#[test]
fn other_rows_drop_the_selection_and_the_same_page_keeps_it() {
    let mut s = demo(cell(2, 3));
    if let Some(w) = s.current_mut() {
        w.active_table_do(|table, tab| table.refresh(tab));
    }
    assert_eq!(now(&s), Some(cell(2, 3)));
    if let Some(w) = s.current_mut() {
        w.active_table_do(|table, tab| table.next(tab));
    }
    assert_eq!(now(&s), None);
}

#[test]
fn a_copy_replaced_by_a_later_one_never_reaches_the_clipboard() {
    let mut copying = Copying::default();
    let first = copying.start();
    let second = copying.start();
    assert!(!copying.arrived(first));
    assert!(copying.arrived(second));
    assert!(!copying.arrived(second));
}
