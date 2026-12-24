//! The tab that holds a SQL editor above its results, and what happens when its SQL is run.

mod commands;
mod messages;
mod output;
mod results;
mod run;
pub mod scenes;
mod view;

use std::fmt::Display;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use quary_core::driver::{Event, Transaction};
use quary_core::error::DbError;
use quary_core::format::{self, Rewrite};
use quary_core::grid::{self, Grid, SortDir, Status};
use quary_core::history::LEFT_OUT;
use quary_core::prefs::Settings;
use quary_core::script::OnError;
use quary_core::session::Stop;
use quary_core::split::{Flavor, RunScope, Statement, run_range, split};
use rune::TextEdit;
use rune::machine::Seq;

use crate::session::{RunJob, RunUpdate};
use crate::workspace::TabId;

pub use commands::{COMMANDS, CONTINUE_ON_ERROR, PIN_RESULT, RUN, STOP, missing};
#[cfg(test)]
pub use commands::{FORMAT, MINIFY, RUN_ALL, RUN_SELECTION};
pub use output::{Outcome, Output, ResultSet, Shown};
pub use view::view;

use output::Failure;
use run::{Effect, Phase};

/// What a query tab is called until it opens a table.
pub const TITLE: &str = "Query";

pub struct QueryTab {
    pub sql: TextEdit,
    /// The SQL as it was last opened or saved: the editor holds unsaved changes while it differs.
    saved: String,
    seq: Seq,
    phase: Phase,
    stop: Arc<Stop>,
    /// The result sets and messages the runs left.
    pub output: Output,
    /// The most rows a result set keeps before the run stops reading it.
    pub row_cap: usize,
    /// Whether a run goes on after a statement fails.
    pub on_error: OnError,
    /// Where the transaction of the tab's session stood after its last statement.
    pub transaction: Transaction,
}

/// The grid's sort direction for the one the table widget reports.
pub fn sort_dir(dir: rune_kit::SortDir) -> SortDir {
    match dir {
        rune_kit::SortDir::Ascending => SortDir::Ascending,
        rune_kit::SortDir::Descending => SortDir::Descending,
    }
}

impl Default for QueryTab {
    fn default() -> QueryTab {
        QueryTab {
            sql: TextEdit::new(""),
            saved: String::new(),
            seq: Seq::default(),
            phase: Phase::Idle,
            stop: Arc::default(),
            output: Output::default(),
            row_cap: Settings::QUERY_ROW_CAP as usize,
            on_error: OnError::default(),
            transaction: Transaction::Idle,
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

    /// The rows of the result set on screen, if one is.
    pub fn grid(&self) -> Option<&Grid> {
        self.output.shown_set().map(|set| &set.grid)
    }

    pub fn grid_mut(&mut self) -> Option<&mut Grid> {
        self.output.shown_set_mut().map(|set| &mut set.grid)
    }

    /// Has a run in flight.
    pub fn is_running(&self) -> bool {
        self.phase.running().is_some()
    }

    /// The bytes of the editor's SQL the run in flight is running: its statement once one
    /// started, else all it was sent, while the editor still holds them.
    pub fn running_range(&self) -> Option<Range<usize>> {
        if let Some(index) = self.phase.running_statement() {
            return self.output.editor_range(index, &self.sql.text);
        }
        self.phase
            .running_range()
            .filter(|ran| self.sql.text.get((*ran).clone()).is_some())
            .cloned()
    }

    /// The statement that failed, as bytes of the editor, and the byte the server pointed at in
    /// it, while the editor still holds the statement.
    pub fn error_mark(&self) -> Option<(Range<usize>, Option<usize>)> {
        self.output.error_mark(&self.sql.text)
    }

    /// Puts the caret where the server pointed in the statement that failed, or at its start.
    pub fn jump_to_error(&mut self) -> bool {
        let Some((range, at)) = self.error_mark() else {
            return false;
        };
        self.sql.set_caret(at.unwrap_or(range.start));
        self.sql.focused = true;
        true
    }

    /// Pins the result set on screen so the next run keeps it, or unpins it.
    pub fn toggle_pin(&mut self) {
        if let Some(set) = self.output.shown_set_mut() {
            set.pinned = !set.pinned;
        }
    }

    pub fn toggle_continue_on_error(&mut self) {
        self.on_error = match self.on_error {
            OnError::Stop => OnError::Continue,
            OnError::Continue => OnError::Stop,
        };
    }

    /// What the status line says of a transaction the runs left open, until it ends.
    pub fn transaction_label(&self) -> Option<&'static str> {
        match self.transaction {
            Transaction::Idle => None,
            Transaction::Open => Some("Transaction open"),
            Transaction::Failed => Some("Transaction failed: roll back to go on"),
        }
    }

    /// Whether the editor has a selection to run.
    pub fn has_selection(&self) -> bool {
        let (from, to) = self.sql.range();
        from < to
    }

    /// Lays out the selection, or all of the SQL when nothing is selected, as one undo step.
    pub fn rewrite(&mut self, flavor: Flavor, how: Rewrite) {
        let (from, to) = self.sql.range();
        let part = if from < to { from..to } else { 0..self.sql.text.len() };
        let Some(new) = format::rewrite(&self.sql.text, flavor, part.clone(), how) else {
            return;
        };
        let (start, end) = if from < to {
            (from, from + new.len())
        } else {
            let caret = format::caret_after(&self.sql.text, &new, flavor, from);
            (caret, caret)
        };
        self.sql.undo_group(|sql| {
            sql.set_selection(part.start, part.end);
            sql.insert(&new);
            sql.set_selection(start, end);
        });
    }

    /// Starts a run of what `scope` takes from the editor, read as `flavor`, one statement at a
    /// time, replacing the result sets that are not pinned, and returns the job for the tab
    /// `tab`'s session; `None` when there is nothing to run, or when the history left a password
    /// out of it: then the messages say so, and the run in flight goes on.
    pub fn start(&mut self, tab: TabId, scope: RunScope, flavor: Flavor) -> Option<RunJob> {
        let (from, to) = self.sql.range();
        let ran = run_range(&self.sql.text, flavor, scope, from..to)?;
        let sql = self.sql.text.get(ran.clone())?.to_owned();
        let statements = split(&sql, flavor);
        let base = ran.start;
        if self.refuse_left_out(&sql, base, &statements) {
            return None;
        }
        let mut job = None;
        for effect in run::step(&mut self.seq, &mut self.phase, run::Event::Start { ran }) {
            match effect {
                Effect::Cancel => self.cancel_in_flight(),
                Effect::Submit { attempt } => {
                    self.stop = Arc::default();
                    let marked = statements.iter().map(|s| (s.range.clone(), s.modifies_data));
                    self.output.start(sql.clone(), base, marked.collect());
                    job = Some(RunJob {
                        tab,
                        job: u64::from(attempt.0),
                        sql: sql.clone(),
                        statements: statements.iter().map(|s| s.range.clone()).collect(),
                        on_error: self.on_error,
                        stop: self.stop.clone(),
                        row_cap: Some(self.row_cap),
                    });
                }
            }
        }
        job
    }

    /// Shows the first of `statements` that holds what the history put in the place of a password,
    /// if one does, and leaves the run in flight and its results alone.
    fn refuse_left_out(&mut self, sql: &str, base: usize, statements: &[Statement]) -> bool {
        let found = statements.iter().enumerate().find_map(|(index, statement)| {
            let text = sql.get(statement.range.clone())?;
            Some((index, text, base + statement.range.start, text.find(LEFT_OUT)?))
        });
        let Some((index, text, start, at)) = found else {
            return false;
        };
        let error = DbError::new(format!(
            "Not run: the history left something out here, usually a password. Replace {LEFT_OUT} with what stood there and run it again."
        ));
        self.output.refuse(index, text, start, Failure { error, at: Some(at) });
        true
    }

    /// Stops the run in flight, if any, and ignores what it still sends.
    pub fn cancel(&mut self) {
        for effect in run::step(&mut self.seq, &mut self.phase, run::Event::Stop) {
            if effect == Effect::Cancel {
                self.cancel_in_flight();
            }
        }
    }

    /// A stopped run's connection is dropped, and its transaction with it.
    fn cancel_in_flight(&mut self) {
        self.stop.request();
        self.transaction = Transaction::Idle;
        self.output.cancel();
    }

    pub fn apply(&mut self, job: u64, update: RunUpdate) {
        let Some(attempt) = self.phase.running().filter(|a| u64::from(a.0) == job) else {
            return;
        };
        match update {
            RunUpdate::Event(Event::Statement(index)) => {
                run::step(&mut self.seq, &mut self.phase, run::Event::Statement { attempt, index });
                self.output.statement(index);
            }
            RunUpdate::Event(Event::Begin(columns)) => self.output.begin(columns),
            RunUpdate::Event(Event::Rows(rows)) => self.output.rows(rows),
            RunUpdate::Event(Event::Notice(notice)) => self.output.notice(notice),
            RunUpdate::Event(Event::Finished(finish)) => self.output.finished(finish),
            RunUpdate::Event(Event::Failed(err)) => self.output.failed(err),
            RunUpdate::Event(Event::Transaction(transaction)) => self.transaction = transaction,
            RunUpdate::Ended(ended) => {
                if ended.is_err() {
                    self.transaction = Transaction::Idle;
                }
                run::step(&mut self.seq, &mut self.phase, run::Event::Returned { attempt });
                self.output.ended(ended);
            }
        }
    }

    /// Sorts the result set on screen.
    pub fn sort(&mut self, column: &str, dir: SortDir) {
        if let Some(set) = self.output.shown_set_mut() {
            set.sort(column, dir);
        }
    }

    /// Shows that the thread a job needed could not be started.
    pub fn worker_failed(&mut self, err: impl Display) {
        let attempt = self.phase.running();
        self.cancel();
        if attempt.is_some() {
            let error = DbError::new(format!("could not start a worker thread: {err}"));
            self.output.ended(Err(error));
        }
    }

    /// Whether the row cap stopped the result set on screen short.
    pub fn is_capped(&self) -> bool {
        self.grid().is_some_and(|grid| matches!(grid.status, Status::Capped(_)))
    }

    pub fn status_line(&self) -> String {
        match self.grid() {
            Some(grid) => grid_line(grid),
            None => self.messages_line(),
        }
    }

    fn messages_line(&self) -> String {
        if let Some(failure) = self.output.first_failure() {
            return failure.error.message.clone();
        }
        if self.is_running() {
            return "Running…".into();
        }
        let count = self.output.statements.len();
        let ran = self
            .output
            .statements
            .iter()
            .filter(|s| !matches!(s.outcome, Outcome::Skipped | Outcome::Cancelled))
            .count();
        match (count, ran) {
            (0, _) => String::new(),
            (1, 1) => "1 statement ran".into(),
            (n, m) if n == m => format!("{n} statements ran"),
            (n, m) => format!("{m} of {n} statements ran"),
        }
    }
}

fn grid_line(grid: &Grid) -> String {
    let rows = grid::thousands(grid.len() as u64);
    let columns = grid.columns.len();
    match &grid.status {
        Status::Empty => String::new(),
        Status::Loading => format!("Loading… {rows} rows"),
        Status::Done(took) => format!("{rows} rows · {columns} columns · {}", duration(*took)),
        Status::Capped(took) => format!("First {rows} rows · {columns} columns · {}", duration(*took)),
        Status::Changed(n, took) => format!("{} rows changed · {}", grid::thousands(*n), duration(*took)),
        Status::Cancelled => format!("Cancelled · {rows} rows loaded"),
        Status::Failed(err) => err.clone(),
    }
}

/// A run time as the interface shows it: `12 ms`, `1.25 s`.
pub fn duration(d: Duration) -> String {
    match d.as_secs_f64() {
        s if s < 1.0 => format!("{:.0} ms", s * 1000.0),
        s => format!("{s:.2} s"),
    }
}

#[cfg(test)]
mod tests;
