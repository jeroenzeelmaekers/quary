//! The result set the grid shows: columns, rows as the text the server sent, and the order the
//! rows are displayed in.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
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
    /// The name, told apart from an earlier column of the same name: `id`, then `id (2)`. What is
    /// remembered about a column goes by it.
    pub key: String,
    ordinal: Ordinal,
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
            key: name.to_owned(),
            ordinal: Ordinal(index),
            ty: ty.to_owned(),
            class,
            width: widths::header(name, 0),
        }
    }

    /// Where its value is in every row the server sent, wherever the grid shows it.
    pub fn ordinal(&self) -> Ordinal {
        self.ordinal
    }

    /// Numbers align to the right and sort by value.
    pub fn is_numeric(&self) -> bool {
        self.class == TypeClass::Number
    }
}

/// The position of a value in the rows the server sent. Columns are moved and hidden on screen
/// without the rows changing, so it is not the number a column is shown at: ask
/// [`Column::ordinal`] for it. It holds for one page only: the next one may be read without a
/// column that is hidden by then, so what is made of ordinals is made again for each page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ordinal(usize);

impl Ordinal {
    /// The position of the value at `index` of a row as it came from the driver. Never pass the
    /// number of a column on screen.
    pub fn in_row(index: usize) -> Ordinal {
        Ordinal(index)
    }

    /// The value at this position of `row`; `None` when the row is shorter.
    pub fn of(self, row: &[Value]) -> Option<&Value> {
        row.get(self.0)
    }
}

/// A row of a grid that others can keep without a copy of its values. They are read by
/// [`Ordinal`], since the columns on screen may be in another order.
#[derive(Clone, Debug)]
pub struct SharedRow(Arc<Row>);

impl SharedRow {
    /// The value at `ordinal`; `None` for `NULL` and for one it does not have.
    pub fn get(&self, ordinal: Ordinal) -> Option<&str> {
        ordinal.of(&self.0)?.as_deref()
    }

    /// Every value in the order the server sent them, those of hidden columns too.
    pub(crate) fn values(&self) -> &[Value] {
        &self.0
    }

    /// Whether both are the same row of the same page, not just rows with equal values.
    pub fn is(&self, other: &SharedRow) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A row as it came from the driver, for what keeps rows of its own.
impl From<Row> for SharedRow {
    fn from(row: Row) -> SharedRow {
        SharedRow(Arc::new(row))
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
    /// The columns shown, first to last.
    shown: Vec<Column>,
    /// The columns that were read and are not shown.
    hidden: Vec<Column>,
    /// Shared, so a [`Snapshot`] of many rows costs no copy of their values.
    rows: Vec<SharedRow>,
    /// Display order: `order[i]` is the index into `rows` shown at position `i`.
    order: Vec<u32>,
    pub status: Status,
}

/// Rows of the first batch measured to size the columns.
const MEASURED: usize = 200;
/// The most rows measured to fit a column to its content.
const FITTED: usize = 1_000;

impl Grid {
    /// Starts over with `columns`, in the order the rows will have their values.
    pub fn begin(&mut self, mut columns: Vec<Column>) {
        let mut taken = HashSet::new();
        for (index, column) in columns.iter_mut().enumerate() {
            column.ordinal = Ordinal(index);
            column.key.clone_from(&column.name);
            let mut n = 2;
            while taken.contains(&column.key) {
                column.key = format!("{} ({n})", column.name);
                n += 1;
            }
            taken.insert(column.key.clone());
        }
        *self = Grid {
            shown: columns,
            status: Status::Loading,
            ..Grid::default()
        };
    }

    /// Appends rows in arrival order. The first batch also sizes the columns to what their cells
    /// write.
    pub fn push(&mut self, batch: Vec<Row>) {
        if self.rows.is_empty() {
            for col in self.shown.iter_mut().chain(&mut self.hidden) {
                let widest = batch
                    .iter()
                    .take(MEASURED)
                    .filter_map(|r| col.ordinal.of(r))
                    .map(|v| widths::cell(v.as_deref().into(), col.class))
                    .fold(col.width, f32::max);
                col.width = widest;
            }
        }
        let start = self.rows.len() as u32;
        self.order.extend(start..start + batch.len() as u32);
        self.rows.extend(batch.into_iter().map(SharedRow::from));
    }

    /// Widens the columns whose names stand behind key glyphs in their headers: `keys` says how
    /// many the column of a name has.
    pub fn fit_keys(&mut self, keys: impl Fn(&str) -> usize) {
        for column in self.shown.iter_mut().chain(&mut self.hidden) {
            let header = widths::header(&column.name, keys(&column.name));
            column.width = column.width.max(header);
        }
    }

    /// Gives the columns `before` has too, shown or not, the widths they have there.
    pub fn keep_widths(&mut self, before: &Grid) {
        for column in self.shown.iter_mut().chain(&mut self.hidden) {
            if let Some(old) = before.column(&column.key) {
                column.width = old.width;
            }
        }
    }

    /// The columns on screen, first to last. The number of one is where it is shown, as in a
    /// [`CellAt`](crate::selection::CellAt), and not where a row holds its value: that is its
    /// [`ordinal`](Column::ordinal).
    pub fn shown_columns(&self) -> &[Column] {
        &self.shown
    }

    /// Every column that was read, shown or not, in the order the server sent them.
    pub fn all_columns(&self) -> Vec<&Column> {
        let mut all: Vec<&Column> = self.shown.iter().chain(&self.hidden).collect();
        all.sort_unstable_by_key(|column| column.ordinal);
        all
    }

    /// The column of the key `key`, shown or not.
    pub fn column(&self, key: &str) -> Option<&Column> {
        self.shown.iter().chain(&self.hidden).find(|column| column.key == key)
    }

    /// Shows the columns of the keys `keys`, in that order, and hides the others. Keys of columns
    /// that were not read are skipped; when none was, every column is shown.
    pub fn arrange(&mut self, keys: &[&str]) {
        let mut all = std::mem::take(&mut self.shown);
        all.append(&mut self.hidden);
        all.sort_unstable_by_key(|column| column.ordinal);
        let mut wanted: HashMap<&str, usize> = HashMap::new();
        for (at, key) in keys.iter().copied().enumerate() {
            wanted.entry(key).or_insert(at);
        }
        let at = |column: &Column| wanted.get(column.key.as_str()).copied();
        let (mut shown, hidden): (Vec<Column>, Vec<Column>) = all.into_iter().partition(|c| at(c).is_some());
        shown.sort_by_key(at);
        (self.shown, self.hidden) = if shown.is_empty() {
            (hidden, shown)
        } else {
            (shown, hidden)
        };
    }

    /// The width that shows the name of `column`, behind `keys` key glyphs, and its values in the
    /// rows loaded, the first 1,000 of them, up to [`widths::FITTED_MAX`].
    pub fn fitted_width(&self, column: &Column, keys: usize) -> f32 {
        (0..self.len().min(FITTED))
            .map(|i| widths::whole_cell(self.value_of(i, column).into(), column.class))
            .fold(widths::whole_header(&column.name, keys), f32::max)
            .clamp(widths::NARROWEST, widths::FITTED_MAX)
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

    /// The value of the cell at row `i` of the column shown at `column`.
    pub fn value(&self, i: usize, column: usize) -> Option<&str> {
        self.value_of(i, self.shown.get(column)?)
    }

    /// The value at row `i` of `column`, one of this grid's own, shown or not.
    pub fn value_of(&self, i: usize, column: &Column) -> Option<&str> {
        self.rows[self.order[i] as usize].get(column.ordinal)
    }

    /// The row at position `i`, for what keeps it when the page goes.
    pub fn shared_row(&self, i: usize) -> Option<SharedRow> {
        self.rows.get(*self.order.get(i)? as usize).cloned()
    }

    /// Every value of the row shown at position `i`, those of columns that are not shown too.
    pub fn row(&self, i: usize) -> Option<&[Value]> {
        let row = self.rows.get(*self.order.get(i)? as usize)?;
        Some(row.values())
    }

    /// Keeps the rows shown at the first `rows` positions and puts `blank` rows without values after
    /// them, for rows that were not read. Each blank row is as long as the others, columns that are not
    /// shown included, and shared with no other. The columns keep their widths.
    pub fn end_with_blank(&mut self, rows: usize, blank: usize) {
        let kept: Vec<SharedRow> = (0..rows).map_while(|i| self.shared_row(i)).collect();
        let width = kept
            .first()
            .map_or(self.shown.len() + self.hidden.len(), |row| row.values().len());
        self.rows = kept;
        self.rows
            .extend((0..blank).map(|_| SharedRow::from(Row::from(vec![None; width]))));
        self.order = (0..self.rows.len() as u32).collect();
    }

    /// The grid without the rows shown at the positions `gone`, which are in order.
    pub fn without(&self, gone: &[usize]) -> Grid {
        let kept = (0..self.len()).filter(|i| gone.binary_search(i).is_err());
        let rows: Vec<SharedRow> = kept.filter_map(|i| self.shared_row(i)).collect();
        Grid {
            shown: self.shown.clone(),
            hidden: self.hidden.clone(),
            order: (0..rows.len() as u32).collect(),
            rows,
            status: self.status.clone(),
        }
    }

    /// Replaces the value at `ordinal` of the row shown at position `i`, whether its column is shown or
    /// not.
    pub fn set(&mut self, i: usize, ordinal: Ordinal, value: Value) {
        let row = self.order.get(i).and_then(|&row| self.rows.get_mut(row as usize));
        if let Some(cell) = row.and_then(|row| Arc::make_mut(&mut row.0).get_mut(ordinal.0)) {
            *cell = value;
        }
    }

    pub fn size(&self) -> GridSize {
        GridSize::new(self.len(), self.shown.len())
    }

    /// The cells of `area` as they are shown now, to read on another thread while the grid goes
    /// on changing.
    pub fn snapshot(&self, area: &Area) -> Snapshot {
        let rows = area.rows.start.min(self.len())..area.rows.end.min(self.len());
        let columns = area.columns.start.min(self.shown.len())..area.columns.end.min(self.shown.len());
        Snapshot {
            columns: self.shown[columns].to_vec(),
            rows: self.order[rows]
                .iter()
                .map(|&i| self.rows[i as usize].clone())
                .collect(),
            defaults: HashSet::new(),
        }
    }

    /// The number the column `id` is shown at.
    pub fn column_index(&self, id: &str) -> Option<usize> {
        self.shown.iter().position(|c| c.id == id)
    }

    /// Reorders the displayed rows by the column `id`, shown or not, or puts them back in arrival
    /// order when there is none. `NULL`s sort last in both directions.
    pub fn sort(&mut self, id: &str, dir: SortDir) {
        let column = self.shown.iter().chain(&self.hidden).find(|column| column.id == id);
        let Some((column, numeric)) = column.map(|c| (c.ordinal, c.is_numeric())) else {
            self.unsort();
            return;
        };
        let rows = &self.rows;
        let value = |i: &u32| rows[*i as usize].get(column);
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
    rows: Vec<SharedRow>,
    /// The cells left to their column's default, by the row here.
    defaults: HashSet<(usize, Ordinal)>,
}

impl Snapshot {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Holds `value` at `ordinal` of the snapshot's row `row`, as when the cell shows an edit that is
    /// not saved. The grid keeps its own.
    pub fn set(&mut self, row: usize, ordinal: Ordinal, value: Value) {
        let cell = self
            .rows
            .get_mut(row)
            .and_then(|row| Arc::make_mut(&mut row.0).get_mut(ordinal.0));
        if let Some(cell) = cell {
            *cell = value;
        }
        self.defaults.remove(&(row, ordinal));
    }

    /// [`Snapshot::set`] for a cell left to the column's default, which only the server knows.
    pub fn set_default(&mut self, row: usize, ordinal: Ordinal) {
        self.set(row, ordinal, None);
        self.defaults.insert((row, ordinal));
    }

    /// [`Snapshot::rows`] with a default told apart from `NULL`.
    pub fn cells(&self) -> impl Iterator<Item = impl Iterator<Item = CellValue<'_>>> {
        self.rows.iter().enumerate().map(move |(i, row)| {
            self.columns.iter().map(move |column| {
                if self.defaults.contains(&(i, column.ordinal)) {
                    CellValue::Default
                } else {
                    row.get(column.ordinal).into()
                }
            })
        })
    }

    /// The rows, each as one value per column of [`Snapshot::columns`]. A default is `None`.
    pub fn rows(&self) -> impl Iterator<Item = impl Iterator<Item = Option<&str>>> {
        self.rows
            .iter()
            .map(move |row| self.columns.iter().map(move |column| row.get(column.ordinal)))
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
        g.sort("c0", SortDir::Ascending);
        assert_eq!(column(&g, 0), [Some("9"), Some("10"), Some("100"), None]);
        g.sort("c0", SortDir::Descending);
        assert_eq!(column(&g, 0), [Some("100"), Some("10"), Some("9"), None]);
    }

    #[test]
    fn big_numbers_that_an_f64_does_not_tell_apart_sort_by_value() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "id", "int8", TypeClass::Number)]);
        let big = ["9007199254740993", "9007199254740992", "9007199254740994"];
        g.push(big.iter().map(|value| row(&[Some(*value)])).collect());
        g.sort("c0", SortDir::Ascending);
        assert_eq!(column(&g, 0), [Some(big[1]), Some(big[0]), Some(big[2])]);
    }

    #[test]
    fn only_number_columns_sort_by_value() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "code", "text", TypeClass::Text)]);
        g.push(vec![row(&[Some("10")]), row(&[Some("9")])]);
        g.sort("c0", SortDir::Ascending);
        assert_eq!(column(&g, 0), [Some("10"), Some("9")]);
        assert!(!g.shown_columns()[0].is_numeric());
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
        g.sort("c1", SortDir::Ascending);
        assert_eq!(column(&g, 1), [Some("a"), Some("b"), Some("c"), None]);
        assert_eq!(g.row_number(0), 2);
        g.unsort();
        assert_eq!(column(&g, 0), [Some("10"), Some("9"), None, Some("100")]);
    }

    #[test]
    fn rows_appended_after_a_sort_keep_their_numbers() {
        let mut g = grid();
        g.sort("c0", SortDir::Ascending);
        g.push(vec![row(&[Some("1"), Some("z")])]);
        assert_eq!(g.len(), 5);
        assert_eq!(g.row_number(4), 4);
        assert_eq!(g.value(4, 1), Some("z"));
    }

    #[test]
    fn the_first_batch_widens_columns_to_their_content() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "note", "text", TypeClass::Text)]);
        let before = g.shown_columns()[0].width;
        g.push(vec![row(&[Some("a considerably longer value than the header")])]);
        assert!(g.shown_columns()[0].width > before);
        assert!(g.shown_columns()[0].width <= widths::MAX);
    }

    #[test]
    fn a_column_is_as_wide_as_the_widest_of_what_its_cells_write() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "b", "bytea", TypeClass::Binary)]);
        g.push(vec![row(&[None]), row(&[Some("\\x89504e47")]), row(&[Some("\\xff")])]);
        let widest = widths::cell(Some("\\x89504e47").into(), TypeClass::Binary);
        assert_eq!(g.shown_columns()[0].width, widest);
    }

    #[test]
    fn a_column_of_a_key_widens_for_its_glyphs_and_never_narrows() {
        let mut g = Grid::default();
        g.begin(vec![
            Column::new(0, "order_id", "int8", TypeClass::Number),
            Column::new(1, "quantity", "int4", TypeClass::Number),
        ]);
        g.push(vec![row(&[Some("1"), Some("2")])]);
        let plain = g.shown_columns()[1].width;
        for _ in 0..2 {
            g.fit_keys(|name| if name == "order_id" { 2 } else { 0 });
            assert_eq!(g.shown_columns()[0].width, widths::header("order_id", 2));
            assert_eq!(g.shown_columns()[1].width, plain);
        }
        g.shown[0].width = widths::MAX;
        g.fit_keys(|_| 2);
        assert_eq!(g.shown_columns()[0].width, widths::MAX);
    }

    #[test]
    fn a_snapshot_holds_the_cells_as_shown_while_the_grid_changes() {
        let mut g = grid();
        g.sort("c0", SortDir::Ascending);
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

    fn names(g: &Grid) -> Vec<&str> {
        g.shown_columns().iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn a_moved_or_hidden_column_keeps_its_own_values() {
        let mut g = grid();
        g.arrange(&["name", "id"]);
        assert_eq!(names(&g), ["name", "id"]);
        assert_eq!((g.value(0, 0), g.value(0, 1)), (Some("b"), Some("10")));
        g.arrange(&["name"]);
        assert_eq!((names(&g), g.size()), (vec!["name"], GridSize::new(4, 1)));
        let id = g.column("id").expect("it was read");
        assert_eq!(g.value_of(1, id), Some("9"));
        assert_eq!(g.all_columns()[0].name, "id");
        g.push(vec![row(&[Some("7"), Some("late")])]);
        assert_eq!(g.value(4, 0), Some("late"));
        g.arrange(&["id", "name"]);
        assert_eq!(names(&g), ["id", "name"]);
        assert_eq!(g.value(4, 0), Some("7"));
    }

    #[test]
    fn a_row_that_is_kept_is_read_by_the_ordinal_of_its_column_and_not_by_where_it_is_shown() {
        let mut g = grid();
        g.arrange(&["name", "id"]);
        let kept = g.shared_row(0).expect("it has rows");
        let first = g.shown_columns()[0].ordinal();
        assert_eq!((kept.get(first), first), (Some("b"), Ordinal::in_row(1)));
        let values: Vec<Option<&str>> = kept.values().iter().map(|value| value.as_deref()).collect();
        assert_eq!(values, [Some("10"), Some("b")]);
        assert_eq!(kept.get(Ordinal::in_row(2)), None);
        assert!(g.shared_row(0).is_some_and(|row| row.is(&kept)));
        assert!(g.shared_row(1).is_some_and(|row| !row.is(&kept)));
        assert!(g.shared_row(4).is_none());
        g.begin(Vec::new());
        assert_eq!(kept.get(first), Some("b"));
    }

    #[test]
    fn a_page_loaded_again_keeps_the_widths_of_its_columns_hidden_or_not() {
        let mut before = grid();
        (before.shown[0].width, before.shown[1].width) = (300.0, 200.0);
        before.arrange(&["name"]);
        let mut after = grid();
        after.keep_widths(&before);
        assert_eq!((after.shown[0].width, after.shown[1].width), (300.0, 200.0));
    }

    #[test]
    fn arranging_skips_columns_that_were_not_read_and_never_shows_none() {
        let mut g = grid();
        g.arrange(&["gone", "name", "name"]);
        assert_eq!(names(&g), ["name"]);
        g.arrange(&["gone"]);
        assert_eq!(names(&g), ["id", "name"]);
    }

    #[test]
    fn a_hidden_column_still_sorts_and_a_snapshot_leaves_it_out() {
        let mut g = grid();
        g.arrange(&["name"]);
        g.sort("c0", SortDir::Ascending);
        assert_eq!(column(&g, 0), [None, Some("b"), Some("c"), Some("a")]);
        g.arrange(&["name", "id"]);
        let snapshot = g.snapshot(&Area {
            rows: 0..1,
            columns: 0..2,
        });
        let cells: Vec<Vec<Option<&str>>> = snapshot.rows().map(Iterator::collect).collect();
        assert_eq!(cells, [[None, Some("9")]]);
        assert_eq!(snapshot.columns[1].name, "id");
    }

    #[test]
    fn columns_of_the_same_name_have_keys_of_their_own() {
        let mut g = Grid::default();
        let named = |(i, name)| Column::new(i, name, "int4", TypeClass::Number);
        g.begin(
            ["id", "id (2)", "id", "id"]
                .into_iter()
                .enumerate()
                .map(named)
                .collect(),
        );
        let keys: Vec<&str> = g.shown_columns().iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["id", "id (2)", "id (3)", "id (4)"]);
        assert!(g.shown_columns().iter().skip(2).all(|c| c.name == "id"));
    }

    #[test]
    fn a_fitted_column_is_as_wide_as_its_widest_loaded_value_up_to_a_bound() {
        let mut g = Grid::default();
        g.begin(vec![Column::new(0, "note", "text", TypeClass::Text)]);
        g.push(vec![row(&[Some("short")])]);
        let long = "a value that arrives in a later batch, much wider than where a column starts";
        g.push(vec![row(&[Some(long)])]);
        let fitted = g.fitted_width(&g.shown_columns()[0], 0);
        assert_eq!(fitted, widths::whole_cell(Some(long).into(), TypeClass::Text));
        assert!(fitted > widths::MAX);
        g.push(vec![row(&[Some("w".repeat(5_000).as_str())])]);
        assert_eq!(g.fitted_width(&g.shown_columns()[0], 0), widths::FITTED_MAX);
        g.begin(vec![Column::new(0, "identifier", "int4", TypeClass::Number)]);
        assert_eq!(
            g.fitted_width(&g.shown_columns()[0], 0),
            widths::whole_header("identifier", 0)
        );
        assert!(g.fitted_width(&g.shown_columns()[0], 1) > g.fitted_width(&g.shown_columns()[0], 0));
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
        snapshot.set(0, Ordinal(1), Some("edited".into()));
        snapshot.set(7, Ordinal(1), None);
        snapshot.set(0, Ordinal(9), None);
        let cells: Vec<Vec<Option<&str>>> = snapshot.rows().map(Iterator::collect).collect();
        assert_eq!(cells, [[Some("edited")]]);
        assert_eq!(g.value(1, 1).map(str::to_owned), before);
    }

    #[test]
    fn blank_rows_come_after_the_rows_kept_in_the_order_they_are_shown() {
        let mut g = grid();
        g.sort("c0", SortDir::Ascending);
        g.end_with_blank(3, 2);
        assert_eq!(column(&g, 0), [Some("9"), Some("10"), Some("100"), None, None]);
        assert_eq!(column(&g, 1), [None, Some("b"), Some("c"), None, None]);
        g.end_with_blank(3, 0);
        assert_eq!(column(&g, 0), [Some("9"), Some("10"), Some("100")]);
    }

    #[test]
    fn each_blank_row_is_one_of_its_own_with_the_columns_that_are_not_shown() {
        let mut g = grid();
        g.arrange(&["id"]);
        let read = g.len();
        g.end_with_blank(read, 2);
        assert_eq!(g.row(read).map(<[Value]>::len), Some(2));
        let (one, other) = (g.shared_row(read), g.shared_row(read + 1));
        let (one, other) = (one.expect("the first is there"), other.expect("the second is there"));
        assert!(!one.is(&other));
    }

    #[test]
    fn rows_are_taken_out_by_the_place_they_are_shown_at() {
        let mut g = grid();
        g.sort("c0", SortDir::Ascending);
        let kept = g.without(&[1, 9]);
        assert_eq!(kept.len(), g.len() - 1);
        assert_eq!(column(&kept, 0)[..2], [Some("9"), Some("100")]);
        assert_eq!(kept.shown_columns(), g.shown_columns());
    }

    #[test]
    fn a_hidden_column_keeps_its_values_in_the_rows() {
        let mut g = grid();
        g.arrange(&["id"]);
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
