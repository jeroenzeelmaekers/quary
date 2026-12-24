//! The result set the grid shows: columns, rows as the text the server sent, and the order the
//! rows are displayed in.

use std::cmp::Ordering;
use std::time::Duration;

use crate::driver::Finish;
use crate::type_class::TypeClass;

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
            width: header_width(name),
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
    rows: Vec<Row>,
    /// Display order: `order[i]` is the index into `rows` shown at position `i`.
    order: Vec<u32>,
    pub status: Status,
}

const CHAR_W: f32 = 7.2;
const CELL_PAD: f32 = 22.0;
const MIN_W: f32 = 64.0;
const MAX_W: f32 = 360.0;
/// Rows of the first batch measured to size the columns.
const MEASURED: usize = 200;

fn header_width(name: &str) -> f32 {
    (name.chars().count() as f32 * CHAR_W + CELL_PAD + 14.0).clamp(MIN_W, MAX_W)
}

impl Grid {
    pub fn begin(&mut self, columns: Vec<Column>) {
        *self = Grid {
            columns,
            status: Status::Loading,
            ..Grid::default()
        };
    }

    /// Appends rows in arrival order. The first batch also sizes the columns to their content.
    pub fn push(&mut self, batch: Vec<Row>) {
        if self.rows.is_empty() {
            for (c, col) in self.columns.iter_mut().enumerate() {
                let widest = batch
                    .iter()
                    .take(MEASURED)
                    .filter_map(|r| r.get(c)?.as_deref())
                    .map(|v| v.chars().take(64).count())
                    .max()
                    .unwrap_or(4);
                col.width = col.width.max((widest as f32 * CHAR_W + CELL_PAD).clamp(MIN_W, MAX_W));
            }
        }
        let start = self.rows.len() as u32;
        self.order.extend(start..start + batch.len() as u32);
        self.rows.extend(batch);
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

fn compare(a: &str, b: &str, numeric: bool) -> Ordering {
    if numeric && let (Ok(x), Ok(y)) = (a.parse::<f64>(), b.parse::<f64>()) {
        return x.total_cmp(&y);
    }
    a.cmp(b)
}

/// A value as one grid line: line breaks shown as `↵` and long values cut short.
pub fn display(value: &str) -> String {
    const MAX: usize = 240;
    let mut out = String::with_capacity(value.len().min(MAX + 4));
    for (n, ch) in value.chars().enumerate() {
        if n == MAX {
            out.push('…');
            break;
        }
        out.push(match ch {
            '\n' => '↵',
            '\r' | '\t' => ' ',
            ch => ch,
        });
    }
    out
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
        assert!(g.columns[0].width <= MAX_W);
    }

    #[test]
    fn display_flattens_line_breaks_and_cuts_long_values() {
        assert_eq!(display("a\nb\tc"), "a↵b c");
        let long = "x".repeat(1000);
        assert_eq!(display(&long).chars().count(), 241);
    }

    #[test]
    fn thousands_groups_digits() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(100_000), "100,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }
}
