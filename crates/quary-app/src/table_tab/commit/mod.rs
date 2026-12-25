//! Committing the staged edits of a table tab, reading them as SQL first, and discarding them.
//!
//! Every commit goes through [`TableTab::start_commit`], which `Workspace::request_commit` calls,
//! and its statements are the ones the preview shows. While it runs, and while nobody knows whether
//! it was saved, the edits cannot be changed.

mod commands;
mod conflict;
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

use quary_core::changes::{self, ApplyError, ChangeError, CommitError, Counts, RowRef, RowState, Standing, Statement};
use quary_core::display::{CellValue, Shown};
use quary_core::error::DbError;
use quary_core::grid::{Grid, thousands};
use quary_core::schema::TableStructure;
use quary_core::selection::{CellAt, Selection};
use quary_core::type_class::TypeClass;
use rune::machine::Seq;

use crate::commit::{Failure, Flow, Item, Next, Preview, sentence};
use crate::session::{ApplyJob, CompareJob, TabJob};
use crate::workspace::TabId;

use super::edit::shown as as_cell;
use super::{TableTab, load};

pub use commands::{COMMANDS, COMMIT, DISCARD, PREVIEW, USE_THEIRS, missing};
pub use view::{sheet, strip};

use conflict::Conflict;
use words::ROWS;

/// The most rows the discard sheet lists.
const LISTED: usize = 100;
/// The most characters of a value the discard sheet shows.
const VALUE_CHARS: usize = 40;

const NOTHING: &str = "There are no edits to commit";

/// The commit of a table tab: the one in flight, or how the last one ended.
pub struct Committing {
    pub(super) flow: Flow,
    /// The row each statement of the last commit was about.
    sent: Vec<RowRef>,
    problem: Problem,
    /// Counts the rows read again after a commit missed them.
    looks: Seq,
    conflict: Conflict,
    sheet: Option<Sheet>,
    /// A commit found the table altered since its structure was read, so it has to be read again
    /// before anything can be saved.
    is_outdated: bool,
    /// The structure the edits were staged on, once the table was read again as another one. A commit is
    /// checked against this, so that the edits do not land in a table they were not made for.
    staged_on: Option<Box<TableStructure>>,
    /// The page asked for is the one shown, read again after its rows may have changed, so the
    /// selection goes along with its row.
    pub(super) follows: bool,
}

/// What the failure of the last commit is about.
#[derive(Clone, Debug, Default, PartialEq)]
struct Problem {
    /// What the row is called.
    name: Option<String>,
    /// The staged columns of that row.
    columns: Vec<String>,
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

/// `value` as the discard sheet shows it.
fn brief(value: CellValue<'_>, class: TypeClass) -> String {
    let shown = Shown::new(value, class).text;
    match shown.char_indices().nth(VALUE_CHARS) {
        Some((end, _)) => format!("{}…", &shown[..end]),
        None => shown,
    }
}

impl Default for Committing {
    fn default() -> Committing {
        Committing {
            flow: Flow::new(&ROWS),
            sent: Vec::new(),
            problem: Problem::default(),
            looks: Seq::default(),
            conflict: Conflict::default(),
            sheet: None,
            is_outdated: false,
            staged_on: None,
            follows: false,
        }
    }
}

impl TableTab {
    pub fn is_committing(&self) -> bool {
        self.commits.flow.phase().is_running()
    }

    /// Whether the server is asked to commit the edits, or how their rows stand.
    pub fn waits_for_commit(&self) -> bool {
        self.commits.flow.is_waiting()
    }

    /// Whether the edits may be saved already without anyone knowing.
    pub fn is_commit_unconfirmed(&self) -> bool {
        self.commits.flow.phase().is_unconfirmed()
    }

    pub fn can_commit(&self) -> bool {
        self.holds_edits() && self.commits.flow.phase().is_free()
    }

    pub fn can_compare(&self) -> bool {
        self.commits.flow.phase().can_compare()
    }

    pub fn can_discard(&self) -> bool {
        self.holds_edits() && !self.waits_for_commit()
    }

    /// Whether the commit in flight was asked to stop before.
    pub fn is_stopping_commit(&self) -> bool {
        self.commits.flow.is_stopping()
    }

    /// What became of the last commit asked for: nothing, or what the tab says of it.
    pub fn commit_answer(&self) -> Option<&Result<(), String>> {
        self.commits.flow.answer()
    }

    /// Whether a sheet is open over the tab: one of its commits, or of a paste.
    pub fn has_sheet(&self) -> bool {
        self.commits.sheet.is_some() || self.has_paste_sheet()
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
        if let Some(why) = self.commits.flow.locked() {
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
            self.commits.flow.not_written(Failure::new(why.clone()));
            self.forget_problem();
            self.commits.problem = Problem {
                name: row.as_ref().map(|row| self.name_of(row)),
                row,
                ..Problem::default()
            };
            why
        })
    }

    /// Sends the staged edits to be committed. The error says why nothing was sent.
    pub fn start_commit(&mut self, tab: TabId) -> Result<Vec<TabJob>, String> {
        let statements = match self.statements() {
            Ok(statements) => statements,
            Err(why) => {
                self.commits.flow.refuse(&why);
                return Err(why);
            }
        };
        let staged_on = self.commits.staged_on.as_deref().or(self.structure.as_ref());
        let Some(structure) = staged_on.cloned() else {
            return Err(NOTHING.to_owned());
        };
        let Some(begun) = self.commits.flow.begin() else {
            return Ok(Vec::new());
        };
        self.commits.sheet = None;
        self.forget_problem();
        self.commits.sent = statements.iter().map(|statement| statement.change.row()).collect();
        Ok(vec![TabJob::Apply(Box::new(ApplyJob {
            tab,
            job: begun.job,
            commit: changes::Commit {
                table: self.object.clone(),
                structure,
                statements,
            },
            may_meet_users_transaction: false,
            stop: begun.stop,
        }))])
    }

    /// Hears how the commit `job` ended.
    pub fn applied(&mut self, tab: TabId, job: u64, result: Result<(), CommitError>) -> Vec<TabJob> {
        if self.commits.flow.committing() != Some(job) {
            return Vec::new();
        }
        self.forget_problem();
        match &result {
            Err(CommitError::Altered(_)) => {
                self.commits.is_outdated = true;
                self.structure_outdated();
            }
            Ok(()) => self.commits.is_outdated = self.commits.staged_on.is_some(),
            Err(_) => {}
        }
        if let Err(error) = &result
            && !error.is_unconfirmed()
        {
            self.commits.problem = self.problem_of(error);
        }
        let mut jobs = self.look_again(tab);
        if self.commits.flow.ended(job, result.into()) == Some(Next::Saved) {
            jobs.extend(self.saved(tab));
        } else {
            self.tell(self.commit_line().unwrap_or_default());
        }
        jobs
    }

    /// The commit could not be handed to the tab's session.
    pub fn commit_not_sent(&mut self, tab: TabId, error: &std::io::Error) {
        if let Some(job) = self.commits.flow.committing() {
            let error = DbError::new(format!("could not start a worker thread: {error}"));
            self.applied(tab, job, Err(CommitError::Unread(Box::new(error))));
        }
    }

    /// The tab's session is let go of, with whatever it was doing for the edits.
    pub fn let_commit_go(&mut self) {
        self.commits.flow.let_go();
        self.step_conflict(conflict::Event::LetGo);
    }

    fn forget_problem(&mut self) {
        self.commits.problem = Problem::default();
        self.step_conflict(conflict::Event::Settled);
    }

    fn problem_of(&self, error: &CommitError) -> Problem {
        let mut problem = Problem {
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
        let server = error.server_error();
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
    /// the page again under the keys the rows have by then, or the whole table when the commit was for
    /// another structure than the one the tab has.
    fn saved(&mut self, tab: TabId) -> Vec<TabJob> {
        let counts = self.staged_counts();
        let committed = format!("Committed: {}", changes_label(counts));
        self.tell(match self.deletes_also() {
            Some(also) => format!("{committed}. {also}"),
            None => committed,
        });
        for (row, ordinal, value) in self.edits.written(&self.grid) {
            self.grid.set(row, ordinal, value);
        }
        let deleted = self.edits.deleted_here();
        if let Some(&first) = deleted.first() {
            self.select_without(first, &deleted);
            self.grid = self.grid.without(&deleted);
        }
        self.edits.all_are_read(self.grid.len());
        self.drop_edits();
        let is_another_count = counts.inserted + counts.deleted > 0 || self.is_filtered();
        let recount = is_another_count && (self.counted.is_some() || self.is_counting());
        let mut jobs = if self.commits.is_outdated {
            self.read_outdated(tab)
        } else {
            self.read_again(tab)
        };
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
        self.go(tab, self.loading_page().unwrap_or(self.page_asked_for()))
    }

    /// Keeps the selection for the page `after`, loaded in place of the one shown.
    pub(super) fn keep_selection(&mut self, after: &Grid) {
        let key = self.structure.as_ref().and_then(TableStructure::row_key);
        if std::mem::take(&mut self.commits.follows) {
            let own = self.own_columns_of_both(after);
            self.ui.follow(&self.grid, after, key.unwrap_or(&own));
        } else {
            self.ui.reloaded(&self.grid, after, key.unwrap_or_default());
        }
    }

    /// The table's own columns that both the page shown and `after` were read with. What else
    /// addresses the rows of a table without a key changes with every update.
    fn own_columns_of_both(&self, after: &Grid) -> Vec<String> {
        let names = self.query.columns.iter().map(|column| &column.name);
        names
            .filter(|name| self.grid.column(name).is_some() && after.column(name).is_some())
            .cloned()
            .collect()
    }

    /// Asks the server to stop the commit, or gives up comparing.
    pub fn stop_commit(&mut self) {
        self.commits.flow.stop();
    }

    /// Asks how the rows of a commit nobody confirmed stand now. The error says why it cannot.
    pub fn compare(&mut self, tab: TabId) -> Result<Vec<TabJob>, String> {
        let staged = self.edits.staged().ok_or(NOTHING)?;
        let checks = staged.to_checks(self.dialect).map_err(sentence)?;
        let Some(begun) = self.commits.flow.begin_compare() else {
            return Ok(Vec::new());
        };
        Ok(vec![TabJob::Compare(CompareJob {
            tab,
            job: begun.job,
            checks,
            stop: begun.stop,
        })])
    }

    /// Hears how the rows stand that were asked about as `job`.
    pub fn compared(&mut self, tab: TabId, job: u64, result: Result<Standing, DbError>) -> Vec<TabJob> {
        let result = result.map_err(|error| {
            let why = error.to_string();
            format!("The rows could not be compared: {}.", why.trim_end_matches('.'))
        });
        let Some(next) = self.commits.flow.compared(job, result) else {
            return Vec::new();
        };
        self.commits.problem = Problem::default();
        let jobs = match next {
            Next::Reload => self.read_again(tab),
            Next::Nothing | Next::Saved => Vec::new(),
        };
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
        let Some(may_have_changed) = self.commits.flow.discarded() else {
            return Vec::new();
        };
        self.drop_edits();
        self.show_rows();
        self.forget_problem();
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

    /// What is staged from now on is for the table as its structure says.
    pub(super) fn staged_on_this(&mut self) {
        self.commits.is_outdated = false;
        self.commits.staged_on = None;
    }

    /// The structure was read again as `read` while edits are staged: when it is another one, they stay
    /// edits of the table of before, which has to be read once more without them.
    pub(super) fn staged_before(&mut self, read: &TableStructure) {
        let Some(before) = &self.structure else { return };
        if self.commits.staged_on.is_none() && !changes::altered(before, read).is_empty() {
            self.commits.staged_on = Some(Box::new(before.clone()));
            self.commits.is_outdated = true;
            self.structure_outdated();
        }
    }

    /// The rows shown are of the table as it was before its structure was read again.
    pub(super) fn rows_outdated(&mut self) {
        self.commits.is_outdated = true;
    }

    /// Reads the table's structure again, for what is staged from now on.
    fn reopen(&mut self, tab: TabId) -> Vec<TabJob> {
        self.staged_on_this();
        self.structure_outdated();
        self.edits.forget_table();
        self.step(tab, load::Event::Reopen)
    }

    /// Whether the table is another by now than its structure says, and nothing is staged that would
    /// be lost by reading it again. It waits while the structure is in front.
    pub fn is_due_again(&self) -> bool {
        let has_none = self.edited_rows() == 0 && self.editing().is_none();
        self.commits.is_outdated && has_none && self.commits.flow.phase().is_free() && !self.shows_structure()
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
        if let Some(why) = self.commits.flow.locked() {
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

    /// Takes back everything staged on the row the discard sheet lists as `id`. The sheet shows why
    /// when it cannot. Returns what to say aloud.
    pub fn revert_listed(&mut self, id: u64) -> Option<String> {
        let staged = self.edits.staged()?;
        let mut rows = staged.staged_rows().into_iter();
        let row = rows.find(|row| staged.number_of(row) == Some(id))?;
        let name = self.name_of(&row);
        let result = self.revert_rows(&[row]);
        if let Some(Sheet::Discard { error }) = &mut self.commits.sheet {
            *error = result.as_ref().err().cloned();
        }
        Some(match result {
            Ok(()) => format!("Reverted {name}"),
            Err(why) => why,
        })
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
        if self.commits.flow.edited() {
            self.forget_problem();
        }
    }

    /// The rows with staged edits, those the page shown lacks first, as many as are listed.
    fn listed_rows(&self) -> Vec<Item> {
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
                Item {
                    id: staged.number_of(&row).unwrap_or_default(),
                    name: self.name_of(&row),
                    place: (!is_here).then_some("Not on this page"),
                    what,
                }
            })
            .collect()
    }

    /// Whether the last commit failed on the row `i` of the page.
    pub fn is_failed_row(&self, i: usize) -> bool {
        let row = self.commits.problem.row.as_ref();
        row.is_some_and(|row| self.edits.is_at(row, i))
    }

    /// Whether the last commit failed on the cell at row `i` and column `column` of the page.
    pub fn is_failed_cell(&self, i: usize, column: usize) -> bool {
        self.is_failed_row(i)
            && self
                .grid
                .shown_columns()
                .get(column)
                .is_some_and(|column| self.commits.problem.columns.contains(&column.name))
    }

    /// Where the page shown has the row the last commit failed on.
    fn failed_place(&self) -> Option<usize> {
        self.edits.place_of(self.commits.problem.row.as_ref()?)
    }

    /// The cell of the page shown the last commit failed on, or the first of its row when the server did
    /// not say which.
    fn failed_cell(&self) -> Option<CellAt> {
        let row = self.failed_place()?;
        let column = (0..self.grid.shown_columns().len()).find(|&column| self.is_failed_cell(row, column));
        Some(CellAt::new(row, column.unwrap_or(0)))
    }
}
