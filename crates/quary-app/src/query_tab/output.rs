//! What a query tab's runs leave under the editor: a result set for each statement that returned
//! rows, and the messages of the last run, one per statement with how it ended and what the
//! server said while it ran.

use std::ops::Range;
use std::time::{Duration, Instant};

use quary_core::connection::Timestamp;
use quary_core::driver::Finish;
use quary_core::error::DbError;
use quary_core::grid::{Column, Grid, Row, SortDir, Status};
use quary_core::history::Entry;
use quary_core::script::error_offset;
use rune_kit::TableState;

use crate::grid::GridUi;

/// One statement of the last run.
#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    /// Its bytes in the SQL the run sent.
    pub range: Range<usize>,
    /// Whether it inserts, updates, deletes or merges rows, so its count reads as rows affected.
    pub modifies_data: bool,
    pub outcome: Outcome,
    /// What the server said while it ran, notices and warnings.
    pub notices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Waiting,
    Running,
    /// It returned rows: all of them, or as many as the row cap let through.
    Rows {
        rows: usize,
        capped: bool,
        took: Duration,
    },
    /// It changed this many rows.
    Affected(u64, Duration),
    /// It ran and has nothing to count, as DDL does.
    Ok(Duration),
    /// A `COMMIT` of a failed transaction: the server rolled the transaction back.
    RolledBack(Duration),
    Failed(Failure),
    Cancelled,
    /// It never ran: a statement before it failed, or the run was stopped.
    Skipped,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub error: DbError,
    /// The byte of the SQL the run sent that the server pointed at.
    pub at: Option<usize>,
}

/// A statement that was not sent, with why as its outcome. The run before it stays as it was.
pub struct Refusal {
    /// Its place in the SQL that was to run.
    pub index: usize,
    pub sql: String,
    /// Where it starts in the editor.
    start: usize,
    pub statement: Statement,
}

impl Refusal {
    /// Its bytes in `editor`, and the byte to mend, while `editor` still holds it.
    fn mark(&self, editor: &str) -> Option<(Range<usize>, Option<usize>)> {
        let range = self.start..self.start + self.sql.len();
        let at = match &self.statement.outcome {
            Outcome::Failed(failure) => failure.at.map(|at| self.start + at),
            _ => None,
        };
        (editor.get(range.clone())? == self.sql).then_some((range, at))
    }
}

/// The rows one statement returned, in a result tab of its own.
pub struct ResultSet {
    pub id: u64,
    pub title: String,
    pub grid: Grid,
    pub table: TableState,
    pub ui: GridUi,
    /// Kept when the next run starts.
    pub pinned: bool,
    /// The statement of the last run it came from; `None` for one pinned in an earlier run.
    statement: Option<usize>,
}

fn waiting((range, modifies_data): (Range<usize>, bool)) -> Statement {
    Statement {
        range,
        modifies_data,
        outcome: Outcome::Waiting,
        notices: Vec::new(),
    }
}

fn table_key(id: u64) -> String {
    format!("results-{id}")
}

impl ResultSet {
    /// The key of its grid's table, which holds the keyboard focus.
    pub fn table_key(&self) -> String {
        table_key(self.id)
    }

    /// Orders the rows by `column`, and drops the selection made on the order before.
    pub fn sort(&mut self, column: &str, dir: SortDir) {
        sort_grid(&mut self.grid, column, dir);
        self.ui.clear();
    }
}

/// What the area under the editor shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shown {
    /// Nothing has run yet, or the run has not returned anything to show.
    #[default]
    Nothing,
    Result(u64),
    Messages,
}

/// The statement in flight, from its first start.
#[derive(Clone, Copy)]
struct Started {
    index: usize,
    at: Timestamp,
    clock: Instant,
}

#[derive(Default)]
pub struct Output {
    /// The SQL the last run sent.
    sent: String,
    /// Where [`Self::sent`] starts in the editor.
    base: usize,
    pub statements: Vec<Statement>,
    /// What was refused since the last run started.
    pub refused: Option<Refusal>,
    pub sets: Vec<ResultSet>,
    shown: Shown,
    current: Option<usize>,
    next_id: u64,
    started: Option<Started>,
    /// The statements that ran since [`Self::take_ran`] last took them.
    ran: Vec<Entry>,
}

impl Output {
    /// A run of `sent`, taken from the editor at byte `base`, starts with `statements`: the
    /// bytes of each and whether it modifies data. Pinned result sets stay and the rest go.
    pub fn start(&mut self, sent: String, base: usize, statements: Vec<(Range<usize>, bool)>) {
        self.sets.retain(|set| set.pinned);
        for set in &mut self.sets {
            set.statement = None;
        }
        self.refused = None;
        self.sent = sent;
        self.base = base;
        self.statements = statements.into_iter().map(waiting).collect();
        self.current = None;
        self.started = None;
        self.show(Shown::Nothing);
    }

    /// The statement at `index` of the SQL that was to run, which is `sql` and starts at byte `start`
    /// of the editor, is not sent because of `failure`, whose place is a byte of `sql`.
    pub fn refuse(&mut self, index: usize, sql: &str, start: usize, failure: Failure) {
        self.refused = Some(Refusal {
            index,
            sql: sql.to_owned(),
            start,
            statement: Statement {
                range: 0..sql.len(),
                modifies_data: false,
                outcome: Outcome::Failed(failure),
                notices: Vec::new(),
            },
        });
        self.show(Shown::Messages);
    }

    /// The SQL the last run sent.
    pub fn sent(&self) -> &str {
        &self.sent
    }

    /// The session reads the SQL otherwise than it was cut, so what has not run yet is at the places in
    /// `statements`, which lists all of the run's.
    pub fn recut(&mut self, statements: Vec<(Range<usize>, bool)>) {
        let started = self.current.map_or(0, |current| current + 1);
        self.statements.truncate(started);
        self.statements
            .extend(statements.into_iter().skip(started).map(waiting));
    }

    /// The statement at `index` starts; one sent again, after its connection dropped, starts over.
    pub fn statement(&mut self, index: usize) {
        if index >= self.statements.len() {
            return;
        }
        self.current = Some(index);
        if self.started.is_none_or(|started| started.index != index) {
            self.started = Some(Started {
                index,
                at: Timestamp::now(),
                clock: Instant::now(),
            });
        }
        self.sets.retain(|set| set.statement != Some(index));
        if let Some(statement) = self.statements.get_mut(index) {
            statement.outcome = Outcome::Running;
            statement.notices.clear();
        }
        if matches!(self.shown, Shown::Result(id) if self.set(id).is_none()) {
            self.shown = Shown::Nothing;
        }
    }

    /// The statement events belong to: the one started last, or the first when none was.
    fn current(&self) -> Option<usize> {
        self.current.or_else(|| (!self.statements.is_empty()).then_some(0))
    }

    fn current_mut(&mut self) -> Option<&mut Statement> {
        let index = self.current()?;
        self.statements.get_mut(index)
    }

    pub fn begin(&mut self, columns: Vec<Column>) {
        let statement = self.current();
        let id = self.next_id;
        self.next_id += 1;
        let count = self.sets.iter().filter(|set| set.statement.is_some()).count();
        let mut grid = Grid::default();
        grid.begin(columns);
        self.sets.push(ResultSet {
            id,
            title: format!("Result {}", count + 1),
            grid,
            table: TableState::new().key(table_key(id)),
            ui: GridUi::default(),
            pinned: false,
            statement,
        });
        if self.shown == Shown::Nothing {
            self.shown = Shown::Result(id);
        }
        if let Some(statement) = self.current_mut() {
            statement.outcome = Outcome::Running;
        }
    }

    /// The result set the statement in flight is filling.
    fn loading_mut(&mut self) -> Option<&mut ResultSet> {
        let statement = self.current();
        self.sets
            .iter_mut()
            .rev()
            .find(|set| set.statement == statement && set.grid.status == Status::Loading)
    }

    pub fn rows(&mut self, rows: Vec<Row>) {
        if let Some(set) = self.loading_mut() {
            set.grid.push(rows);
        }
    }

    pub fn notice(&mut self, notice: String) {
        if let Some(statement) = self.current_mut() {
            statement.notices.push(notice);
        }
    }

    /// The statement in flight finished as `finish`. A sort chosen while its rows were still
    /// arriving is applied again now that they all have.
    pub fn finished(&mut self, finish: Finish) {
        let mut rows = None;
        if let Some(set) = self.loading_mut() {
            set.grid.status = finish.clone().into();
            if let Some((column, dir)) = set.table.sort().map(|(c, d)| (c.to_owned(), d)) {
                set.sort(&column, crate::query_tab::sort_dir(dir));
            }
            rows = Some(set.grid.len());
        }
        let Some(statement) = self.current_mut() else { return };
        statement.outcome = match (finish, rows) {
            (Finish::Cancelled, _) => Outcome::Cancelled,
            (Finish::RolledBack(took), _) => Outcome::RolledBack(took),
            (Finish::Done(took), Some(rows)) => Outcome::Rows {
                rows,
                capped: false,
                took,
            },
            (Finish::Capped(took), Some(rows)) => Outcome::Rows {
                rows,
                capped: true,
                took,
            },
            (Finish::Changed(n, took), _) if statement.modifies_data => Outcome::Affected(n, took),
            (Finish::Done(took) | Finish::Capped(took) | Finish::Changed(_, took), _) => Outcome::Ok(took),
        };
        self.note_ran();
    }

    /// The statement in flight failed with `error`.
    pub fn failed(&mut self, error: DbError) {
        if let Some(set) = self.loading_mut() {
            set.grid.status = Status::Failed(error.message.clone());
        }
        let Some(index) = self.current() else { return };
        let at = self
            .statements
            .get(index)
            .and_then(|statement| self.sent.get(statement.range.clone()))
            .and_then(|text| error_offset(text, &error))
            .zip(self.statements.get(index))
            .map(|(offset, statement)| statement.range.start + offset);
        if let Some(statement) = self.statements.get_mut(index) {
            statement.outcome = Outcome::Failed(Failure { error, at });
        }
        self.note_ran();
    }

    /// The run returned: `Err` when it could not go on, such as when its connection was lost.
    /// The statements it never reached are skipped. A run that failed shows its messages, and
    /// one that returned no rows shows what each statement did.
    pub fn ended(&mut self, result: Result<(), DbError>) {
        if let Err(error) = result {
            if self.current.is_none() {
                self.current = self.statements.iter().position(|s| s.outcome == Outcome::Waiting);
            }
            self.failed(error);
        }
        self.settle(Outcome::Cancelled);
        if self.failures().next().is_some() {
            self.show(Shown::Messages);
        } else if self.shown == Shown::Nothing {
            let first = self.sets.iter().find(|set| set.statement.is_some());
            self.shown = first.map_or(Shown::Messages, |set| Shown::Result(set.id));
        }
    }

    /// The run was stopped: what was loading keeps its rows.
    pub fn cancel(&mut self) {
        for set in &mut self.sets {
            if set.grid.status == Status::Loading {
                set.grid.status = Status::Cancelled;
            }
        }
        self.settle(Outcome::Cancelled);
    }

    fn settle(&mut self, running: Outcome) {
        for statement in &mut self.statements {
            match statement.outcome {
                Outcome::Waiting => statement.outcome = Outcome::Skipped,
                Outcome::Running => statement.outcome = running.clone(),
                _ => {}
            }
        }
        self.note_ran();
    }

    /// Notes the statement in flight for the history, now that its outcome is known.
    fn note_ran(&mut self) {
        let Some(started) = self.started.take() else { return };
        let Some(statement) = self.statements.get(started.index) else {
            return;
        };
        let elapsed = started.clock.elapsed();
        let (took, rows) = match &statement.outcome {
            Outcome::Rows { rows, took, .. } => (*took, Some(*rows as u64)),
            Outcome::Affected(rows, took) => (*took, Some(*rows)),
            Outcome::Ok(took) | Outcome::RolledBack(took) => (*took, None),
            _ => (elapsed, None),
        };
        let failed = match &statement.outcome {
            Outcome::Failed(failure) => Some(&failure.error),
            _ => None,
        };
        let entry = Entry {
            took_ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
            rows,
            error: failed.map(|error| error.message.clone()),
            internal: failed.and_then(|error| Some(error.internal.as_ref()?.query.clone())),
            cancelled: statement.outcome == Outcome::Cancelled,
            rolled_back: matches!(statement.outcome, Outcome::RolledBack(_)),
            capped: matches!(statement.outcome, Outcome::Rows { capped: true, .. }),
            ..Entry::new(started.at, self.text(started.index))
        };
        self.ran.push(entry);
    }

    /// The statements that ended since the last call, for the history.
    pub fn take_ran(&mut self) -> Vec<Entry> {
        std::mem::take(&mut self.ran)
    }

    pub fn has_failure(&self) -> bool {
        self.first_failure().is_some()
    }

    /// Why a statement was refused, else the first failure of the last run.
    pub fn first_failure(&self) -> Option<&Failure> {
        match self.refused.as_ref().map(|refused| &refused.statement.outcome) {
            Some(Outcome::Failed(failure)) => Some(failure),
            _ => self.failures().next().map(|(_, failure)| failure),
        }
    }

    /// Whether `editor` still holds the statement that was refused.
    pub fn is_refusal_marked(&self, editor: &str) -> bool {
        self.refused
            .as_ref()
            .is_some_and(|refused| refused.mark(editor).is_some())
    }

    pub fn failures(&self) -> impl Iterator<Item = (usize, &Failure)> {
        self.statements
            .iter()
            .enumerate()
            .filter_map(|(index, statement)| match &statement.outcome {
                Outcome::Failed(failure) => Some((index, failure)),
                _ => None,
            })
    }

    pub fn shown(&self) -> Shown {
        self.shown
    }

    /// Shows `shown`. A result set that leaves the screen loses its open context menu.
    pub fn show(&mut self, shown: Shown) {
        if shown != self.shown
            && let Some(set) = self.shown_set_mut()
        {
            set.ui.forget_menu();
        }
        self.shown = shown;
    }

    pub fn set(&self, id: u64) -> Option<&ResultSet> {
        self.sets.iter().find(|set| set.id == id)
    }

    pub fn set_mut(&mut self, id: u64) -> Option<&mut ResultSet> {
        self.sets.iter_mut().find(|set| set.id == id)
    }

    /// The result set on screen, if one is.
    pub fn shown_set(&self) -> Option<&ResultSet> {
        match self.shown {
            Shown::Result(id) => self.set(id),
            _ => None,
        }
    }

    pub fn shown_set_mut(&mut self) -> Option<&mut ResultSet> {
        match self.shown {
            Shown::Result(id) => self.set_mut(id),
            _ => None,
        }
    }

    /// Whether the last run ran anything or a statement was refused, so messages can be shown.
    pub fn has_messages(&self) -> bool {
        !self.statements.is_empty() || self.refused.is_some()
    }

    /// The text of the statement at `index`, as the run sent it.
    pub fn text(&self, index: usize) -> &str {
        self.statements
            .get(index)
            .and_then(|statement| self.sent.get(statement.range.clone()))
            .unwrap_or_default()
    }

    /// The bytes of `editor` that hold the statement at `index`, while they still hold it.
    pub fn editor_range(&self, index: usize, editor: &str) -> Option<Range<usize>> {
        let statement = self.statements.get(index)?;
        let range = self.base + statement.range.start..self.base + statement.range.end;
        (editor.get(range.clone())? == self.sent.get(statement.range.clone())?).then_some(range)
    }

    /// The refused statement, else the first failed one, as bytes of `editor`, and the byte to look
    /// at in it, while the editor still holds the statement.
    pub fn error_mark(&self, editor: &str) -> Option<(Range<usize>, Option<usize>)> {
        if let Some(mark) = self.refused.as_ref().and_then(|refused| refused.mark(editor)) {
            return Some(mark);
        }
        let (index, failure) = self.failures().next()?;
        let range = self.editor_range(index, editor)?;
        Some((range, failure.at.map(|at| self.base + at)))
    }
}

/// Sorts `grid` by the column `id`, or puts it back in arrival order when it has none.
fn sort_grid(grid: &mut Grid, column: &str, dir: SortDir) {
    match grid.column_index(column) {
        Some(index) => grid.sort(index, dir),
        None => grid.unsort(),
    }
}
