//! Tests on a table as it is laid out and drawn, with keys, an input method and the pointer
//! editing it.

use quary_core::changes::CommitError;
use quary_core::selection::{CellAt, Selection};
use rune::{ClipboardOffer, ElementInfo, Ime, Key, KeyEvent, Mods, Runtime};

use quary_core::error::DbError;
use quary_core::grid::{Column, Row};
use quary_core::prefs::Appearance;

use super::commands::{REVERT, REVERT_ROW, SET_NULL, UNDO};
use super::tests::{answer, run_of};
use super::view::EDITOR;
use super::*;
use crate::session::{RunUpdate, TabJob};
use crate::source::Source;
use crate::state::AppState;
use crate::table_tab::GRID;
use crate::table_tab::commit::tests::window;
use crate::table_tab::commit::{COMMIT, DISCARD, PREVIEW};
use crate::{commands as registry, windows};

const FRAME: f64 = 1.0 / 60.0;
/// How many frames the colours of another theme take to fade in, and some to spare.
const FADE_FRAMES: usize = 60;
/// Closer than this, in points, two edges are the same.
const SAME: f32 = 0.5;
const PRODUCT: CellAt = CellAt { row: 2, column: 3 };

struct Screen {
    rt: Runtime<AppState>,
}

/// A page asked for and not there yet, with what the page shown holds.
struct Asked {
    job: u64,
    columns: Vec<Column>,
    rows: Vec<Row>,
}

impl Screen {
    /// The order lines, with the focus on the product of the third row.
    fn open() -> Screen {
        Screen::of((1200.0, 800.0))
    }

    fn of(size: (f32, f32)) -> Screen {
        let mut s = AppState::new(None);
        let id = s.open(Source::demo());
        s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
        let w = s.workspace_mut(id).expect("the workspace was just opened");
        w.connect();
        let lines = w.tables.iter().find(|t| t.object.name == "order_lines").cloned();
        let lines = lines.expect("the demo has order lines");
        w.open_object_in_new_tab(lines.kind, &lines.object);
        let mut screen = Screen { rt: window(s, size) };
        screen.draw();
        screen.rt.update(|s, tx| {
            let table = s.current_mut().and_then(|w| w.active_table_mut());
            table.expect("a table is shown").ui.select(Selection::cell(PRODUCT));
            tx.focus(GRID, false);
        });
        screen.draw();
        screen
    }

    fn draw(&mut self) {
        for _ in 0..3 {
            self.rt.frame(FRAME);
        }
    }

    fn key(&mut self, key: Key) {
        self.key_with(key, Mods::NONE);
    }

    fn key_with(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent { key, mods });
        self.draw();
    }

    fn select(&mut self, cell: CellAt) {
        self.rt.update(move |s, _| {
            let table = s.current_mut().and_then(|w| w.active_table_mut());
            table.expect("a table is shown").ui.select(Selection::cell(cell));
        });
        self.draw();
    }

    /// Asks for page `page`, whose answer waits for [`Screen::arrive`].
    fn ask(&mut self, page: u64) -> Asked {
        let table = self.table();
        let rows = (0..table.grid.len()).filter_map(|i| table.grid.row(i));
        let (columns, rows) = (table.grid.shown_columns().to_vec(), rows.map(Box::from).collect());
        let w = self.rt.state.current().expect("the workspace is open");
        let tab = w.active_tab.expect("a tab is active");
        let mut job = 0;
        self.rt.update(|s, _| {
            let table = s.current_mut().and_then(|w| w.active_table_mut());
            job = run_of(&table.expect("a table is shown").go(tab, page)).0;
        });
        self.draw();
        Asked { job, columns, rows }
    }

    fn arrive(&mut self, asked: Asked) {
        let Asked { job, columns, rows } = asked;
        self.rt.update(move |s, _| {
            let table = s.current_mut().and_then(|w| w.active_table_mut());
            answer(table.expect("a table is shown"), job, columns, rows);
        });
        self.draw();
    }

    fn table(&self) -> &TableTab {
        let table = self.rt.state.current().and_then(|w| w.active_table());
        table.expect("a table is shown")
    }

    fn active(&self) -> Option<CellAt> {
        self.table().ui.selection().map(|s| s.active())
    }

    fn staged(&self) -> Option<CellValue<'_>> {
        self.table()
            .changed(PRODUCT.row, PRODUCT.column)
            .map(|changed| changed.value)
    }

    fn typed(&self) -> Option<&str> {
        self.table().editing().map(|(_, field)| field.text.text.as_str())
    }

    fn element(&self, path: &str) -> Option<ElementInfo> {
        let path = format!("/{path}");
        let mut elements = self.rt.elements().into_iter();
        elements.find(|e| !e.exiting && e.path.contains(GRID) && e.path.ends_with(&path))
    }

    fn rect(&self, path: &str) -> [f32; 4] {
        self.element(path).unwrap_or_else(|| panic!("{path} is not drawn")).rect
    }

    /// Empties the number at `cell` and presses Return, which its column refuses.
    fn empty(&mut self, cell: CellAt) {
        self.select(cell);
        self.key(Key::Enter);
        while self.typed().is_some_and(|text| !text.is_empty()) {
            let before = self.typed().map(str::len);
            self.key(Key::Backspace);
            assert!(self.typed().map(str::len) < before, "Backspace takes a digit");
        }
        self.key(Key::Enter);
        assert_eq!(self.typed(), Some(""));
    }

    fn click(&mut self, cell: CellAt) {
        self.click_on(self.rect(&format!("{}/c{}", cell.row, cell.column)));
    }

    /// Clicks the middle of `rect`.
    fn click_on(&mut self, rect: [f32; 4]) {
        let [x, y, width, height] = rect;
        let (x, y) = (x + width / 2.0, y + height / 2.0);
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.draw();
    }

    /// Where the header is of the column named `name`, whatever else it says.
    fn header(&self, name: &str) -> [f32; 4] {
        let elements = self.rt.elements();
        let mut headers = elements.iter().filter(|e| e.role == "columnheader");
        let is_named = |e: &&ElementInfo| e.accessible_name.as_deref().is_some_and(|said| said.starts_with(name));
        headers.find(is_named).expect("the columns have headers").rect
    }

    /// Asks for the context menu in the middle of `rect`.
    fn ask_menu(&mut self, rect: [f32; 4]) {
        let [x, y, width, height] = rect;
        let (x, y) = (x + width / 2.0, y + height / 2.0);
        self.rt.pointer_move(x, y);
        self.rt.secondary_down(x, y);
        self.rt.secondary_up(x, y);
        self.draw();
    }

    fn shows_menu(&self) -> bool {
        self.rt.state.current().is_some_and(crate::grid::has_menu)
    }
}

#[test]
fn return_opens_the_editor_over_its_cell_with_the_focus() {
    let mut screen = Screen::open();
    screen.key(Key::Enter);
    let cell = screen.rect("2/c3");
    let editor = screen.rect("2/cell-editor");
    assert!(
        (cell[0] - editor[0]).abs() < SAME && (cell[2] - editor[2]).abs() < SAME,
        "the editor is at {editor:?} and the cell at {cell:?}"
    );
    let input = screen.element(EDITOR).expect("the editor is drawn");
    assert!(input.focused, "the editor has the focus");
    assert_eq!(screen.typed(), screen.table().grid.value(2, 3));
}

#[test]
fn typing_replaces_the_value_and_return_stages_it_and_moves_down() {
    let mut screen = Screen::open();
    screen.key(Key::Text("n".into()));
    screen.key(Key::Text("o".into()));
    assert_eq!(screen.typed(), Some("no"));
    screen.key(Key::Enter);
    assert_eq!((screen.typed(), screen.staged()), (None, Some(CellValue::Text("no"))));
    assert_eq!(screen.active(), Some(CellAt::new(3, 3)));
    screen.key(Key::Down);
    assert_eq!(screen.active(), Some(CellAt::new(4, 3)), "the grid has the focus back");
}

#[test]
fn escape_drops_what_was_typed_and_gives_the_grid_its_keys_back() {
    let mut screen = Screen::open();
    screen.key(Key::Text("n".into()));
    screen.key(Key::Escape);
    assert_eq!((screen.typed(), screen.staged()), (None, None));
    screen.key(Key::Right);
    assert_eq!(screen.active(), Some(CellAt::new(2, 4)));
}

#[test]
fn tab_waits_for_an_input_method_and_then_stages_and_moves_right() {
    let mut screen = Screen::open();
    screen.key(Key::Enter);
    screen.rt.ime(Ime::Preedit("か".into(), None, Vec::new()));
    screen.draw();
    screen.key(Key::Tab);
    assert!(screen.typed().is_some() && screen.staged().is_none());
    screen.rt.ime(Ime::Commit("火".into()));
    screen.draw();
    screen.key(Key::Tab);
    assert_eq!(screen.typed(), None);
    let staged = screen.staged();
    assert!(
        matches!(staged, Some(CellValue::Text(text)) if text.contains('火')),
        "{staged:?} was staged"
    );
    assert_eq!(screen.active(), Some(CellAt::new(2, 4)));
}

#[test]
fn a_double_click_edits_a_cell_and_a_click_elsewhere_stages_it() {
    let mut screen = Screen::open();
    screen.click(PRODUCT);
    screen.click(PRODUCT);
    assert!(screen.typed().is_some(), "the editor is open");
    screen.key(Key::Text("n".into()));
    screen.click(CellAt::new(8, 4));
    assert_eq!(screen.typed(), None);
    assert!(screen.staged().is_some());
    assert_eq!(screen.active(), Some(CellAt::new(8, 4)));
}

#[test]
fn the_edit_command_opens_the_editor_and_closing_the_tab_asks_once_it_is_changed() {
    let mut screen = Screen::open();
    screen.rt.update(|s, tx| {
        registry::press(s, EDIT, tx);
    });
    screen.draw();
    assert!(screen.element(EDITOR).is_some_and(|input| input.focused));
    let asks = |screen: &Screen| {
        let w = screen.rt.state.current().expect("the workspace is open");
        let tab = w.active_tab.and_then(|id| w.tab(id)).expect("a tab is active");
        (tab.is_dirty(), tab.asks_before_closing())
    };
    assert_eq!(asks(&screen), (false, false));
    screen.key(Key::Text("n".into()));
    assert_eq!(asks(&screen), (true, true));
    screen.key(Key::Enter);
    assert_eq!(asks(&screen), (true, true));
}

#[test]
fn typing_goes_on_in_the_same_editor_while_the_page_is_read_again() {
    for moved in [false, true] {
        let mut screen = Screen::open();
        screen.key(Key::Text("n".into()));
        let mut asked = screen.ask(0);
        screen.key(Key::Text("o".into()));
        if moved {
            asked.rows.remove(0);
        }
        screen.arrive(asked);
        screen.key(Key::Text("w".into()));
        assert_eq!((screen.typed(), screen.table().edited_rows()), (Some("now"), 0));
        screen.key(Key::Enter);
        let row = PRODUCT.row - usize::from(moved);
        let staged = screen.table().changed(row, PRODUCT.column).map(|c| c.value);
        assert_eq!(staged, Some(CellValue::Text("now")), "moved: {moved}");
        assert_eq!(screen.active(), Some(CellAt::new(row + 1, PRODUCT.column)));
    }
}

#[test]
fn an_input_method_goes_on_composing_while_the_page_is_read_again() {
    let mut screen = Screen::open();
    screen.key(Key::Enter);
    let mut asked = screen.ask(0);
    screen.rt.ime(Ime::Preedit("か".into(), None, Vec::new()));
    screen.draw();
    asked.rows.remove(0);
    screen.arrive(asked);
    assert!(
        screen
            .table()
            .editing()
            .is_some_and(|(_, field)| field.text.is_composing()),
        "the composition is unfinished"
    );
    screen.rt.ime(Ime::Commit("火".into()));
    screen.draw();
    let typed = screen.typed().expect("the editor is open");
    assert!(typed.contains('火') && !typed.contains('か'), "{typed}");
}

#[test]
fn keys_typed_after_the_row_or_the_page_is_gone_start_no_edit() {
    let mut screen = Screen::open();
    screen.key(Key::Text("n".into()));
    let mut asked = screen.ask(0);
    asked.rows.remove(PRODUCT.row);
    screen.arrive(asked);
    screen.key(Key::Text("o".into()));
    assert_eq!((screen.typed(), screen.table().edited_rows()), (None, 1));
    assert!(
        screen
            .table()
            .refusal()
            .is_some_and(|why| why.contains("Its edit is kept"))
    );

    let mut screen = Screen::open();
    screen.key(Key::Text("n".into()));
    let asked = screen.ask(1);
    screen.key(Key::Text("o".into()));
    assert_eq!((screen.typed(), screen.staged()), (None, Some(CellValue::Text("n"))));
    screen.arrive(asked);
    screen.key(Key::Text("w".into()));
    assert_eq!((screen.typed(), screen.table().edited_rows()), (None, 1));
}

#[test]
fn return_with_shift_starts_a_new_line() {
    let mut screen = Screen::open();
    screen.key(Key::Text("a".into()));
    let shift = Mods {
        shift: true,
        ..Mods::NONE
    };
    screen.key_with(Key::Enter, shift);
    screen.key(Key::Text("b".into()));
    assert_eq!(screen.typed(), Some("a\nb"));
    assert_eq!(screen.staged(), None);
}

#[test]
fn an_emptied_number_keeps_its_editor_and_the_bar_says_why_in_a_small_window() {
    let mut screen = Screen::of((720.0, 420.0));
    screen.empty(CellAt::new(1, 4));
    let elements = screen.rt.elements();
    let line = elements.iter().find(|e| e.key.as_deref() == Some("edit-refused"));
    let [x, _, width, _] = line.expect("the bottom bar says why").rect;
    assert!(x + width <= 720.0 && width > 150.0, "the reason is {width} wide at {x}");
    screen.key(Key::Text("7".into()));
    screen.key(Key::Enter);
    assert_eq!(screen.typed(), None);
}

#[test]
fn the_line_that_says_why_does_not_hide_the_lowest_row() {
    let mut screen = Screen::of((720.0, 420.0));
    let [_, top, _, height] = screen.rect("viewport");
    let bottom = top + height;
    let lowest = (0..40)
        .take_while(|row| {
            let cell = screen.element(&format!("{row}/c4"));
            cell.is_some_and(|cell| cell.rect[1] + cell.rect[3] <= bottom + SAME)
        })
        .last()
        .expect("a whole row is on screen");
    screen.empty(CellAt::new(lowest, 4));
    for _ in 0..10 {
        screen.draw();
    }
    let [_, top, _, height] = screen.rect("viewport");
    assert!(top + height < bottom - SAME, "the line takes room from the grid");
    let cell = screen.rect(&format!("{lowest}/c4"));
    assert!(
        cell[1] + cell[3] <= top + height + SAME,
        "row {lowest} at {cell:?} is under the line"
    );
}

#[test]
fn a_click_elsewhere_that_takes_the_last_edit_back_reads_an_altered_table_again() {
    let mut screen = Screen::open();
    let before = screen.table().grid.value(PRODUCT.row, PRODUCT.column);
    let before = before.expect("the product has a name").to_owned();
    screen.key(Key::Text("n".into()));
    screen.key(Key::Enter);
    screen.rt.update(|s, _| {
        let w = s.current_mut().expect("the workspace is open");
        w.active_table_do(|table, tab| {
            let jobs = table.start_commit(tab).expect("there is an edit to commit");
            let [TabJob::Apply(apply)] = jobs.as_slice() else {
                panic!("a commit and nothing else was asked for");
            };
            let changes = vec!["column \"note\" is new".to_owned()];
            table.applied(tab, apply.job, Err(CommitError::Altered(changes)))
        });
    });
    screen.draw();
    screen.select(PRODUCT);
    for letter in before.chars() {
        screen.key(Key::Text(letter.to_string()));
    }
    assert!(screen.typed().is_some() && screen.table().edited_rows() == 1);
    screen.click(CellAt::new(5, 4));
    assert_eq!((screen.typed(), screen.table().edited_rows()), (None, 0));
    assert!(!screen.table().is_due_again(), "it was read again");
}

#[test]
fn escape_leaves_a_refused_editor_that_lost_the_focus() {
    let mut screen = Screen::open();
    screen.empty(CellAt::new(1, 4));
    for elsewhere in [CellAt::new(5, 3), CellAt::new(5, 3), CellAt::new(6, 3)] {
        screen.click(elsewhere);
        assert_eq!(screen.typed(), Some(""), "the refused text is not dropped by a click");
        assert_eq!(screen.active(), Some(CellAt::new(1, 4)));
    }
    screen.key(Key::Escape);
    assert_eq!((screen.typed(), screen.table().refusal()), (None, None));
    assert_eq!(screen.table().edited_rows(), 0);
}

#[test]
fn the_keys_of_the_grid_leave_a_refused_editor_and_its_cell_as_they_are() {
    let mut screen = Screen::open();
    let refused = CellAt::new(1, 4);
    screen.empty(refused);
    screen.click(CellAt::new(5, 3));
    assert!(screen.element(EDITOR).is_some_and(|input| !input.focused));
    let shift = Mods {
        shift: true,
        ..Mods::NONE
    };
    for (key, mods) in [
        (Key::Down, Mods::NONE),
        (Key::Right, shift),
        (Key::Text(" ".into()), shift),
        (Key::Command('a'), Mods::CMD),
        (Key::Tab, Mods::NONE),
    ] {
        let pressed = format!("{key:?}");
        screen.key_with(key, mods);
        let selected = screen.table().ui.selection();
        assert_eq!(selected, Some(Selection::cell(refused)), "{pressed}");
        assert_eq!(screen.typed(), Some(""), "{pressed}");
    }
    for command in ["grid.select_row", "grid.select_column"] {
        screen.rt.update(move |s, tx| {
            crate::commands::press(s, command, tx);
        });
        screen.draw();
        let selected = screen.table().ui.selection();
        assert_eq!(selected, Some(Selection::cell(refused)), "{command}");
    }
    screen.key(Key::Escape);
    screen.key(Key::Down);
    assert_eq!(screen.active(), Some(CellAt::new(2, 4)), "the keys move again");
}

#[test]
fn a_right_click_elsewhere_opens_no_menu_while_a_text_is_refused() {
    let mut screen = Screen::open();
    let refused = CellAt::new(1, 4);
    screen.empty(refused);
    let header = screen.header("order_id");
    let cell = screen.rect("5/c3");
    for place in [cell, header] {
        screen.ask_menu(place);
        assert!(!screen.shows_menu(), "at {place:?}");
        assert_eq!((screen.active(), screen.typed()), (Some(refused), Some("")));
    }
    screen.key(Key::Text("7".into()));
    screen.key(Key::Text("7".into()));
    assert_eq!(screen.typed(), Some("77"), "the editor kept the focus");
    screen.ask_menu(cell);
    assert!(screen.shows_menu(), "a text the column takes is staged first");
    assert_eq!((screen.active(), screen.typed()), (Some(CellAt::new(5, 3)), None));
    assert_eq!(screen.table().edited_rows(), 1);
}

#[test]
fn sorting_stages_an_open_edit_first_and_waits_for_a_text_that_is_refused() {
    let mut screen = Screen::open();
    let refused = CellAt::new(1, 4);
    screen.empty(refused);
    screen.click_on(screen.header("order_id"));
    let kept = |screen: &Screen| {
        assert!(screen.table().sort.is_empty(), "another order would drop the text");
        assert_eq!((screen.active(), screen.typed()), (Some(refused), Some("")));
    };
    kept(&screen);
    screen.rt.update(|s, tx| {
        crate::commands::press(s, "table.sort_ascending", tx);
    });
    screen.draw();
    kept(&screen);
    screen.key(Key::Escape);
    screen.select(PRODUCT);
    screen.key(Key::Text("n".into()));
    screen.click_on(screen.header("order_id"));
    assert_eq!((screen.typed(), screen.table().edited_rows()), (None, 1));
    assert_eq!(screen.table().sort.len(), 1);
}

#[test]
fn a_page_that_fails_while_typing_says_the_edit_may_be_half() {
    let mut screen = Screen::open();
    screen.key(Key::Text("n".into()));
    let Asked { job, .. } = screen.ask(0);
    screen.key(Key::Text("o".into()));
    screen.rt.update(move |s, _| {
        let w = s.current_mut().expect("the workspace is open");
        let tab = w.active_tab.expect("a tab is active");
        let table = w.active_table_mut().expect("a table is shown");
        table.apply(tab, job, RunUpdate::Ended(Err(DbError::new("connection closed"))));
    });
    screen.draw();
    screen.key(Key::Text("w".into()));
    assert_eq!((screen.typed(), screen.table().edited_rows()), (None, 1));
    let elements = screen.rt.elements();
    assert!(elements.iter().any(|e| e.key.as_deref() == Some("edit-refused")));
    let said = screen.table().refusal();
    assert!(
        said.is_some_and(|why| why.contains("as far as it was typed")),
        "{said:?}"
    );
}

#[test]
fn edit_cell_from_the_context_menu_leaves_the_focus_in_the_editor() {
    let mut screen = Screen::open();
    let [x, y, width, height] = screen.rect("2/c3");
    screen.rt.pointer_move(x + width / 2.0, y + height / 2.0);
    screen.rt.secondary_down(x + width / 2.0, y + height / 2.0);
    screen.rt.secondary_up(x + width / 2.0, y + height / 2.0);
    screen.draw();
    let elements = screen.rt.elements();
    let item = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("grid-menu/cell.edit"));
    let [x, y, width, height] = item.expect("the menu offers it").rect;
    let (x, y) = (x + width / 2.0, y + height / 2.0);
    screen.rt.pointer_move(x, y);
    screen.rt.pointer_down(x, y);
    screen.rt.pointer_up(x, y);
    for _ in 0..10 {
        screen.draw();
    }
    assert!(screen.element(EDITOR).is_some_and(|input| input.focused));
    screen.key(Key::Text("~".into()));
    assert!(screen.typed().is_some_and(|text| text.contains('~')));
}

#[test]
fn the_editor_stays_on_screen_and_has_room_for_its_text() {
    let mut screen = Screen::open();
    let low = CellAt::new(60, 4);
    screen.select(low);
    screen.key(Key::Enter);
    for _ in 0..3 {
        screen.key_with(
            Key::Enter,
            Mods {
                shift: true,
                ..Mods::NONE
            },
        );
    }
    for _ in 0..10 {
        screen.draw();
    }
    let cell = screen.rect("60/c4");
    let editor = screen.rect("60/cell-editor");
    let viewport = screen.rect("viewport");
    assert!(editor[2] >= 120.0, "the editor is {} wide", editor[2]);
    assert!(editor[3] > cell[3] * 2.0, "the editor holds four lines");
    assert!(
        editor[1] < cell[1] && editor[1] + editor[3] <= viewport[1] + viewport[3] + SAME,
        "the editor at {editor:?} leaves the grid at {viewport:?}"
    );
}

#[test]
fn rows_behind_the_structure_can_be_neither_edited_nor_committed() {
    let mut screen = Screen::open();
    screen.rt.update(|s, tx| {
        registry::press(s, SET_NULL, tx);
    });
    let acts = [
        EDIT, SET_NULL, REVERT, REVERT_ROW, ADD, DUPLICATE, DELETE, UNDO, COMMIT, PREVIEW, DISCARD,
    ];
    for id in acts {
        assert!(registry::is_enabled(&screen.rt.state, id), "{id}");
    }
    screen.rt.update(|s, _| {
        if let Some(w) = s.current_mut() {
            w.active_structure_do(TableTab::show_structure);
        }
    });
    for id in acts {
        assert!(!registry::is_enabled(&screen.rt.state, id), "{id}");
    }
    assert_eq!(screen.table().edited_rows(), 1);
}

#[test]
fn an_edited_cell_takes_the_colours_of_the_theme_the_settings_change_to() {
    let mut screen = Screen::open();
    screen.key(Key::Text("n".into()));
    screen.key(Key::Enter);
    let mut mark = |appearance| {
        screen
            .rt
            .update(move |s, _| s.prefs.update(|settings| settings.appearance = appearance));
        for _ in 0..FADE_FRAMES {
            screen.rt.frame(FRAME);
        }
        let mut drawn = screen.rt.elements().into_iter();
        let bar = drawn.find(|e| !e.exiting && e.key.as_deref() == Some("edited-bar"));
        bar.expect("the edit is marked").fill
    };
    let light = mark(Appearance::Light);
    assert_ne!(mark(Appearance::Dark), light);
    assert_eq!(mark(Appearance::Light), light);
}

#[test]
fn backspace_deletes_the_row_and_keeps_it_again_but_edits_text_in_an_editor() {
    let mut screen = Screen::open();
    screen.key(Key::Backspace);
    assert_eq!(screen.table().row_mark(PRODUCT.row), Some(RowMark::Deleted));
    screen.key(Key::Backspace);
    assert_eq!(screen.table().row_mark(PRODUCT.row), None);
    screen.key(Key::Text("n".into()));
    screen.key(Key::Text("o".into()));
    screen.key(Key::Backspace);
    assert_eq!(screen.typed(), Some("n"));
    assert_eq!(screen.table().row_mark(PRODUCT.row), None);
}

#[test]
fn a_held_backspace_deletes_once_and_a_second_press_after_a_new_row_went_does_nothing() {
    let mut screen = Screen::open();
    let backspace = KeyEvent {
        key: Key::Backspace,
        mods: Mods::NONE,
    };
    screen.key(Key::Backspace);
    screen.rt.repeat_key(backspace.clone());
    screen.draw();
    assert_eq!(screen.table().row_mark(PRODUCT.row), Some(RowMark::Deleted));
    screen.key(Key::Backspace);
    screen.rt.update(|s, tx| {
        registry::press(s, ADD, tx);
    });
    screen.draw();
    screen.key(Key::Backspace);
    screen.rt.repeat_key(backspace);
    screen.draw();
    screen.key(Key::Backspace);
    assert_eq!((screen.table().edited_rows(), screen.active()), (0, None));
    screen.key(Key::Down);
    assert_eq!(
        screen.active(),
        Some(CellAt::default()),
        "the grid still has the focus, and the first cell is next"
    );
    screen.key_with(Key::Command('i'), Mods::CMD);
    assert_eq!(screen.table().edited_rows(), 1, "one press adds one row");
    for held in ['i', 'd'] {
        screen.rt.repeat_key(KeyEvent {
            key: Key::Command(held),
            mods: Mods::CMD,
        });
        screen.draw();
        assert_eq!(screen.table().edited_rows(), 1, "a held key adds no rows");
    }
}

#[test]
fn a_row_added_far_below_is_scrolled_to_and_takes_what_is_typed() {
    let mut screen = Screen::open();
    let rows = screen.table().grid.len();
    screen.rt.update(|s, tx| {
        registry::press(s, ADD, tx);
    });
    screen.draw();
    assert_eq!(screen.active(), Some(CellAt::new(rows, 0)));
    assert!(
        screen.element(&format!("{rows}/c0")).is_some(),
        "the new row is in sight"
    );
    screen.key(Key::Text("7".into()));
    screen.key(Key::Enter);
    let first = screen.table().cell(rows, 0);
    assert_eq!(first, CellState::New(CellValue::Text("7")));
}

fn undo(screen: &mut Screen) {
    screen.key_with(Key::Command('z'), Mods::CMD);
}

#[test]
fn the_undo_keys_go_through_two_edits_and_a_deletion_and_leave_an_editor_its_own() {
    let mut screen = Screen::open();
    assert_eq!(screen.rt.presented_focus_key(), Some(GRID), "the menu goes by it");
    screen.key(Key::Text("n".into()));
    screen.key(Key::Enter);
    screen.key(Key::Text("o".into()));
    screen.key(Key::Enter);
    screen.key(Key::Backspace);
    assert_eq!(screen.table().edited_rows(), 3);
    undo(&mut screen);
    assert_eq!(screen.table().edited_rows(), 2);
    assert_eq!(screen.active().map(|at| at.row), Some(4));
    undo(&mut screen);
    assert_eq!(
        (screen.table().edited_rows(), screen.active()),
        (1, Some(CellAt::new(3, 3)))
    );
    undo(&mut screen);
    assert_eq!((screen.table().edited_rows(), screen.active()), (0, Some(PRODUCT)));
    let redo = Mods {
        shift: true,
        ..Mods::CMD
    };
    screen.key_with(Key::Command('z'), redo);
    assert_eq!(
        (screen.table().edited_rows(), screen.staged()),
        (1, Some(CellValue::Text("n")))
    );

    screen.key(Key::Enter);
    let before = screen.typed().map(str::to_owned);
    assert_ne!(screen.rt.presented_focus_key(), Some(GRID));
    screen.key(Key::Text("x".into()));
    assert_ne!(screen.typed(), before.as_deref());
    undo(&mut screen);
    assert_eq!(screen.typed(), before.as_deref(), "the text of the editor is undone");
    assert_eq!(screen.table().edited_rows(), 1);
}

#[test]
fn undoing_a_new_row_leaves_nothing_for_backspace_and_redoing_it_scrolls_there() {
    let mut screen = Screen::open();
    let rows = screen.table().grid.len();
    screen.rt.update(|s, tx| {
        registry::press(s, ADD, tx);
    });
    screen.draw();
    undo(&mut screen);
    assert_eq!((screen.table().edited_rows(), screen.active()), (0, None));
    screen.key(Key::Backspace);
    assert_eq!(screen.table().edited_rows(), 0, "no row of the table was selected");
    screen.key_with(
        Key::Command('z'),
        Mods {
            shift: true,
            ..Mods::CMD
        },
    );
    assert_eq!(screen.active(), Some(CellAt::new(rows, 0)));
    assert!(
        screen.element(&format!("{rows}/c0")).is_some(),
        "the row is in sight again"
    );
}

#[test]
fn undoing_scrolls_to_the_cell_it_changed() {
    let mut screen = Screen::open();
    screen.key(Key::Text("n".into()));
    screen.key(Key::Enter);
    screen.key_with(Key::Down, Mods::CMD);
    for _ in 0..20 {
        screen.draw();
    }
    assert!(screen.element("2/c3").is_none(), "the edited row is out of sight");
    undo(&mut screen);
    for _ in 0..20 {
        screen.draw();
    }
    assert!(screen.element("2/c3").is_some() && screen.active() == Some(PRODUCT));
}

#[test]
fn copied_cells_are_pasted_back_as_they_were() {
    let mut screen = Screen::open();
    let board = rune::clipboard::memory();
    screen.rt.use_clipboard(&board);
    for (row, what) in [(2, Assign::Null), (3, Assign::Empty)] {
        screen.select(CellAt::new(row, 3));
        screen.rt.update(move |s, _| {
            let table = s.current_mut().and_then(|w| w.active_table_mut());
            table.expect("a table is shown").assign(what).expect("it can be set");
        });
    }
    screen.rt.update(|s, _| {
        let table = s.current_mut().and_then(|w| w.active_table_mut());
        let two = Selection::cell(PRODUCT).extended_to(CellAt::new(3, 3));
        table.expect("a table is shown").ui.select(two);
    });
    screen.draw();
    screen.key_with(Key::Command('c'), Mods::CMD);
    assert_eq!(board.text().as_deref().map(String::as_str), Some("\n"));
    screen.select(CellAt::new(6, 3));
    screen.key_with(Key::Command('v'), Mods::CMD);
    screen.draw();
    let table = screen.table();
    assert_eq!(table.cell(6, 3).value(), CellValue::Null);
    assert_eq!(table.cell(7, 3).value(), CellValue::Text(""));
    assert_eq!(table.edited_rows(), 4);
}

#[test]
fn a_clipboard_that_refuses_the_cells_still_gets_their_text() {
    let mut screen = Screen::open();
    let board = rune::clipboard::memory();
    screen.rt.use_clipboard(&board);
    let text = screen.table().cell(PRODUCT.row, PRODUCT.column).value();
    let text = text.text().expect("the product has a name").to_owned();
    board.fail_writes(Some("no such type"));
    screen.rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods::CMD,
    });
    screen.rt.frame(FRAME);
    assert_eq!(board.text(), None);
    board.fail_writes(None);
    screen.draw();
    assert_eq!(board.text().as_deref().map(String::as_str), Some(text.as_str()));
}

#[test]
fn a_paste_goes_over_the_cells_or_in_the_open_editor() {
    let mut screen = Screen::open();
    let board = rune::clipboard::memory();
    screen.rt.use_clipboard(&board);
    board.set_text("Desk\t12\nLamp\t3\n");
    screen.key_with(Key::Command('v'), Mods::CMD);
    screen.draw();
    assert_eq!(screen.staged(), Some(CellValue::Text("Desk")));
    assert_eq!(screen.table().cell(3, 4).value(), CellValue::Text("3"));
    board.set_text("wide");
    screen.select(CellAt::new(5, 3));
    screen.key(Key::Text("n".into()));
    screen.key_with(Key::Command('v'), Mods::CMD);
    screen.draw();
    assert_eq!((screen.typed(), screen.table().edited_rows()), (Some("nwide"), 2));
}

#[test]
fn a_paste_that_goes_past_the_page_waits_for_an_answer() {
    let mut screen = Screen::open();
    let board = rune::clipboard::memory();
    screen.rt.use_clipboard(&board);
    board.set_text("Desk\nLamp\n");
    let last = screen.table().grid.len() - 1;
    screen.select(CellAt::new(last, 3));
    screen.key_with(Key::Command('v'), Mods::CMD);
    screen.draw();
    assert!(screen.table().has_sheet());
    screen.key(Key::Escape);
    assert_eq!((screen.table().has_sheet(), screen.table().edited_rows()), (false, 0));
}

#[test]
fn lines_with_commas_are_asked_about_unless_they_came_with_a_table() {
    let mut screen = Screen::open();
    let board = rune::clipboard::memory();
    screen.rt.use_clipboard(&board);
    let copied = "Desk, oak\nLamp, brass\n";
    let html = "<table><tr><td>Desk, oak</td></tr><tr><td>Lamp, brass</td></tr></table>";
    board.set_offer(ClipboardOffer::new().text(copied).html(html));
    screen.key_with(Key::Command('v'), Mods::CMD);
    screen.draw();
    assert_eq!(screen.staged(), Some(CellValue::Text("Desk, oak")));
    board.set_text(copied);
    screen.select(CellAt::new(5, 3));
    screen.key_with(Key::Command('v'), Mods::CMD);
    screen.draw();
    assert_eq!((screen.table().has_sheet(), screen.table().edited_rows()), (true, 2));
    screen.rt.click("paste/lines");
    screen.draw();
    assert!(!screen.table().has_sheet());
    assert_eq!(screen.table().cell(6, 3).value(), CellValue::Text("Lamp, brass"));
}

#[test]
fn a_paste_in_a_table_without_rows_says_to_add_one_first() {
    let mut screen = Screen::open();
    let asked = screen.ask(0);
    screen.arrive(Asked {
        rows: Vec::new(),
        ..asked
    });
    assert!(screen.table().grid.is_empty());
    screen.rt.update(|s, tx| {
        let paste = KeyEvent {
            key: Key::Command('v'),
            mods: Mods::CMD,
        };
        assert!(registry::on_key(s, &paste, tx));
    });
    let said = screen.table().refusal().expect("the bottom bar says it");
    assert!(said.starts_with("Add a row first ("), "{said}");
}
