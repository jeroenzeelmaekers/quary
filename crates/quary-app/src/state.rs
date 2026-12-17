//! The window's state, and what happens when a table is opened or a query is run.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use quary_core::grid::{self, Grid, SortDir, Status};
use quary_pg::{self as db, Event, TableRef};
use rune::{AppHandle, TextEdit};
use rune_kit::TableState;
use rune_kit::shell::PaneState;

use crate::demo;

#[derive(Clone)]
pub enum Source {
    Postgres(String),
    Demo,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    Connecting,
    /// Connected, with the database's name.
    Ready(String),
    Failed(String),
}

pub struct State {
    /// `None` in headless scenes, where nothing runs off the UI thread.
    handle: Option<AppHandle<State>>,
    pub source: Source,
    pub conn: Conn,
    pub tables: Vec<TableRef>,
    pub selected: Option<usize>,
    pub grid: Grid,
    pub table: TableState,
    pub sidebar: PaneState,
    pub sql: TextEdit,
    /// Counts runs, so events from a run that was replaced are dropped.
    job: u64,
    cancel: Arc<AtomicBool>,
}

/// The grid's sort direction for the one the table widget reports.
pub fn sort_dir(dir: rune_kit::SortDir) -> SortDir {
    match dir {
        rune_kit::SortDir::Ascending => SortDir::Ascending,
        rune_kit::SortDir::Descending => SortDir::Descending,
    }
}

fn table_state() -> TableState {
    TableState::new().key("results").multi_select(true)
}

impl State {
    pub fn new(source: Source, handle: Option<AppHandle<State>>) -> State {
        State {
            handle,
            source,
            conn: Conn::Connecting,
            tables: Vec::new(),
            selected: None,
            grid: Grid::default(),
            table: table_state(),
            sidebar: PaneState::new(240.0).range(160.0, 480.0),
            sql: TextEdit::new(""),
            job: 0,
            cancel: Arc::default(),
        }
    }

    /// Connects and lists the tables. Runs after the first frame.
    pub fn connect(&mut self) {
        self.conn = Conn::Connecting;
        match self.source.clone() {
            Source::Demo => self.connected(Ok(("demo".into(), demo::tables()))),
            Source::Postgres(url) => {
                let Some(handle) = self.handle.clone() else { return };
                self.spawn("quary.connect", move || {
                    let result = db::list_tables(&url);
                    handle.update(move |s, _| s.connected(result));
                });
            }
        }
    }

    fn connected(&mut self, result: Result<(String, Vec<TableRef>), String>) {
        match result {
            Ok((name, tables)) => {
                self.conn = Conn::Ready(name);
                self.tables = tables;
            }
            Err(err) => self.conn = Conn::Failed(err),
        }
    }

    pub fn open_table(&mut self, index: usize) {
        let Some(table) = self.tables.get(index) else { return };
        self.sql = TextEdit::new(table.select());
        self.selected = Some(index);
        self.run();
    }

    /// Runs the editor's SQL, replacing whatever the grid shows.
    pub fn run(&mut self) {
        let sql = self.sql.text.trim().to_owned();
        if sql.is_empty() {
            return;
        }
        self.cancel();
        self.grid.begin(Vec::new());
        self.table = table_state();
        match self.source.clone() {
            Source::Demo => {
                let started = Instant::now();
                let count = self
                    .selected
                    .and_then(|i| self.tables.get(i))
                    .and_then(|t| t.rows)
                    .unwrap_or(100_000);
                self.grid.begin(demo::columns());
                self.grid.push(demo::rows(count));
                self.grid.status = Status::Done(started.elapsed());
            }
            Source::Postgres(url) => {
                let Some(handle) = self.handle.clone() else { return };
                let (job, cancel) = (self.job, self.cancel.clone());
                self.spawn("quary.query", move || {
                    db::run(&url, &sql, &cancel, &|event| {
                        handle.update(move |s, _| s.apply(job, event))
                    });
                });
            }
        }
    }

    /// Stops the run in flight, if any, and ignores what it still sends.
    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        self.job += 1;
        if self.grid.status == Status::Loading {
            self.grid.status = Status::Cancelled;
        }
    }

    fn apply(&mut self, job: u64, event: Event) {
        if job != self.job {
            return;
        }
        match event {
            Event::Begin(columns) => self.grid.begin(columns),
            Event::Rows(rows) => self.grid.push(rows),
            Event::Finished(status) => {
                self.grid.status = status;
                // Rows that arrived after a header click are still in arrival order.
                if let Some((column, dir)) = self.table.sort().map(|(c, d)| (c.to_owned(), d)) {
                    self.sort(&column, sort_dir(dir));
                }
            }
        }
    }

    pub fn sort(&mut self, column: &str, dir: SortDir) {
        match self.grid.column_index(column) {
            Some(index) => self.grid.sort(index, dir),
            None => self.grid.unsort(),
        }
    }

    fn spawn(&mut self, name: &str, work: impl FnOnce() + Send + 'static) {
        if let Err(err) = rune::task::spawn(name, work) {
            self.grid.status = Status::Failed(format!("could not start a worker thread: {err}"));
        }
    }

    pub fn status_line(&self) -> String {
        let rows = grid::thousands(self.grid.len() as u64);
        let columns = self.grid.columns.len();
        match &self.grid.status {
            Status::Empty => String::new(),
            Status::Loading if columns == 0 => "Running…".into(),
            Status::Loading => format!("Loading… {rows} rows"),
            Status::Done(took) => format!("{rows} rows · {columns} columns · {}", duration(*took)),
            Status::Changed(n, took) => format!("{} rows changed · {}", grid::thousands(*n), duration(*took)),
            Status::Cancelled => format!("Cancelled · {rows} rows loaded"),
            Status::Failed(err) => err.clone(),
        }
    }
}

fn duration(d: Duration) -> String {
    match d.as_secs_f64() {
        s if s < 1.0 => format!("{:.0} ms", s * 1000.0),
        s => format!("{s:.2} s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quary_core::grid::{Column, Row};

    fn row(v: &str) -> Row {
        Box::from([Some(Box::from(v))])
    }

    #[test]
    fn opening_a_demo_table_fills_the_grid_and_the_editor() {
        let mut s = State::new(Source::Demo, None);
        s.connect();
        assert_eq!(s.conn, Conn::Ready("demo".into()));
        let lines = s
            .tables
            .iter()
            .position(|t| t.name == "order_lines")
            .expect("the demo has order_lines");
        s.open_table(lines);
        assert_eq!(s.sql.text, "SELECT * FROM \"public\".\"order_lines\"");
        assert_eq!(s.grid.len(), 100_000);
        assert!(matches!(s.grid.status, Status::Done(_)));
        assert!(s.status_line().starts_with("100,000 rows · 14 columns"));
    }

    #[test]
    fn events_from_a_replaced_run_are_dropped() {
        let mut s = State::new(Source::Demo, None);
        s.cancel();
        let stale = s.job;
        s.cancel();
        s.apply(stale, Event::Begin(vec![Column::new(0, "a", "text")]));
        assert!(s.grid.columns.is_empty());
        s.apply(s.job, Event::Begin(vec![Column::new(0, "a", "text")]));
        s.apply(s.job, Event::Rows(vec![row("x")]));
        assert_eq!(s.grid.len(), 1);
    }

    #[test]
    fn a_sort_chosen_while_loading_is_applied_when_the_load_finishes() {
        let mut s = State::new(Source::Demo, None);
        s.apply(s.job, Event::Begin(vec![Column::new(0, "a", "text")]));
        s.apply(s.job, Event::Rows(vec![row("b")]));
        s.table.set_sort("c0", rune_kit::SortDir::Ascending);
        s.sort("c0", SortDir::Ascending);
        s.apply(s.job, Event::Rows(vec![row("a")]));
        assert_eq!(s.grid.value(1, 0), Some("a"));
        s.apply(s.job, Event::Finished(Status::Done(Duration::ZERO)));
        assert_eq!(s.grid.value(0, 0), Some("a"));
    }
}
