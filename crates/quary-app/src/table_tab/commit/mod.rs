//! Committing the staged edits of a table tab, reading them as SQL first, and discarding them.
//!
//! Every commit goes through [`TableTab::start_commit`], which `Workspace::request_commit` calls,
//! and its statements are the ones the preview shows. While it runs, and while nobody knows whether
//! it was saved, the edits cannot be changed.

mod commands;
mod conflict;
mod machine;
pub mod scenes;
mod view;
mod words;

#[cfg(test)]
mod conflict_tests;
#[cfg(test)]
mod row_tests;
#[cfg(test)]
pub(super) mod tests;
#[cfg(test)]
mod transaction_tests;

use std::collections::HashSet;
use std::sync::Arc;

use quary_core::changes::{
    self, ApplyError, ChangeError, CommitError, Counts, RowRef, RowState, Standing, Statement, script,
};
use quary_core::display::{CellValue, Shown};
use quary_core::error::DbError;
use quary_core::grid::{Grid, thousands};
use quary_core::selection::{CellAt, Selection};
use quary_core::session::Stop;
use quary_core::type_class::TypeClass;
use rune::TextEdit;
use rune::machine::{Effects, Seq};

use crate::session::{ApplyJob, CompareJob, TabJob};
use crate::workspace::TabId;

use super::edit::{sentence, shown as as_cell};
use super::{TableTab, load};

pub use commands::{COMMANDS, COMMIT, DISCARD, PREVIEW, USE_THEIRS, missing};
pub use view::{sheet, strip};

use conflict::Conflict;
use machine::{Effect, End, Event, Phase};
use words::Cause;

/// The most bytes of SQL the preview lays out. Copy takes all of it.
const PREVIEWED: usize = 64 * 1024;
/// The most rows the discard sheet lists.
const LISTED: usize = 100;
/// The most characters of a value the discard sheet shows.
const VALUE_CHARS: usize = 40;

const COMMITTING: &str = "A commit is running";
const UNCONFIRMED: &str = "Nobody knows yet whether the last commit was saved. Compare the rows or discard the edits.";
/// For when comparing them tells nothing new.
const UNKNOWN: &str = "Nobody knows whether the last commit was saved. Discard the edits to go on.";
const PROBABLY_SAVED: &str = "The last commit was most likely saved. Discard the edits to go on.";
const NOTHING: &str = "There are no edits to commit";

/// The commit of a table tab: the one in flight, or how the last one ended.
#[derive(Default)]
pub struct Committing {
    seq: Seq,
    phase: Phase,
    stop: Arc<Stop>,
    /// The row each statement of the last commit was about.
    sent: Vec<RowRef>,
    problem: Option<Problem>,
    conflict: Conflict,
    /// Why the last commit nobody confirmed was not.
    cause: Cause,
    /// What became of the last commit asked for, for a question that waits for it.
    answer: Option<Result<(), String>>,
    sheet: Option<Sheet>,
    /// A commit found the table altered since its structure was read, so it has to be read again
    /// before anything can be saved.
    is_outdated: bool,
    /// The page asked for is the one shown, read again after its rows may have changed, so the
    /// selection goes along with its row.
    pub(super) follows: bool,
}

/// Why the edits were not committed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Problem {
    pub why: String,
    /// What the server adds to it.
    pub details: Vec<String>,
    /// What the row it is about is called.
    pub name: Option<String>,
    /// The staged columns of that row it is about.
    pub columns: Vec<String>,
    row: Option<RowRef>,
    /// The table is not the one the edits were staged on, so it has to be read again without them.
    is_altered: bool,
    /// The row was not found as it was read.
    is_missed: bool,
}

/// What is open over the table.
pub enum Sheet {
    Preview(Box<Preview>),
    /// The edits to drop, with why the last one could not be reverted by itself.
    Discard {
        error: Option<String>,
    },
}

/// The statements a commit would run.
pub struct Preview {
    /// The first of them, as much as is laid out.
    pub text: TextEdit,
    /// All of them.
    pub sql: String,
    pub statements: usize,
    /// How many of them `text` holds.
    pub shown: usize,
}

impl Preview {
    fn new(statements: &[Statement]) -> Preview {
        let mut bytes = 0;
        let fits = statements.iter().take_while(|statement| {
            bytes += statement.sql.len();
            bytes <= PREVIEWED
        });
        let shown = fits.count().max(1).min(statements.len());
        let sql = script(statements);
        let text = if shown == statements.len() {
            sql.clone()
        } else {
            let texts: Vec<&str> = statements[..shown].iter().map(|s| s.sql.as_str()).collect();
            format!("BEGIN;\n\n{};\n", texts.join(";\n\n"))
        };
        Preview {
            text: TextEdit::new(text),
            sql,
            statements: statements.len(),
            shown,
        }
    }
}

/// A row with staged edits, as the discard sheet lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct StagedRow {
    /// Names it among the staged rows for as long as it is one.
    pub id: u64,
    pub row: RowRef,
    pub name: String,
    /// Whether the page shown has it.
    pub is_here: bool,
    /// What is staged on it, a line for each cell.
    pub what: Vec<String>,
}

/// `rows` as text: `1 row`, `1,200 rows`.
pub fn rows_label(rows: usize) -> String {
    let s = if rows == 1 { "" } else { "s" };
    format!("{} row{s}", thousands(rows as u64))
}

/// How many rows each kind of edit is staged on, as text: `1 row added, 2 deleted, 3 changed`.
pub fn changes_label(counts: Counts) -> String {
    let kinds = [
        (counts.inserted, "added"),
        (counts.deleted, "deleted"),
        (counts.updated, "changed"),
    ];
    let mut kinds = kinds.into_iter().filter(|(rows, _)| *rows > 0);
    let Some((rows, kind)) = kinds.next() else {
        return rows_label(0);
    };
    kinds.fold(format!("{} {kind}", rows_label(rows)), |text, (rows, kind)| {
        format!("{text}, {} {kind}", thousands(rows as u64))
    })
}

fn not_committed(why: &str) -> String {
    format!("Not committed: {why}")
}

/// `value` as the discard sheet shows it.
fn brief(value: CellValue<'_>, class: TypeClass) -> String {
    let shown = Shown::new(value, class).text;
    match shown.char_indices().nth(VALUE_CHARS) {
        Some((end, _)) => format!("{}…", &shown[..end]),
        None => shown,
    }
}

impl Committing {
    /// Why the staged edits cannot be changed now.
    pub(super) fn locked(&self) -> Option<&'static str> {
        if self.phase.is_running() {
            Some(COMMITTING)
        } else if self.phase == Phase::Compared(Standing::Changed) {
            Some(PROBABLY_SAVED)
        } else if self.phase == Phase::Compared(Standing::Unknown) {
            Some(UNKNOWN)
        } else if self.phase.is_unconfirmed() {
            Some(UNCONFIRMED)
        } else {
            None
        }
    }

    fn step(&mut self, event: Event) -> Effects<Effect> {
        machine::step(&mut self.seq, &mut self.phase, event)
    }
}

impl TableTab {
    pub fn is_committing(&self) -> bool {
        self.commits.phase.is_running()
    }

    /// Whether the server is asked to commit the edits, or how their rows stand.
    pub fn waits_for_commit(&self) -> bool {
        self.commits.phase.attempt().is_some()
    }

    /// Whether the edits may be saved already without anyone knowing.
    pub fn is_commit_unconfirmed(&self) -> bool {
        self.commits.phase.is_unconfirmed()
    }

    pub fn can_commit(&self) -> bool {
        self.holds_edits() && self.commits.phase.is_free()
    }

    pub fn can_compare(&self) -> bool {
        self.commits.phase.can_compare()
    }

    pub fn can_discard(&self) -> bool {
        self.holds_edits() && !self.waits_for_commit()
    }

    /// Whether the commit in flight was asked to stop before.
    pub fn is_stopping_commit(&self) -> bool {
        matches!(self.commits.phase, Phase::Running { stopping: true, .. })
    }

    pub fn problem(&self) -> Option<&Problem> {
        self.commits.problem.as_ref()
    }

    /// What became of the last commit asked for: nothing, or what the tab says of it.
    pub fn commit_answer(&self) -> Option<&Result<(), String>> {
        self.commits.answer.as_ref()
    }

    pub fn has_sheet(&self) -> bool {
        self.commits.sheet.is_some()
    }

    pub fn close_sheet(&mut self) {
        self.commits.sheet = None;
    }

    pub fn preview_mut(&mut self) -> Option<&mut Preview> {
        match &mut self.commits.sheet {
            Some(Sheet::Preview(preview)) => Some(preview),
            _ => None,
        }
    }

    /// The statements that commit the edits, with an open editor's text staged first. The error says
    /// why there are none, and the tab shows it.
    fn statements(&mut self) -> Result<Vec<Statement>, String> {
        if let Some(why) = self.commits.locked() {
            return Err(why.to_owned());
        }
        self.settle_edit()?;
        let written = match self.edits.staged() {
            Some(staged) if !staged.is_empty() => staged.to_statements(self.dialect),
            _ => return Err(NOTHING.to_owned()),
        };
        written.map_err(|error| {
            let why = sentence(&error);
            let row = match error {
                ChangeError::KeysTraded { taker, .. } => Some(RowRef::Read(taker)),
                ChangeError::ReferenceCleared { moved, .. } => Some(RowRef::Read(moved)),
                _ => None,
            };
            self.commits.step(Event::NotSent);
            self.forget_problem();
            self.commits.problem = Some(Problem {
                why: why.clone(),
                name: row.as_ref().map(|row| self.name_of(row)),
                row,
                ..Problem::default()
            });
            why
        })
    }

    /// Sends the staged edits to be committed. The error says why nothing was sent.
    pub fn start_commit(&mut self, tab: TabId) -> Result<Vec<TabJob>, String> {
        let statements = match self.statements() {
            Ok(statements) => statements,
            Err(why) => {
                if self.commits.phase.is_free() {
                    self.commits.answer = Some(Err(not_committed(&why)));
                }
                return Err(why);
            }
        };
        let Some(structure) = self.structure.clone() else {
            return Err(NOTHING.to_owned());
        };
        let Some(Effect::Apply { attempt }) = self.commits.step(Event::Commit).into_iter().next() else {
            return Ok(Vec::new());
        };
        self.commits.stop = Arc::default();
        self.commits.sheet = None;
        self.forget_problem();
        self.commits.answer = None;
        self.commits.sent = statements.iter().map(|statement| statement.change.row()).collect();
        Ok(vec![TabJob::Apply(Box::new(ApplyJob {
            tab,
            job: u64::from(attempt.0),
            commit: changes::Commit {
                table: self.object.clone(),
                structure,
                statements,
            },
            may_meet_users_transaction: false,
            stop: self.commits.stop.clone(),
        }))])
    }

    /// Hears how the commit `job` ended.
    pub fn applied(&mut self, tab: TabId, job: u64, result: Result<(), CommitError>) -> Vec<TabJob> {
        let attempt = self.commits.phase.attempt();
        let Some(attempt) = attempt.filter(|a| self.is_committing() && u64::from(a.0) == job) else {
            return Vec::new();
        };
        let end = match &result {
            Ok(()) => End::Saved,
            Err(error) if error.is_unconfirmed() => End::Unknown,
            Err(_) => End::Refused,
        };
        let refusal = result.as_ref().err().filter(|_| end == End::Refused);
        self.forget_problem();
        self.commits.problem = refusal.map(|error| self.problem_of(error));
        match result {
            Err(CommitError::Altered(_)) => {
                self.commits.is_outdated = true;
                self.structure_outdated();
            }
            Ok(()) => self.commits.is_outdated = false,
            Err(_) => {}
        }
        self.commits.cause = match result {
            Err(CommitError::Panicked) => Cause::Panicked,
            _ => Cause::Dropped,
        };
        let mut jobs = self.look_again(tab);
        for effect in self.commits.step(Event::Ended { attempt, end }) {
            if effect == Effect::Saved {
                jobs.extend(self.saved(tab));
            }
        }
        let answer = result.map_err(|error| match end {
            End::Unknown => format!("Commit not confirmed: {error}"),
            _ => not_committed(&error.to_string()),
        });
        if answer.is_err() {
            self.tell(self.commit_line().unwrap_or_default());
        }
        self.commits.answer = Some(answer);
        jobs
    }

    /// The commit could not be handed to the tab's session.
    pub fn commit_not_sent(&mut self, tab: TabId, error: &std::io::Error) {
        if let Some(attempt) = self.commits.phase.attempt() {
            let error = DbError::new(format!("could not start a worker thread: {error}"));
            self.applied(tab, u64::from(attempt.0), Err(CommitError::Unread(Box::new(error))));
        }
    }

    /// The tab's session is let go of, with whatever it was doing for the edits.
    pub fn let_commit_go(&mut self) {
        if self.is_committing() {
            let why = "Commit not confirmed: Quary disconnected before the server answered";
            self.commits.answer = Some(Err(why.to_owned()));
            self.commits.cause = Cause::Disconnected;
        }
        self.commits.step(Event::LetGo);
        self.step_conflict(conflict::Event::LetGo);
    }

    fn forget_problem(&mut self) {
        self.commits.problem = None;
        self.step_conflict(conflict::Event::Settled);
    }

    fn problem_of(&self, error: &CommitError) -> Problem {
        let server = error.server_error();
        let mut problem = Problem {
            why: sentence(error),
            details: server
                .map(|error| error.detail.iter().chain(&error.hint).cloned().collect())
                .unwrap_or_default(),
            is_altered: matches!(error, CommitError::Altered(_)),
            is_missed: matches!(error, CommitError::Failed(ApplyError::WrongRowCount { rows: 0, .. })),
            ..Problem::default()
        };
        let CommitError::Failed(failed) = error else {
            return problem;
        };
        let row = match (failed.statement(), self.commits.sent.as_slice()) {
            (Some(at), sent) => sent.get(at),
            (None, [only]) if matches!(failed, ApplyError::NotCommitted(_)) => Some(only),
            _ => None,
        };
        let Some(row) = row else { return problem };
        if let (Some(server), Some(staged), Some(structure)) = (server, self.edits.staged(), &self.structure) {
            problem.columns = staged.blamed(row, server, structure);
        }
        problem.name = Some(self.name_of(row));
        problem.row = Some(row.clone());
        problem
    }

    /// What tells a staged row apart, for a message.
    fn name_of(&self, row: &RowRef) -> String {
        let staged = self.edits.staged();
        let key = match row {
            RowRef::Read(key) => key,
            RowRef::Inserted(id) => {
                let new: Vec<_> = staged.into_iter().flat_map(|staged| staged.inserted()).collect();
                return match new.iter().position(|other| other == id) {
                    Some(at) if new.len() > 1 => format!("new row {}", thousands(at as u64 + 1)),
                    _ => "new row".to_owned(),
                };
            }
        };
        let numbered = || {
            let place = self.edits.place_of(row)?;
            Some(format!("row {}", thousands(self.shown_from + place as u64 + 1)))
        };
        let named = staged.and_then(|staged| staged.name_of(key));
        named
            .or_else(numbered)
            .unwrap_or_else(|| "a row on another page".to_owned())
    }

    /// Moves a selection that reaches the row `first` to where its active cell is once the rows `gone`,
    /// of which that is the first, are.
    fn select_without(&mut self, first: usize, gone: &[usize]) {
        let area = self.ui.area(&self.grid);
        let Some(selection) = self
            .ui
            .selection()
            .filter(|_| area.is_some_and(|area| area.rows.end > first))
        else {
            return;
        };
        let at = selection.active();
        match gone.binary_search(&at.row) {
            Ok(_) => self.ui.clear(),
            Err(before) => self.ui.select(Selection::cell(CellAt::new(at.row - before, at.column))),
        }
    }

    /// The edits are the table's rows now: shows them so at once, without the deleted ones, and reads
    /// the page again under the keys the rows have by then.
    fn saved(&mut self, tab: TabId) -> Vec<TabJob> {
        let counts = self.staged_counts();
        let committed = format!("Committed: {}", changes_label(counts));
        self.tell(match self.deletes_also() {
            Some(also) => format!("{committed}. {also}"),
            None => committed,
        });
        for (row, column, value) in self.edits.written(&self.grid) {
            self.grid.set(row, column, value);
        }
        let deleted = self.edits.deleted_here();
        if let Some(&first) = deleted.first() {
            self.select_without(first, &deleted);
            self.grid = self.grid.without(&deleted);
        }
        self.edits.all_are_read(self.grid.len());
        self.drop_edits();
        let recount = counts.inserted + counts.deleted > 0 && (self.counted.is_some() || self.is_counting());
        let mut jobs = self.read_again(tab);
        if recount {
            jobs.extend(self.count(tab));
        }
        jobs
    }

    /// Reads the page again after its rows may have changed on the server. Until it arrives, nothing
    /// says which row is which.
    fn read_again(&mut self, tab: TabId) -> Vec<TabJob> {
        self.edits.forget_keys();
        self.commits.follows = true;
        self.go(tab, self.loading_page().unwrap_or(self.paging.page))
    }

    /// Keeps the selection for the page `after`, loaded in place of the one shown.
    pub(super) fn keep_selection(&mut self, after: &Grid) {
        let key = self.key_columns(after);
        if std::mem::take(&mut self.commits.follows) {
            self.ui.follow(&self.grid, after, &key);
        } else {
            self.ui.reloaded(&self.grid, after, &key);
        }
    }

    /// Asks the server to stop the commit, or gives up comparing.
    pub fn stop_commit(&mut self) {
        for effect in self.commits.step(Event::Stop) {
            if effect == Effect::Cancel {
                self.commits.stop.request();
            }
        }
    }

    /// Asks how the rows of a commit nobody confirmed stand now. The error says why it cannot.
    pub fn compare(&mut self, tab: TabId) -> Result<Vec<TabJob>, String> {
        let staged = self.edits.staged().ok_or(NOTHING)?;
        let checks = staged.to_checks(self.dialect).map_err(sentence)?;
        let Some(Effect::Compare { attempt }) = self.commits.step(Event::Compare).into_iter().next() else {
            return Ok(Vec::new());
        };
        self.commits.stop = Arc::default();
        Ok(vec![TabJob::Compare(CompareJob {
            tab,
            job: u64::from(attempt.0),
            checks,
            stop: self.commits.stop.clone(),
        })])
    }

    /// Hears how the rows stand that were asked about as `job`.
    pub fn compared(&mut self, tab: TabId, job: u64, result: Result<Standing, DbError>) -> Vec<TabJob> {
        let attempt = self.commits.phase.attempt();
        let Some(attempt) = attempt.filter(|a| !self.is_committing() && u64::from(a.0) == job) else {
            return Vec::new();
        };
        self.commits.problem = result.as_ref().err().map(|error| Problem {
            why: format!(
                "The rows could not be compared: {}.",
                error.to_string().trim_end_matches('.')
            ),
            ..Problem::default()
        });
        let standing = result.ok();
        let mut jobs = Vec::new();
        for effect in self.commits.step(Event::Compared { attempt, standing }) {
            if effect == Effect::Reload {
                jobs.extend(self.read_again(tab));
            }
        }
        self.tell(self.commit_line().unwrap_or_default());
        jobs
    }

    /// Opens the sheet with the statements a commit would run. The error says why there are none.
    pub fn open_preview(&mut self) -> Result<(), String> {
        let statements = self.statements()?;
        self.commits.sheet = Some(Sheet::Preview(Box::new(Preview::new(&statements))));
        Ok(())
    }

    /// Opens the sheet that lists the edits and asks whether to drop them.
    pub fn ask_discard(&mut self) {
        if self.can_discard() {
            self.commits.sheet = Some(Sheet::Discard { error: None });
        }
    }

    /// Drops every edit, also one still being typed. What a commit may have changed meanwhile is
    /// read again: the page, or the whole table when its structure is another.
    pub fn discard(&mut self, tab: TabId) -> Vec<TabJob> {
        if self.waits_for_commit() {
            return Vec::new();
        }
        let may_have_changed = !self.commits.phase.is_free();
        self.commits.step(Event::Discarded);
        self.drop_edits();
        self.show_rows();
        self.forget_problem();
        self.commits.answer = None;
        self.commits.sheet = None;
        self.tell("Edits discarded".to_owned());
        if self.commits.is_outdated {
            self.reopen(tab)
        } else if may_have_changed {
            self.read_again(tab)
        } else {
            Vec::new()
        }
    }

    /// Reads the table's structure again, for what is staged from now on.
    fn reopen(&mut self, tab: TabId) -> Vec<TabJob> {
        self.commits.is_outdated = false;
        self.structure_outdated();
        self.edits.forget_table();
        self.step(tab, load::Event::Reopen)
    }

    /// Whether the table is another by now than its structure says, and nothing is staged that would
    /// be lost by reading it again. It waits while the structure is in front.
    pub fn is_due_again(&self) -> bool {
        let has_none = self.edited_rows() == 0 && self.editing().is_none();
        self.commits.is_outdated && has_none && self.commits.phase.is_free() && !self.shows_structure()
    }

    /// Reads such a table again and says so, after what took its last edit back.
    pub fn read_outdated(&mut self, tab: TabId) -> Vec<TabJob> {
        let why = "The table changed on the server, so it is read again.";
        let news = match self.take_news() {
            Some(news) => format!("{}. {why}", news.trim_end_matches('.')),
            None => why.to_owned(),
        };
        self.tell(news);
        self.reopen(tab)
    }

    /// Takes back everything staged on `rows`, in one step of the undo history.
    pub fn revert_rows(&mut self, rows: &[RowRef]) -> Result<(), String> {
        if let Some(why) = self.commits.locked() {
            return Err(why.to_owned());
        }
        let Some(staged) = self.edits.staged_mut() else {
            return Ok(());
        };
        let name = if rows.len() == 1 { "Revert Row" } else { "Revert Rows" };
        staged
            .step(name, |edits| rows.iter().try_for_each(|row| edits.revert_row(row)))
            .map_err(sentence)?;
        self.forget_refusal();
        self.show_staged();
        if self.edited_rows() == 0 {
            self.close_sheet();
        }
        Ok(())
    }

    /// Takes back everything staged on `row` from the discard sheet, which shows why when it cannot.
    /// Returns what to say aloud.
    pub fn revert_listed(&mut self, row: &RowRef) -> String {
        let name = self.name_of(row);
        let result = self.revert_rows(std::slice::from_ref(row));
        if let Some(Sheet::Discard { error }) = &mut self.commits.sheet {
            *error = result.as_ref().err().cloned();
        }
        match result {
            Ok(()) => format!("Reverted {name}"),
            Err(why) => why,
        }
    }

    /// Shows what is staged now, after it changed by other means than the editor.
    pub fn show_staged(&mut self) {
        self.edits_changed();
        self.show_rows();
        if self.editing().is_some() {
            self.follow_edit();
        }
    }

    /// Something was staged or taken back, so what was said of the last commit no longer holds.
    pub(super) fn edits_changed(&mut self) {
        self.commits.step(Event::Edited);
        if self.commits.phase == Phase::Idle {
            self.forget_problem();
            self.commits.answer = None;
        }
    }

    /// The rows with staged edits, those the page shown lacks first, as many as are listed.
    pub fn listed_rows(&self) -> Vec<StagedRow> {
        let Some(staged) = self.edits.staged() else {
            return Vec::new();
        };
        let here: HashSet<&RowRef> = self.edits.rows_here().collect();
        let (shown, away): (Vec<RowRef>, Vec<RowRef>) =
            staged.staged_rows().into_iter().partition(|r| here.contains(r));
        let class = |name: &str| self.column_info(name).map_or(TypeClass::Other, |c| c.type_class);
        away.into_iter()
            .map(|row| (row, false))
            .chain(shown.into_iter().map(|row| (row, true)))
            .take(LISTED)
            .map(|(row, is_here)| {
                let cell = |name: &str| {
                    let new = staged.cell(&row, name).map_or(CellValue::Null, as_cell);
                    let new = brief(new, class(name));
                    match &row {
                        RowRef::Read(key) => {
                            let was = staged.original(key, name).and_then(|value| value.as_deref());
                            format!("{name}: {} → {new}", brief(was.into(), class(name)))
                        }
                        RowRef::Inserted(_) => format!("{name}: {new}"),
                    }
                };
                let what = match staged.row_state(&row) {
                    RowState::Deleted => vec!["Deleted".to_owned()],
                    _ => staged.edited_columns(&row).map(cell).collect(),
                };
                StagedRow {
                    id: staged.number_of(&row).unwrap_or_default(),
                    name: self.name_of(&row),
                    row,
                    is_here,
                    what,
                }
            })
            .collect()
    }

    /// Whether the last commit failed on the row `i` of the page.
    pub fn is_failed_row(&self, i: usize) -> bool {
        let row = self.problem().and_then(|problem| problem.row.as_ref());
        row.is_some_and(|row| self.edits.is_at(row, i))
    }

    /// Whether the last commit failed on the cell at row `i` and column `column` of the page.
    pub fn is_failed_cell(&self, i: usize, column: usize) -> bool {
        self.is_failed_row(i)
            && self.grid.columns.get(column).is_some_and(|column| {
                self.problem()
                    .is_some_and(|problem| problem.columns.contains(&column.name))
            })
    }

    /// Where the page shown has the row the last commit failed on.
    fn failed_place(&self) -> Option<usize> {
        self.edits.place_of(self.problem()?.row.as_ref()?)
    }

    /// The cell of the page shown the last commit failed on, or the first of its row when the server did
    /// not say which.
    fn failed_cell(&self) -> Option<CellAt> {
        let row = self.failed_place()?;
        let column = (0..self.grid.columns.len()).find(|&column| self.is_failed_cell(row, column));
        Some(CellAt::new(row, column.unwrap_or(0)))
    }
}
