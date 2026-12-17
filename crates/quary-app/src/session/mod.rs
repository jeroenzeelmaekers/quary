//! A workspace's sessions, kept open between runs: one for metadata and one for each tab that
//! runs SQL. Each has a worker thread that takes its jobs in order and posts what comes back to
//! the window; a driver that answers at once, or a workspace with no window, runs them in place.

mod machine;
mod runner;

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use quary_core::driver::{Event, ServerInfo};
use quary_core::error::DbError;
use quary_core::object::DbObject;
use quary_core::session::{Health, Stop};
use rune::AppHandle;

use crate::source::Source;
use crate::state::AppState;
use crate::workspace::{TabId, WorkspaceId};

pub use runner::{Job, RunJob};

use runner::Runner;

/// What a session sends back to its workspace.
#[derive(Debug)]
pub enum Report {
    Health(Health),
    Opened(Result<(ServerInfo, Vec<DbObject>), DbError>),
    Run { tab: TabId, job: u64, update: RunUpdate },
}

#[derive(Debug)]
pub enum RunUpdate {
    Event(Event),
    /// The run returned: the only end of a run, whatever events came before.
    Ended(Result<(), DbError>),
}

/// Where a session's reports go.
pub type Deliver = Arc<dyn Fn(Report) + Send + Sync>;

pub struct Sessions {
    source: Source,
    mode: Mode,
    metadata: Option<Lane>,
    tabs: HashMap<TabId, Lane>,
}

enum Mode {
    Workers(Deliver),
    /// Jobs run in place, and their reports wait here for [`Sessions::drain`].
    InPlace(Arc<Mutex<Vec<Report>>>),
}

/// One session and the run it was last given, which closing it stops.
struct Lane {
    kind: LaneKind,
    current: Option<Arc<Stop>>,
}

enum LaneKind {
    Worker(Sender<Job>),
    InPlace(Box<Runner>),
}

impl Drop for Lane {
    fn drop(&mut self) {
        if let Some(stop) = &self.current {
            stop.request();
        }
    }
}

impl Sessions {
    /// Sessions for `source` that post to the workspace `id` through `handle`.
    pub fn new(source: Source, handle: Option<AppHandle<AppState>>, id: WorkspaceId) -> Sessions {
        match handle {
            Some(handle) if !source.driver.is_immediate() => {
                let deliver: Deliver = Arc::new(move |report| {
                    handle.update(move |s, _| {
                        if let Some(workspace) = s.workspace_mut(id) {
                            workspace.receive(report);
                        }
                    })
                });
                Sessions::with_mode(source, Mode::Workers(deliver))
            }
            _ => Sessions::with_mode(source, Mode::InPlace(Arc::default())),
        }
    }

    /// Sessions whose workers hand every report to `deliver`.
    #[cfg(test)]
    pub fn with_workers(source: Source, deliver: Deliver) -> Sessions {
        Sessions::with_mode(source, Mode::Workers(deliver))
    }

    fn with_mode(source: Source, mode: Mode) -> Sessions {
        Sessions {
            source,
            mode,
            metadata: None,
            tabs: HashMap::new(),
        }
    }

    /// Reads the server's description and its objects on the metadata session.
    pub fn open(&mut self) -> std::io::Result<()> {
        let lane = match self.metadata.take() {
            Some(lane) => lane,
            None => self.lane("quary.session.metadata")?,
        };
        let submitted = submit(self.metadata.insert(lane), Job::Open);
        if submitted.is_err() {
            self.metadata = None;
        }
        submitted
    }

    /// Runs on the tab's own session, opening it for the tab's first run.
    pub fn run(&mut self, run: RunJob) -> std::io::Result<()> {
        let tab = run.tab;
        let lane = match self.tabs.remove(&tab) {
            Some(lane) => lane,
            None => self.lane("quary.session.tab")?,
        };
        let lane = self.tabs.entry(tab).or_insert(lane);
        lane.current = Some(run.stop.clone());
        let submitted = submit(lane, Job::Run(run));
        if submitted.is_err() {
            self.tabs.remove(&tab);
        }
        submitted
    }

    /// Stops the tab's run in flight and lets its session go, without waiting for either.
    pub fn close_tab(&mut self, tab: TabId) {
        self.tabs.remove(&tab);
    }

    /// The tabs that have a session of their own.
    #[cfg(test)]
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// The reports of the jobs that ran in place since the last drain.
    pub fn drain(&self) -> Vec<Report> {
        match &self.mode {
            Mode::Workers(_) => Vec::new(),
            Mode::InPlace(reports) => std::mem::take(&mut *reports.lock().unwrap_or_else(PoisonError::into_inner)),
        }
    }

    fn lane(&self, name: &str) -> std::io::Result<Lane> {
        let kind = match &self.mode {
            Mode::Workers(deliver) => {
                let (jobs, queue) = mpsc::channel();
                let mut runner = Runner::new(self.source.clone(), deliver.clone());
                rune::task::serve(name, queue, move |job: Job| {
                    runner.handle(&job);
                    ControlFlow::Continue(())
                })?;
                LaneKind::Worker(jobs)
            }
            Mode::InPlace(reports) => {
                let reports = reports.clone();
                let deliver: Deliver = Arc::new(move |report| {
                    reports.lock().unwrap_or_else(PoisonError::into_inner).push(report);
                });
                LaneKind::InPlace(Box::new(Runner::new(self.source.clone(), deliver)))
            }
        };
        Ok(Lane { kind, current: None })
    }
}

fn submit(lane: &mut Lane, job: Job) -> std::io::Result<()> {
    match &mut lane.kind {
        LaneKind::Worker(jobs) => jobs
            .send(job)
            .map_err(|_| std::io::Error::other("the session's worker thread stopped")),
        LaneKind::InPlace(runner) => {
            runner.handle(&job);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
