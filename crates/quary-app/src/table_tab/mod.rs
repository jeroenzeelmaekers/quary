//! The tab that pages through one table or view: no editor, a page of rows built by
//! [`TableQuery`], and a bottom bar to move between pages. Its other side shows the table's
//! [`structure`].

mod commands;
pub mod commit;
pub mod edit;
mod filter;
mod load;
pub mod scenes;
mod sort;
pub mod structure;
mod view;

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use quary_core::dialect::Dialect;
use quary_core::driver::Event;
use quary_core::error::DbError;
use quary_core::grid::{Grid, Status};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::page::{Paging, RowCount, StableOrder, query_columns, stable_order, with_stable_order};
use quary_core::query::{QueryError, Sort, TableQuery};
use quary_core::schema::TableStructure;
use quary_core::script::OnError;
use quary_core::session::Stop;
use rune::machine::{Attempt, Seq};
use rune_kit::{SelectState, TableState};

use crate::grid::GridUi;
use crate::session::{RunJob, RunUpdate, StructureJob, TabJob};
use crate::workspace::TabId;

pub use commands::{COMMANDS, REFRESH, STOP, missing};
pub use filter::commands::{APPLY_ALL, BY_NULL, CELL, COMMANDS as FILTER_COMMANDS, FILTER, checked};
pub use filter::{Conditions, Kept};
pub use sort::{COMMANDS as SORT_COMMANDS, HEADER as SORT};
pub use view::view;

use commit::Committing;
use edit::Edits;
use filter::FilterBar;
use load::{Effect, Phase};
use structure::StructurePane;

pub struct TableTab {
    pub kind: ObjectKind,
    pub object: ObjectRef,
    /// The next table opened replaces a preview tab, until it is kept.
    pub preview: bool,
    pub structure: Option<TableStructure>,
    /// The columns, filters and raw predicate of every page; its sort and page are set per page
    /// from [`TableTab::sort`] and [`TableTab::paging`].
    pub query: TableQuery,
    /// The user's sort, ahead of the order that keeps pages stable.
    pub sort: Vec<Sort>,
    /// The filters being put together; the ones applied are in [`TableTab::query`].
    pub filter: FilterBar,
    stable: StableOrder,
    pub paging: Paging,
    /// Whether the rows shown are not the ones asked for, until a page of those arrives: another filter
    /// or sort was applied. The number of the page shown then says nothing of the pages to ask for.
    is_outdated: bool,
    /// Whether the rows shown are not yet in the order of [`TableTab::sort`], so that a page that does not
    /// arrive is the sort's doing before it is the filter's.
    is_sorting: bool,
    /// Whether the last page failed on a column that is not there, so its structure may be out of date.
    misses_column: bool,
    /// The page shown.
    pub grid: Grid,
    /// How many of the table's rows come before those in [`TableTab::grid`].
    shown_from: u64,
    /// The page arriving, shown once it all has.
    incoming: Grid,
    pub table: TableState,
    pub ui: GridUi,
    edits: Edits,
    commits: Committing,
    pub page_sizes: SelectState,
    seq: Seq,
    phase: Phase,
    /// Stops the page loading, or the structure being read.
    stop: Arc<Stop>,
    /// Stops the count, which runs on a session of its own so pages never wait for it.
    count_stop: Arc<Stop>,
    counting: Option<Attempt>,
    counted: Option<u64>,
    pub count_error: Option<String>,
    /// What the server said beside the page arriving, and beside the page shown.
    arriving_notices: Notices,
    notices: Notices,
    finished: Option<Status>,
    /// How long the page shown took to arrive.
    pub took: Option<Duration>,
    /// The tab's other side, which shows how the table is built.
    pane: StructurePane,
    dialect: &'static dyn Dialect,
}

/// The first of what a server says beside a page, and how much more it said: a function in a condition
/// can say something for every row.
#[derive(Debug, Default)]
struct Notices {
    first: Option<String>,
    more: usize,
}

impl Notices {
    fn add(&mut self, notice: String) {
        match self.first {
            Some(_) => self.more += 1,
            None => self.first = Some(notice),
        }
    }
}

/// The key of the grid's table, which holds the keyboard focus.
pub const GRID: &str = "page-rows";

fn table_state() -> TableState {
    TableState::new().key(GRID)
}

impl TableTab {
    pub fn new(kind: ObjectKind, object: ObjectRef, dialect: &'static dyn Dialect, page_size: u64) -> TableTab {
        TableTab {
            kind,
            query: TableQuery::new(object.clone(), Vec::new()),
            object,
            preview: false,
            structure: None,
            sort: Vec::new(),
            filter: FilterBar::default(),
            stable: StableOrder::default(),
            paging: Paging::new(page_size),
            is_outdated: false,
            is_sorting: false,
            misses_column: false,
            grid: Grid::default(),
            shown_from: 0,
            incoming: Grid::default(),
            table: table_state(),
            ui: GridUi::default(),
            edits: Edits::default(),
            commits: Committing::default(),
            page_sizes: SelectState::default(),
            seq: Seq::default(),
            phase: Phase::Idle,
            stop: Arc::default(),
            count_stop: Arc::default(),
            counting: None,
            counted: None,
            count_error: None,
            arriving_notices: Notices::default(),
            notices: Notices::default(),
            finished: None,
            took: None,
            pane: StructurePane::default(),
            dialect,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.phase.is_loading()
    }

    /// The page loading, counted from 0, while one is.
    pub fn loading_page(&self) -> Option<u64> {
        self.phase.fetching().map(|(_, page)| page)
    }

    /// Whether the page loading has other rows than the one shown, and is not that one read again.
    fn is_leaving_page(&self) -> bool {
        self.loading_page()
            .is_some_and(|page| self.is_outdated || self.paging.offset_of(page) != self.shown_from)
    }

    pub fn is_counting(&self) -> bool {
        self.counting.is_some()
    }

    /// Whether every row has one place in the order the pages are read in. Without one, a page
    /// may repeat a row of another and miss one; see [`quary_core::query::page`].
    pub fn order_is_stable(&self) -> bool {
        self.structure.is_none() || self.stable.total
    }

    /// Why the last load failed, while it waits for Retry.
    pub fn error(&self) -> Option<&str> {
        self.phase.error()
    }

    /// What the server said beside a page the user filtered or sorted, such as the demo's that it did
    /// neither.
    pub fn notice(&self) -> Option<String> {
        let asked = self.is_filtered() || !self.sort.is_empty();
        let first = self.notices.first.as_ref().filter(|_| asked)?;
        Some(match self.notices.more {
            0 => first.clone(),
            more => format!("{first} (and {more} more)"),
        })
    }

    /// Whether a page has been shown, so moving to another makes sense.
    pub fn has_page(&self) -> bool {
        self.structure.is_some()
    }

    /// Whether the grid is on screen, and not a message in its place.
    pub fn shows_rows(&self) -> bool {
        (self.error().is_none() || self.filter_error().is_some())
            && !self.grid.columns.is_empty()
            && (!self.grid.is_empty() || self.is_loading())
    }

    pub fn can_go_next(&self) -> bool {
        self.has_page() && !self.is_outdated && self.paging.has_next()
    }

    pub fn can_go_previous(&self) -> bool {
        self.has_page() && !self.is_outdated && self.paging.has_previous()
    }

    /// Reads the table's structure, then its first page.
    pub fn open(&mut self, tab: TabId) -> Vec<TabJob> {
        self.step(tab, load::Event::Open)
    }

    /// Loads page `page`, counted from 0, in place of the one shown.
    pub fn go(&mut self, tab: TabId, page: u64) -> Vec<TabJob> {
        self.step(tab, load::Event::Go { page })
    }

    /// Loads the first page of other rows than the ones shown.
    fn start_over(&mut self, tab: TabId) -> Vec<TabJob> {
        if !self.has_page() {
            return Vec::new();
        }
        self.is_outdated = true;
        self.go(tab, 0)
    }

    /// The page to load again or to write as SQL: the one shown, or the first while the rows shown are
    /// not the ones asked for.
    fn page_asked_for(&self) -> u64 {
        if self.is_outdated { 0 } else { self.paging.page }
    }

    /// Shows the next page, and keeps a preview tab open since it is in use.
    pub fn next(&mut self, tab: TabId) -> Vec<TabJob> {
        if !self.can_go_next() {
            return Vec::new();
        }
        self.preview = false;
        self.go(tab, self.paging.page + 1)
    }

    /// Shows the previous page, and keeps a preview tab open since it is in use.
    pub fn previous(&mut self, tab: TabId) -> Vec<TabJob> {
        if !self.can_go_previous() {
            return Vec::new();
        }
        self.preview = false;
        self.go(tab, self.paging.page - 1)
    }

    /// Asks again for what failed, and reads the structure first when a column was missing: the filter,
    /// the sort and the page stay.
    pub fn retry(&mut self, tab: TabId) -> Vec<TabJob> {
        let event = if self.misses_column {
            load::Event::Reread
        } else {
            load::Event::Retry
        };
        self.step(tab, event)
    }

    /// Loads the page shown again with the labels of its enums, and counts again a count that was asked
    /// for, since the rows may have changed.
    pub fn refresh(&mut self, tab: TabId) -> Vec<TabJob> {
        if self.error().is_some() {
            return self.retry(tab);
        }
        if self.structure.is_none() {
            return match self.phase {
                Phase::Idle => self.open(tab),
                _ => self.retry(tab),
            };
        }
        let recount = self.counted.is_some() || self.counting.is_some();
        let mut jobs = self.go(tab, self.page_asked_for());
        jobs.extend(self.labels_asked(tab));
        if recount && let Some(job) = self.count(tab) {
            jobs.push(job);
        }
        jobs
    }

    /// Stops the page or the structure loading, leaving what was shown until Retry.
    pub fn stop_loading(&mut self) {
        self.restart();
        load::step(&mut self.seq, &mut self.phase, load::Event::Stop);
        self.leave_covered_page();
    }

    /// Changes the rows per page, keeping the first row shown on screen, and keeps a preview tab
    /// open since it is in use.
    pub fn set_page_size(&mut self, tab: TabId, size: u64) -> Vec<TabJob> {
        if size == self.paging.size {
            return Vec::new();
        }
        self.preview = false;
        self.paging = self.paging.resized(size);
        if self.has_page() {
            self.go(tab, self.page_asked_for())
        } else {
            Vec::new()
        }
    }

    /// Asks the server how many rows the table holds, in place of a count in flight.
    pub fn count(&mut self, tab: TabId) -> Option<TabJob> {
        if !self.has_page() {
            return None;
        }
        self.stop_count();
        let sql = match self.query.count_sql(self.dialect) {
            Ok(sql) => sql,
            Err(err) => {
                self.count_error = Some(err.to_string());
                return None;
            }
        };
        let attempt = self.seq.next();
        self.counting = Some(attempt);
        self.counted = None;
        self.count_error = None;
        Some(TabJob::Count(one_statement(
            tab,
            u64::from(attempt.0),
            sql,
            self.count_stop.clone(),
            Some(1),
        )))
    }

    /// Stops the count in flight, leaving the estimate shown.
    pub fn stop_count(&mut self) {
        if self.counting.take().is_some() {
            self.count_stop.request();
            self.count_stop = Arc::default();
        }
    }

    /// The SQL that loads page `page`, with what addresses its rows.
    fn page_sql(&self, page: u64) -> Result<String, QueryError> {
        self.page_query(page).to_sql(self.dialect)
    }

    fn page_query(&self, page: u64) -> TableQuery {
        TableQuery {
            sort: with_stable_order(&self.sort, &self.stable.sort),
            tiebreak: self.stable.tiebreak,
            limit: Some(self.paging.size),
            offset: self.paging.offset_of(page),
            ..self.query.clone()
        }
    }

    /// The SQL of the page shown, once the structure is known, or of the one that did not arrive after
    /// another filter or sort was applied, without the columns the table does not have itself.
    pub fn sql(&self) -> Option<String> {
        self.structure.as_ref()?;
        let page = self.page_query(self.page_asked_for());
        TableQuery { identity: None, ..page }.to_sql(self.dialect).ok()
    }

    /// Takes the structure read as `job`, and asks for the first page.
    pub fn described(&mut self, tab: TabId, job: u64, result: Result<TableStructure, DbError>) -> Vec<TabJob> {
        if self.labels_read(job, result.as_ref().ok()) {
            return Vec::new();
        }
        let Some(attempt) = self.phase.describing().filter(|a| u64::from(a.0) == job) else {
            return Vec::new();
        };
        let error = match result {
            Ok(structure) => {
                self.kind = structure.kind.unwrap_or(self.kind);
                self.query.columns = query_columns(&structure);
                self.stable = stable_order(&structure, self.kind, self.dialect);
                self.prepare_edits(&structure);
                self.structure = Some(structure);
                self.paging.count = self.count_before_reading();
                None
            }
            Err(err) => Some(err.message),
        };
        self.step(tab, load::Event::Described { attempt, error })
    }

    /// Takes what a page or a count sent back.
    pub fn apply(&mut self, tab: TabId, job: u64, update: RunUpdate) -> Vec<TabJob> {
        match self.phase.fetching() {
            Some((attempt, page)) if u64::from(attempt.0) == job => self.fetched(tab, attempt, page, update),
            _ => {
                if self.counting.is_some_and(|a| u64::from(a.0) == job) {
                    self.counted(update);
                }
                Vec::new()
            }
        }
    }

    fn fetched(&mut self, tab: TabId, attempt: Attempt, page: u64, update: RunUpdate) -> Vec<TabJob> {
        match update {
            RunUpdate::Event(Event::Begin(columns)) => self.incoming.begin(columns),
            RunUpdate::Event(Event::Rows(rows)) => self.incoming.push(rows),
            RunUpdate::Event(Event::Notice(notice)) => self.arriving_notices.add(notice),
            RunUpdate::Event(Event::Statement(_) | Event::Transaction(_))
            | RunUpdate::Lost(_)
            | RunUpdate::Definition(_) => {}
            RunUpdate::Event(Event::Finished(finish)) => self.finished = Some(finish.into()),
            RunUpdate::Event(Event::Failed(err)) | RunUpdate::Ended(Err(err)) => {
                self.incoming = Grid::default();
                self.finished = None;
                self.misses_column = err.is_missing_column();
                return self.step(
                    tab,
                    load::Event::Fetched {
                        attempt,
                        error: Some(explained(err)),
                    },
                );
            }
            RunUpdate::Ended(Ok(())) => {
                let mut grid = std::mem::take(&mut self.incoming);
                self.locate_rows(&mut grid);
                keep_widths(&self.grid, &mut grid);
                if let Some(structure) = &self.structure {
                    grid.fit_keys(|name| structure.keys_of(name));
                }
                grid.status = self.finished.take().unwrap_or(Status::Done(Duration::ZERO));
                self.took = match grid.status {
                    Status::Done(took) | Status::Capped(took) => Some(took),
                    _ => None,
                };
                self.paging.arrived(page, grid.len() as u64);
                let is_shifted = self.end_with_new_rows(&mut grid);
                let from = self.paging.offset_of(page);
                if from == self.shown_from && !is_shifted {
                    self.keep_selection(&grid);
                } else {
                    self.commits.follows = false;
                    self.ui.clear();
                }
                self.shown_from = from;
                self.notices = std::mem::take(&mut self.arriving_notices);
                self.is_outdated = false;
                self.is_sorting = false;
                self.grid = grid;
                self.mark_edits();
                self.follow_edit();
                let mut jobs = self.step(tab, load::Event::Fetched { attempt, error: None });
                if (self.paging.wants_count() || self.wants_filtered_count())
                    && self.counting.is_none()
                    && let Some(job) = self.count(tab)
                {
                    jobs.push(job);
                }
                return jobs;
            }
        }
        Vec::new()
    }

    /// Where the columns of the primary key are in `grid`; none when it has no key or lacks a
    /// column of it.
    fn key_columns(&self, grid: &Grid) -> Vec<usize> {
        let key = self.structure.as_ref().and_then(|t| t.primary_key.as_ref());
        key.and_then(|key| {
            key.columns
                .iter()
                .map(|name| grid.columns.iter().position(|c| c.name == *name))
                .collect()
        })
        .unwrap_or_default()
    }

    fn counted(&mut self, update: RunUpdate) {
        match update {
            RunUpdate::Event(Event::Rows(rows)) => {
                self.counted = rows
                    .first()
                    .and_then(|row| row.first())
                    .and_then(|value| value.as_deref())
                    .and_then(|value| value.parse().ok());
            }
            RunUpdate::Event(Event::Failed(err)) | RunUpdate::Ended(Err(err)) => {
                self.counting = None;
                self.count_error = Some(explained(err));
            }
            RunUpdate::Event(_) | RunUpdate::Lost(_) | RunUpdate::Definition(_) => {}
            RunUpdate::Ended(Ok(())) => {
                self.counting = None;
                match self.counted {
                    Some(total) => self.paging.count = RowCount::Exact(total),
                    None => self.count_error = Some("the server sent no count".to_owned()),
                }
            }
        }
    }

    /// Shows that the thread a job needed could not be started.
    pub fn worker_failed(&mut self, err: impl std::fmt::Display) {
        self.end(format!("could not start a worker thread: {err}"));
    }

    /// The sessions its jobs were on ended: what was loading waits for Retry.
    pub fn disconnected(&mut self) {
        self.end("the connection was closed before the rows arrived".to_owned());
        self.structure_failed("the connection was closed before the structure arrived".to_owned());
    }

    fn end(&mut self, error: String) {
        self.stop.request();
        self.stop_count();
        let error = Some(error);
        if let Some(attempt) = self.phase.describing() {
            load::step(
                &mut self.seq,
                &mut self.phase,
                load::Event::Described { attempt, error },
            );
        } else if let Some((attempt, _)) = self.phase.fetching() {
            load::step(&mut self.seq, &mut self.phase, load::Event::Fetched { attempt, error });
        }
        self.leave_covered_page();
    }

    /// A failure covers the page shown, so the context menu over it and the editor in it close with
    /// it. One of a filter shows under the open bar and leaves the rows in sight.
    fn leave_covered_page(&mut self) {
        if self.error().is_some() && !self.shows_rows() {
            self.ui.forget_menu();
            self.page_failed();
        }
    }

    fn step(&mut self, tab: TabId, event: load::Event) -> Vec<TabJob> {
        let mut jobs = Vec::new();
        for effect in load::step(&mut self.seq, &mut self.phase, event) {
            match effect {
                Effect::Cancel => {}
                Effect::Describe { attempt } => {
                    self.restart();
                    jobs.push(TabJob::Structure(StructureJob {
                        tab,
                        job: u64::from(attempt.0),
                        table: self.object.clone(),
                        stop: self.stop.clone(),
                    }));
                }
                Effect::Fetch { attempt, page } => {
                    self.restart();
                    self.page_asked();
                    match self.page_sql(page) {
                        Ok(sql) => jobs.push(TabJob::Run(one_statement(
                            tab,
                            u64::from(attempt.0),
                            sql,
                            self.stop.clone(),
                            usize::try_from(self.paging.size).ok(),
                        ))),
                        Err(err) => {
                            self.misses_column = matches!(err, QueryError::UnknownColumn(_));
                            let error = Some(err.to_string());
                            jobs.extend(self.step(tab, load::Event::Fetched { attempt, error }));
                        }
                    }
                }
            }
        }
        self.leave_covered_page();
        jobs
    }

    /// Stops the page or structure in flight and starts afresh; a count goes on.
    fn restart(&mut self) {
        self.stop.request();
        self.stop = Arc::default();
        self.incoming = Grid::default();
        self.arriving_notices = Notices::default();
        self.finished = None;
        self.misses_column = false;
    }
}

/// What a page or a count failed with. Reading changes data when a view or a condition calls a function
/// that does, which a page does not let it.
fn explained(err: DbError) -> String {
    if err.is_read_only_refusal() {
        format!(
            "{}. Quary reads the pages of a table without letting them change data; Open SQL in Query Tab runs \
             the same query without that limit.",
            err.message
        )
    } else {
        err.message
    }
}

/// A job that runs `sql` as the one statement it is, without letting it change data: a filter may
/// hold SQL of the user's own.
fn one_statement(tab: TabId, job: u64, sql: String, stop: Arc<Stop>, row_cap: Option<usize>) -> RunJob {
    RunJob {
        tab,
        job,
        statements: std::iter::once(0..sql.len()).collect(),
        sql,
        on_error: OnError::Stop,
        stop,
        row_cap,
        heard: None,
        guard: None,
        read_only: true,
    }
}

/// Keeps the widths the columns had on the page before, so paging does not make them jump.
fn keep_widths(before: &Grid, after: &mut Grid) {
    for column in &mut after.columns {
        if let Some(old) = before.columns.iter().find(|c| c.name == column.name) {
            column.width = old.width;
        }
    }
}
