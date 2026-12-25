//! What is selected in a grid: a cell, a rectangle of cells, whole rows or whole columns, and how
//! the arrow keys and clicks move it. A selection is two corners, so selecting a million rows
//! costs what selecting one does.

use std::ops::Range;

/// A cell by its display position: row `row` as shown, column `column` of the grid's columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellAt {
    pub row: usize,
    pub column: usize,
}

impl CellAt {
    pub fn new(row: usize, column: usize) -> CellAt {
        CellAt { row, column }
    }

    fn within(self, size: GridSize) -> CellAt {
        CellAt {
            row: self.row.min(size.rows.saturating_sub(1)),
            column: self.column.min(size.columns.saturating_sub(1)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub rows: usize,
    pub columns: usize,
}

impl GridSize {
    pub fn new(rows: usize, columns: usize) -> GridSize {
        GridSize { rows, columns }
    }

    pub fn is_empty(self) -> bool {
        self.rows == 0 || self.columns == 0
    }
}

/// The rows and columns a selection covers, as ranges of display positions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Area {
    pub rows: Range<usize>,
    pub columns: Range<usize>,
}

impl Area {
    pub fn contains(&self, at: CellAt) -> bool {
        self.rows.contains(&at.row) && self.columns.contains(&at.column)
    }

    pub fn is_one_cell(&self) -> bool {
        self.rows.len() == 1 && self.columns.len() == 1
    }

    /// How many cells it covers.
    pub fn cells(&self) -> usize {
        self.rows.len().saturating_mul(self.columns.len())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Span {
    Cells,
    Rows,
    Columns,
}

/// Where a key moves a selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    Left,
    Right,
    /// The first row, in the same column.
    Top,
    /// The last row, in the same column.
    Bottom,
    /// The first column, in the same row.
    RowStart,
    /// The last column, in the same row.
    RowEnd,
    First,
    Last,
    /// Up by this many rows.
    PageUp(usize),
    /// Down by this many rows.
    PageDown(usize),
}

impl Move {
    fn from(self, at: CellAt, size: GridSize) -> CellAt {
        let CellAt { row, column } = at;
        let (last_row, last_column) = (size.rows.saturating_sub(1), size.columns.saturating_sub(1));
        match self {
            Move::Up => CellAt::new(row.saturating_sub(1), column),
            Move::Down => CellAt::new(row.saturating_add(1), column),
            Move::Left => CellAt::new(row, column.saturating_sub(1)),
            Move::Right => CellAt::new(row, column.saturating_add(1)),
            Move::Top => CellAt::new(0, column),
            Move::Bottom => CellAt::new(last_row, column),
            Move::RowStart => CellAt::new(row, 0),
            Move::RowEnd => CellAt::new(row, last_column),
            Move::First => CellAt::new(0, 0),
            Move::Last => CellAt::new(last_row, last_column),
            Move::PageUp(rows) => CellAt::new(row.saturating_sub(rows), column),
            Move::PageDown(rows) => CellAt::new(row.saturating_add(rows), column),
        }
        .within(size)
    }
}

/// The selection of a grid that is not empty: the active cell, where the selection started and
/// where typing would edit, and the lead, the corner that moves as the selection is extended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    active: CellAt,
    lead: CellAt,
    span: Span,
}

impl Selection {
    pub fn cell(at: CellAt) -> Selection {
        Selection {
            active: at,
            lead: at,
            span: Span::Cells,
        }
    }

    pub fn row(row: usize) -> Selection {
        Selection {
            span: Span::Rows,
            ..Selection::cell(CellAt::new(row, 0))
        }
    }

    pub fn column(column: usize) -> Selection {
        Selection {
            span: Span::Columns,
            ..Selection::cell(CellAt::new(0, column))
        }
    }

    /// Every row of a grid of `size`, or `None` when it is empty.
    pub fn all(size: GridSize) -> Option<Selection> {
        (!size.is_empty()).then(|| Selection::row(0).extended_to(CellAt::new(size.rows - 1, 0)))
    }

    pub fn active(&self) -> CellAt {
        self.active
    }

    pub fn lead(&self) -> CellAt {
        self.lead
    }

    /// Whether it is of whole columns, which cover every row there is.
    pub fn is_of_columns(&self) -> bool {
        self.span == Span::Columns
    }

    /// The selection from the active cell to `at`, whole rows or columns when it is of those.
    pub fn extended_to(self, at: CellAt) -> Selection {
        Selection { lead: at, ..self }
    }

    /// The rows the selection touches, whole.
    pub fn whole_rows(self) -> Selection {
        Selection {
            span: Span::Rows,
            ..self
        }
    }

    /// The columns the selection touches, whole.
    pub fn whole_columns(self) -> Selection {
        Selection {
            span: Span::Columns,
            ..self
        }
    }

    /// The one cell `to` leads to from the active cell.
    pub fn moved(self, to: Move, size: GridSize) -> Selection {
        Selection::cell(to.from(self.active, size))
    }

    /// The selection with its lead moved to where `to` leads.
    pub fn extended(self, to: Move, size: GridSize) -> Selection {
        self.extended_to(to.from(self.lead, size))
    }

    /// The cell after the active one, going on to the next row at a row's end; `None` after the
    /// last cell.
    pub fn next(self, size: GridSize) -> Option<Selection> {
        let CellAt { row, column } = self.active;
        if column + 1 < size.columns {
            Some(Selection::cell(CellAt::new(row, column + 1)))
        } else {
            (row + 1 < size.rows).then(|| Selection::cell(CellAt::new(row + 1, 0)))
        }
    }

    /// The cell before the active one, going back to the row before at a row's start; `None`
    /// before the first cell.
    pub fn previous(self, size: GridSize) -> Option<Selection> {
        let CellAt { row, column } = self.active;
        if column > 0 {
            Some(Selection::cell(CellAt::new(row, column - 1)))
        } else {
            (row > 0).then(|| Selection::cell(CellAt::new(row - 1, size.columns.saturating_sub(1))))
        }
    }

    /// What it covers in a grid of `size`, or `None` when the grid is empty.
    pub fn area(&self, size: GridSize) -> Option<Area> {
        if size.is_empty() {
            return None;
        }
        let (a, b) = (self.active.within(size), self.lead.within(size));
        let rows = a.row.min(b.row)..a.row.max(b.row) + 1;
        let columns = a.column.min(b.column)..a.column.max(b.column) + 1;
        Some(match self.span {
            Span::Cells => Area { rows, columns },
            Span::Rows => Area {
                rows,
                columns: 0..size.columns,
            },
            Span::Columns => Area {
                rows: 0..size.rows,
                columns,
            },
        })
    }

    /// The selection kept inside a grid of `size` whose rows were loaded again, or `None` when
    /// the grid is now empty.
    pub fn kept_within(self, size: GridSize) -> Option<Selection> {
        (!size.is_empty()).then(|| Selection {
            active: self.active.within(size),
            lead: self.lead.within(size),
            span: self.span,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: GridSize = GridSize { rows: 100, columns: 5 };

    fn at(row: usize, column: usize) -> CellAt {
        CellAt::new(row, column)
    }

    fn area(selection: Selection) -> (Range<usize>, Range<usize>) {
        let area = selection.area(SIZE).expect("the grid has cells");
        (area.rows, area.columns)
    }

    #[test]
    fn arrows_move_one_cell_and_stop_at_the_edges() {
        let start = Selection::cell(at(0, 0));
        assert_eq!(start.moved(Move::Down, SIZE).active(), at(1, 0));
        assert_eq!(start.moved(Move::Right, SIZE).active(), at(0, 1));
        assert_eq!(start.moved(Move::Up, SIZE), start);
        assert_eq!(start.moved(Move::Left, SIZE), start);
        let end = Selection::cell(at(99, 4));
        assert_eq!(end.moved(Move::Down, SIZE), end);
        assert_eq!(end.moved(Move::Right, SIZE), end);
    }

    #[test]
    fn edge_and_page_moves_keep_the_other_axis() {
        let middle = Selection::cell(at(50, 2));
        let moved = |to| middle.moved(to, SIZE).active();
        assert_eq!(moved(Move::Top), at(0, 2));
        assert_eq!(moved(Move::Bottom), at(99, 2));
        assert_eq!(moved(Move::RowStart), at(50, 0));
        assert_eq!(moved(Move::RowEnd), at(50, 4));
        assert_eq!(moved(Move::First), at(0, 0));
        assert_eq!(moved(Move::Last), at(99, 4));
        assert_eq!(moved(Move::PageUp(20)), at(30, 2));
        assert_eq!(moved(Move::PageDown(20)), at(70, 2));
        assert_eq!(moved(Move::PageDown(usize::MAX)), at(99, 2));
    }

    #[test]
    fn only_whole_columns_are_of_columns() {
        let some = Selection::cell(at(1, 1)).extended_to(at(3, 2));
        assert!(some.whole_columns().is_of_columns());
        assert!(!some.is_of_columns() && !some.whole_rows().is_of_columns());
        assert!(Selection::all(SIZE).is_some_and(|all| !all.is_of_columns()));
    }

    #[test]
    fn extending_moves_the_lead_and_keeps_the_active_cell() {
        let range = Selection::cell(at(10, 2))
            .extended(Move::Down, SIZE)
            .extended(Move::Down, SIZE)
            .extended(Move::Left, SIZE);
        assert_eq!(range.active(), at(10, 2));
        assert_eq!(range.lead(), at(12, 1));
        assert_eq!(area(range), (10..13, 1..3));
        assert_eq!(area(range.extended(Move::Top, SIZE)), (0..11, 1..3));
    }

    #[test]
    fn a_plain_move_after_a_range_starts_from_the_active_cell() {
        let range = Selection::cell(at(10, 2)).extended_to(at(20, 4));
        assert_eq!(range.moved(Move::Down, SIZE), Selection::cell(at(11, 2)));
    }

    #[test]
    fn rows_and_columns_span_the_grid_and_extend_whole() {
        assert_eq!(area(Selection::row(3)), (3..4, 0..5));
        assert_eq!(area(Selection::row(3).extended_to(at(1, 4))), (1..4, 0..5));
        assert_eq!(area(Selection::column(2)), (0..100, 2..3));
        assert_eq!(area(Selection::column(2).extended(Move::Right, SIZE)), (0..100, 2..4));
        let range = Selection::cell(at(4, 1)).extended_to(at(6, 2));
        assert_eq!(area(range.whole_rows()), (4..7, 0..5));
        assert_eq!(area(range.whole_columns()), (0..100, 1..3));
    }

    #[test]
    fn all_covers_every_cell_of_a_grid_that_has_any() {
        let all = Selection::all(SIZE).expect("the grid has cells");
        assert_eq!(area(all), (0..100, 0..5));
        assert_eq!(all.active(), at(0, 0));
        assert_eq!(Selection::all(GridSize::new(0, 5)), None);
        assert_eq!(Selection::all(GridSize::new(5, 0)), None);
    }

    #[test]
    fn next_and_previous_wrap_over_rows_and_end_at_the_corners() {
        let end_of_row = Selection::cell(at(0, 4));
        assert_eq!(end_of_row.next(SIZE), Some(Selection::cell(at(1, 0))));
        assert_eq!(
            Selection::cell(at(1, 0)).previous(SIZE),
            Some(Selection::cell(at(0, 4)))
        );
        assert_eq!(Selection::cell(at(99, 4)).next(SIZE), None);
        assert_eq!(Selection::cell(at(0, 0)).previous(SIZE), None);
    }

    #[test]
    fn a_smaller_grid_keeps_the_selection_inside_it() {
        let range = Selection::cell(at(80, 1)).extended_to(at(99, 4));
        let small = GridSize::new(10, 3);
        let kept = range.kept_within(small).expect("the grid has cells");
        assert_eq!(kept.active(), at(9, 1));
        assert_eq!(kept.lead(), at(9, 2));
        assert_eq!(range.kept_within(GridSize::new(0, 3)), None);
        assert_eq!(range.area(GridSize::new(0, 3)), None);
    }

    #[test]
    fn an_area_knows_its_cells() {
        let area = Selection::cell(at(1, 1)).extended_to(at(2, 3)).area(SIZE);
        let area = area.expect("the grid has cells");
        assert!(area.contains(at(2, 2)));
        assert!(!area.contains(at(3, 2)));
        assert!(!area.contains(at(2, 0)));
        assert_eq!(area.cells(), 6);
        assert!(!area.is_one_cell());
    }
}
