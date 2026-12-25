//! The tab that holds a SQL editor above its results, and what happens when its SQL is run.

mod commands;
pub mod definition;
mod messages;
mod output;
mod results;
mod run;
pub mod scenes;
pub mod suggest;
mod view;

use std::fmt::Display;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use quary_core::changes::ApplyError;
use quary_core::driver::{Disconnected, Event, Finish, Transaction};
use quary_core::error::DbError;
use quary_core::format::{self, Rewrite};
use quary_core::grid::{self, Grid, SortDir, Status};
use quary_core::history::LEFT_OUT;
use quary_core::prefs::Settings;
use quary_core::script::OnError;
use quary_core::session::Stop;
use quary_core::split::{Flavor, RunScope, Statement, run_range, split};
use quary_core::sql::{TransactionEnd, transaction_end};
use rune::TextEdit;
use rune::machine::Seq;

use crate::session::{CommitJob, RunJob, RunUpdate};
use crate::workspace::TabId;

pub use commands::{COMMANDS, CONTINUE_ON_ERROR, PIN_RESULT, RUN, STOP, missing};
#[cfg(test)]
pub use commands::{FORMAT, MINIFY, RUN_ALL, RUN_SELECTION};
pub use output::{Outcome, Output, ResultSet, Shown};
pub use view::view;

use definition::{DefinitionTab, End, Ending};
use output::Failure;
use run::{Effect, Phase};
use suggest::Suggest;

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
    /// What became of the last commit the app sent for the tab, until the next run.
    commit: Option<Result<(), ApplyError>>,
    /// The statements of the last run that commit its transaction.
    saving: Vec<usize>,
    /// The last job of a session that was let go, whose late reports say nothing of the
    /// session after it.
    gone: u64,
    parting: Parting,
    /// The connection that held its transaction was found gone since its last run.
    lost_transaction: Option<&'static str>,
    /// The number of the last loss its session told it of, which its next run gives back.
    heard: u64,
    /// The names and keywords offered at the caret.
    suggest: Suggest,
    /// What the tab knows of the definition it edits, `None` in a tab for any SQL.
    pub definition: Option<Box<DefinitionTab>>,
}

/// What is known of the last connection the tab dropped with a transaction open on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Parting {
    /// There was none, or the server ended it.
    #[default]
    Over,
    /// The server was asked to end it, as `asked`, and has not answered.
    Asked { asked: u64 },
    /// Nobody knows whether it ended.
    Unconfirmed,
}

const UNCONFIRMED: &str =
    "The server did not confirm the disconnect: the transaction may stay open until its query ends";

/// What became of a commit, as the status line and the question it was sent for say it.
pub fn commit_line(result: &Result<(), ApplyError>) -> String {
    match result {
        Ok(()) => "Committed".to_owned(),
        Err(err @ ApplyError::Unconfirmed(_)) => format!("Commit not confirmed: {err}"),
        Err(err) => format!("Not committed: {err}"),
    }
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
            commit: None,
            saving: Vec::new(),
            gone: 0,
            parting: Parting::Over,
            lost_transaction: None,
            heard: 0,
            suggest: Suggest::default(),
            definition: None,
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

    /// Has a run or a commit in flight.
    pub fn is_running(&self) -> bool {
        self.phase.running().is_some()
    }

    /// Was asked to stop, and waits for the session that holds its transaction to return.
    pub fn is_stopping(&self) -> bool {
        matches!(self.phase, Phase::Stopping { .. })
    }

    /// Waits for the server to answer a commit.
    pub fn is_committing(&self) -> bool {
        matches!(self.phase, Phase::Committing { .. })
    }

    /// Whether a run may start. One in flight is replaced, but not when that would fail the
    /// transaction it runs in.
    pub fn can_start(&self) -> bool {
        match self.phase {
            Phase::Idle | Phase::Ended { .. } => true,
            Phase::Running { .. } => self.transaction == Transaction::Idle,
            Phase::Stopping { .. } | Phase::Committing { .. } => false,
        }
    }

    /// Why a run may not start now, for the transaction one in flight belongs to.
    pub fn why_not_run(&self) -> Option<&'static str> {
        match self.phase {
            _ if self.can_start() => None,
            Phase::Committing { .. } => Some("The transaction is being committed."),
            Phase::Stopping { .. } => Some("The stopped query has not ended yet."),
            _ => Some("The transaction has a query running: stop it to run another."),
        }
    }

    /// Whether the statement in flight commits the open transaction, so nobody knows whether it is
    /// saved until the server answers.
    pub fn is_saving(&self) -> bool {
        self.transaction == Transaction::Open
            && self
                .phase
                .running_statement()
                .is_some_and(|at| self.saving.contains(&at))
    }

    /// Whether the run in flight commits the open transaction with the statement it is running or
    /// one after it, so stopping it now may come too late to roll back. Once it was stopped, no
    /// statement after this one runs.
    pub fn may_save(&self) -> bool {
        if self.is_stopping() {
            return self.is_saving();
        }
        let at = self.phase.running_statement().unwrap_or(0);
        let runs = self.phase.running_range().is_some();
        runs && self.transaction == Transaction::Open && self.saving.iter().any(|saving| *saving >= at)
    }

    /// Whether the run in flight ends with its connection when the tab goes, with the transaction it
    /// holds: not while a statement that commits it is in flight. One further on is never sent.
    pub fn ends_with_the_tab(&self) -> bool {
        self.phase.running_range().is_some() && !self.is_saving()
    }

    /// What became of the last commit sent for the tab, once the server answered or never will.
    pub fn commit_outcome(&self) -> Option<&Result<(), ApplyError>> {
        self.commit.as_ref()
    }

    pub fn commit_failed(&self) -> bool {
        matches!(self.commit, Some(Err(_)))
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

    /// The connection that held the open transaction is gone, maybe after the server saved it.
    pub fn lose_transaction(&mut self, may_be_saved: bool) {
        self.settle_definition(if may_be_saved { Ending::Unknown } else { Ending::Undone });
        self.transaction = Transaction::Idle;
        self.lost_transaction = Some(if may_be_saved {
            "COMMIT cut off: saved or not, look first"
        } else {
            "Transaction lost with its connection"
        });
    }

    /// What the status line says of a transaction the runs left open, until it ends.
    pub fn transaction_label(&self) -> Option<&'static str> {
        match self.transaction {
            Transaction::Idle => match self.parting {
                Parting::Over => self.lost_transaction,
                Parting::Asked { .. } => Some("Ending the connection…"),
                Parting::Unconfirmed => Some("Transaction may still be open"),
            },
            Transaction::Open if matches!(self.phase, Phase::Running { .. }) => {
                Some("Transaction open: stop the query to run another")
            }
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
    /// `tab`'s session; `None` when there is nothing to run, it [may not start](Self::can_start), or
    /// the history left a password out of it: then the messages say so, and the run in flight goes on.
    pub fn start(&mut self, tab: TabId, scope: RunScope, flavor: Flavor) -> Option<RunJob> {
        if !self.can_start() {
            return None;
        }
        let (from, to) = self.sql.range();
        let ran = run_range(&self.sql.text, flavor, scope, from..to)?;
        self.begin(tab, ran, flavor, false)
    }

    /// Starts a run of the bytes `ran` of the editor. `confirmed` says that the user read why the
    /// run was held back.
    fn begin(&mut self, tab: TabId, ran: Range<usize>, flavor: Flavor, confirmed: bool) -> Option<RunJob> {
        let sql = self.sql.text.get(ran.clone())?.to_owned();
        let statements = split(&sql, flavor);
        let base = ran.start;
        if self.refuse_left_out(&sql, base, &statements) {
            return None;
        }
        self.suggest.ran(&sql);
        let mut guard = self
            .definition
            .as_deref_mut()
            .and_then(|definition| definition.begin(&ran, &self.sql.text, flavor, confirmed));
        let mut job = None;
        for effect in run::step(&mut self.seq, &mut self.phase, run::Event::Start { ran }) {
            match effect {
                Effect::Submit { attempt } => {
                    self.stop = Arc::default();
                    self.commit = None;
                    if self.parting == Parting::Unconfirmed {
                        self.parting = Parting::Over;
                    }
                    let ends = statements.iter().map(|s| transaction_end(s.text(&sql), flavor));
                    self.saving = ends
                        .enumerate()
                        .filter_map(|(at, end)| (end == Some(TransactionEnd::Saves)).then_some(at))
                        .collect();
                    self.lost_transaction = None;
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
                        heard: Some(self.heard),
                        guard: guard.take(),
                        read_only: false,
                    });
                }
                other => self.interrupt(&other),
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

    /// Asks the tab's session to commit the transaction its runs left open, and returns the job
    /// for it; `None` when there is none or a run is in flight.
    pub fn start_commit(&mut self, tab: TabId) -> Option<CommitJob> {
        if self.transaction != Transaction::Open {
            return None;
        }
        let mut job = None;
        for effect in run::step(&mut self.seq, &mut self.phase, run::Event::Commit) {
            if let Effect::Commit { attempt } = effect {
                self.stop = Arc::default();
                self.commit = None;
                job = Some(CommitJob {
                    tab,
                    job: u64::from(attempt.0),
                    stop: self.stop.clone(),
                });
            }
        }
        job
    }

    /// Stops the run in flight, if any, and asks again when it was asked before. What it still
    /// sends is ignored, except inside a transaction: the session keeps it, so the tab waits to see
    /// how the server left it.
    pub fn cancel(&mut self) {
        let in_transaction = self.transaction != Transaction::Idle;
        if !in_transaction {
            self.interrupt_definition();
        }
        self.step(run::Event::Stop { in_transaction });
    }

    /// The tab's session is let go of, and any transaction it held with it. Ends whatever the tab
    /// waits for.
    pub fn let_go(&mut self) {
        let may_be_saved = self.is_committing() || self.may_save();
        self.interrupt_definition();
        if self.transaction != Transaction::Idle {
            self.settle_definition(if may_be_saved { Ending::Unknown } else { Ending::Undone });
        }
        if let Some(definition) = self.definition.as_deref_mut() {
            definition.session_changed();
        }
        if may_be_saved {
            let error = DbError::new("Quary disconnected before the server answered");
            self.commit = Some(Err(ApplyError::Unconfirmed(Box::new(error))));
        }
        self.gone = u64::from(self.seq.current().0);
        self.transaction = Transaction::Idle;
        self.step(run::Event::LetGo);
    }

    /// The server is being asked to end the connection of the tab's session, which is
    /// [let go of](Self::let_go). Returns what the answer is [heard](Self::disconnected) under.
    pub fn disconnect(&mut self) -> u64 {
        self.let_go();
        self.parting = Parting::Asked { asked: self.gone };
        self.gone
    }

    /// Hears what became of the connection it was asked to end as `asked`, and returns whether that
    /// is the last one, which the tab shows.
    pub fn disconnected(&mut self, asked: u64, what: Disconnected) -> bool {
        if self.parting != (Parting::Asked { asked }) {
            return false;
        }
        self.parting = match what {
            Disconnected::Ended => Parting::Over,
            Disconnected::Unconfirmed => Parting::Unconfirmed,
        };
        true
    }

    /// Whether nobody knows if the server still holds a transaction the tab let go of, and nothing
    /// ran since: the status line tells of the last run.
    pub fn is_parting_unconfirmed(&self) -> bool {
        self.parting == Parting::Unconfirmed && self.gone == u64::from(self.seq.current().0)
    }

    fn step(&mut self, event: run::Event) {
        for effect in run::step(&mut self.seq, &mut self.phase, event) {
            self.interrupt(&effect);
        }
    }

    fn interrupt(&mut self, effect: &Effect) {
        match effect {
            Effect::Cancel => {
                self.stop.request();
                self.output.cancel();
            }
            Effect::Interrupt => self.stop.request(),
            Effect::Submit { .. } | Effect::Commit { .. } => {}
        }
    }

    /// The server answered the commit `job`, or never will.
    pub fn committed(&mut self, job: u64, result: Result<(), ApplyError>) {
        if self.phase.running().is_some_and(|a| u64::from(a.0) == job) && self.is_committing() {
            self.end_commit(result);
        }
    }

    fn end_commit(&mut self, result: Result<(), ApplyError>) {
        if let Some(attempt) = self.phase.running() {
            self.step(run::Event::Returned { attempt });
        }
        match &result {
            Ok(()) => self.settle_definition(Ending::Saved),
            Err(ApplyError::Unconfirmed(_)) => self.settle_definition(Ending::Unknown),
            Err(_) if self.transaction == Transaction::Idle => self.settle_definition(Ending::Undone),
            Err(_) => {}
        }
        self.commit = Some(result);
    }

    /// Takes where `update` leaves the transaction, also from a run whose other reports are
    /// ignored: a session runs its jobs in order, so the last word is always the latest.
    fn follow_transaction(&mut self, job: u64, update: &mut RunUpdate) {
        if job <= self.gone {
            return;
        }
        match update {
            RunUpdate::Event(Event::Transaction(transaction)) => {
                let before = std::mem::replace(&mut self.transaction, *transaction);
                self.definition_transaction(before);
            }
            RunUpdate::Event(Event::Finished(finish)) => {
                self.definition_statement(!matches!(finish, Finish::Cancelled | Finish::RolledBack(_)));
            }
            RunUpdate::Event(Event::Failed(_)) => self.definition_statement(false),
            RunUpdate::Ended(Err(err)) if self.transaction != Transaction::Idle => {
                let is_saving = self.is_saving();
                self.settle_definition(if is_saving { Ending::Unknown } else { Ending::Undone });
                let lost = if is_saving {
                    "The server did not answer the commit, so it is unknown whether the transaction was saved"
                } else {
                    "The open transaction is gone: the server rolled back whatever was not committed"
                };
                self.transaction = Transaction::Idle;
                err.message = format!("{}. {lost}", err.message);
            }
            _ => {}
        }
    }

    pub fn apply(&mut self, job: u64, mut update: RunUpdate) {
        self.follow_transaction(job, &mut update);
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
            RunUpdate::Event(Event::Transaction(_)) => {}
            RunUpdate::Lost(number) => {
                self.heard = number;
                if let Some(definition) = self.definition.as_deref_mut() {
                    definition.session_changed();
                }
            }
            RunUpdate::Definition(update) => {
                let in_transaction = self.transaction != Transaction::Idle;
                if let Some(definition) = self.definition.as_deref_mut() {
                    definition.update(update, in_transaction);
                }
            }
            RunUpdate::Ended(ended) => {
                let is_cut_short = ended.is_err() || self.is_stopping();
                run::step(&mut self.seq, &mut self.phase, run::Event::Returned { attempt });
                self.output.ended(ended);
                self.definition_ended(match self.transaction {
                    _ if is_cut_short => End::CutShort,
                    _ if self.output.has_failure() => End::Failed,
                    Transaction::Idle => End::Succeeded,
                    Transaction::Open | Transaction::Failed => End::Uncommitted,
                });
            }
        }
    }

    /// Sorts the result set on screen.
    pub fn sort(&mut self, column: &str, dir: SortDir) {
        if let Some(set) = self.output.shown_set_mut() {
            set.sort(column, dir);
        }
    }

    /// Shows that the thread a job needed could not be started, which leaves the tab without a
    /// session.
    pub fn worker_failed(&mut self, err: impl Display) {
        let error = DbError::new(format!("could not start a worker thread: {err}"));
        if self.is_committing() {
            self.end_commit(Err(ApplyError::NotCommitted(Box::new(error))));
        } else if self.is_running() {
            self.let_go();
            self.commit = None;
            self.output.ended(Err(error));
        }
        self.let_go();
    }

    /// Whether the row cap stopped the result set on screen short.
    pub fn is_capped(&self) -> bool {
        self.grid().is_some_and(|grid| matches!(grid.status, Status::Capped(_)))
    }

    pub fn status_line(&self) -> String {
        match (&self.commit, self.grid()) {
            _ if self.is_committing() => "Committing…".into(),
            _ if self.is_stopping() => "Stopping…".into(),
            (Some(result), _) => commit_line(result),
            _ if self.is_parting_unconfirmed() => UNCONFIRMED.into(),
            (None, Some(grid)) => grid_line(grid),
            (None, None) => self.messages_line(),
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
    let columns = grid.shown_columns().len();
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
mod scroll_tests;
#[cfg(test)]
mod tests;
