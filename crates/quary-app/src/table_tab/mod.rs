//! The tab that pages through one table or view: no editor, a page of rows built by
//! [`TableQuery`], and a bottom bar to move between pages. Its other side shows the table's
//! [`structure`].

mod commands;
pub mod commit;
pub mod edit;
mod load;
pub mod scenes;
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
use quary_core::split::Flavor;
use rune::machine::{Attempt, Seq};
use rune_kit::{SelectState, TableState};

use crate::grid::GridUi;
use crate::session::{RunJob, RunUpdate, StructureJob, TabJob};
use crate::workspace::TabId;

pub use commands::{COMMANDS, REFRESH, missing};
pub use view::view;

use commit::Committing;
use edit::Edits;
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
    stable: StableOrder,
    pub paging: Paging,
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
    finished: Option<Status>,
    /// How long the page shown took to arrive.
    pub took: Option<Duration>,
    /// The tab's other side, which shows how the table is built.
    pane: StructurePane,
    dialect: &'static dyn Dialect,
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
            stable: StableOrder::default(),
            paging: Paging::new(page_size),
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

    /// Whether the page loading is another than the one shown, and not that one read again.
    fn is_leaving_page(&self) -> bool {
        self.loading_page()
            .is_some_and(|page| self.paging.offset_of(page) != self.shown_from)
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

    /// Whether a page has been shown, so moving to another makes sense.
    pub fn has_page(&self) -> bool {
        self.structure.is_some()
    }

    pub fn can_go_next(&self) -> bool {
        self.has_page() && self.paging.has_next()
    }

    pub fn can_go_previous(&self) -> bool {
        self.has_page() && self.paging.has_previous()
    }

    /// Writes its queries in `dialect` from now on: which server a connection reached is known only
    /// after a tab can be open.
    pub fn speak(&mut self, dialect: &'static dyn Dialect) {
        self.dialect = dialect;
    }

    /// Reads the table's structure, then its first page.
    pub fn open(&mut self, tab: TabId) -> Vec<TabJob> {
        self.step(tab, load::Event::Open)
    }

    /// Loads page `page`, counted from 0, in place of the one shown.
    pub fn go(&mut self, tab: TabId, page: u64) -> Vec<TabJob> {
        self.step(tab, load::Event::Go { page })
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

    pub fn retry(&mut self, tab: TabId) -> Vec<TabJob> {
        self.step(tab, load::Event::Retry)
    }

    /// Loads the page shown again, and counts again a count that was asked for, since the rows
    /// may have changed.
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
        let mut jobs = self.go(tab, self.paging.page);
        if recount && let Some(job) = self.count(tab) {
            jobs.push(job);
        }
        jobs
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
            self.go(tab, self.paging.page)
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
            self.dialect.flavor(),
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

    /// The SQL of the page shown, once the structure is known, without the columns the table does
    /// not have itself.
    pub fn sql(&self) -> Option<String> {
        self.structure.as_ref()?;
        let page = self.page_query(self.paging.page);
        TableQuery { identity: None, ..page }.to_sql(self.dialect).ok()
    }

    /// Takes the structure read as `job`, and asks for the first page.
    pub fn described(&mut self, tab: TabId, job: u64, result: Result<TableStructure, DbError>) -> Vec<TabJob> {
        let Some(attempt) = self.phase.describing().filter(|a| u64::from(a.0) == job) else {
            return Vec::new();
        };
        let error = match result {
            Ok(structure) => {
                self.kind = structure.kind.unwrap_or(self.kind);
                self.query.columns = query_columns(&structure);
                self.stable = stable_order(&structure, self.kind, self.dialect);
                self.prepare_edits(&structure);
                self.paging.count = structure.estimated_rows.map_or(RowCount::Unknown, RowCount::Estimate);
                self.structure = Some(structure);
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
            RunUpdate::Event(Event::Notice(_) | Event::Statement(_) | Event::Recut { .. } | Event::Transaction(_))
            | RunUpdate::Lost(_) => {}
            RunUpdate::Event(Event::Finished(finish)) => self.finished = Some(finish.into()),
            RunUpdate::Event(Event::Failed(err)) | RunUpdate::Ended(Err(err)) => {
                self.incoming = Grid::default();
                self.finished = None;
                return self.step(
                    tab,
                    load::Event::Fetched {
                        attempt,
                        error: Some(err.message),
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
                self.grid = grid;
                self.mark_edits();
                self.follow_edit();
                let mut jobs = self.step(tab, load::Event::Fetched { attempt, error: None });
                if self.paging.wants_count()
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
                self.count_error = Some(err.message);
            }
            RunUpdate::Event(_) | RunUpdate::Lost(_) => {}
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
    /// it.
    fn leave_covered_page(&mut self) {
        if self.error().is_some() {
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
                            self.dialect.flavor(),
                            self.stop.clone(),
                            usize::try_from(self.paging.size).ok(),
                        ))),
                        Err(err) => {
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
        self.finished = None;
    }
}

/// A job that runs `sql` as the one statement it is.
fn one_statement(tab: TabId, job: u64, sql: String, flavor: Flavor, stop: Arc<Stop>, row_cap: Option<usize>) -> RunJob {
    RunJob {
        tab,
        job,
        statements: std::iter::once(0..sql.len()).collect(),
        cut: None,
        sql,
        flavor,
        on_error: OnError::Stop,
        stop,
        row_cap,
        heard: None,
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
