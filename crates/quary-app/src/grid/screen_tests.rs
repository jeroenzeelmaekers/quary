//! Tests on a grid as it is laid out and drawn, with the pointer and assistive technology acting
//! on it.

use quary_core::driver::{Event, Finish};
use quary_core::error::DbError;
use quary_core::grid::Column;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::prefs::{Appearance, Density, Settings};
use quary_core::selection::{CellAt, Selection};
use quary_core::split::{Flavor, RunScope};
use quary_core::type_class::TypeClass;
use rune::accesskit::Action;
use rune::{Color, ElementInfo, Env, Runtime, TextEdit};

use super::*;
use crate::session::{Report, RunUpdate};
use crate::source::Source;
use crate::workspace::TabId;
use crate::{commands as registry, query_tab, windows};

const FRAME: f64 = 1.0 / 60.0;
/// Closer than this, in points, two edges are the same.
const SAME: f32 = 0.5;
const SCROLL_BAR: f32 = 16.0;

struct Screen {
    rt: Runtime<AppState>,
    /// The key of the grid's table.
    key: String,
}

impl Screen {
    /// The first `rows` order lines as the result of a query.
    fn with(rows: usize) -> Screen {
        let mut s = AppState::new(None);
        let id = s.open(Source::demo());
        s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
        let w = s.workspace_mut(id).expect("the workspace was just opened");
        w.connect();
        w.open_query_tab();
        let q = w.active_query_mut().expect("a query tab is active");
        q.sql = TextEdit::new(format!("SELECT * FROM \"public\".\"order_lines\" LIMIT {rows}"));
        w.run_active(RunScope::All);
        let at = active(&s).expect("the query's tab is active");
        let grid = shown(&s, at).expect("the result is shown");
        assert_eq!(grid.grid.len(), rows);
        Screen::of(s)
    }

    /// The first page of the order lines in a table tab.
    fn table() -> Screen {
        let mut s = AppState::new(None);
        let id = s.open(Source::demo());
        s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
        let w = s.workspace_mut(id).expect("the workspace was just opened");
        w.connect();
        w.open_object(ObjectKind::Table, &ObjectRef::new(Some("public"), "order_lines"));
        Screen::of(s)
    }

    fn of(s: AppState) -> Screen {
        let grid = active(&s).and_then(|at| shown(&s, at));
        let key = grid.expect("a grid is shown").key();
        let mut screen = Screen {
            rt: Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0)),
            key,
        };
        screen.draw();
        screen
    }

    fn change(&mut self, set: impl FnOnce(&mut Settings) + 'static) {
        self.rt.update(move |s, _| s.prefs.update(set));
        self.draw();
    }

    /// Presses just inside the top and the bottom edge of row `row`, and checks that the row
    /// found is that one and that the ring is drawn on it.
    fn assert_presses_find(&mut self, row: usize, context: &str) {
        let [_, top, _, height] = self.rect(&row.to_string());
        let [x, _, width, _] = self.part(row, "c1");
        for y in [top + 2.0, top + height - 2.0] {
            self.select(None);
            self.click(x + width / 2.0, y);
            assert_eq!(self.selection(), Some(cell(row, 1)), "{context}, pressed at {y}");
            self.assert_ring_on(row, context);
        }
    }

    fn assert_ring_on(&self, row: usize, context: &str) {
        let drawn = self.rect(&row.to_string());
        for part in ["active-cell", "selected-cells"] {
            let over = self.part(row, part);
            assert!(
                (over[1] - drawn[1]).abs() < SAME && (over[3] - drawn[3]).abs() < SAME,
                "{context}: {part} is at {over:?} and the row at {drawn:?}"
            );
        }
    }

    fn viewport(&self) -> String {
        format!("{}/viewport-scroll-area/viewport", self.key)
    }

    fn draw(&mut self) {
        for _ in 0..3 {
            self.rt.frame(FRAME);
        }
    }

    /// Draws until what the pointer lights up has faded in or out.
    fn settle(&mut self) {
        for _ in 0..60 {
            self.rt.frame(FRAME);
        }
    }

    /// The fill of row `row` as it is painted, under its selection.
    fn row_fill(&self, row: usize) -> Option<Color> {
        let element = self.element(&row.to_string()).expect("the row is drawn");
        element.effective_fill.filter(|fill| fill.a > 0.0)
    }

    fn scroll(&mut self, x: f32, y: f32) {
        let viewport = self.viewport();
        self.rt.update(move |_, tx| {
            tx.scroll_to_x(viewport.clone(), x);
            tx.scroll_to_y(viewport, y);
        });
        self.draw();
    }

    fn select(&mut self, selection: Option<Selection>) {
        self.rt.update(move |s, _| {
            let (_, ui) = active(s).and_then(|at| shown_mut(s, at)).expect("a grid is shown");
            ui.selection = selection;
        });
        self.draw();
    }

    fn selection(&self) -> Option<Selection> {
        let s = &self.rt.state;
        shown(s, active(s)?)?.ui.selection()
    }

    fn element(&self, path: &str) -> Option<ElementInfo> {
        let (table, path) = (format!("/{}/", self.key), format!("/{path}"));
        self.rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.path.contains(&table) && e.path.ends_with(&path))
    }

    fn rect(&self, path: &str) -> [f32; 4] {
        self.element(path).unwrap_or_else(|| panic!("{path} is not drawn")).rect
    }

    /// Where the part keyed `part` of row `row` is.
    fn part(&self, row: usize, part: &str) -> [f32; 4] {
        self.rect(&format!("{row}/{part}"))
    }

    /// The first and last columns drawn whole on row `row`, clear of the row numbers and of the
    /// scroll bar.
    fn columns(&self, row: usize) -> [usize; 2] {
        let [left, _, width, _] = self.rect("viewport");
        let [x, _, numbers, _] = self.part(row, ROW_NUMBER);
        let whole: Vec<usize> = (0..20)
            .filter(|column| {
                self.element(&format!("{row}/c{column}")).is_some_and(|e| {
                    e.rect[0] >= x + numbers - SAME && e.rect[0] + e.rect[2] <= left + width - SCROLL_BAR
                })
            })
            .collect();
        assert!(whole.len() > 2, "only {whole:?} are drawn whole");
        [whole[0], whole[whole.len() - 1]]
    }

    /// Presses the element at `path`, of role `role`, as assistive technology does, and says
    /// whether it takes a press.
    fn press(&mut self, path: &str, role: &str) -> bool {
        let element = self.element(path).unwrap_or_else(|| panic!("{path} is not drawn"));
        let name = element.accessible_name.expect("it is named by its content");
        self.rt
            .accessibility_action_by_role_in(&element.path, role, &name, Action::Click, None)
            .expect("one element has the path, the role and the name")
    }

    /// Whether the context menu is drawn, even one on its way out.
    fn draws_menu(&self) -> bool {
        self.rt
            .elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("grid-menu/grid.copy_csv"))
    }

    fn open_menu(&mut self) {
        self.rt.update(|s, _| {
            let grid = active(s).and_then(|at| shown_mut(s, at));
            let (_, ui) = grid.expect("a grid is shown");
            ui.select(cell(0, 0));
            ui.menu = Some(PointerPress { x: 560.0, y: 236.0 });
        });
        self.draw();
        assert!(self.draws_menu(), "the menu is open");
    }

    fn click(&mut self, x: f32, y: f32) {
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.draw();
    }
}

/// The first of two statements returned its rows, which are shown, and the second is running.
struct Script {
    screen: Screen,
    tab: TabId,
    job: u64,
}

impl Script {
    fn running() -> Script {
        let mut screen = Screen::with(5);
        let tab = active(&screen.rt.state).expect("the query's tab is active").tab;
        let mut job = 0;
        screen.rt.update(|s, _| {
            let q = s.current_mut().and_then(|w| w.active_query_mut());
            let q = q.expect("a query tab is active");
            q.sql = TextEdit::new("SELECT 1; SELECT 1/0;");
            let run = q.start(tab, RunScope::All, Flavor::Postgres);
            job = run.expect("there is SQL to run").job;
            for event in [
                Event::Statement(0),
                Event::Begin(vec![Column::new(0, "a", "int4", TypeClass::Number)]),
                Event::Rows(vec![Box::from([Some(Box::from("1"))])]),
                Event::Finished(Finish::Done(std::time::Duration::ZERO)),
                Event::Statement(1),
            ] {
                q.apply(job, RunUpdate::Event(event));
            }
        });
        screen.draw();
        Script { screen, tab, job }
    }

    fn shown(&self) -> query_tab::Shown {
        let q = self.screen.rt.state.current().and_then(|w| w.active_query());
        q.expect("a query tab is active").output.shown()
    }

    fn show(&mut self, shown: query_tab::Shown) {
        self.screen.rt.update(move |s, _| {
            let q = s.current_mut().and_then(|w| w.active_query_mut());
            q.expect("a query tab is active").output.show(shown);
        });
        self.screen.draw();
    }

    /// The second statement fails, and the run ends, as a session reports it.
    fn fail(&mut self) {
        let (tab, job) = (self.tab, self.job);
        self.screen.rt.update(move |s, tx| {
            let w = s.current_mut().expect("the workspace is open");
            changing(w, tx, |w| {
                for update in [
                    RunUpdate::Event(Event::Failed(DbError::new("division by zero"))),
                    RunUpdate::Ended(Ok(())),
                ] {
                    w.receive(Report::Run { tab, job, update });
                }
            });
        });
    }
}

fn cell(row: usize, column: usize) -> Selection {
    Selection::cell(CellAt::new(row, column))
}

/// The highlight covers the cell it is for, and a press just inside either edge of a cell finds
/// that cell, however wide the row numbers are and however far the grid is scrolled.
#[test]
fn the_highlight_and_presses_agree_with_the_cells_drawn() {
    for (rows, row, x, y) in [
        (5, 2, 0.0, 0.0),
        (5, 2, 230.0, 0.0),
        (50, 2, 0.0, 0.0),
        (500, 2, 0.0, 0.0),
        (500, 34, 230.0, 840.0),
        (5_000, 2, 0.0, 0.0),
        (5_000, 34, 230.0, 840.0),
    ] {
        let mut screen = Screen::with(rows);
        screen.scroll(x, y);
        for column in screen.columns(row) {
            let context = format!("{rows} rows scrolled by {x}, {y}, column {column}");
            screen.select(Some(cell(row, column)));
            let drawn = screen.part(row, &format!("c{column}"));
            for part in ["active-cell", "selected-cells"] {
                let over = screen.part(row, part);
                assert!(
                    (over[0] - drawn[0]).abs() < SAME && (over[2] - drawn[2]).abs() < SAME,
                    "{context}: {part} is at {over:?} and the cell at {drawn:?}"
                );
            }
            let middle = drawn[1] + drawn[3] / 2.0;
            for at in [drawn[0] + 1.0, drawn[0] + drawn[2] - 8.0] {
                screen.select(None);
                screen.click(at, middle);
                assert_eq!(
                    screen.selection(),
                    Some(cell(row, column)),
                    "{context}, pressed at {at}"
                );
            }
        }
        let numbers = screen.part(row, ROW_NUMBER);
        screen.click(numbers[0] + numbers[2] - 1.0, numbers[1] + numbers[3] / 2.0);
        assert_eq!(screen.selection(), Some(Selection::row(row)), "{rows} rows, row number");
    }
}

#[test]
fn a_press_far_down_finds_its_row_at_both_densities() {
    for density in Density::ALL {
        for (mut screen, of) in [(Screen::with(5_000), "a result"), (Screen::table(), "a table tab")] {
            let context = format!("{of}, {density:?}");
            screen.change(move |settings| settings.grid_density = density);
            let height = screen.rect("0")[3];
            screen.scroll(0.0, 900.0 * height);
            screen.assert_presses_find(907, &context);
        }
    }
}

#[test]
fn a_new_row_height_keeps_the_selection_on_its_row() {
    let mut screen = Screen::with(50);
    screen.select(Some(cell(6, 1)));
    for density in [Density::Compact, Density::Regular] {
        let before = screen.rect("6")[3];
        screen.change(move |settings| settings.grid_density = density);
        assert_ne!(screen.rect("6")[3], before, "{density:?}");
        assert_eq!(screen.selection(), Some(cell(6, 1)), "{density:?}");
        screen.assert_ring_on(6, density.label());
        screen.assert_presses_find(12, density.label());
        screen.select(Some(cell(6, 1)));
    }
}

#[test]
fn a_cell_takes_the_colours_of_the_theme_the_settings_change_to() {
    let mut screen = Screen::with(5);
    let ink = |screen: &Screen, row: usize| {
        let path = format!("/{row}/c1/");
        let drawn = screen.rt.elements();
        let text = drawn
            .iter()
            .find(|e| format!("{}/", e.path).contains(&path) && e.text_color.is_some());
        text.and_then(|e| e.text_color).expect("the cell shows a text")
    };
    let light = ink(&screen, 2);
    screen.change(|settings| settings.appearance = Appearance::Dark);
    screen.settle();
    let dark = ink(&screen, 2);
    assert!(dark.luminance() > light.luminance(), "{light:?} became {dark:?}");
    screen.change(|settings| settings.appearance = Appearance::Light);
    screen.settle();
    assert_eq!(ink(&screen, 2), light);
}

#[test]
fn assistive_technology_selects_a_row_by_pressing_it_and_a_cell_by_pressing_that() {
    let mut screen = Screen::with(50);
    assert!(screen.press("3", "row"), "the row takes no press");
    screen.draw();
    assert_eq!(screen.selection(), Some(Selection::row(3)));
    assert!(screen.press("3/c1", "gridcell"), "the cell takes no press");
    screen.draw();
    assert_eq!(screen.selection(), Some(cell(3, 1)));
}

#[test]
fn a_row_with_a_selected_cell_has_no_hover_fill() {
    let mut screen = Screen::with(5);
    for row in [2, 3] {
        let [x, y, width, height] = screen.part(row, "c1");
        for (selection, lights_up) in [
            (None, true),
            (Some(cell(row, 1)), false),
            (Some(Selection::row(row)), false),
        ] {
            screen.rt.pointer_move(1.0, 1.0);
            screen.select(selection);
            screen.settle();
            let resting = screen.row_fill(row);
            screen.rt.pointer_move(x + width / 2.0, y + height / 2.0);
            screen.settle();
            let hovered = screen.row_fill(row);
            assert_eq!(hovered != resting, lights_up, "row {row}, {selection:?}");
        }
    }
}

#[test]
fn a_menu_open_when_its_script_fails_goes_at_once_and_stays_away() {
    let mut script = Script::running();
    let result = script.shown();
    assert!(matches!(result, query_tab::Shown::Result(_)));
    script.screen.open_menu();
    script.fail();
    script.screen.rt.frame(FRAME);
    assert_eq!(script.shown(), query_tab::Shown::Messages);
    assert!(!script.screen.draws_menu(), "the menu does not fade out");
    script.screen.draw();
    script.show(result);
    assert!(!script.screen.draws_menu(), "the menu does not open by itself");
    assert!(!script.screen.rt.state.current().is_some_and(has_menu));
}

#[test]
fn a_command_waits_while_the_grid_s_menu_is_open_and_a_dismissed_menu_stays_away() {
    let mut screen = Screen::with(5);
    let at = active(&screen.rt.state).expect("the query's tab is active");
    let tab = at.tab;
    screen.open_menu();
    screen.rt.update(|s, tx| assert!(!registry::invoke(s, "tab.new", tx)));
    screen.draw();
    assert_eq!(active(&screen.rt.state), Some(at));
    assert!(screen.draws_menu(), "the menu stays open");
    screen.rt.update(|s, tx| {
        dismiss_menu(s, tx);
        assert!(registry::invoke(s, "tab.new", tx));
    });
    screen.rt.frame(FRAME);
    assert!(!screen.draws_menu(), "the menu does not fade out");
    screen.rt.update(move |s, _| {
        if let Some(w) = s.current_mut() {
            w.select(tab);
        }
    });
    screen.draw();
    assert!(!screen.draws_menu(), "the menu does not open by itself");
}

#[test]
fn the_wheel_scrolls_the_editor_or_the_grid_whichever_the_pointer_is_over() {
    let mut screen = Screen::with(500);
    screen.rt.update(|s, _| {
        let q = s.current_mut().and_then(|w| w.active_query_mut());
        q.expect("a query tab is active").sql = TextEdit::new("SELECT 1;\n".repeat(60));
    });
    screen.draw();
    let editor = |screen: &Screen| {
        let elements = screen.rt.elements();
        let body = elements.iter().find(|e| e.path.ends_with("sql/scroll/body"));
        body.expect("the editor is drawn").rect
    };
    let rows = |screen: &Screen| screen.rt.scroll_offset_f64(&screen.viewport()).map(|(_, y)| y);
    let [x, top, _, _] = editor(&screen);
    screen.rt.wheel_xy(x + 100.0, top + 40.0, 0.0, -100.0);
    screen.settle();
    assert!((editor(&screen)[1] - (top - 100.0)).abs() < 1.0);
    assert_eq!(rows(&screen), Some(0.0));

    let [x, y, width, height] = screen.rect("viewport");
    screen.rt.wheel_xy(x + width / 2.0, y + height / 2.0, 0.0, -150.0);
    screen.settle();
    assert!((editor(&screen)[1] - (top - 100.0)).abs() < 1.0);
    assert!(rows(&screen).is_some_and(|y| (y - 150.0).abs() < 1.0));
}
