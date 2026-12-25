//! The states of a table tab the headless scenes show, set up on a demo workspace whose active
//! tab is a table tab that has shown its first page.

use quary_core::driver::{Event, Finish};
use quary_core::error::DbError;
use quary_core::grid::{Grid, Row, SortDir};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::{Filter, FilterOp, FilterValue, Sort};
use rune::TextEdit;

use crate::session::{RunUpdate, TabJob};
use crate::workspace::{TabId, Workspace};

use super::TableTab;
use super::filter::Mode;

/// The job a table tab asked for to load a page, which a scene answers itself.
fn page_job(jobs: &[TabJob]) -> Option<u64> {
    jobs.iter().find_map(|job| match job {
        TabJob::Run(run) => Some(run.job),
        _ => None,
    })
}

/// `audit.events`, which has no primary key, on its second page.
pub fn paged(w: &mut Workspace) {
    w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("audit"), "events"));
    w.active_table_do(|table, tab| table.next(tab));
}

/// The next page asked for and not yet arrived: the rows shown fade.
pub fn loading(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    if let Some(table) = w.active_table_mut() {
        table.next(tab);
    }
}

/// The next page failed on the server.
pub fn failed(w: &mut Workspace, message: &str) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    let jobs = table.next(tab);
    if let Some(job) = page_job(&jobs) {
        table.apply(tab, job, RunUpdate::Ended(Err(DbError::new(message))));
    }
}

/// The page loaded again and the table turned out to hold no rows.
pub fn empty(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    let jobs = table.refresh(tab);
    answer(table, tab, &jobs, Vec::new());
}

/// Sends `rows` as the page `jobs` ask for.
fn answer(table: &mut TableTab, tab: TabId, jobs: &[TabJob], rows: Vec<Row>) {
    let Some(job) = page_job(jobs) else { return };
    for update in [
        RunUpdate::Event(Event::Begin(table.grid.all_columns().into_iter().cloned().collect())),
        RunUpdate::Event(Event::Rows(rows)),
        RunUpdate::Event(Event::Finished(Finish::Done(std::time::Duration::ZERO))),
        RunUpdate::Ended(Ok(())),
    ] {
        table.apply(tab, job, update);
    }
}

/// A row of the page shown, by the names of its columns.
struct Line<'a> {
    grid: &'a Grid,
    row: usize,
}

impl Line<'_> {
    /// Its value in the column `name`, empty for `NULL`.
    fn text(&self, name: &str) -> &str {
        let column = self.grid.column(name);
        column
            .and_then(|column| self.grid.value_of(self.row, column))
            .unwrap_or_default()
    }

    fn number(&self, name: &str) -> f64 {
        self.text(name).parse().unwrap_or_default()
    }

    fn values(&self) -> Row {
        let columns = self.grid.all_columns();
        columns
            .into_iter()
            .map(|column| self.grid.value_of(self.row, column).map(Box::from))
            .collect()
    }
}

/// Applies the bar, answering with the rows of the page shown that `keep` lets through: the demo does
/// not run SQL, so a scene filters for it.
fn apply(table: &mut TableTab, tab: TabId, keep: fn(&Line<'_>) -> bool) {
    let jobs = table.apply_filter(tab);
    let grid = &table.grid;
    let mut rows: Vec<Row> = (0..grid.len())
        .map(|row| Line { grid, row })
        .filter(keep)
        .map(|line| line.values())
        .collect();
    if table.sort.first().is_some_and(|sort| sort.dir == SortDir::Descending) {
        rows.reverse();
    }
    answer(table, tab, &jobs, rows);
}

/// The order lines filtered by one value of a cell.
pub fn filtered(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    table.include_filter(tab, &Filter::holding("status", Some("shipped")));
    apply(table, tab, |line| line.text("status") == "shipped");
}

/// The order lines filtered by several conditions, one of them not ticked, and sorted by their key.
pub fn filtered_by_several(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    table.sort = vec![Sort::new("id", SortDir::Descending)];
    for filter in [
        Filter::new("status", FilterOp::In, FilterValue::many(&["packed", "shipped"])),
        Filter::new("quantity", FilterOp::Between, FilterValue::range("2", "5")),
        Filter::any_column_contains("desk"),
        Filter::holding("note", None),
    ] {
        table.include_filter(tab, &filter);
    }
    if let Some(row) = table.filter.rows.last_mut() {
        row.enabled = false;
    }
    apply(table, tab, |line| {
        ["packed", "shipped"].contains(&line.text("status"))
            && (2.0..=5.0).contains(&line.number("quantity"))
            && (line.text("product").to_lowercase().contains("desk") || line.text("note").contains("desk"))
    });
}

/// The order lines sorted by product, and by quantity from high to low within one product.
pub fn sorted(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    table.click_header(tab, "product", false);
    table.click_header(tab, "quantity", true);
    let jobs = table.click_header(tab, "quantity", true);
    let grid = &table.grid;
    let mut lines: Vec<Line<'_>> = (0..grid.len()).map(|row| Line { grid, row }).collect();
    lines.sort_by(|a, b| {
        a.text("product")
            .cmp(b.text("product"))
            .then(b.number("quantity").total_cmp(&a.number("quantity")))
    });
    let rows = lines.iter().map(Line::values).collect();
    answer(table, tab, &jobs, rows);
}

/// [`filtered_by_several`] with the bar closed.
pub fn filtered_with_the_bar_closed(w: &mut Workspace) {
    filtered_by_several(w);
    if let Some(table) = w.active_table_mut() {
        table.filter.open = false;
    }
}

fn write_sql(table: &mut TableTab, sql: &str) {
    table.filter.open = true;
    table.filter.mode = Mode::Sql;
    table.filter.sql = TextEdit::new(sql);
}

/// The order lines filtered by SQL of the user's own.
pub fn filtered_with_sql(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    write_sql(table, "unit_price > 900 AND status <> 'returned'");
    apply(table, tab, |line| {
        line.number("unit_price") > 900.0 && line.text("status") != "returned"
    });
}

/// SQL the server refuses, over the rows of before.
pub fn filter_refused(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    write_sql(table, "statsu = 'shipped'");
    let jobs = table.apply_filter(tab);
    if let Some(job) = page_job(&jobs) {
        let error = DbError::new("column \"statsu\" does not exist");
        table.apply(tab, job, RunUpdate::Ended(Err(error)));
    }
}
