//! A workspace's sessions, kept open between runs: one for metadata, one for the table structures
//! the editor's suggestions read, and one for each tab that runs SQL. Each has a worker thread that
//! takes its jobs in order and posts what comes back to the window; a driver that answers at once,
//! or a workspace with no window, runs them in place.

mod around;
mod course;
mod drops;
mod farewell;
mod guard;
mod machine;
mod runner;
mod spare;

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use quary_core::changes::{ApplyError, CommitError, Standing};
use quary_core::driver::{Disconnected, Event, OnDisconnected, ServerInfo};
use quary_core::error::DbError;
use quary_core::grid::Row;
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{EditableDefinition, SchemaInfo, SchemaObject, TableStructure, Ticket};
use quary_core::session::{Health, Stop};
use rune::AppHandle;

use crate::grid;
use crate::query_tab::suggest;
use crate::source::Source;
use crate::state::AppState;
use crate::table_tab::edit;
use crate::workspace::{self, TabId, WorkspaceId, announce_return};

pub use farewell::{Farewell, Farewells};
pub use guard::{Concern, DefinitionUpdate, Guard, Guarded, Held};
pub use runner::{
    ApplyJob, CommitJob, CompareJob, DefinitionJob, Describe, Details, DetailsJob, Found, Job, LookJob, LookupJob,
    RunJob, StructureJob, TabJob,
};

use drops::{Drops, Link};
use runner::{Runner, Task};
use spare::Spare;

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
    /// What became of the transaction a tab's session was asked to commit.
    Committed {
        tab: TabId,
        job: u64,
        result: Result<(), ApplyError>,
    },
    /// What became of the edits a table tab asked to commit.
    Applied {
        tab: TabId,
        job: u64,
        result: Result<(), CommitError>,
    },
    /// How the rows of a commit nobody confirmed stand now.
    Compared {
        tab: TabId,
        job: u64,
        result: Result<Standing, DbError>,
    },
    /// What became of the connection the tab's session was let go with, asked for as `asked`.
    Disconnected {
        tab: TabId,
        asked: u64,
        what: Disconnected,
    },
    /// What a row a commit missed holds now, `None` when it is gone.
    Looked {
        tab: TabId,
        job: u64,
        result: Result<Option<Row>, DbError>,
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
    /// The rows a foreign key can point at.
    Lookup {
        tab: TabId,
        job: u64,
        result: Result<Found, DbError>,
    },
    /// What the structure side of a table tab shows, read on the metadata session.
    Details {
        tab: TabId,
        job: u64,
        result: Result<Details, DbError>,
    },
    /// The connection that held the tab's transaction is gone, found out between its runs or
    /// after one was stopped.
    TransactionLost {
        tab: TabId,
        /// Its `COMMIT` got no answer, so the server can have saved it.
        may_be_saved: bool,
    },
    /// The definition a query tab edits, read on the metadata session; `None` when the server has
    /// no such object.
    Definition {
        tab: TabId,
        job: u64,
        result: Result<Option<EditableDefinition>, DbError>,
    },
}

/// A piece of the catalog, with the ticket it was asked for under.
#[derive(Debug)]
pub enum Described {
    Schemas(Ticket, Result<Vec<SchemaInfo>, DbError>),
    Objects(Ticket, Option<String>, Result<Vec<SchemaObject>, DbError>),
    Structure(Ticket, ObjectRef, Result<Box<TableStructure>, DbError>),
    /// A structure whose read was stopped, so another session could have its connection.
    Unread(Ticket, ObjectRef),
}

impl Described {
    pub fn error(&self) -> Option<&DbError> {
        match self {
            Described::Schemas(_, result) => result.as_ref().err(),
            Described::Objects(_, _, result) => result.as_ref().err(),
            Described::Structure(_, _, result) => result.as_ref().err(),
            Described::Unread(..) => None,
        }
    }
}

#[derive(Debug)]
pub enum RunUpdate {
    Event(Event),
    /// What the tab kept on its session is gone with the connection, as the end of this run says.
    /// The tab gives the number back with its next run, which shows that it has heard.
    Lost(u64),
    /// What a run in a tab that edits a definition found out about it.
    Definition(DefinitionUpdate),
    /// The run returned: the only end of a run, whatever events came before.
    Ended(Result<(), DbError>),
}

/// Where a session's reports go.
pub type Deliver = Arc<dyn Fn(Report) + Send + Sync>;

/// Counts every set of sessions ever made, so a generation is never given twice.
static GENERATIONS: AtomicU64 = AtomicU64::new(0);

/// How long the session for the editor's suggestions keeps its connection without being used.
const IDLE: Duration = Duration::from_secs(30);

pub struct Sessions {
    generation: u64,
    source: Source,
    mode: Mode,
    metadata: Option<Lane>,
    /// The session that reads table structures for the editor, opened for the first one. Its
    /// health is not reported: losing it takes only suggestions away. It closes when it is idle
    /// and when another session needs its connection.
    structures: Option<Lane>,
    spare: Arc<Spare>,
    /// Reaches `lookups`, which also closes when it is idle and a tab or a count needs its connection.
    spare_lookup: Arc<Spare>,
    idle: Duration,
    tabs: HashMap<TabId, Lane>,
    /// The second session a table tab counts its rows on, opened for its first count.
    counts: HashMap<TabId, Lane>,
    /// The session foreign keys are searched on, opened for the first search and used by every tab:
    /// only one cell is edited at a time.
    lookups: Option<Lane>,
    /// The tabs whose session in an earlier set held settings they were not told are gone.
    forgotten: HashSet<TabId>,
    drops: Drops,
    #[cfg(test)]
    has_no_workers: bool,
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

/// One session and the jobs it was given, which closing it stops when they still run or wait.
struct Lane {
    kind: LaneKind,
    given: Vec<Weak<Stop>>,
    link: Arc<Link>,
}

impl Lane {
    /// Remembers how to stop a job, and forgets the jobs that are done and let go of.
    fn remember(&mut self, stop: &Arc<Stop>) {
        self.given.retain(|stop| stop.strong_count() > 0);
        self.given.push(Arc::downgrade(stop));
    }

    /// What stops the jobs that may still run or wait, in the order they were given.
    fn stops(&self) -> Vec<Arc<Stop>> {
        self.given.iter().filter_map(Weak::upgrade).collect()
    }
}

enum LaneKind {
    Worker(Sender<Task>),
    InPlace(Box<Runner>),
}

impl Drop for Lane {
    fn drop(&mut self) {
        for stop in self.stops() {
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
                            suggest::say(workspace, tx);
                            workspace.say(tx);
                        }
                        edit::announce(s, tx);
                        workspace::settle(s, tx);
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
            structures: None,
            spare: Spare::suggestions(),
            spare_lookup: Spare::lookups(),
            idle: IDLE,
            tabs: HashMap::new(),
            counts: HashMap::new(),
            lookups: None,
            forgotten: HashSet::new(),
            drops: Drops::default(),
            #[cfg(test)]
            has_no_workers: false,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Reads the server's description and its objects on the metadata session.
    pub fn open(&mut self) -> std::io::Result<()> {
        self.metadata(Job::Open)
    }

    /// Reads a piece of the catalog on the metadata session, after whatever it was given before. A
    /// table's structure is read on a session of its own, so the sidebar never waits for one.
    pub fn describe(&mut self, describe: Describe) -> std::io::Result<()> {
        if !matches!(describe, Describe::Structure(..)) {
            return self.metadata(Job::Describe(describe, Arc::default()));
        }
        let lane = match self.structures.take() {
            Some(lane) => lane,
            None => self.spare_lane()?,
        };
        let lane = self.structures.insert(lane);
        let stop = self.spare.stop();
        lane.given = vec![Arc::downgrade(&stop)];
        let submitted = submit(lane, Job::Describe(describe, stop));
        if submitted.is_err() {
            self.structures = None;
        }
        submitted
    }

    /// Reads what the structure side of a table tab shows on the metadata session, so it never
    /// waits for a page of rows.
    pub fn details(&mut self, details: DetailsJob) -> std::io::Result<()> {
        self.metadata(Job::Details(details))
    }

    /// Reads the definition a query tab edits on the metadata session.
    pub fn definition(&mut self, definition: DefinitionJob) -> std::io::Result<()> {
        self.metadata(Job::Definition(definition))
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
    /// opening the session for the tab's first job. A count goes to the tab's second session, and a
    /// search for a foreign key to the one all tabs share.
    pub fn submit(&mut self, job: TabJob) -> std::io::Result<()> {
        if matches!(job, TabJob::Lookup(_)) {
            return self.look_up(job);
        }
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
        lane.remember(job.stop());
        let submitted = submit(lane, job.into_job());
        if submitted.is_err() {
            lanes.remove(&tab);
        }
        submitted
    }

    fn look_up(&mut self, job: TabJob) -> std::io::Result<()> {
        let mut lane = match self.lookups.take() {
            Some(lane) => lane,
            None => {
                let spares = vec![self.spare.clone()];
                self.quiet_lane("quary.session.lookup", &self.spare_lookup, spares)?
            }
        };
        lane.remember(job.stop());
        submit(&mut lane, job.into_job())?;
        self.lookups = Some(lane);
        Ok(())
    }

    /// Stops the tab's jobs, in flight or waiting, and lets its sessions go, without waiting for either.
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

    /// Lets the tab's sessions go as [`close_tab`](Self::close_tab) does, and asks the server to
    /// end the connection its job in flight runs on with the transaction it holds, instead of only
    /// to stop the statement. `heard` learns whether that is known to have worked. A tab that stays
    /// is told by its next run what it lost with the connection.
    pub fn disconnect_tab(&mut self, tab: TabId, heard: OnDisconnected) {
        let stops = self.tabs.get(&tab).map(Lane::stops).unwrap_or_default();
        let in_flight = stops.iter().position(|stop| stop.is_armed()).unwrap_or(0);
        let waiting = stops.iter().enumerate().filter(|(at, _)| *at != in_flight);
        for (_, stop) in waiting {
            stop.disconnect(OnDisconnected::new(|_| {}));
        }
        match stops.get(in_flight) {
            Some(stop) => stop.disconnect(heard),
            None => heard.say(Disconnected::Ended),
        }
        let owes = self.forgotten.contains(&tab)
            || self
                .tabs
                .get(&tab)
                .is_some_and(|lane| lane.link.owes.load(Ordering::Relaxed));
        self.close_tab(tab);
        if owes {
            self.forgotten.insert(tab);
        }
    }

    /// Where these sessions' reports go.
    pub fn deliver(&self) -> Deliver {
        match &self.mode {
            Mode::Workers(deliver) => deliver.clone(),
            Mode::InPlace(reports) => {
                let reports = reports.clone();
                Arc::new(move |report| {
                    reports.lock().unwrap_or_else(PoisonError::into_inner).push(report);
                })
            }
        }
    }

    /// Ends every worker, and lets none start while `lost`.
    #[cfg(test)]
    pub fn lose_workers(&mut self, lost: bool) {
        self.metadata = None;
        self.structures = None;
        self.lookups = None;
        self.tabs.clear();
        self.counts.clear();
        self.has_no_workers = lost;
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
        #[cfg(test)]
        if self.has_no_workers {
            return Err(worker_stopped());
        }
        let link = Arc::<Link>::default();
        let (deliver, drops) = (self.deliver(), self.drops.clone());
        let spares = vec![self.spare.clone(), self.spare_lookup.clone()];
        let mut runner = Runner::new(
            self.source.clone(),
            deliver,
            self.generation,
            drops,
            link.clone(),
            spares,
        );
        if forgets {
            runner.forget();
        }
        let kind = match &self.mode {
            Mode::Workers(_) => {
                let (tasks, queue) = mpsc::channel();
                rune::task::serve(name, queue, move |task: Task| {
                    runner.take(task);
                    ControlFlow::Continue(())
                })?;
                LaneKind::Worker(tasks)
            }
            Mode::InPlace(_) => LaneKind::InPlace(Box::new(runner)),
        };
        Ok(Lane {
            kind,
            given: Vec::new(),
            link,
        })
    }

    /// The session for the editor's suggestions, which gives its connection up for the others.
    fn spare_lane(&self) -> std::io::Result<Lane> {
        self.quiet_lane("quary.session.structures", &self.spare, Vec::new())
    }

    /// A session the window can do without, which closes after a while without a job. It keeps its
    /// health to itself, and a drop of its own says nothing to the others, which then would wait for it.
    /// The others reach it through `spare`; without room for it, one of `spares` gives up its own.
    fn quiet_lane(&self, name: &str, spare: &Spare, spares: Vec<Arc<Spare>>) -> std::io::Result<Lane> {
        #[cfg(test)]
        if self.has_no_workers {
            return Err(worker_stopped());
        }
        let deliver = self.deliver();
        let quiet: Deliver = Arc::new(move |report: Report| {
            if !matches!(report, Report::Health { .. } | Report::TunnelOpened { .. }) {
                deliver(report);
            }
        });
        let link = Arc::<Link>::default();
        let drops = Drops::default();
        let runner = Runner::new(self.source.clone(), quiet, self.generation, drops, link.clone(), spares);
        let kind = match &self.mode {
            Mode::Workers(_) => {
                let (tasks, queue) = mpsc::channel();
                let idle = self.idle;
                std::thread::Builder::new()
                    .name(name.to_owned())
                    .spawn(move || serve_until_idle(runner, &queue, idle))?;
                spare.opened(tasks.clone());
                LaneKind::Worker(tasks)
            }
            Mode::InPlace(_) => LaneKind::InPlace(Box::new(runner)),
        };
        Ok(Lane {
            kind,
            given: Vec::new(),
            link,
        })
    }
}

fn worker_stopped() -> std::io::Error {
    std::io::Error::other("the session's worker thread stopped")
}

/// Gives `runner` the tasks of `queue` and closes its connection when none came for `idle`.
fn serve_until_idle(mut runner: Runner, queue: &Receiver<Task>, idle: Duration) {
    loop {
        let next = if runner.is_open() {
            queue.recv_timeout(idle)
        } else {
            queue.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match next {
            Ok(task) => runner.take(task),
            Err(RecvTimeoutError::Timeout) => {
                runner.rest();
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn submit(lane: &mut Lane, job: Job) -> std::io::Result<()> {
    match &mut lane.kind {
        LaneKind::Worker(tasks) => tasks.send(Task::Job(job)).map_err(|_| worker_stopped()),
        LaneKind::InPlace(runner) => {
            runner.handle(&job);
            Ok(())
        }
    }
}

#[cfg(test)]
pub mod fake;
#[cfg(test)]
pub mod restarting;
#[cfg(test)]
mod tests;
