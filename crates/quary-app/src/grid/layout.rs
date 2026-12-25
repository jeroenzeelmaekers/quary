//! Where the cells of a grid are, worked out from its row height and column widths, so a point
//! in the window finds its cell whether or not that cell is drawn.

use std::cell::Cell;
use std::rc::Rc;

use quary_core::grid::Grid;
use quary_core::selection::{CellAt, GridSize};
use rune::{Align, Tx};
use rune_kit::{TableColumn, TableState, TableStyle};

use crate::state::AppState;
use crate::ui::Theme;

/// The id and the title of the column of row numbers.
pub const ROW_NUMBER: &str = "#";

/// The columns of the table that shows `grid`: the row numbers, which go up to `last`, and then
/// the grid's own. [`Layout`] reads the widths from them, so give the table these.
pub fn columns(grid: &Grid, last: u64, t: &Theme) -> Vec<TableColumn> {
    let digits = last.max(1).ilog10() as f32 + 1.0;
    let numbers = TableColumn::new(ROW_NUMBER, ROW_NUMBER)
        .label("Row")
        .width(digits * t.size.mono_digit + t.space.xxl)
        .min(t.size.column_min)
        .align(Align::End)
        .resizable(false);
    let values = grid.shown_columns().iter().map(|c| {
        TableColumn::new(c.id.clone(), c.name.clone())
            .width(c.width)
            .min(t.size.column_min)
            .align(if c.is_numeric() { Align::End } else { Align::Start })
    });
    std::iter::once(numbers).chain(values).collect()
}

/// The key of the scrolling part of the table keyed `table`, as `rune_kit::Table` names it.
pub fn viewport(table: &str) -> String {
    format!("{table}/viewport-scroll-area/viewport")
}

/// The size and place of a grid's rows and columns, in points from its top-left cell.
#[derive(Clone)]
pub struct Layout {
    /// The key of the table it lays out.
    key: Rc<str>,
    row: f32,
    header: f32,
    /// The left edge of each column after the row numbers, and the right edge of the last.
    edges: Rc<[f32]>,
}

/// Where the grid was last laid out, in window points: `[x, y, width, height]`.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    /// The part on screen, with its header.
    pub viewport: [f32; 4],
    /// All rows, scrolled.
    pub rows: [f32; 4],
}

/// Which way something larger than its cell grows from it: down and to the right, unless it says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Growth {
    pub up: bool,
    pub left: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The corner over the row numbers.
    Corner,
    Header(usize),
    RowNumber(usize),
    Cell(CellAt),
}

impl Layout {
    /// The layout of the table keyed `key` that shows `columns`, the row numbers first, at the
    /// widths `table` gave them. `style` is the one the table is drawn in, or a press finds
    /// another row than the one under it.
    pub fn new(key: &str, columns: &[TableColumn], table: &TableState, style: &TableStyle) -> Layout {
        let mut widths = columns.iter().map(|c| {
            let width = table.column_width(c.id()).or(c.fixed_width());
            c.clamp(width.unwrap_or_default())
        });
        let numbers = widths.next().unwrap_or_default();
        Layout::of(key, style.row_height, style.header_height, numbers, widths)
    }

    pub(super) fn of(key: &str, row: f32, header: f32, numbers: f32, widths: impl Iterator<Item = f32>) -> Layout {
        let mut edges = vec![numbers];
        let mut edge = numbers;
        for width in widths {
            edge += width;
            edges.push(edge);
        }
        Layout {
            key: key.into(),
            row,
            header,
            edges: edges.into(),
        }
    }

    /// The key of the table, which holds the keyboard focus.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The key of the table's scrolling part, as `rune_kit::Table` names it.
    pub fn viewport_key(&self) -> String {
        viewport(&self.key)
    }

    /// Hands `f` where the grid is, once the handler `tx` belongs to has run.
    pub fn placed(&self, tx: &mut Tx, f: impl FnOnce(&mut AppState, Placed, &mut Tx) + 'static) {
        let viewport = self.viewport_key();
        let rows = format!("{viewport}/content/rows");
        let seen = Rc::new(Cell::new(None));
        let noted = Rc::clone(&seen);
        tx.read_layout(
            viewport,
            move |_: &mut AppState, rect: Option<[f32; 4]>, tx: &mut Tx| {
                noted.set(rect);
                tx.live_only();
            },
        );
        tx.read_layout(
            rows,
            move |s: &mut AppState, rect: Option<[f32; 4]>, tx: &mut Tx| match (seen.get(), rect) {
                (Some(viewport), Some(rows)) => f(s, Placed { viewport, rows }, tx),
                _ => tx.live_only(),
            },
        );
    }

    /// Scrolls as far as it takes to show the cell `at` whole.
    pub fn scroll_to(&self, at: CellAt, tx: &mut Tx) {
        let found = self.clone();
        self.placed(tx, move |_, placed, tx| {
            tx.live_only();
            let [x, y] = found.reveal(placed, at);
            if let Some(x) = x {
                tx.scroll_to_x(found.viewport_key(), x);
            }
            if let Some(y) = y {
                tx.scroll_to_y(found.viewport_key(), y);
            }
        });
    }

    /// Scrolls sideways as far as it takes to show the column `column`.
    pub fn scroll_to_column(&self, column: usize, tx: &mut Tx) {
        let found = self.clone();
        self.placed(tx, move |_, placed, tx| {
            tx.live_only();
            if let [Some(x), _] = found.reveal(placed, CellAt::new(0, column)) {
                tx.scroll_to_x(found.viewport_key(), x);
            }
        });
    }

    pub fn row_height(&self) -> f32 {
        self.row
    }

    /// The width of the column of row numbers.
    fn numbers(&self) -> f32 {
        self.edges.first().copied().unwrap_or(0.0)
    }

    /// The left edge and the width of the columns `columns`.
    pub fn span(&self, columns: std::ops::Range<usize>) -> Option<(f32, f32)> {
        let (left, right) = (*self.edges.get(columns.start)?, *self.edges.get(columns.end)?);
        Some((left, right - left))
    }

    /// The rows a page moves by in a grid `height` tall: as many as fit, less one kept in view.
    pub fn page(&self, height: f32) -> usize {
        (((height - self.header) / self.row).floor() - 1.0).max(1.0) as usize
    }

    fn column(&self, x: f32) -> usize {
        self.edges
            .get(1..)
            .map_or(0, |rights| rights.partition_point(|&right| right <= x))
    }

    /// What is under the window point `[x, y]`, or `None` past the last row or column.
    pub fn hit(&self, placed: Placed, [x, y]: [f32; 2], size: GridSize) -> Option<Hit> {
        let on_numbers = x < placed.viewport[0] + self.numbers();
        let column = self.column(x - placed.rows[0]);
        if y < placed.viewport[1] + self.header {
            return if on_numbers {
                Some(Hit::Corner)
            } else {
                (column < size.columns).then_some(Hit::Header(column))
            };
        }
        let row = ((y - placed.rows[1]) / self.row).floor().max(0.0) as usize;
        if row >= size.rows {
            None
        } else if on_numbers {
            Some(Hit::RowNumber(row))
        } else {
            (column < size.columns).then_some(Hit::Cell(CellAt::new(row, column)))
        }
    }

    /// The cell nearest to the window point `[x, y]` among those on screen.
    pub fn nearest(&self, placed: Placed, [x, y]: [f32; 2], size: GridSize) -> CellAt {
        let [left, top, width, height] = placed.viewport;
        let x = x.min(left + width - 1.0).max(left + self.numbers());
        let y = y.min(top + height - 1.0).max(top + self.header);
        let row = ((y - placed.rows[1]) / self.row).floor().max(0.0) as usize;
        CellAt::new(
            row.min(size.rows.saturating_sub(1)),
            self.column(x - placed.rows[0]).min(size.columns.saturating_sub(1)),
        )
    }

    /// How far the window point `[x, y]` is outside the cells on screen, on each axis.
    pub fn overshoot(&self, placed: Placed, [x, y]: [f32; 2]) -> [f32; 2] {
        let [left, top, width, height] = placed.viewport;
        let past = |at: f32, from: f32, to: f32| (at - to).max(0.0) + (at - from).min(0.0);
        [
            past(x, left + self.numbers(), left + width),
            past(y, top + self.header, top + height),
        ]
    }

    /// How far the grid is scrolled.
    pub fn scrolled(&self, placed: Placed) -> [f32; 2] {
        [
            placed.viewport[0] - placed.rows[0],
            placed.viewport[1] + self.header - placed.rows[1],
        ]
    }

    /// Where to scroll to, on the axes that need it, so the cell `at` shows whole.
    pub fn reveal(&self, placed: Placed, at: CellAt) -> [Option<f32>; 2] {
        let [from_x, from_y] = self.scrolled(placed);
        let width = placed.viewport[2] - self.numbers();
        let height = placed.viewport[3] - self.header;
        let top = at.row as f32 * self.row;
        let shown = |start: f32, end: f32, from: f32, room: f32| {
            if start < from {
                Some(start)
            } else {
                (end > from + room).then(|| (end - room).min(start))
            }
        };
        let x = self
            .span(at.column..at.column + 1)
            .map(|(left, width)| (left - self.numbers(), width))
            .and_then(|(left, wide)| shown(left, left + wide, from_x, width));
        [x, shown(top, top + self.row, from_y, height)]
    }

    /// Which way something up to `wide` by `tall` points grows from the cell `at` to stay on screen,
    /// once that cell is scrolled into view: up when there is more room there and too little below, and
    /// to the left when it would pass the right edge.
    pub fn growth(&self, placed: Placed, at: CellAt, [wide, tall]: [f32; 2]) -> Growth {
        let [from_x, from_y] = self.scrolled(placed);
        let [to_x, to_y] = self.reveal(placed, at);
        let top = at.row as f32 * self.row - to_y.unwrap_or(from_y);
        let below = placed.viewport[3] - self.header - top;
        let above = top + self.row;
        let left = self.span(at.column..at.column + 1).is_some_and(|(left, width)| {
            let left = left - to_x.unwrap_or(from_x);
            wide > width && left + wide > placed.viewport[2]
        });
        Growth {
            up: below < tall && above > below,
            left,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: GridSize = GridSize { rows: 100, columns: 3 };

    fn layout() -> Layout {
        Layout::of("rows", 20.0, 30.0, 40.0, [100.0, 50.0, 200.0].into_iter())
    }

    /// The grid at (10, 20), 200 by 230 points, scrolled by `[x, y]`.
    fn at(x: f32, y: f32) -> Placed {
        Placed {
            viewport: [10.0, 20.0, 200.0, 230.0],
            rows: [10.0 - x, 50.0 - y, 390.0, 2000.0],
        }
    }

    #[test]
    fn a_point_finds_the_cell_the_row_number_and_the_header_under_it() {
        let hit = |x, y| layout().hit(at(0.0, 0.0), [x, y], SIZE);
        assert_eq!(hit(60.0, 55.0), Some(Hit::Cell(CellAt::new(0, 0))));
        assert_eq!(hit(155.0, 95.0), Some(Hit::Cell(CellAt::new(2, 1))));
        assert_eq!(hit(12.0, 71.0), Some(Hit::RowNumber(1)));
        assert_eq!(hit(12.0, 25.0), Some(Hit::Corner));
        assert_eq!(hit(155.0, 25.0), Some(Hit::Header(1)));
    }

    #[test]
    fn a_scrolled_grid_keeps_its_row_numbers_and_header_in_place() {
        let hit = |x, y| layout().hit(at(100.0, 400.0), [x, y], SIZE);
        assert_eq!(hit(12.0, 55.0), Some(Hit::RowNumber(20)));
        assert_eq!(hit(60.0, 55.0), Some(Hit::Cell(CellAt::new(20, 1))));
        assert_eq!(hit(60.0, 25.0), Some(Hit::Header(1)));
    }

    #[test]
    fn nothing_is_under_a_point_past_the_last_row_or_column() {
        let hit = |x, y| layout().hit(at(190.0, 1900.0), [x, y], SIZE);
        assert_eq!(hit(60.0, 149.0), Some(Hit::Cell(CellAt::new(99, 2))));
        assert_eq!(hit(60.0, 151.0), None);
        assert_eq!(hit(211.0, 55.0), None);
        assert_eq!(hit(211.0, 25.0), None);
    }

    #[test]
    fn a_drag_outside_the_grid_finds_the_nearest_cell_on_screen() {
        let nearest = |x, y| layout().nearest(at(0.0, 40.0), [x, y], SIZE);
        assert_eq!(nearest(-50.0, -50.0), CellAt::new(2, 0));
        assert_eq!(nearest(900.0, 900.0), CellAt::new(11, 2));
        assert_eq!(layout().overshoot(at(0.0, 0.0), [60.0, 60.0]), [0.0, 0.0]);
        assert_eq!(layout().overshoot(at(0.0, 0.0), [30.0, 260.0]), [-20.0, 10.0]);
    }

    #[test]
    fn revealing_scrolls_only_as_far_as_it_must() {
        let reveal = |x, y, row, column| layout().reveal(at(x, y), CellAt::new(row, column));
        assert_eq!(reveal(0.0, 0.0, 3, 0), [None, None]);
        assert_eq!(reveal(0.0, 0.0, 10, 0), [None, Some(20.0)]);
        assert_eq!(reveal(0.0, 400.0, 3, 0), [None, Some(60.0)]);
        assert_eq!(reveal(0.0, 0.0, 0, 2), [Some(150.0), None]);
        assert_eq!(reveal(120.0, 0.0, 0, 1), [Some(100.0), None]);
    }

    #[test]
    fn a_tall_editor_grows_up_only_where_there_is_more_room_above() {
        let up = |y, row| layout().growth(at(0.0, y), CellAt::new(row, 0), [100.0, 120.0]).up;
        assert!(!up(0.0, 0), "there is room below the first row");
        assert!(
            !up(400.0, 20),
            "nothing but the header is above the first row on screen"
        );
        assert!(up(0.0, 9), "the lowest row on screen, in the middle of the page");
        assert!(up(1800.0, 99), "the last row");
        assert!(up(0.0, 50), "a row scrolled into view ends up lowest");
    }

    #[test]
    fn a_wide_editor_grows_left_where_it_would_pass_the_right_edge() {
        let left = |x, column| layout().growth(at(x, 0.0), CellAt::new(0, column), [120.0, 20.0]).left;
        assert!(!left(0.0, 0));
        assert!(left(0.0, 1), "column 1 is 50 wide and ends 10 before the edge");
        assert!(!left(100.0, 1), "scrolled away from the edge");
    }

    #[test]
    fn a_page_is_the_rows_that_fit_less_one() {
        assert_eq!(layout().page(230.0), 9);
        assert_eq!(layout().page(0.0), 1);
    }

    #[test]
    fn a_span_of_columns_runs_from_the_first_to_the_last() {
        assert_eq!(layout().span(0..1), Some((40.0, 100.0)));
        assert_eq!(layout().span(1..3), Some((140.0, 250.0)));
        assert_eq!(layout().span(2..4), None);
    }
}
