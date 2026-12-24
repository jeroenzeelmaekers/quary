//! A workspace's sessions, kept open between runs: one for metadata and one for each tab that
//! runs SQL. Each has a worker thread that takes its jobs in order and posts what comes back to
//! the window; a driver that answers at once, or a workspace with no window, runs them in place.

mod drops;
mod machine;
mod runner;

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use quary_core::driver::{Event, ServerInfo};
use quary_core::error::DbError;
use quary_core::object::DbObject;
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure, Ticket};
use quary_core::session::{Health, Stop};
use rune::AppHandle;

use crate::grid;
use crate::source::Source;
use crate::state::AppState;
use crate::workspace::{TabId, WorkspaceId, announce_return};

pub use runner::{Describe, Job, RunJob, StructureJob, TabJob};

use drops::{Drops, Link};
use runner::Runner;

/// What a session sends back to its workspace. Health and the opening carry the
/// [`Sessions::generation`] they came from, so sessions that were replaced change nothing.
#[derive(Debug)]
pub enum Report {
    Health {
        generation: u64,
        health: Health,
    },
    /// The SSH tunnel is open, and a session connects through it.
    TunnelOpened {
        generation: u64,
    },
    Opened {
        generation: u64,
        result: Result<(ServerInfo, Vec<DbObject>), DbError>,
    },
    Run {
        tab: TabId,
        job: u64,
        update: RunUpdate,
    },
    Described {
        generation: u64,
        answer: Described,
    },
    /// A table's structure, read on a table tab's session.
    Structure {
        tab: TabId,
        job: u64,
        result: Result<TableStructure, DbError>,
    },
    /// The connection that held the tab's transaction is gone, found out between its runs.
    TransactionLost {
        tab: TabId,
    },
}

/// A piece of the catalog read on the metadata session, with the ticket it was asked for under.
#[derive(Debug)]
pub enum Described {
    Schemas(Ticket, Result<Vec<SchemaInfo>, DbError>),
    Objects(Ticket, Option<String>, Result<Vec<SchemaObject>, DbError>),
}

impl Described {
    pub fn error(&self) -> Option<&DbError> {
        match self {
            Described::Schemas(_, result) => result.as_ref().err(),
            Described::Objects(_, _, result) => result.as_ref().err(),
        }
    }
}

#[derive(Debug)]
pub enum RunUpdate {
    Event(Event),
    /// What the tab kept on its session is gone with the connection, as the end of this run says.
    /// The tab gives the number back with its next run, which shows that it has heard.
    Lost(u64),
    /// The run returned: the only end of a run, whatever events came before.
    Ended(Result<(), DbError>),
}

/// Where a session's reports go.
pub type Deliver = Arc<dyn Fn(Report) + Send + Sync>;

/// Counts every set of sessions ever made, so a generation is never given twice.
static GENERATIONS: AtomicU64 = AtomicU64::new(0);

pub struct Sessions {
    generation: u64,
    source: Source,
    mode: Mode,
    metadata: Option<Lane>,
    tabs: HashMap<TabId, Lane>,
    /// The second session a table tab counts its rows on, opened for its first count.
    counts: HashMap<TabId, Lane>,
    /// The tabs whose session in an earlier set held settings they were not told are gone.
    forgotten: HashSet<TabId>,
    drops: Drops,
}

impl Drop for Sessions {
    fn drop(&mut self) {
        self.drops.close();
    }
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
    link: Arc<Link>,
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
                    handle.update(move |s, tx| {
                        if let Some(workspace) = s.workspace_mut(id) {
                            announce_return(workspace, tx, |w, tx| grid::changing(w, tx, |w| w.receive(report)));
                        }
                    })
                });
                Sessions::with_mode(source, Mode::Workers(deliver))
            }
            _ => Sessions::with_mode(source, Mode::InPlace(Arc::default())),
        }
    }

    /// Sessions that take the place of `before`, whose tabs are told what they lose with it.
    pub fn replacing(
        before: &Sessions,
        source: Source,
        handle: Option<AppHandle<AppState>>,
        id: WorkspaceId,
    ) -> Sessions {
        let mut sessions = Sessions::new(source, handle, id);
        let owed = before
            .tabs
            .iter()
            .filter(|(_, lane)| lane.link.owes.load(Ordering::Relaxed));
        sessions.forgotten = owed.map(|(tab, _)| *tab).collect();
        sessions.forgotten.extend(before.forgotten.iter().copied());
        sessions
    }

    /// Sessions whose workers hand every report to `deliver`.
    #[cfg(test)]
    pub fn with_workers(source: Source, deliver: Deliver) -> Sessions {
        Sessions::with_mode(source, Mode::Workers(deliver))
    }

    fn with_mode(source: Source, mode: Mode) -> Sessions {
        Sessions {
            generation: GENERATIONS.fetch_add(1, Ordering::Relaxed),
            source,
            mode,
            metadata: None,
            tabs: HashMap::new(),
            counts: HashMap::new(),
            forgotten: HashSet::new(),
            drops: Drops::default(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Reads the server's description and its objects on the metadata session.
    pub fn open(&mut self) -> std::io::Result<()> {
        self.metadata(Job::Open)
    }

    /// Reads a piece of the catalog on the metadata session, after whatever it was given before.
    pub fn describe(&mut self, describe: Describe) -> std::io::Result<()> {
        self.metadata(Job::Describe(describe))
    }

    fn metadata(&mut self, job: Job) -> std::io::Result<()> {
        let lane = match self.metadata.take() {
            Some(lane) => lane,
            None => self.lane("quary.session.metadata", false)?,
        };
        let submitted = submit(self.metadata.insert(lane), job);
        if submitted.is_err() {
            self.metadata = None;
        }
        submitted
    }

    /// Runs on the tab's own session, opening it for the tab's first run.
    pub fn run(&mut self, run: RunJob) -> std::io::Result<()> {
        self.submit(TabJob::Run(run))
    }

    /// Hands `job` to its tab's own session, after whatever that session was given before,
    /// opening the session for the tab's first job. A count goes to the tab's second session.
    pub fn submit(&mut self, job: TabJob) -> std::io::Result<()> {
        let tab = job.tab();
        let counting = matches!(job, TabJob::Count(_));
        let existing = match counting {
            true => self.counts.remove(&tab),
            false => self.tabs.remove(&tab),
        };
        let lane = match existing {
            Some(lane) => lane,
            None if counting => self.lane("quary.session.count", false)?,
            None => {
                let lane = self.lane("quary.session.tab", self.forgotten.contains(&tab))?;
                self.forgotten.remove(&tab);
                lane
            }
        };
        let lanes = if counting { &mut self.counts } else { &mut self.tabs };
        let lane = lanes.entry(tab).or_insert(lane);
        lane.current = Some(job.stop().clone());
        let submitted = submit(lane, job.into_job());
        if submitted.is_err() {
            lanes.remove(&tab);
        }
        submitted
    }

    /// Stops the tab's runs in flight and lets its sessions go, without waiting for either.
    pub fn close_tab(&mut self, tab: TabId) {
        self.tabs.remove(&tab);
        self.counts.remove(&tab);
        self.forgotten.remove(&tab);
    }

    /// Whether the tab's session has a connection, as far as it knows.
    pub fn is_open(&self, tab: TabId) -> bool {
        self.tabs
            .get(&tab)
            .is_some_and(|lane| lane.link.open.load(Ordering::Relaxed))
    }

    /// Looks whether the connection that holds the tab's transaction is still there.
    pub fn check_transaction(&mut self, tab: TabId) {
        if let Some(lane) = self.tabs.get_mut(&tab) {
            let _ = submit(lane, Job::Check(tab));
        }
    }

    /// Lets the sessions that wait to reconnect try now.
    pub fn hurry(&self) {
        self.drops.hurry();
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

    /// A new session; `forgets` when it takes the place of one whose settings its tab may count on.
    fn lane(&self, name: &str, forgets: bool) -> std::io::Result<Lane> {
        let link = Arc::<Link>::default();
        let runner = |deliver: Deliver| {
            let (drops, link) = (self.drops.clone(), link.clone());
            let mut runner = Runner::new(self.source.clone(), deliver, self.generation, drops, link);
            if forgets {
                runner.forget();
            }
            runner
        };
        let kind = match &self.mode {
            Mode::Workers(deliver) => {
                let (jobs, queue) = mpsc::channel();
                let mut runner = runner(deliver.clone());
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
                LaneKind::InPlace(Box::new(runner(deliver)))
            }
        };
        Ok(Lane {
            kind,
            current: None,
            link,
        })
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
pub mod fake;
#[cfg(test)]
mod tests;
