//! The result set the grid shows: columns, rows as the text the server sent, and the order the
//! rows are displayed in.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use crate::display::CellValue;
use crate::driver::Finish;
use crate::number;
use crate::selection::{Area, GridSize};
use crate::type_class::TypeClass;
use crate::widths;

/// One value as text, or `None` for SQL `NULL`.
pub type Value = Option<Box<str>>;
pub type Row = Box<[Value]>;

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Unique within the grid, since a query may return two columns with the same name.
    pub id: String,
    pub name: String,
    /// The server's type name (`int4`, `text`, …), empty when unknown.
    pub ty: String,
    pub class: TypeClass,
    pub width: f32,
}

impl Column {
    pub fn new(index: usize, name: &str, ty: &str, class: TypeClass) -> Column {
        Column {
            id: format!("c{index}"),
            name: name.to_owned(),
            ty: ty.to_owned(),
            class,
            width: widths::header(name, 0),
        }
    }

    /// Numbers align to the right and sort by value.
    pub fn is_numeric(&self) -> bool {
        self.class == TypeClass::Number
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortDir {
    Ascending,
    Descending,
}

impl SortDir {
    /// Applies the direction to an ascending comparison.
    pub fn apply(self, ordering: Ordering) -> Ordering {
        match self {
            SortDir::Ascending => ordering,
            SortDir::Descending => ordering.reverse(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Empty,
    Loading,
    Done(Duration),
    /// The row cap stopped reading the result set: the grid holds only its first rows.
    Capped(Duration),
    /// A statement that returns no rows: how many it changed.
    Changed(u64, Duration),
    Cancelled,
    Failed(String),
}

impl From<Finish> for Status {
    fn from(finish: Finish) -> Status {
        match finish {
            Finish::Done(took) => Status::Done(took),
            Finish::Capped(took) => Status::Capped(took),
            Finish::Changed(rows, took) => Status::Changed(rows, took),
            Finish::RolledBack(took) => Status::Changed(0, took),
            Finish::Cancelled => Status::Cancelled,
        }
    }
}

#[derive(Default)]
pub struct Grid {
    pub columns: Vec<Column>,
    /// Shared, so a [`Snapshot`] of many rows costs no copy of their values.
    rows: Vec<Arc<Row>>,
    /// Display order: `order[i]` is the index into `rows` shown at position `i`.
    order: Vec<u32>,
    pub status: Status,
}

/// Rows of the first batch measured to size the columns.
const MEASURED: usize = 200;

impl Grid {
    pub fn begin(&mut self, columns: Vec<Column>) {
        *self = Grid {
            columns,
            status: Status::Loading,
            ..Grid::default()
        };
    }

    /// Appends rows in arrival order. The first batch also sizes the columns to what their cells
    /// write.
    pub fn push(&mut self, batch: Vec<Row>) {
        if self.rows.is_empty() {
            for (c, col) in self.columns.iter_mut().enumerate() {
                let widest = batch
                    .iter()
                    .take(MEASURED)
                    .filter_map(|r| r.get(c))
                    .map(|v| widths::cell(v.as_deref().into(), col.class))
                    .fold(col.width, f32::max);
                col.width = widest;
            }
        }
        let start = self.rows.len() as u32;
        self.order.extend(start..start + batch.len() as u32);
        self.rows.extend(batch.into_iter().map(Arc::new));
    }

    /// Widens the columns whose names stand behind key glyphs in their headers: `keys` says how
    /// many the column of a name has.
    pub fn fit_keys(&mut self, keys: impl Fn(&str) -> usize) {
        for column in &mut self.columns {
            let header = widths::header(&column.name, keys(&column.name));
            column.width = column.width.max(header);
        }
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The stable number of the row displayed at position `i` (its arrival index).
    pub fn row_number(&self, i: usize) -> u32 {
        self.order[i]
    }

    pub fn value(&self, i: usize, column: usize) -> Option<&str> {
        self.rows[self.order[i] as usize].get(column)?.as_deref()
    }

    /// Every value of the row shown at position `i`, those of columns that are not shown too.
    pub fn row(&self, i: usize) -> Option<&[Value]> {
        let row = self.rows.get(*self.order.get(i)? as usize)?;
        Some(row)
    }

    /// [`Grid::row`] without a copy of its values, for what keeps the row when the page goes.
    pub fn shared_row(&self, i: usize) -> Option<Arc<Row>> {
        self.rows.get(*self.order.get(i)? as usize).cloned()
    }

    /// Keeps the rows shown at the first `rows` positions and puts `blank` rows without values after
    /// them, for rows that were not read. Each blank row is as long as the others, columns that are not
    /// shown included, and shared with no other. The columns keep their widths.
    pub fn end_with_blank(&mut self, rows: usize, blank: usize) {
        let kept: Vec<Arc<Row>> = (0..rows).map_while(|i| self.shared_row(i)).collect();
        let width = kept.first().map_or(self.columns.len(), |row| row.len());
        self.rows = kept;
        self.rows.extend((0..blank).map(|_| Arc::new(vec![None; width].into())));
        self.order = (0..self.rows.len() as u32).collect();
    }

    /// The grid without the rows shown at the positions `gone`, which are in order.
    pub fn without(&self, gone: &[usize]) -> Grid {
        let kept = (0..self.len()).filter(|i| gone.binary_search(i).is_err());
        let rows: Vec<Arc<Row>> = kept.filter_map(|i| self.shared_row(i)).collect();
        Grid {
            columns: self.columns.clone(),
            order: (0..rows.len() as u32).collect(),
            rows,
            status: self.status.clone(),
        }
    }

    /// Shows only the first `shown` columns. The rows keep the values of the others.
    pub fn show_first(&mut self, shown: usize) {
        self.columns.truncate(shown);
    }

    /// Replaces the value in the column `column` of the row shown at position `i`.
    pub fn set(&mut self, i: usize, column: usize, value: Value) {
        let row = self.order.get(i).and_then(|&row| self.rows.get_mut(row as usize));
        if let Some(cell) = row.and_then(|row| Arc::make_mut(row).get_mut(column)) {
            *cell = value;
        }
    }

    pub fn size(&self) -> GridSize {
        GridSize::new(self.len(), self.columns.len())
    }

    /// The cells of `area` as they are shown now, to read on another thread while the grid goes
    /// on changing.
    pub fn snapshot(&self, area: &Area) -> Snapshot {
        let rows = area.rows.start.min(self.len())..area.rows.end.min(self.len());
        let columns = area.columns.start.min(self.columns.len())..area.columns.end.min(self.columns.len());
        Snapshot {
            columns: self.columns[columns.clone()].to_vec(),
            first_column: columns.start,
            rows: self.order[rows]
                .iter()
                .map(|&i| Arc::clone(&self.rows[i as usize]))
                .collect(),
            defaults: HashSet::new(),
        }
    }

    pub fn column_index(&self, id: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.id == id)
    }

    /// Reorders the displayed rows by `column`. `NULL`s sort last in both directions.
    pub fn sort(&mut self, column: usize, dir: SortDir) {
        let numeric = self.columns.get(column).is_some_and(Column::is_numeric);
        let rows = &self.rows;
        let value = |i: &u32| rows[*i as usize].get(column).and_then(|v| v.as_deref());
        self.order.sort_by(|a, b| match (value(a), value(b)) {
            (None, None) => a.cmp(b),
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(x), Some(y)) => dir.apply(compare(x, y, numeric)).then(a.cmp(b)),
        });
    }

    /// Puts the rows back in arrival order.
    pub fn unsort(&mut self) {
        self.order.sort_unstable();
    }
}

/// Some cells of a [`Grid`], in the order they were shown.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub columns: Vec<Column>,
    first_column: usize,
    rows: Vec<Arc<Row>>,
    /// The cells left to their column's default, by the row here and the column of the grid.
    defaults: HashSet<(usize, usize)>,
}

impl Snapshot {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Holds `value` for the snapshot's row `row` and the grid's column `column`, as when the cell
    /// shows an edit that is not saved. The grid keeps its own.
    pub fn set(&mut self, row: usize, column: usize, value: Value) {
        let cell = self
            .rows
            .get_mut(row)
            .and_then(|row| Arc::make_mut(row).get_mut(column));
        if let Some(cell) = cell {
            *cell = value;
        }
        self.defaults.remove(&(row, column));
    }

    /// [`Snapshot::set`] for a cell left to the column's default, which only the server knows.
    pub fn set_default(&mut self, row: usize, column: usize) {
        self.set(row, column, None);
        self.defaults.insert((row, column));
    }

    /// [`Snapshot::rows`] with a default told apart from `NULL`.
    pub fn cells(&self) -> impl Iterator<Item = impl Iterator<Item = CellValue<'_>>> {
        let columns = self.first_column..self.first_column + self.columns.len();
        let defaults = &self.defaults;
        self.rows.iter().enumerate().map(move |(i, row)| {
            columns.clone().map(move |c| {
                if defaults.contains(&(i, c)) {
                    CellValue::Default
                } else {
                    row.get(c).and_then(|value| value.as_deref()).into()
                }
            })
        })
    }

    /// The rows, each as one value per column of [`Snapshot::columns`]. A default is `None`.
    pub fn rows(&self) -> impl Iterator<Item = impl Iterator<Item = Option<&str>>> {
        let columns = self.first_column..self.first_column + self.columns.len();
        self.rows
            .iter()
            .map(move |row| columns.clone().map(move |c| row.get(c)?.as_deref()))
    }
}

fn compare(a: &str, b: &str, numeric: bool) -> Ordering {
    if numeric { number::compare(a, b) } else { a.cmp(b) }
}

pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(values: &[Option<&str>]) -> Row {
        values.iter().map(|v| v.map(Box::from)).collect()
    }

    fn grid() -> Grid {
        let mut g = Grid::default();
        g.begin(vec![
            Column::new(0, "id", "int4", TypeClass::Number),
            Column::new(1, "name", "text", TypeClass::Text),
        ]);
        g.push(vec![
            row(&[Some("10"), Some("b")]),
            row(&[Some("9"), None]),
            row(&[None, Some("a")]),
            row(&[Some("100"), Some("c")]),
        ]);
        g
    }

    fn column(g: &Grid, c: usize) -> Vec<Option<&str>> {
        (0..g.len()).map(|i| g.value(i, c)).collect()
    }

    #[test]
    fn a_grid_is_empty_until_rows_arrive() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "id", "int4", TypeClass::Number)]);
        assert!(g.is_empty());
        g.push(vec![row(&[Some("1")])]);
        assert!(!g.is_empty());
    }

    #[test]
    fn numeric_columns_sort_by_value_with_nulls_last() {
        let mut g = grid();
        g.sort(0, SortDir::Ascending);
        assert_eq!(column(&g, 0), [Some("9"), Some("10"), Some("100"), None]);
        g.sort(0, SortDir::Descending);
        assert_eq!(column(&g, 0), [Some("100"), Some("10"), Some("9"), None]);
    }

    #[test]
    fn big_numbers_that_an_f64_does_not_tell_apart_sort_by_value() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "id", "int8", TypeClass::Number)]);
        let big = ["9007199254740993", "9007199254740992", "9007199254740994"];
        g.push(big.iter().map(|value| row(&[Some(*value)])).collect());
        g.sort(0, SortDir::Ascending);
        assert_eq!(column(&g, 0), [Some(big[1]), Some(big[0]), Some(big[2])]);
    }

    #[test]
    fn only_number_columns_sort_by_value() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "code", "text", TypeClass::Text)]);
        g.push(vec![row(&[Some("10")]), row(&[Some("9")])]);
        g.sort(0, SortDir::Ascending);
        assert_eq!(column(&g, 0), [Some("10"), Some("9")]);
        assert!(!g.columns[0].is_numeric());
    }

    #[test]
    fn a_finished_run_becomes_the_grid_status() {
        let took = Duration::from_millis(3);
        assert_eq!(Status::from(Finish::Done(took)), Status::Done(took));
        assert_eq!(Status::from(Finish::Changed(7, took)), Status::Changed(7, took));
        assert_eq!(Status::from(Finish::Cancelled), Status::Cancelled);
        assert_eq!(Status::from(Finish::Capped(took)), Status::Capped(took));
    }

    #[test]
    fn text_columns_sort_as_text_and_unsort_restores_arrival_order() {
        let mut g = grid();
        g.sort(1, SortDir::Ascending);
        assert_eq!(column(&g, 1), [Some("a"), Some("b"), Some("c"), None]);
        assert_eq!(g.row_number(0), 2);
        g.unsort();
        assert_eq!(column(&g, 0), [Some("10"), Some("9"), None, Some("100")]);
    }

    #[test]
    fn rows_appended_after_a_sort_keep_their_numbers() {
        let mut g = grid();
        g.sort(0, SortDir::Ascending);
        g.push(vec![row(&[Some("1"), Some("z")])]);
        assert_eq!(g.len(), 5);
        assert_eq!(g.row_number(4), 4);
        assert_eq!(g.value(4, 1), Some("z"));
    }

    #[test]
    fn the_first_batch_widens_columns_to_their_content() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "note", "text", TypeClass::Text)]);
        let before = g.columns[0].width;
        g.push(vec![row(&[Some("a considerably longer value than the header")])]);
        assert!(g.columns[0].width > before);
        assert!(g.columns[0].width <= widths::MAX);
    }

    #[test]
    fn a_column_is_as_wide_as_the_widest_of_what_its_cells_write() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "b", "bytea", TypeClass::Binary)]);
        g.push(vec![row(&[None]), row(&[Some("\\x89504e47")]), row(&[Some("\\xff")])]);
        let widest = widths::cell(Some("\\x89504e47").into(), TypeClass::Binary);
        assert_eq!(g.columns[0].width, widest);
    }

    #[test]
    fn a_column_of_a_key_widens_for_its_glyphs_and_never_narrows() {
        let mut g = Grid::default();
        g.begin(vec![
            Column::new(0, "order_id", "int8", TypeClass::Number),
            Column::new(1, "quantity", "int4", TypeClass::Number),
        ]);
        g.push(vec![row(&[Some("1"), Some("2")])]);
        let plain = g.columns[1].width;
        for _ in 0..2 {
            g.fit_keys(|name| if name == "order_id" { 2 } else { 0 });
            assert_eq!(g.columns[0].width, widths::header("order_id", 2));
            assert_eq!(g.columns[1].width, plain);
        }
        g.columns[0].width = widths::MAX;
        g.fit_keys(|_| 2);
        assert_eq!(g.columns[0].width, widths::MAX);
    }

    #[test]
    fn a_snapshot_holds_the_cells_as_shown_while_the_grid_changes() {
        let mut g = grid();
        g.sort(0, SortDir::Ascending);
        let snapshot = g.snapshot(&Area {
            rows: 0..2,
            columns: 1..2,
        });
        g.unsort();
        let cells: Vec<Vec<Option<&str>>> = snapshot.rows().map(Iterator::collect).collect();
        assert_eq!(cells, [[None], [Some("b")]]);
        assert_eq!(snapshot.columns[0].name, "name");
        assert_eq!(snapshot.len(), 2);
        let beyond = g.snapshot(&Area {
            rows: 3..9,
            columns: 0..9,
        });
        assert_eq!((beyond.len(), beyond.columns.len()), (1, 2));
    }

    #[test]
    fn a_value_set_in_a_snapshot_leaves_the_grid_as_it_is() {
        let mut g = grid();
        g.unsort();
        let before = g.value(1, 1).map(str::to_owned);
        let mut snapshot = g.snapshot(&Area {
            rows: 1..2,
            columns: 1..2,
        });
        snapshot.set(0, 1, Some("edited".into()));
        snapshot.set(7, 1, None);
        snapshot.set(0, 9, None);
        let cells: Vec<Vec<Option<&str>>> = snapshot.rows().map(Iterator::collect).collect();
        assert_eq!(cells, [[Some("edited")]]);
        assert_eq!(g.value(1, 1).map(str::to_owned), before);
    }

    #[test]
    fn blank_rows_come_after_the_rows_kept_in_the_order_they_are_shown() {
        let mut g = grid();
        g.sort(0, SortDir::Ascending);
        g.end_with_blank(3, 2);
        assert_eq!(column(&g, 0), [Some("9"), Some("10"), Some("100"), None, None]);
        assert_eq!(column(&g, 1), [None, Some("b"), Some("c"), None, None]);
        g.end_with_blank(3, 0);
        assert_eq!(column(&g, 0), [Some("9"), Some("10"), Some("100")]);
    }

    #[test]
    fn each_blank_row_is_one_of_its_own_with_the_columns_that_are_not_shown() {
        let mut g = grid();
        g.show_first(1);
        let read = g.len();
        g.end_with_blank(read, 2);
        assert_eq!(g.row(read).map(<[Value]>::len), Some(2));
        let (one, other) = (g.shared_row(read), g.shared_row(read + 1));
        let (one, other) = (one.expect("the first is there"), other.expect("the second is there"));
        assert!(!Arc::ptr_eq(&one, &other));
    }

    #[test]
    fn rows_are_taken_out_by_the_place_they_are_shown_at() {
        let mut g = grid();
        g.sort(0, SortDir::Ascending);
        let kept = g.without(&[1, 9]);
        assert_eq!(kept.len(), g.len() - 1);
        assert_eq!(column(&kept, 0)[..2], [Some("9"), Some("100")]);
        assert_eq!(kept.columns, g.columns);
    }

    #[test]
    fn a_hidden_column_keeps_its_values_in_the_rows() {
        let mut g = grid();
        g.show_first(1);
        assert_eq!(g.size().columns, 1);
        assert_eq!(g.row(0).map(<[Value]>::len), Some(2));
        assert_eq!(g.row(g.len()), None);
    }

    #[test]
    fn thousands_groups_digits() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(100_000), "100,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
