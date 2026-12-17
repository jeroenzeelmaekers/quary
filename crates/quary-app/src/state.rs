//! The window's state, and what happens when a table is opened or a query is run.

use std::sync::Arc;
use std::time::Duration;

use quary_core::driver::{Event, ServerInfo};
use quary_core::error::DbError;
use quary_core::grid::{self, Grid, SortDir, Status};
use quary_core::object::DbObject;
use rune::{AppHandle, TextEdit};
use rune_kit::TableState;
use rune_kit::shell::PaneState;

use crate::source::{Source, Stop};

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
    pub tables: Vec<DbObject>,
    pub selected: Option<usize>,
    pub grid: Grid,
    pub table: TableState,
    pub sidebar: PaneState,
    pub sql: TextEdit,
    /// Counts runs, so events from a run that was replaced are dropped.
    job: u64,
    stop: Arc<Stop>,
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
            stop: Arc::default(),
        }
    }

    /// Connects and lists the tables. Runs after the first frame.
    pub fn connect(&mut self) {
        self.conn = Conn::Connecting;
        let source = self.source.clone();
        if source.immediate {
            self.connected(source.open());
            return;
        }
        let Some(handle) = self.handle.clone() else { return };
        self.spawn("quary.connect", move || {
            let result = source.open();
            handle.update(move |s, _| s.connected(result));
        });
    }

    fn connected(&mut self, result: Result<(ServerInfo, Vec<DbObject>), DbError>) {
        match result {
            Ok((info, tables)) => {
                self.conn = Conn::Ready(info.database);
                self.tables = tables;
            }
            Err(err) => self.conn = Conn::Failed(err.message),
        }
    }

    pub fn open_table(&mut self, index: usize) {
        let Some(table) = self.tables.get(index) else { return };
        self.sql = TextEdit::new(self.source.driver.dialect().select_all(&table.object));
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
        let (source, job, stop) = (self.source.clone(), self.job, self.stop.clone());
        if source.immediate {
            source.run(&sql, &stop, &mut |update| self.apply(job, update));
            return;
        }
        let Some(handle) = self.handle.clone() else { return };
        self.spawn("quary.query", move || {
            source.run(&sql, &stop, &mut |update| {
                handle.update(move |s, _| s.apply(job, update))
            });
        });
    }

    /// Stops the run in flight, if any, and ignores what it still sends.
    pub fn cancel(&mut self) {
        self.stop.request();
        self.stop = Arc::default();
        self.job += 1;
        if self.grid.status == Status::Loading {
            self.grid.status = Status::Cancelled;
        }
    }

    fn apply(&mut self, job: u64, update: Result<Event, DbError>) {
        if job != self.job {
            return;
        }
        match update {
            Ok(Event::Begin(columns)) => self.grid.begin(columns),
            Ok(Event::Rows(rows)) => self.grid.push(rows),
            Ok(Event::Notice(_)) => {}
            Ok(Event::Finished(finish)) => self.finish(finish.into()),
            Err(err) => self.finish(Status::Failed(err.message)),
        }
    }

    fn finish(&mut self, status: Status) {
        self.grid.status = status;
        // Rows that arrived after a header click are still in arrival order.
        if let Some((column, dir)) = self.table.sort().map(|(c, d)| (c.to_owned(), d)) {
            self.sort(&column, sort_dir(dir));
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
    use quary_core::driver::Finish;
    use quary_core::grid::{Column, Row};
    use quary_core::type_class::TypeClass;

    fn row(v: &str) -> Row {
        Box::from([Some(Box::from(v))])
    }

    fn begin() -> Result<Event, DbError> {
        Ok(Event::Begin(vec![Column::new(0, "a", "text", TypeClass::Text)]))
    }

    fn rows(v: &str) -> Result<Event, DbError> {
        Ok(Event::Rows(vec![row(v)]))
    }

    #[test]
    fn opening_a_demo_table_fills_the_grid_and_the_editor() {
        let mut s = State::new(Source::demo(), None);
        s.connect();
        assert_eq!(s.conn, Conn::Ready("demo".into()));
        let lines = s
            .tables
            .iter()
            .position(|t| t.object.name == "order_lines")
            .expect("the demo has order_lines");
        s.open_table(lines);
        assert_eq!(s.sql.text, "SELECT * FROM \"public\".\"order_lines\"");
        assert_eq!(s.grid.len(), 100_000);
        assert!(matches!(s.grid.status, Status::Done(_)));
        assert!(s.status_line().starts_with("100,000 rows · 14 columns"));
    }

    #[test]
    fn a_demo_table_shows_as_many_rows_as_it_holds() {
        let mut s = State::new(Source::demo(), None);
        s.connect();
        let products = s
            .tables
            .iter()
            .position(|t| t.object.name == "products")
            .expect("the demo has products");
        s.open_table(products);
        assert_eq!(s.grid.len(), 480);
        assert!(s.grid.columns[0].is_numeric());
        assert!(!s.grid.columns[2].is_numeric());
    }

    #[test]
    fn events_from_a_replaced_run_are_dropped() {
        let mut s = State::new(Source::demo(), None);
        s.cancel();
        let stale = s.job;
        s.cancel();
        s.apply(stale, begin());
        assert!(s.grid.columns.is_empty());
        s.apply(s.job, begin());
        s.apply(s.job, rows("x"));
        assert_eq!(s.grid.len(), 1);
    }

    #[test]
    fn a_sort_chosen_while_loading_is_applied_when_the_load_finishes() {
        let mut s = State::new(Source::demo(), None);
        s.apply(s.job, begin());
        s.apply(s.job, rows("b"));
        s.table.set_sort("c0", rune_kit::SortDir::Ascending);
        s.sort("c0", SortDir::Ascending);
        s.apply(s.job, rows("a"));
        assert_eq!(s.grid.value(1, 0), Some("a"));
        s.apply(s.job, Ok(Event::Finished(Finish::Done(Duration::ZERO))));
        assert_eq!(s.grid.value(0, 0), Some("a"));
    }

    #[test]
    fn a_failed_run_shows_the_servers_message() {
        let mut s = State::new(Source::demo(), None);
        s.apply(s.job, begin());
        s.apply(s.job, Err(DbError::new("relation \"order_line\" does not exist")));
        assert_eq!(s.status_line(), "relation \"order_line\" does not exist");
    }

    #[test]
    fn notices_leave_the_grid_alone() {
        let mut s = State::new(Source::demo(), None);
        s.apply(s.job, begin());
        s.apply(s.job, Ok(Event::Notice("table \"t\" does not exist, skipping".into())));
        assert_eq!(s.grid.status, Status::Loading);
        assert_eq!(s.grid.columns.len(), 1);
    }

    /// Needs a server: `QUARY_TEST_POSTGRES_URL=postgres://… cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a Postgres server"]
    fn the_window_connects_and_runs_against_postgres() {
        let Ok(url) = std::env::var("QUARY_TEST_POSTGRES_URL") else {
            eprintln!("QUARY_TEST_POSTGRES_URL is not set: skipped");
            return;
        };
        let mut s = State::new(
            Source {
                immediate: true,
                ..Source::postgres(url)
            },
            None,
        );
        s.connect();
        assert!(matches!(s.conn, Conn::Ready(_)), "{:?}", s.conn);
        s.sql = TextEdit::new("SELECT n, n::text AS label FROM generate_series(1, 1200) AS n;");
        s.run();
        assert_eq!(s.grid.len(), 1200);
        assert!(matches!(s.grid.status, Status::Done(_)));
        assert!(s.grid.columns[0].is_numeric());
        assert!(!s.grid.columns[1].is_numeric());
        s.sql = TextEdit::new("SELECT * FROM quary_no_such_table");
        s.run();
        assert_eq!(s.status_line(), "relation \"quary_no_such_table\" does not exist");
    }
}
