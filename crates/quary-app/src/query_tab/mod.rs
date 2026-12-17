//! The tab that holds a SQL editor above its results, and what happens when its SQL is run.

mod view;

use std::fmt::Display;
use std::sync::Arc;
use std::time::Duration;

use quary_core::driver::Event;
use quary_core::error::DbError;
use quary_core::grid::{self, Grid, SortDir, Status};
use rune::{AppHandle, TextEdit};
use rune_kit::TableState;

use crate::source::{Source, Stop};
use crate::state::AppState;
use crate::workspace::TabAt;

pub use view::view;

/// What a query tab is called until it opens a table.
pub const TITLE: &str = "Query";

pub struct QueryTab {
    pub grid: Grid,
    pub table: TableState,
    pub sql: TextEdit,
    /// Counts runs, so events from a run that was replaced are dropped.
    job: u64,
    stop: Arc<Stop>,
}

/// What a tab borrows from its workspace to run SQL off the UI thread and hear back.
pub struct Link {
    pub source: Source,
    /// `None` in tests, where nothing runs off the UI thread.
    pub handle: Option<AppHandle<AppState>>,
    pub at: TabAt,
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

impl Default for QueryTab {
    fn default() -> QueryTab {
        QueryTab {
            grid: Grid::default(),
            table: table_state(),
            sql: TextEdit::new(""),
            job: 0,
            stop: Arc::default(),
        }
    }
}

impl QueryTab {
    /// Runs the editor's SQL, replacing whatever the grid shows.
    pub fn run(&mut self, link: Link) {
        let sql = self.sql.text.trim().to_owned();
        if sql.is_empty() {
            return;
        }
        self.cancel();
        self.grid.begin(Vec::new());
        self.table = table_state();
        let Link { source, handle, at } = link;
        let (job, stop) = (self.job, self.stop.clone());
        if source.immediate {
            source.run(&sql, &stop, &mut |update| self.apply(job, update));
            return;
        }
        let Some(handle) = handle else { return };
        let started = rune::task::spawn("quary.query", move || {
            source.run(&sql, &stop, &mut |update| {
                handle.update(move |s, _| {
                    if let Some(tab) = s.query_mut(at) {
                        tab.apply(job, update);
                    }
                })
            });
        });
        if let Err(err) = started {
            self.worker_failed(err);
        }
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

    /// A sort chosen while rows were still arriving is applied again once they all have.
    fn finish(&mut self, status: Status) {
        self.grid.status = status;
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

    /// Shows that the thread a job needed could not be started.
    pub fn worker_failed(&mut self, err: impl Display) {
        self.grid.status = Status::Failed(format!("could not start a worker thread: {err}"));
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
    use crate::workspace::{TabId, WorkspaceId};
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

    fn holding(sql: &str) -> QueryTab {
        QueryTab {
            sql: TextEdit::new(sql),
            ..QueryTab::default()
        }
    }

    fn demo_link() -> Link {
        Link {
            source: Source::demo(),
            handle: None,
            at: TabAt {
                workspace: WorkspaceId(0),
                tab: TabId(0),
            },
        }
    }

    #[test]
    fn events_from_a_replaced_run_are_dropped() {
        let mut t = QueryTab::default();
        t.cancel();
        let stale = t.job;
        t.cancel();
        t.apply(stale, begin());
        assert!(t.grid.columns.is_empty());
        t.apply(t.job, begin());
        t.apply(t.job, rows("x"));
        assert_eq!(t.grid.len(), 1);
    }

    #[test]
    fn running_again_replaces_the_run_before_it() {
        let mut t = holding("SELECT 1");
        t.run(demo_link());
        let replaced = t.job;
        t.run(demo_link());
        assert_ne!(t.job, replaced);
        let loaded = t.grid.len();
        t.apply(replaced, rows("late"));
        assert_eq!(t.grid.len(), loaded);
    }

    #[test]
    fn empty_sql_is_not_run() {
        let mut t = holding("  \n");
        let job = t.job;
        t.run(demo_link());
        assert_eq!(t.job, job);
        assert_eq!(t.grid.status, Status::Empty);
    }

    #[test]
    fn cancelling_a_load_keeps_its_rows_and_ignores_the_rest() {
        let mut t = QueryTab::default();
        let running = t.job;
        t.apply(running, begin());
        t.apply(running, rows("a"));
        t.cancel();
        assert_eq!(t.grid.status, Status::Cancelled);
        t.apply(running, rows("b"));
        t.apply(running, Ok(Event::Finished(Finish::Done(Duration::ZERO))));
        assert_eq!(t.grid.len(), 1);
        assert_eq!(t.status_line(), "Cancelled · 1 rows loaded");
    }

    #[test]
    fn a_sort_chosen_while_loading_is_applied_when_the_load_finishes() {
        let mut t = QueryTab::default();
        t.apply(t.job, begin());
        t.apply(t.job, rows("b"));
        t.table.set_sort("c0", rune_kit::SortDir::Ascending);
        t.sort("c0", SortDir::Ascending);
        t.apply(t.job, rows("a"));
        assert_eq!(t.grid.value(1, 0), Some("a"));
        t.apply(t.job, Ok(Event::Finished(Finish::Done(Duration::ZERO))));
        assert_eq!(t.grid.value(0, 0), Some("a"));
    }

    #[test]
    fn a_failed_run_shows_the_servers_message() {
        let mut t = QueryTab::default();
        t.apply(t.job, begin());
        t.apply(t.job, Err(DbError::new("relation \"order_line\" does not exist")));
        assert_eq!(t.status_line(), "relation \"order_line\" does not exist");
    }

    #[test]
    fn notices_leave_the_grid_alone() {
        let mut t = QueryTab::default();
        t.apply(t.job, begin());
        t.apply(t.job, Ok(Event::Notice("table \"t\" does not exist, skipping".into())));
        assert_eq!(t.grid.status, Status::Loading);
        assert_eq!(t.grid.columns.len(), 1);
    }

    #[test]
    fn durations_read_in_milliseconds_below_a_second() {
        assert_eq!(duration(Duration::from_millis(44)), "44 ms");
        assert_eq!(duration(Duration::from_millis(1250)), "1.25 s");
    }
}
