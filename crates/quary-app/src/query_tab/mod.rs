//! The tab that holds a SQL editor above its results, and what happens when its SQL is run.

mod commands;
mod run;
mod view;

use std::fmt::Display;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use quary_core::driver::Event;
use quary_core::grid::{self, Grid, SortDir, Status};
use quary_core::prefs::Settings;
use quary_core::session::Stop;
use quary_core::split::{Flavor, RunScope, run_range};
use rune::TextEdit;
use rune::machine::Seq;
use rune_kit::TableState;

use crate::session::{RunJob, RunUpdate};
use crate::workspace::TabId;

pub use commands::{COMMANDS, RUN, STOP};
#[cfg(test)]
pub use commands::{RUN_ALL, RUN_SELECTION};
pub use view::view;

use run::{Effect, Phase};

/// What a query tab is called until it opens a table.
pub const TITLE: &str = "Query";

pub struct QueryTab {
    pub grid: Grid,
    pub table: TableState,
    pub sql: TextEdit,
    /// The SQL as it was last opened or saved: the editor holds unsaved changes while it differs.
    saved: String,
    seq: Seq,
    phase: Phase,
    stop: Arc<Stop>,
    /// How the last result set so far ended, shown once the run returns.
    finished: Option<Status>,
    /// The most rows a result set keeps before the run stops reading it.
    pub row_cap: usize,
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
            seq: Seq::default(),
            phase: Phase::Idle,
            stop: Arc::default(),
            finished: None,
            row_cap: Settings::QUERY_ROW_CAP as usize,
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

    /// Has a run in flight.
    pub fn is_running(&self) -> bool {
        self.phase.running().is_some()
    }

    /// The bytes of the editor's SQL the run in flight was sent, while they still hold it.
    pub fn running_range(&self) -> Option<Range<usize>> {
        self.phase
            .running_range()
            .filter(|ran| self.sql.text.get((*ran).clone()).is_some())
            .cloned()
    }

    /// Whether the editor has a selection to run.
    pub fn has_selection(&self) -> bool {
        let (from, to) = self.sql.range();
        from < to
    }

    /// Starts a run of what `scope` takes from the editor, read as `flavor`, replacing whatever
    /// the grid shows, and returns the job for the tab `tab`'s session; `None` when there is
    /// nothing to run.
    pub fn start(&mut self, tab: TabId, scope: RunScope, flavor: Flavor) -> Option<RunJob> {
        let (from, to) = self.sql.range();
        let ran = run_range(&self.sql.text, flavor, scope, from..to)?;
        let sql = self.sql.text.get(ran.clone())?.to_owned();
        let mut job = None;
        for effect in run::step(&mut self.seq, &mut self.phase, run::Event::Start { ran }) {
            match effect {
                Effect::Cancel => self.cancel_in_flight(),
                Effect::Submit { attempt } => {
                    self.stop = Arc::default();
                    self.finished = None;
                    self.grid.begin(Vec::new());
                    self.table = table_state();
                    job = Some(RunJob {
                        tab,
                        job: u64::from(attempt.0),
                        sql: sql.clone(),
                        stop: self.stop.clone(),
                        row_cap: Some(self.row_cap),
                    });
                }
            }
        }
        job
    }

    /// Stops the run in flight, if any, and ignores what it still sends.
    pub fn cancel(&mut self) {
        for effect in run::step(&mut self.seq, &mut self.phase, run::Event::Stop) {
            if effect == Effect::Cancel {
                self.cancel_in_flight();
            }
        }
    }

    fn cancel_in_flight(&mut self) {
        self.stop.request();
        self.finished = None;
        if self.grid.status == Status::Loading {
            self.grid.status = Status::Cancelled;
        }
    }

    pub fn apply(&mut self, job: u64, update: RunUpdate) {
        let Some(attempt) = self.phase.running().filter(|a| u64::from(a.0) == job) else {
            return;
        };
        match update {
            RunUpdate::Event(Event::Begin(columns)) => self.grid.begin(columns),
            RunUpdate::Event(Event::Rows(rows)) => self.grid.push(rows),
            RunUpdate::Event(Event::Notice(_)) => {}
            RunUpdate::Event(Event::Finished(finish)) => self.finished = Some(finish.into()),
            RunUpdate::Ended(ended) => {
                run::step(&mut self.seq, &mut self.phase, run::Event::Returned { attempt });
                let status = match ended {
                    Ok(()) => self.finished.take().unwrap_or(Status::Done(Duration::ZERO)),
                    Err(err) => Status::Failed(err.message),
                };
                self.finish(status);
            }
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
        self.cancel();
        self.grid.status = Status::Failed(format!("could not start a worker thread: {err}"));
    }

    /// Whether the row cap stopped the last result set short.
    pub fn is_capped(&self) -> bool {
        matches!(self.grid.status, Status::Capped(_))
    }

    pub fn status_line(&self) -> String {
        let rows = grid::thousands(self.grid.len() as u64);
        let columns = self.grid.columns.len();
        match &self.grid.status {
            Status::Empty => String::new(),
            Status::Loading if columns == 0 => "Running…".into(),
            Status::Loading => format!("Loading… {rows} rows"),
            Status::Done(took) => format!("{rows} rows · {columns} columns · {}", duration(*took)),
            Status::Capped(took) => format!("First {rows} rows · {columns} columns · {}", duration(*took)),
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

    const TAB: TabId = TabId(4);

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

    fn start(t: &mut QueryTab, scope: RunScope) -> RunJob {
        t.start(TAB, scope, Flavor::Postgres).expect("there is SQL to run")
    }

    /// A tab running `SELECT 1`, and the job its reports carry.
    fn running() -> (QueryTab, u64) {
        let mut t = holding("SELECT 1");
        let job = start(&mut t, RunScope::All).job;
        (t, job)
    }

    #[test]
    fn events_from_a_replaced_run_are_dropped() {
        let (mut t, stale) = running();
        let job = start(&mut t, RunScope::All).job;
        t.apply(stale, begin());
        assert!(t.grid.columns.is_empty());
        t.apply(job, begin());
        t.apply(job, rows("x"));
        assert_eq!(t.grid.len(), 1);
    }

    #[test]
    fn starting_again_replaces_the_run_before_it_and_stops_it() {
        let mut t = holding("SELECT 1");
        let replaced = start(&mut t, RunScope::All);
        assert_eq!((replaced.tab, replaced.sql.as_str()), (TAB, "SELECT 1"));
        assert_eq!(replaced.row_cap, Some(100_000));
        let next = start(&mut t, RunScope::All);
        assert_ne!(next.job, replaced.job);
        assert!(replaced.stop.is_requested());
        assert!(!next.stop.is_requested());
        t.apply(replaced.job, rows("late"));
        assert_eq!(t.grid.len(), 0);
        assert_eq!(t.grid.status, Status::Loading);
        assert!(t.is_running());
    }

    #[test]
    fn empty_sql_is_not_run() {
        let mut t = holding("  \n -- nothing\n");
        assert!(t.start(TAB, RunScope::All, Flavor::Postgres).is_none());
        assert!(t.start(TAB, RunScope::Current, Flavor::Postgres).is_none());
        assert!(!t.is_running());
        assert_eq!(t.grid.status, Status::Empty);
    }

    #[test]
    fn each_scope_sends_its_part_of_the_script() {
        let script = "SELECT 1;\nSELECT 2;\nSELECT 3;";
        let mut t = holding(script);
        t.sql.set_caret(12);
        assert_eq!(start(&mut t, RunScope::Current).sql, "SELECT 2");
        assert_eq!(t.running_range(), Some(10..18));
        assert_eq!(start(&mut t, RunScope::All).sql, "SELECT 1;\nSELECT 2;\nSELECT 3");
        assert!(t.start(TAB, RunScope::Selection, Flavor::Postgres).is_none());
        assert!(!t.has_selection());
        t.sql.set_selection(17, 28);
        assert!(t.has_selection());
        assert_eq!(start(&mut t, RunScope::Current).sql, "2;\nSELECT 3");
        assert_eq!(start(&mut t, RunScope::Selection).sql, "2;\nSELECT 3");
    }

    #[test]
    fn the_running_statement_is_marked_only_while_the_editor_still_holds_it() {
        let (mut t, _) = running();
        assert_eq!(t.running_range(), Some(0..8));
        t.sql = TextEdit::new("SEL");
        assert_eq!(t.running_range(), None);
    }

    #[test]
    fn cancelling_a_load_keeps_its_rows_and_ignores_the_rest() {
        let (mut t, job) = running();
        t.apply(job, begin());
        t.apply(job, rows("a"));
        t.cancel();
        assert_eq!(t.grid.status, Status::Cancelled);
        assert!(!t.is_running());
        t.apply(job, rows("b"));
        t.apply(job, finished(Finish::Done(Duration::ZERO)));
        t.apply(job, ended());
        assert_eq!(t.grid.len(), 1);
        assert_eq!(t.status_line(), "Cancelled · 1 rows loaded");
    }

    #[test]
    fn a_run_ends_when_it_returns_not_when_a_result_set_finishes() {
        let (mut t, job) = running();
        t.apply(job, begin());
        t.apply(job, rows("first"));
        t.apply(job, finished(Finish::Done(Duration::ZERO)));
        assert_eq!(t.grid.status, Status::Loading);
        t.apply(job, begin());
        t.apply(job, rows("second"));
        t.apply(job, finished(Finish::Done(Duration::from_millis(3))));
        assert!(t.is_running());
        t.apply(job, ended());
        assert!(!t.is_running());
        assert_eq!(t.grid.status, Status::Done(Duration::from_millis(3)));
        assert_eq!(t.grid.value(0, 0), Some("second"));
    }

    #[test]
    fn a_result_set_the_row_cap_stopped_says_it_shows_only_the_first_rows() {
        let (mut t, job) = running();
        t.apply(job, begin());
        t.apply(job, rows("a"));
        t.apply(job, finished(Finish::Capped(Duration::from_millis(5))));
        t.apply(job, ended());
        assert!(t.is_capped());
        assert_eq!(t.status_line(), "First 1 rows · 1 columns · 5 ms");
    }

    #[test]
    fn a_failure_after_the_columns_arrived_ends_the_run() {
        let (mut t, job) = running();
        t.apply(job, begin());
        t.apply(job, finished(Finish::Done(Duration::ZERO)));
        t.apply(job, RunUpdate::Ended(Err(DbError::new("division by zero"))));
        assert_eq!(t.status_line(), "division by zero");
        assert_eq!(t.finished, None);
        assert!(!t.is_running());
    }

    #[test]
    fn a_sort_chosen_while_loading_is_applied_when_the_load_finishes() {
        let (mut t, job) = running();
        t.apply(job, begin());
        t.apply(job, rows("b"));
        t.table.set_sort("c0", rune_kit::SortDir::Ascending);
        t.sort("c0", SortDir::Ascending);
        t.apply(job, rows("a"));
        assert_eq!(t.grid.value(1, 0), Some("a"));
        t.apply(job, finished(Finish::Done(Duration::ZERO)));
        t.apply(job, ended());
        assert_eq!(t.grid.value(0, 0), Some("a"));
    }

    #[test]
    fn a_failed_run_shows_the_servers_message() {
        let (mut t, job) = running();
        t.apply(job, begin());
        t.apply(
            job,
            RunUpdate::Ended(Err(DbError::new("relation \"order_line\" does not exist"))),
        );
        assert_eq!(t.status_line(), "relation \"order_line\" does not exist");
    }

    #[test]
    fn a_worker_that_could_not_start_ends_the_run_as_failed() {
        let (mut t, _) = running();
        t.worker_failed("no threads");
        assert!(!t.is_running());
        assert_eq!(t.status_line(), "could not start a worker thread: no threads");
    }

    #[test]
    fn notices_leave_the_grid_alone() {
        let (mut t, job) = running();
        t.apply(job, begin());
        t.apply(
            job,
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
