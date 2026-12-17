//! The tab that holds a SQL editor above its results, and what happens when its SQL is run.

mod commands;
mod view;

use std::fmt::Display;
use std::sync::Arc;
use std::time::Duration;

use quary_core::driver::Event;
use quary_core::grid::{self, Grid, SortDir, Status};
use quary_core::session::Stop;
use rune::TextEdit;
use rune_kit::TableState;

use crate::session::{RunJob, RunUpdate};
use crate::workspace::TabId;

pub use commands::{COMMANDS, RUN, STOP};
pub use view::view;

/// What a query tab is called until it opens a table.
pub const TITLE: &str = "Query";

pub struct QueryTab {
    pub grid: Grid,
    pub table: TableState,
    pub sql: TextEdit,
    /// The SQL as it was last opened or saved: the editor holds unsaved changes while it differs.
    saved: String,
    /// Counts runs, so events from a run that was replaced are dropped.
    job: u64,
    stop: Arc<Stop>,
    /// How the last result set so far ended, shown once the run returns.
    finished: Option<Status>,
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
            saved: String::new(),
            job: 0,
            stop: Arc::default(),
            finished: None,
        }
    }
}

impl QueryTab {
    /// A tab whose editor holds `sql`, of which `saved` was last saved.
    pub fn restored(sql: String, saved: String) -> QueryTab {
        QueryTab {
            sql: TextEdit::new(sql),
            saved,
            ..QueryTab::default()
        }
    }

    /// The SQL as it was last opened or saved.
    pub fn saved(&self) -> &str {
        &self.saved
    }

    /// Whether the editor holds SQL that closing the tab would lose.
    pub fn is_dirty(&self) -> bool {
        self.sql.text != self.saved
    }

    /// Takes what the editor holds as saved.
    pub fn mark_saved(&mut self) {
        self.saved.clone_from(&self.sql.text);
    }

    /// Starts a run of the editor's SQL, replacing whatever the grid shows, and returns the job
    /// for the tab `tab`'s session; `None` when there is nothing to run.
    pub fn start(&mut self, tab: TabId) -> Option<RunJob> {
        let sql = self.sql.text.trim().to_owned();
        if sql.is_empty() {
            return None;
        }
        self.cancel();
        self.grid.begin(Vec::new());
        self.table = table_state();
        Some(RunJob {
            tab,
            job: self.job,
            sql,
            stop: self.stop.clone(),
        })
    }

    /// Stops the run in flight, if any, and ignores what it still sends.
    pub fn cancel(&mut self) {
        self.stop.request();
        self.stop = Arc::default();
        self.job += 1;
        self.finished = None;
        if self.grid.status == Status::Loading {
            self.grid.status = Status::Cancelled;
        }
    }

    pub fn apply(&mut self, job: u64, update: RunUpdate) {
        if job != self.job {
            return;
        }
        match update {
            RunUpdate::Event(Event::Begin(columns)) => self.grid.begin(columns),
            RunUpdate::Event(Event::Rows(rows)) => self.grid.push(rows),
            RunUpdate::Event(Event::Notice(_)) => {}
            RunUpdate::Event(Event::Finished(finish)) => self.finished = Some(finish.into()),
            RunUpdate::Ended(Ok(())) => {
                let status = self.finished.take().unwrap_or(Status::Done(Duration::ZERO));
                self.finish(status);
            }
            RunUpdate::Ended(Err(err)) => self.finish(Status::Failed(err.message)),
        }
    }

    /// A sort chosen while rows were still arriving is applied again once they all have.
    fn finish(&mut self, status: Status) {
        self.finished = None;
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
    use quary_core::driver::Finish;
    use quary_core::error::DbError;
    use quary_core::grid::{Column, Row};
    use quary_core::type_class::TypeClass;

    fn row(v: &str) -> Row {
        Box::from([Some(Box::from(v))])
    }

    fn begin() -> RunUpdate {
        RunUpdate::Event(Event::Begin(vec![Column::new(0, "a", "text", TypeClass::Text)]))
    }

    fn rows(v: &str) -> RunUpdate {
        RunUpdate::Event(Event::Rows(vec![row(v)]))
    }

    fn finished(finish: Finish) -> RunUpdate {
        RunUpdate::Event(Event::Finished(finish))
    }

    fn ended() -> RunUpdate {
        RunUpdate::Ended(Ok(()))
    }

    fn holding(sql: &str) -> QueryTab {
        QueryTab {
            sql: TextEdit::new(sql),
            ..QueryTab::default()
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
    fn starting_again_replaces_the_run_before_it_and_stops_it() {
        let mut t = holding("SELECT 1");
        let replaced = t.start(TabId(4)).expect("there is SQL to run");
        assert_eq!((replaced.tab, replaced.sql.as_str()), (TabId(4), "SELECT 1"));
        let next = t.start(TabId(4)).expect("there is SQL to run");
        assert_ne!(next.job, replaced.job);
        assert!(replaced.stop.is_requested());
        assert!(!next.stop.is_requested());
        t.apply(replaced.job, rows("late"));
        assert_eq!(t.grid.len(), 0);
        assert_eq!(t.grid.status, Status::Loading);
    }

    #[test]
    fn empty_sql_is_not_run() {
        let mut t = holding("  \n");
        let job = t.job;
        assert!(t.start(TabId(0)).is_none());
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
        t.apply(running, finished(Finish::Done(Duration::ZERO)));
        t.apply(running, ended());
        assert_eq!(t.grid.len(), 1);
        assert_eq!(t.status_line(), "Cancelled · 1 rows loaded");
    }

    #[test]
    fn a_run_ends_when_it_returns_not_when_a_result_set_finishes() {
        let mut t = QueryTab::default();
        t.apply(t.job, begin());
        t.apply(t.job, rows("first"));
        t.apply(t.job, finished(Finish::Done(Duration::ZERO)));
        assert_eq!(t.grid.status, Status::Loading);
        t.apply(t.job, begin());
        t.apply(t.job, rows("second"));
        t.apply(t.job, finished(Finish::Done(Duration::from_millis(3))));
        assert_eq!(t.grid.status, Status::Loading);
        t.apply(t.job, ended());
        assert_eq!(t.grid.status, Status::Done(Duration::from_millis(3)));
        assert_eq!(t.grid.value(0, 0), Some("second"));
    }

    #[test]
    fn a_failure_after_the_columns_arrived_ends_the_run() {
        let mut t = QueryTab::default();
        t.apply(t.job, begin());
        t.apply(t.job, finished(Finish::Done(Duration::ZERO)));
        t.apply(t.job, RunUpdate::Ended(Err(DbError::new("division by zero"))));
        assert_eq!(t.status_line(), "division by zero");
        assert_eq!(t.finished, None);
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
        t.apply(t.job, finished(Finish::Done(Duration::ZERO)));
        t.apply(t.job, ended());
        assert_eq!(t.grid.value(0, 0), Some("a"));
    }

    #[test]
    fn a_failed_run_shows_the_servers_message() {
        let mut t = QueryTab::default();
        t.apply(t.job, begin());
        t.apply(
            t.job,
            RunUpdate::Ended(Err(DbError::new("relation \"order_line\" does not exist"))),
        );
        assert_eq!(t.status_line(), "relation \"order_line\" does not exist");
    }

    #[test]
    fn notices_leave_the_grid_alone() {
        let mut t = QueryTab::default();
        t.apply(t.job, begin());
        t.apply(
            t.job,
            RunUpdate::Event(Event::Notice("table \"t\" does not exist, skipping".into())),
        );
        assert_eq!(t.grid.status, Status::Loading);
        assert_eq!(t.grid.columns.len(), 1);
    }

    #[test]
    fn edits_make_the_tab_dirty_until_they_are_saved_or_undone() {
        let mut t = QueryTab::restored("SELECT 1".into(), "SELECT 1".into());
        assert!(!t.is_dirty());
        assert!(QueryTab::restored("SELECT 1".into(), String::new()).is_dirty());
        t.sql = TextEdit::new("SELECT 2");
        assert!(t.is_dirty());
        t.sql = TextEdit::new("SELECT 1");
        assert!(!t.is_dirty());
        t.sql = TextEdit::new("SELECT 3");
        t.mark_saved();
        assert!(!t.is_dirty());
        assert!(!QueryTab::default().is_dirty());
    }

    #[test]
    fn durations_read_in_milliseconds_below_a_second() {
        assert_eq!(duration(Duration::from_millis(44)), "44 ms");
        assert_eq!(duration(Duration::from_millis(1250)), "1.25 s");
    }
}
