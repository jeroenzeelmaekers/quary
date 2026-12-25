use quary_core::grid::Column;
use quary_core::pasted::Reading;
use quary_core::selection::{CellAt, GridSize, Move, Selection};
use quary_core::split::{Flavor, RunScope};
use quary_core::type_class::TypeClass;
use rune::{CopyError, Key, KeyEvent, Mods, Tx};

use super::commands::{COPY, COPY_HEADERS, SELECT_COLUMN, SELECT_ROW};
use super::copy::{Copied, column_names, is_refused, job};
use super::keys::{self, Press};
use super::layout::Hit;
use super::*;
use crate::commands as registry;
use crate::source::Source;
use crate::table_tab::edit::{Begin, Then};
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
    assert_eq!(press(Some(range), space(), Mods::NONE), Some(Press::Space));
    assert_eq!(press(Some(range), space(), CMD), None);
    assert_eq!(press(None, space(), Mods::NONE), None);
    assert_eq!(selected(range, Key::Escape, Mods::NONE), Some(cell(3, 1)));
    assert_eq!(press(Some(cell(3, 1)), Key::Escape, Mods::NONE), None);
}

#[test]
fn return_f2_and_typing_edit_the_active_cell() {
    let on_cell = |key, mods| press(Some(cell(3, 1)), key, mods);
    let typed = |text: &str| Key::Text(text.into());
    for key in [Key::Enter, Key::Function(2)] {
        assert_eq!(on_cell(key, Mods::NONE), Some(Press::Edit(Begin::Value)));
    }
    for (text, mods) in [("a", Mods::NONE), ("A", SHIFT), ("é", Mods::NONE), ("-", Mods::NONE)] {
        assert_eq!(on_cell(typed(text), mods), Some(Press::Edit(Begin::Typed(text.into()))));
    }
    let ctrl = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    assert_eq!(on_cell(typed("a"), ctrl), None);
    assert_eq!(on_cell(typed("a"), CMD), None);
    assert_eq!(on_cell(Key::Enter, CMD), None);
    assert_eq!(press(None, typed("a"), Mods::NONE), None);
}

#[test]
fn command_v_pastes_where_something_is_selected() {
    let paste = || Key::Command('v');
    assert_eq!(press(Some(cell(3, 1)), paste(), CMD), Some(Press::Paste));
    assert_eq!(press(Some(cell(3, 1)), paste(), Mods { shift: true, ..CMD }), None);
    assert_eq!(press(None, paste(), CMD), None);
}

#[test]
fn copied_cells_also_go_on_the_clipboard_as_quary_reads_them_again() {
    let s = demo(cell(0, 0).extended_to(CellAt::new(1, 1)));
    let copied = job(&s, Copied::Cells).expect("cells are selected").cells();
    let copied = copied.expect("they are few enough");
    let block = match read_cells(copied.as_bytes()) {
        Some(Ok(Reading::Block(block))) => block,
        other => panic!("it is read as {other:?}"),
    };
    assert_eq!((block.rows().len(), block.columns()), (2, 2));
    assert!(read_cells(b"quary-cells 2\n1").is_none());
    let csv = job(&s, Copied::Csv).expect("cells are selected");
    assert_eq!(csv.cells(), None);
}

#[test]
fn a_copy_the_clipboard_refused_is_tried_again_as_text() {
    assert!(is_refused(&Err(CopyError::Failed("no such type".to_owned()))));
    assert!(!is_refused(&Ok(())));
    assert!(!is_refused(&Err(CopyError::Superseded)), "what replaced it stays");
}

#[test]
fn the_format_of_copied_cells_has_a_name_that_macos_takes() {
    let is_plain = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    assert!(CELLS.contains('.') && CELLS.split('.').all(is_plain), "{CELLS}");
    let info = include_str!("../../../../packaging/macos/Info.plist");
    let (bundle, _) = CELLS.rsplit_once('.').expect("it is a name under the app's");
    assert!(info.contains(&format!("<string>{bundle}</string>")), "{bundle}");
}

#[test]
fn backspace_and_forward_delete_delete_the_selected_rows() {
    for key in [Key::Backspace, Key::Delete] {
        assert_eq!(press(Some(cell(3, 1)), key.clone(), Mods::NONE), Some(Press::Delete));
        assert_eq!(press(Some(cell(3, 1)), key.clone(), CMD), None);
        assert_eq!(press(None, key, Mods::NONE), None);
    }
}

#[test]
fn copying_a_cell_with_a_staged_edit_gives_the_edit() {
    let mut s = demo(cell(0, 3));
    let table = s.current_mut().and_then(|w| w.active_table_mut());
    let table = table.expect("a table is shown");
    let typed = Begin::Typed("Standing desk".into());
    table
        .edit_cell(CellAt::new(0, 3), typed)
        .expect("the cell can be edited");
    assert_eq!(table.finish_edit(Then::Stay), Ok(true));
    assert_eq!(text(&s, Copied::Cells), "Standing desk");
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
    let first = copying.start(Some(4));
    let second = copying.start(Some(4));
    assert!(!copying.arrived(first, Some(4)));
    assert!(copying.arrived(second, Some(4)));
    assert!(!copying.arrived(second, Some(4)));
}

#[test]
fn a_copy_written_after_something_else_was_copied_leaves_the_clipboard_alone() {
    let mut copying = Copying::default();
    let slow = copying.start(Some(4));
    assert!(!copying.arrived(slow, Some(5)));
    assert!(!copying.arrived(slow, Some(4)), "it was dropped");
}

/// A grid of `rows`, each an id and a name.
fn people(rows: &[(&str, &str)]) -> Grid {
    let value = |v: &str| -> Option<Box<str>> { Some(v.into()) };
    let mut grid = Grid::default();
    grid.begin(vec![
        Column::new(0, "id", "int4", TypeClass::Number),
        Column::new(1, "name", "text", TypeClass::Text),
    ]);
    grid.push(
        rows.iter()
            .map(|&(id, name)| Box::from([value(id), value(name)]))
            .collect(),
    );
    grid
}

#[test]
fn a_few_cells_with_large_values_are_not_a_small_copy() {
    let mut s = demo(cell(0, 0).extended_to(CellAt::new(1, 1)));
    let small = |s: &AppState| job(s, Copied::Json).expect("something is selected").is_small();
    assert!(small(&s));
    let large = "x".repeat(600_000);
    if let Some(table) = s.current_mut().and_then(|w| w.active_table_mut()) {
        table.grid = people(&[("1", large.as_str()), ("2", large.as_str())]);
    }
    assert!(!small(&s));
}

#[test]
fn a_reload_keeps_the_selection_only_on_the_same_rows() {
    let before = people(&[("1", "Ada"), ("2", "Bo"), ("3", "Cy")]);
    let names = |key: &[&str]| -> Vec<String> { key.iter().map(|&name| name.to_owned()).collect() };
    let kept = |selection, rows: &[(&str, &str)], key: &[&str]| {
        let mut ui = ui(Some(selection));
        ui.reloaded(&before, &people(rows), &names(key));
        ui.selection().is_some()
    };
    let renamed = [("1", "Ada"), ("2", "Bob"), ("3", "Cy")];
    assert!(kept(cell(1, 1), &renamed, &["id"]), "the key still tells it is row 2");
    assert!(!kept(cell(1, 1), &renamed, &[]));
    assert!(kept(cell(0, 1), &renamed, &[]), "row 1 did not change");
    let inserted = [("0", "Zoe"), ("1", "Ada"), ("2", "Bo"), ("3", "Cy")];
    assert!(!kept(cell(1, 1), &inserted, &["id"]));
    let added = [("1", "Ada"), ("2", "Bo"), ("3", "Cy"), ("4", "Di")];
    assert!(kept(cell(1, 1), &added, &["id"]));
    assert!(
        !kept(Selection::column(1), &added, &["id"]),
        "it would cover a row more"
    );
    assert!(!kept(cell(2, 1), &[("1", "Ada")], &["id"]));
    assert!(!kept(cell(1, 1), &renamed, &["id", "gone"]), "no such key to go by");
}

#[test]
fn a_reload_tells_rows_apart_by_a_key_that_is_hidden() {
    let hiding = |rows: &[(&str, &str)]| {
        let mut grid = people(rows);
        grid.arrange(&["name"]);
        grid
    };
    let before = hiding(&[("1", "Ada"), ("2", "Ada")]);
    for key in [vec!["id".to_owned()], Vec::new()] {
        let mut ui = ui(Some(cell(1, 0)));
        ui.reloaded(&before, &hiding(&[("1", "Ada"), ("2", "Ada")]), &key);
        assert!(ui.selection().is_some());
        ui.reloaded(&before, &hiding(&[("0", "Ada"), ("1", "Ada"), ("2", "Ada")]), &key);
        assert!(ui.selection().is_none(), "the same names, but another row");
    }
}

#[test]
fn a_screen_reader_hears_how_much_is_selected() {
    let extent = |selection: Selection| speech::extent(&selection.area(SIZE).expect("the grid has cells"), SIZE);
    assert_eq!(extent(cell(3, 1)), None);
    let range = cell(3, 1).extended_to(CellAt::new(5, 2));
    assert_eq!(extent(range).as_deref(), Some("3 rows by 2 columns selected"));
    assert_eq!(extent(Selection::row(3)).as_deref(), Some("1 row selected"));
    assert_eq!(extent(range.whole_columns()).as_deref(), Some("2 columns selected"));
    let all = Selection::all(SIZE).and_then(extent);
    assert_eq!(all.as_deref(), Some("Everything selected, 100 rows by 5 columns"));
}

#[test]
fn a_row_says_which_of_its_cells_are_selected() {
    let grid = people(&[("1", "Ada")]);
    let columns =
        |selection: Selection| speech::columns(&selection.area(grid.size()).expect("the grid has cells"), &grid);
    assert_eq!(columns(cell(0, 1)).as_deref(), Some("name selected"));
    assert_eq!(columns(Selection::row(0)), None);
}

#[test]
fn an_open_grid_menu_holds_back_the_commands_of_the_editor_behind_it() {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    scenes::rows(&mut s);
    let at = active(&s).expect("the query's tab is active");
    let result = |s: &AppState| shown(s, at).and_then(|grid| Some(grid.result?.id));
    let run = KeyEvent {
        key: Key::Command('r'),
        mods: CMD,
    };
    let before = result(&s);
    assert!(before.is_some());
    if let Some((_, ui)) = shown_mut(&mut s, at) {
        ui.menu = Some(PointerPress { x: 0.0, y: 0.0 });
    }
    assert!(registry::on_key(&mut s, &run, &mut Tx::default()), "the key is taken");
    assert_eq!(result(&s), before, "nothing ran");
    if let Some((_, ui)) = shown_mut(&mut s, at) {
        ui.menu = None;
    }
    assert!(registry::on_key(&mut s, &run, &mut Tx::default()));
    assert_ne!(result(&s), before);
}

#[test]
fn a_page_that_fails_or_changes_closes_the_menu_over_the_one_before() {
    let changes: [fn(&mut Workspace); 2] = [
        |w| table_tab::scenes::failed(w, "the connection was lost"),
        |w| w.active_table_do(|table, tab| table.next(tab)),
    ];
    for change in changes {
        let mut s = demo(cell(2, 3));
        let at = active(&s).expect("the table's tab is active");
        if let Some((_, ui)) = shown_mut(&mut s, at) {
            ui.menu = Some(PointerPress { x: 0.0, y: 0.0 });
        }
        assert!(s.current().is_some_and(has_menu));
        if let Some(w) = s.current_mut() {
            changing(w, &mut Tx::default(), change);
        }
        assert!(!s.current().is_some_and(has_menu));
    }
}

#[test]
fn a_new_run_closes_the_menu_of_the_pinned_result_it_leaves() {
    let mut s = AppState::new(None);
    windows::open_workspace(&mut s, Source::demo());
    scenes::rows(&mut s);
    let at = active(&s).expect("the query's tab is active");
    if let Some((_, ui)) = shown_mut(&mut s, at) {
        ui.menu = Some(PointerPress { x: 0.0, y: 0.0 });
    }
    let q = s.current_mut().and_then(|w| w.active_query_mut());
    let q = q.expect("a query tab is active");
    q.toggle_pin();
    let pinned = q.output.shown();
    assert!(q.start(at.tab, RunScope::All, Flavor::Postgres).is_some());
    q.output.show(pinned);
    assert!(!s.current().is_some_and(has_menu));
}

#[test]
fn filtering_from_the_menu_takes_the_place_it_was_asked_for_on() {
    let range = cell(2, 1).extended_to(CellAt::new(4, 3));
    let mut ui = ui(Some(range));
    ui.menu_on = Some(Hit::Cell(CellAt::new(3, 2)));
    ui.select_menu_place(SIZE);
    assert_eq!(ui.selection(), Some(cell(3, 2)));
    ui.menu_on = Some(Hit::Header(4));
    ui.select_menu_place(SIZE);
    assert_eq!(ui.selection().map(|s| s.active().column), Some(4));
    ui.forget_menu();
    ui.selection = Some(range);
    ui.select_menu_place(SIZE);
    assert_eq!(
        ui.selection(),
        Some(range),
        "a menu from the keyboard is on the active cell"
    );
}

#[test]
fn a_header_offers_only_its_missing_values_and_a_row_number_no_filter() {
    let offered =
        |on: Option<Hit>| -> Vec<&str> { table_tab::CELL.into_iter().filter(|id| view::fits(id, on)).collect() };
    assert_eq!(offered(None), table_tab::CELL);
    assert_eq!(offered(Some(Hit::Cell(CellAt::new(0, 0)))), table_tab::CELL);
    assert_eq!(offered(Some(Hit::Header(1))), [table_tab::BY_NULL]);
    assert!(offered(Some(Hit::RowNumber(1))).is_empty() && offered(Some(Hit::Corner)).is_empty());
    assert!(view::fits(COPY, Some(Hit::Corner)));
}

#[test]
fn a_command_for_a_column_takes_the_one_under_the_open_menu() {
    let mut ui = ui(Some(cell(2, 1).extended_to(CellAt::new(4, 3))));
    assert_eq!(ui.target_column(SIZE), Some(1), "the active cell's");
    ui.menu_on = Some(Hit::Header(3));
    assert_eq!(ui.target_column(SIZE), Some(3));
    assert_eq!(ui.target_column(GridSize { rows: 0, columns: 5 }), None);
    ui.forget_menu();
    ui.clear();
    assert_eq!(ui.target_column(SIZE), None);
}
