//! Tests on a grid as it is laid out and drawn, with the pointer and assistive technology acting
//! on it.

use quary_core::selection::{CellAt, Selection};
use quary_core::split::RunScope;
use rune::accesskit::Action;
use rune::{ElementInfo, Env, Runtime, TextEdit};

use super::*;
use crate::source::Source;
use crate::windows;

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
        let key = grid.key();
        let mut screen = Screen {
            rt: Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0)),
            key,
        };
        screen.draw();
        screen
    }

    fn viewport(&self) -> String {
        format!("{}/viewport-scroll-area/viewport", self.key)
    }

    fn draw(&mut self) {
        for _ in 0..3 {
            self.rt.frame(FRAME);
        }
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

    fn click(&mut self, x: f32, y: f32) {
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.draw();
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
fn assistive_technology_selects_a_row_by_pressing_it_and_a_cell_by_pressing_that() {
    let mut screen = Screen::with(50);
    assert!(screen.press("3", "row"), "the row takes no press");
    screen.draw();
    assert_eq!(screen.selection(), Some(Selection::row(3)));
    assert!(screen.press("3/c1", "gridcell"), "the cell takes no press");
    screen.draw();
    assert_eq!(screen.selection(), Some(cell(3, 1)));
}
