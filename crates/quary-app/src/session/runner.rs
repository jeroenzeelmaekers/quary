//! Carries out one session's jobs: steps its machine and does what each step asks, on whatever
//! thread owns the runner.

use std::collections::VecDeque;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::Duration;

use quary_core::changes::{self, ApplyError, Checks, CommitError, commit_open};
use quary_core::dialect::Dialect;
use quary_core::driver::{Cancel, Event as DriverEvent, Finish, OnDisconnected, RunOptions, Session, Transaction};
use quary_core::error::DbError;
use quary_core::grid::Row;
use quary_core::object::ObjectRef;
use quary_core::query::Lookup;
use quary_core::schema::{DefinitionTarget, SchemaObject, TableStructure, Ticket, changes_schema};
use quary_core::script::{OnError, run_script};
use quary_core::session::{Health, Stop, only_reads};
use quary_core::split::Flavor;
use quary_core::sql::transaction_end;
use rune::machine::Seq;

use crate::diagnostics;
use crate::source::Source;
use crate::workspace::TabId;

use super::around::{Around, UNDONE};
use super::course::{Course, Lost};
use super::drops::{Drops, Link, Loss, cut_short, unsent};
use super::guard::{DefinitionUpdate, Guard, Guarded, find_created};
use super::machine::{Effect, Event, State, Then, step};
use super::spare::{RELEASE_WAITS, Spare, is_full};
use super::{Deliver, Described, Report, RunUpdate};

/// How long a session that may be dead has to give a sign of life.
const CHECK_LIMIT: Duration = Duration::from_secs(5);

/// What a session's worker thread is given.
pub enum Task {
    Job(Job),
    /// Close the connection, and tell whether one was open.
    Close(Sender<bool>),
}

pub enum Job {
    /// Read what the sidebar and the status bar show.
    Open,
    Run(RunJob),
    /// Commit the transaction the tab's runs left open.
    Commit(CommitJob),
    /// Commit the edits staged in a table tab.
    Apply(Box<ApplyJob>),
    /// Ask how the rows of a commit nobody confirmed stand now.
    Compare(CompareJob),
    /// Read a row a commit missed again.
    Look(LookJob),
    Describe(Describe, Arc<Stop>),
    /// Read one table's structure for a table tab.
    Structure(StructureJob),
    /// Search the rows a foreign key can point at.
    Lookup(LookupJob),
    /// Read what the structure side of a table tab shows.
    Details(DetailsJob),
    /// Look whether the connection that holds this tab's transaction is still there.
    Check(TabId),
    /// Read a definition for a tab that edits it.
    Definition(DefinitionJob),
}

impl Job {
    /// What ends the wait for a new connection, for a job that can be stopped.
    fn stop(&self) -> Option<&Stop> {
        match self {
            Job::Open | Job::Details(_) | Job::Definition(_) | Job::Check(_) => None,
            Job::Describe(_, stop) => Some(stop),
            Job::Run(run) => Some(&run.stop),
            Job::Commit(commit) => Some(&commit.stop),
            Job::Apply(apply) => Some(&apply.stop),
            Job::Compare(compare) => Some(&compare.stop),
            Job::Look(look) => Some(&look.stop),
            Job::Structure(structure) => Some(&structure.stop),
            Job::Lookup(lookup) => Some(&lookup.stop),
        }
    }
}

/// A piece of the catalog the sidebar or the editor asked for, with the ticket its answer is
/// stored under.
#[derive(Clone, Debug)]
pub enum Describe {
    Schemas(Ticket),
    Objects(Ticket, Option<String>),
    /// A table's structure, for the editor's suggestions.
    Structure(Ticket, ObjectRef),
}

impl Describe {
    fn answer(&self, session: &mut dyn Session) -> Described {
        match self {
            Describe::Schemas(ticket) => Described::Schemas(*ticket, session.schemas()),
            Describe::Objects(ticket, schema) => {
                Described::Objects(*ticket, schema.clone(), session.schema_objects(schema.as_deref()))
            }
            Describe::Structure(ticket, table) => {
                let read = session.table_structure_unless_locked(table).map(Box::new);
                Described::Structure(*ticket, table.clone(), read)
            }
        }
    }

    /// The answer when it was stopped before anything was read.
    fn stopped(&self) -> Described {
        match self {
            Describe::Structure(ticket, table) => Described::Unread(*ticket, table.clone()),
            Describe::Schemas(_) | Describe::Objects(..) => self.failed(DbError::new("stopped")),
        }
    }

    /// The answer when nothing could be read.
    pub fn failed(&self, err: DbError) -> Described {
        match self {
            Describe::Schemas(ticket) => Described::Schemas(*ticket, Err(err)),
            Describe::Objects(ticket, schema) => Described::Objects(*ticket, schema.clone(), Err(err)),
            Describe::Structure(ticket, table) => Described::Structure(*ticket, table.clone(), Err(err)),
        }
    }
}

pub struct RunJob {
    pub tab: TabId,
    /// The tab's count of runs, so it can drop what a replaced run still sends.
    pub job: u64,
    pub sql: String,
    /// The bytes of each statement of `sql`, run one after the other.
    pub statements: Vec<Range<usize>>,
    /// Whether the statements after a failed one still run.
    pub on_error: OnError,
    pub stop: Arc<Stop>,
    /// The most rows a result set sends; `None` sends them all.
    pub row_cap: Option<usize>,
    /// The number of the last loss the tab has shown, 0 when none; `None` for a tab that keeps
    /// nothing on its session.
    pub heard: Option<u64>,
    /// What a run that changes the schema is checked for first, in a tab that edits a definition.
    pub guard: Option<Box<Guard>>,
    /// Whether the server refuses to change data for it, also the first time it runs, and forgets the
    /// settings it changes.
    pub read_only: bool,
}

impl RunJob {
    /// What the run is checked for first, when it changes the schema.
    fn guard(&self, flavor: Flavor) -> Option<&Guard> {
        self.guard.as_deref().filter(|_| changes_schema(&self.sql, flavor))
    }
}

pub struct CommitJob {
    pub tab: TabId,
    /// The tab's count of jobs, so it can drop what a replaced one still sends.
    pub job: u64,
    /// Ends the wait for a new connection after the commit's was lost. It never cancels the
    /// commit, which would leave its outcome open; only disconnecting reaches it.
    pub stop: Arc<Stop>,
}

/// The staged edits of a table tab, to commit in a transaction of their own.
pub struct ApplyJob {
    pub tab: TabId,
    /// The tab's count of jobs, so it can drop what a replaced one still sends.
    pub job: u64,
    pub commit: changes::Commit,
    /// Whether the user can have a transaction of their own open on the tab's session, which is then
    /// left as it is. Without one, whatever is open there is ended for the tab's next job.
    pub may_meet_users_transaction: bool,
    pub stop: Arc<Stop>,
}

pub struct CompareJob {
    pub tab: TabId,
    /// The tab's count of jobs, so it can drop what a replaced one still sends.
    pub job: u64,
    pub checks: Checks,
    pub stop: Arc<Stop>,
}

pub struct LookJob {
    pub tab: TabId,
    /// The tab's count of jobs, so it can drop what a replaced one still sends.
    pub job: u64,
    /// The query for the one row.
    pub sql: String,
    pub stop: Arc<Stop>,
}

pub struct StructureJob {
    pub tab: TabId,
    /// The tab's count of jobs, so it can drop what a replaced one still sends.
    pub job: u64,
    pub table: ObjectRef,
    pub stop: Arc<Stop>,
}

/// A search of the rows of `table` that a key in one of the tab's cells can point at.
pub struct LookupJob {
    pub tab: TabId,
    /// The tab's count of jobs, so it can drop what a replaced one still sends.
    pub job: u64,
    pub table: ObjectRef,
    /// The column of `table` the key points at.
    pub column: String,
    /// How the table is searched, when an earlier search found that out.
    pub lookup: Option<Arc<Lookup>>,
    pub typed: String,
    /// The most rows to find.
    pub limit: u64,
    pub stop: Arc<Stop>,
}

/// What a search found: each row's key, and its first text where the table has one.
#[derive(Debug)]
pub struct Found {
    pub lookup: Arc<Lookup>,
    pub rows: Vec<Row>,
}

impl LookupJob {
    fn search(&self, session: &mut dyn Session, dialect: &dyn Dialect) -> Result<Found, DbError> {
        self.stop.arm(session.canceller());
        let found = self.search_armed(session, dialect);
        self.stop.disarm();
        found
    }

    fn search_armed(&self, session: &mut dyn Session, dialect: &dyn Dialect) -> Result<Found, DbError> {
        let lookup = match &self.lookup {
            Some(lookup) => lookup.clone(),
            None => {
                let structure = session.table_structure(&self.table)?;
                let lookup = Lookup::new(self.table.clone(), &structure, &self.column);
                Arc::new(lookup.ok_or_else(|| DbError::new("the table it points at has no such column"))?)
            }
        };
        let sql = lookup.sql(&self.typed, self.limit, dialect);
        let sql = sql.map_err(|err| DbError::new(err.to_string()))?;
        let options = RunOptions {
            read_only: true,
            ..RunOptions::default()
        };
        let mut rows = Vec::new();
        if !self.stop.is_requested() {
            session.run(&sql, &options, &mut |event| {
                if let DriverEvent::Rows(batch) = event {
                    rows.extend(batch);
                }
            })?;
        }
        Ok(Found { lookup, rows })
    }
}

pub struct DetailsJob {
    pub tab: TabId,
    /// The structure side's count of reads, so it can drop what a replaced one still sends.
    pub job: u64,
    pub object: SchemaObject,
}

pub struct DefinitionJob {
    pub tab: TabId,
    /// The tab's count of reads, so it can drop what a replaced one still sends.
    pub job: u64,
    pub target: DefinitionTarget,
}

/// A table's or view's structure, with the text that defines it when the server keeps one and the
/// statements that create it again when the driver can write them, or why each could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub structure: TableStructure,
    pub definition: Option<Result<String, String>>,
    pub create: Option<Result<String, String>>,
}

impl DetailsJob {
    fn read(&self, session: &mut dyn Session) -> Result<Details, DbError> {
        let structure = session.table_structure_unless_locked(&self.object.object)?;
        let kind = structure.kind.unwrap_or(self.object.kind);
        let definition = if kind.has_definition() {
            Some(unless_closed(session.definition(&self.object), session)?)
        } else {
            None
        };
        let create = if kind.has_create_statement() {
            Some(unless_closed(session.create_statement(&self.object), session)?)
        } else {
            None
        };
        Ok(Details {
            structure,
            definition,
            create,
        })
    }
}

/// `read`, whose failure only fails itself, unless it closed the connection.
fn unless_closed(read: Result<String, DbError>, session: &dyn Session) -> Result<Result<String, String>, DbError> {
    match read {
        Err(err) if session.is_closed() => Err(err),
        read => Ok(read.map_err(|err| err.message)),
    }
}

/// A job for one tab's own session, or for its second one: a count, so it never holds up a
/// page.
pub enum TabJob {
    Run(RunJob),
    Structure(StructureJob),
    Count(RunJob),
    Commit(CommitJob),
    Apply(Box<ApplyJob>),
    Compare(CompareJob),
    Look(LookJob),
    /// A search for the editor of a foreign key, on a session of its own.
    Lookup(LookupJob),
}

impl TabJob {
    pub fn tab(&self) -> TabId {
        match self {
            TabJob::Run(run) | TabJob::Count(run) => run.tab,
            TabJob::Structure(structure) => structure.tab,
            TabJob::Commit(commit) => commit.tab,
            TabJob::Apply(apply) => apply.tab,
            TabJob::Compare(compare) => compare.tab,
            TabJob::Look(look) => look.tab,
            TabJob::Lookup(lookup) => lookup.tab,
        }
    }

    pub fn stop(&self) -> &Arc<Stop> {
        match self {
            TabJob::Run(run) | TabJob::Count(run) => &run.stop,
            TabJob::Structure(structure) => &structure.stop,
            TabJob::Commit(commit) => &commit.stop,
            TabJob::Apply(apply) => &apply.stop,
            TabJob::Compare(compare) => &compare.stop,
            TabJob::Look(look) => &look.stop,
            TabJob::Lookup(lookup) => &lookup.stop,
        }
    }

    pub(super) fn into_job(self) -> Job {
        match self {
            TabJob::Run(run) | TabJob::Count(run) => Job::Run(run),
            TabJob::Structure(structure) => Job::Structure(structure),
            TabJob::Commit(commit) => Job::Commit(commit),
            TabJob::Apply(apply) => Job::Apply(apply),
            TabJob::Compare(compare) => Job::Compare(compare),
            TabJob::Look(look) => Job::Look(look),
            TabJob::Lookup(lookup) => Job::Lookup(lookup),
        }
    }
}

/// The canceller of a commit in flight, which a stop leaves alone.
struct OnlyDisconnects(Box<dyn Cancel>);

impl Cancel for OnlyDisconnects {
    fn cancel(&self) {}

    fn disconnect(&self, heard: OnDisconnected) {
        self.0.disconnect(heard);
    }
}

pub struct Runner {
    generation: u64,
    source: Source,
    deliver: Deliver,
    seq: Seq,
    state: State,
    session: Option<Box<dyn Session>>,
    /// The sessions to close when this one gets no connection, the first that has one.
    spares: Vec<Arc<Spare>>,
    /// The job in hand already ran once, on a connection that dropped under it.
    repeating: bool,
    /// The job in hand, a commit, has said how it ended, although its connection dropped.
    answered: bool,
    /// The job in hand waited for this connection after a drop.
    held: bool,
    /// Where the driver last said the transaction stood, on the open connection.
    transaction: Transaction,
    /// The tab ran something that may have left settings, temporary tables or a transaction.
    touched: bool,
    /// What the tab has yet to hear is gone.
    loss: Option<Loss>,
    drops: Drops,
    /// What `drops` stood at when this connection was last known to work.
    seen: u64,
    link: Arc<Link>,
}

impl Runner {
    pub fn new(
        source: Source,
        deliver: Deliver,
        generation: u64,
        drops: Drops,
        link: Arc<Link>,
        spares: Vec<Arc<Spare>>,
    ) -> Runner {
        Runner {
            generation,
            source,
            deliver,
            seq: Seq::default(),
            state: State::Idle,
            session: None,
            spares,
            repeating: false,
            answered: false,
            held: false,
            transaction: Transaction::Idle,
            touched: false,
            loss: None,
            drops,
            seen: 0,
            link,
        }
    }

    /// Takes the place of a tab's session that held settings the tab was not told are gone.
    pub fn forget(&mut self) {
        self.lose(Lost::Settings);
    }

    pub fn take(&mut self, task: Task) {
        match task {
            Task::Job(job) => self.handle(&job),
            Task::Close(closed) => {
                let _ = closed.send(self.rest());
            }
        }
    }

    pub fn is_open(&self) -> bool {
        self.state == State::Ready
    }

    /// Closes the connection until the next job. Returns whether one was open.
    pub fn rest(&mut self) -> bool {
        let effects = step(&mut self.seq, &mut self.state, Event::Rest);
        let closes = effects.into_iter().any(|effect| effect == Effect::Close);
        if closes {
            self.session = None;
            self.link.open.store(false, Ordering::Relaxed);
        }
        closes
    }

    /// Takes `job` from start to end: connecting, reconnecting and reporting on the way.
    pub fn handle(&mut self, job: &Job) {
        if let Job::Check(tab) = job {
            self.check(*tab);
            return;
        }
        if let Job::Describe(describe, stop) = job
            && stop.is_requested()
        {
            return self.unread(describe);
        }
        if let Job::Lookup(lookup) = job
            && lookup.stop.is_requested()
        {
            return;
        }
        self.repeating = false;
        self.answered = false;
        self.held = false;
        if self.session.is_none() {
            let err = DbError::new("the connection was closed");
            step(&mut self.seq, &mut self.state, Event::FoundDead { err });
        }
        let patient = self.drops.is_down() && self.may_wait(job);
        let mut events = VecDeque::from([Event::Job { patient }]);
        while let Some(event) = events.pop_front() {
            let was = matches!(self.state, State::Reconnecting { .. });
            let effects = step(&mut self.seq, &mut self.state, event);
            self.drops.moved(was, matches!(self.state, State::Reconnecting { .. }));
            for effect in effects {
                events.extend(self.carry_out(effect, job));
            }
        }
    }

    fn carry_out(&mut self, effect: Effect, job: &Job) -> Option<Event> {
        match effect {
            Effect::Report(health) => {
                diagnostics::health(&health);
                let gave_up = matches!(health, Health::Lost(_) | Health::Stopped(_));
                if gave_up && self.drops.is_reconnecting() {
                    return None;
                }
                if matches!(health, Health::Connected | Health::NoRoom | Health::Lost(_)) {
                    self.drops.settled();
                }
                (self.deliver)(Report::Health {
                    generation: self.generation,
                    health,
                });
                None
            }
            Effect::Connect { attempt } => {
                self.session = None;
                self.transaction = Transaction::Idle;
                self.seen = self.drops.count();
                Some(match self.connect(job) {
                    Some(Ok(session)) => {
                        self.session = Some(session);
                        self.link.open.store(true, Ordering::Relaxed);
                        Event::Opened { attempt }
                    }
                    None => Event::Stopped { attempt },
                    Some(Err(err)) => {
                        diagnostics::connect_failed(&self.source, &err);
                        Event::OpenFailed { attempt, err }
                    }
                })
            }
            Effect::Wait { attempt, delay } => {
                self.held = true;
                Some(if self.drops.wait(job.stop(), delay) {
                    Event::Stopped { attempt }
                } else {
                    Event::Due { attempt }
                })
            }
            Effect::Close => {
                self.session = None;
                None
            }
            Effect::Run => Some(self.start(job)),
            Effect::Fail(err) => {
                self.fail(job, err);
                None
            }
        }
    }

    /// Opens a connection. While the server has no room for it, a spare session gives up its own
    /// and this one tries again. `None` when the job was stopped in between.
    fn connect(&self, job: &Job) -> Option<Result<Box<dyn Session>, DbError>> {
        let has_no_room = |opened: &Result<_, DbError>| opened.as_ref().is_err_and(is_full);
        let (deliver, generation) = (&self.deliver, self.generation);
        let tunnel_open = || deliver(Report::TunnelOpened { generation });
        let mut opened = self.source.connect_noting(&tunnel_open);
        if self.spares.is_empty() || !has_no_room(&opened) {
            return Some(opened);
        }
        let mut has_released = false;
        for delay in RELEASE_WAITS {
            has_released |= self.spares.iter().any(|spare| spare.release());
            if !has_released {
                break;
            }
            if self.drops.wait(job.stop(), delay) {
                return None;
            }
            opened = self.source.connect_noting(&tunnel_open);
            if !has_no_room(&opened) {
                break;
            }
        }
        Some(opened)
    }

    fn unread(&self, describe: &Describe) {
        (self.deliver)(Report::Described {
            generation: self.generation,
            answer: describe.stopped(),
        });
    }

    /// Runs `job` unless its tab has to hear of a loss first, or the connection died while idle.
    fn start(&mut self, job: &Job) -> Event {
        if let Job::Run(run) = job {
            let flavor = self.source.driver.dialect().flavor();
            let is_guarded = run.guard(flavor).is_some();
            if self.tells_loss(run, is_guarded) {
                return Event::Returned;
            }
            let mut statements = run.statements.iter().filter_map(|range| run.sql.get(range.clone()));
            let touches = !is_guarded && run.heard.is_some() && !statements.all(|sql| only_reads(sql, flavor));
            if let Some(dropped) = self.found_dead(job) {
                return dropped;
            }
            self.touched |= touches;
            self.note_owed();
        } else if let Some(dropped) = self.found_dead(job) {
            return dropped;
        }
        let again = std::mem::replace(&mut self.repeating, true);
        self.run(job, again)
    }

    /// Ends `run` with what its tab has not heard yet: that settings or a transaction it may count
    /// on are gone. The tab drops this when another run replaced this one, and the next is told. A
    /// guarded run hears it from its check, with what became of the definition.
    fn tells_loss(&mut self, run: &RunJob, is_guarded: bool) -> bool {
        let (Some(heard), Some(loss)) = (run.heard, &self.loss) else {
            return false;
        };
        if loss.number == heard {
            self.loss = None;
            self.note_owed();
            return false;
        }
        if is_guarded {
            return false;
        }
        let (number, error) = (loss.number, loss.error.clone());
        self.send(run, RunUpdate::Lost(number));
        self.send(run, RunUpdate::Ended(Err(error)));
        true
    }

    fn send(&self, run: &RunJob, update: RunUpdate) {
        (self.deliver)(Report::Run {
            tab: run.tab,
            job: run.job,
            update,
        });
    }

    fn note_owed(&self) {
        let owes = self.touched || self.loss.is_some();
        self.link.owes.store(owes, Ordering::Relaxed);
    }

    fn lose(&mut self, lost: Lost) -> u64 {
        let loss = Loss::new(lost);
        let number = loss.number;
        self.loss = Some(loss);
        self.touched = false;
        self.transaction = Transaction::Idle;
        self.note_owed();
        number
    }

    /// The connection ended with `run`, given up after a stop or lost as it returned. The next run
    /// gets another, which its tab has to hear of first when it kept anything on the old one.
    fn let_go(&mut self, run: &RunJob, lost: Lost) {
        if !self.touched {
            return;
        }
        self.lose(lost);
        if lost != Lost::Settings {
            (self.deliver)(Report::TransactionLost {
                tab: run.tab,
                may_be_saved: lost == Lost::Commit,
            });
        }
    }

    /// Whether `job` may wait for a new connection by itself: it only reads, or commits edits of
    /// which nothing was sent, and its tab kept nothing on the old one.
    fn may_wait(&self, job: &Job) -> bool {
        match job {
            Job::Open
            | Job::Describe(..)
            | Job::Structure(_)
            | Job::Details(_)
            | Job::Definition(_)
            | Job::Lookup(_)
            | Job::Check(_) => true,
            Job::Compare(_) | Job::Look(_) => !self.touched && self.loss.is_none(),
            Job::Commit(_) => false,
            Job::Apply(_) => !self.touched && self.transaction == Transaction::Idle && self.loss.is_none(),
            Job::Run(run) => {
                !self.touched
                    && self.transaction == Transaction::Idle
                    && self.loss.is_none()
                    && (run.read_only || only_reads(&run.sql, self.source.driver.dialect().flavor()))
            }
        }
    }

    /// Looks whether the connection died while idle, before `job` is sent on it: only for a tab's
    /// job, and only after another session lost its connection. A session that may hold a
    /// transaction is sent nothing, since even a question could change what the transaction may
    /// still do.
    fn found_dead(&mut self, job: &Job) -> Option<Event> {
        let drops = self.drops.count();
        let is_a_tab_s = matches!(
            job,
            Job::Run(_) | Job::Structure(_) | Job::Apply(_) | Job::Compare(_) | Job::Look(_)
        );
        if self.repeating || drops == self.seen || !is_a_tab_s {
            return None;
        }
        self.seen = drops;
        let is_plain = !self.touched && self.transaction == Transaction::Idle;
        let session = self.session.as_deref_mut()?;
        let err = if is_plain {
            session.check(CHECK_LIMIT).err()?
        } else {
            session.was_ended().then(|| DbError::new("the connection closed"))?
        };
        if !session.is_closed() {
            return None;
        }
        let flavor = self.source.driver.dialect().flavor();
        if self.transaction == Transaction::Idle && matches!(job, Job::Run(run) if run.guard(flavor).is_some()) {
            return Some(self.dropped_unsent(err));
        }
        let lost = Lost::of(self.transaction);
        Some(self.dropped(job, err, |_| unsent(lost), true))
    }

    /// The connection is gone before a guarded run was sent on it, outside a transaction. The run
    /// goes on to the next connection, where its check holds it back for the loss.
    fn dropped_unsent(&mut self, err: DbError) -> Event {
        self.drops.add();
        self.link.open.store(false, Ordering::Relaxed);
        self.lose(Lost::Settings);
        Event::Dropped { err, then: Then::Run }
    }

    /// The connection under `job` is gone. A job that may not wait for the next one ends now, with
    /// what `told` makes of the error, and its tab hears what it lost.
    fn dropped(&mut self, job: &Job, err: DbError, told: impl FnOnce(DbError) -> DbError, may_run: bool) -> Event {
        let lost = Lost::of(self.transaction);
        self.dropped_losing(lost, job, err, told, may_run)
    }

    /// [`Runner::dropped`] when `lost` is what the tab had on the connection.
    fn dropped_losing(
        &mut self,
        lost: Lost,
        job: &Job,
        err: DbError,
        told: impl FnOnce(DbError) -> DbError,
        may_run: bool,
    ) -> Event {
        self.drops.add();
        self.link.open.store(false, Ordering::Relaxed);
        let waits = may_run && self.may_wait(job);
        match job {
            _ if waits => Event::Dropped { err, then: Then::Run },
            Job::Run(run) => {
                let is_plain = self.may_wait(job);
                if run.heard.is_some() && !is_plain {
                    let number = self.lose(lost);
                    self.send(run, RunUpdate::Lost(number));
                }
                Event::Dropped {
                    err: if is_plain { err } else { told(err) },
                    then: Then::Ended,
                }
            }
            Job::Apply(_) | Job::Compare(_) | Job::Look(_) if self.touched => {
                self.lose(lost);
                Event::Dropped { err, then: Then::Ended }
            }
            Job::Structure(_) | Job::Commit(_) | Job::Apply(_) | Job::Compare(_) | Job::Look(_) | Job::Check(_) => {
                Event::Dropped { err, then: Then::Ended }
            }
            Job::Open | Job::Describe(..) | Job::Details(_) | Job::Definition(_) | Job::Lookup(_) => Event::Dropped {
                then: Then::Fail(err.clone()),
                err,
            },
        }
    }

    /// Closes the connection after a job that was answered, so nothing it left there meets the next
    /// one, which opens another. `gone` when it had dropped by itself: then the next job waits for
    /// the server. The tab hears with its next run that it `lost` what it kept there.
    fn close(&mut self, gone: bool, lost: Lost) {
        self.session = None;
        self.transaction = Transaction::Idle;
        self.link.open.store(false, Ordering::Relaxed);
        if gone {
            self.drops.lost();
        }
        if self.touched {
            self.lose(lost);
        }
    }

    /// Looks whether the connection that holds the tab's transaction is gone, and tells the tab.
    fn check(&mut self, tab: TabId) {
        let Some(session) = self.session.as_deref_mut() else {
            return;
        };
        if self.transaction == Transaction::Idle || !session.was_ended() {
            return;
        }
        self.session = None;
        self.link.open.store(false, Ordering::Relaxed);
        self.lose(Lost::Transaction);
        let err = DbError::new("the connection closed");
        step(&mut self.seq, &mut self.state, Event::FoundDead { err });
        (self.deliver)(Report::TransactionLost {
            tab,
            may_be_saved: false,
        });
    }

    /// Runs `job` on the open connection; `again` when a connection dropped under it before. A
    /// commit of edits leaves no transaction of its own behind: when it is not known to have ended,
    /// the connection is closed, which rolls it back. One the user opened before it is never ended.
    fn run(&mut self, job: &Job, again: bool) -> Event {
        let read_only = again || self.held;
        let Some(session) = self.session.as_deref_mut() else {
            return self.dropped(job, DbError::new("not connected"), |err| err, !again);
        };
        let (deliver, generation) = (&self.deliver, self.generation);
        match job {
            Job::Open => {
                let opened = session.server_info().and_then(|info| Ok((info, session.objects()?)));
                match opened {
                    Err(err) if session.is_closed() => self.dropped(job, err, |err| err, !again),
                    opened => {
                        deliver(Report::Opened {
                            generation,
                            result: opened,
                        });
                        Event::Returned
                    }
                }
            }
            Job::Describe(describe, stop) => {
                stop.arm(session.canceller());
                let mut answer = match stop.is_requested() {
                    true => describe.stopped(),
                    false => describe.answer(session),
                };
                stop.disarm();
                if answer.error().is_some() && stop.is_requested() {
                    answer = describe.stopped();
                } else if let Some(err) = answer.error().filter(|_| session.is_closed()) {
                    let err = err.clone();
                    return self.dropped(job, err, |err| err, !again);
                }
                deliver(Report::Described { generation, answer });
                Event::Returned
            }
            Job::Check(_) => Event::Returned,
            Job::Details(details) => match details.read(session) {
                Err(err) if session.is_closed() => self.dropped(job, err, |err| err, !again),
                result => {
                    deliver(Report::Details {
                        tab: details.tab,
                        job: details.job,
                        result,
                    });
                    Event::Returned
                }
            },
            Job::Definition(definition) => match session.editable_definition(&definition.target) {
                Err(err) if session.is_closed() => self.dropped(job, err, |err| err, !again),
                result => {
                    deliver(Report::Definition {
                        tab: definition.tab,
                        job: definition.job,
                        result,
                    });
                    Event::Returned
                }
            },
            Job::Lookup(lookup) if lookup.stop.is_requested() => Event::Returned,
            Job::Lookup(lookup) => {
                let result = lookup.search(session, self.source.driver.dialect());
                if lookup.stop.is_requested() {
                    return Event::Returned;
                }
                match result {
                    Err(err) if session.is_closed() => self.dropped(job, err, |err| err, !again),
                    result => {
                        deliver(Report::Lookup {
                            tab: lookup.tab,
                            job: lookup.job,
                            result,
                        });
                        Event::Returned
                    }
                }
            }
            Job::Structure(structure) if structure.stop.is_requested() => Event::Returned,
            Job::Structure(structure) => {
                structure.stop.arm(session.canceller());
                let result = session.table_structure(&structure.table);
                structure.stop.disarm();
                if structure.stop.is_requested() {
                    return Event::Returned;
                }
                let result = match result {
                    Err(err) if session.is_closed() => return self.dropped(job, err, |err| err, !again),
                    result => result,
                };
                deliver(Report::Structure {
                    tab: structure.tab,
                    job: structure.job,
                    result,
                });
                Event::Returned
            }
            Job::Commit(commit) => {
                commit.stop.arm(Box::new(OnlyDisconnects(session.canceller())));
                let result = commit_open(session);
                commit.stop.disarm();
                if commit.stop.is_disconnected() {
                    return Event::Returned;
                }
                let gone = session.is_closed();
                let lost = match &result {
                    Ok(()) => Lost::Settings,
                    Err(ApplyError::Unconfirmed(_)) => Lost::Commit,
                    Err(_) => Lost::Transaction,
                };
                self.transaction = if gone {
                    Transaction::Idle
                } else {
                    session.transaction_state()
                };
                deliver(Report::Run {
                    tab: commit.tab,
                    job: commit.job,
                    update: RunUpdate::Event(DriverEvent::Transaction(self.transaction)),
                });
                deliver(Report::Committed {
                    tab: commit.tab,
                    job: commit.job,
                    result,
                });
                self.answered = true;
                if !gone {
                    return Event::Returned;
                }
                self.drops.add();
                self.link.open.store(false, Ordering::Relaxed);
                self.lose(lost);
                Event::Dropped {
                    err: DbError::new("the connection closed"),
                    then: Then::Ended,
                }
            }
            Job::Apply(apply) => {
                let before = session.transaction_state();
                let is_users = before != Transaction::Idle && apply.may_meet_users_transaction;
                apply.stop.arm(session.canceller());
                let stopped = || apply.stop.is_requested();
                let committing = || changes::commit(session, &apply.commit, &stopped, &mut |_| {});
                let result = catch_unwind(AssertUnwindSafe(committing)).unwrap_or(Err(CommitError::Panicked));
                apply.stop.disarm();
                if apply.stop.is_disconnected() {
                    return Event::Returned;
                }
                let gone = session.is_closed();
                let result = match result {
                    Err(CommitError::Unread(err)) if gone && !stopped() => {
                        return self.dropped(job, *err, |err| err, !again);
                    }
                    result => result,
                };
                if let Some(err) = result.as_ref().err().and_then(CommitError::server_error) {
                    diagnostics::statement_failed(err);
                }
                let is_unconfirmed = result.as_ref().is_err_and(CommitError::is_unconfirmed);
                let left = session.transaction_state();
                let is_over = gone || (!is_users && (is_unconfirmed || left != Transaction::Idle));
                self.transaction = left;
                deliver(Report::Applied {
                    tab: apply.tab,
                    job: apply.job,
                    result,
                });
                if is_over {
                    self.close(gone, Lost::of(before));
                }
                Event::Returned
            }
            Job::Compare(compare) if compare.stop.is_requested() => Event::Returned,
            Job::Compare(compare) => {
                let before = session.transaction_state();
                compare.stop.arm(session.canceller());
                let dialect = self.source.driver.dialect();
                let comparing = || changes::compare(session, &compare.checks, dialect);
                let caught = catch_unwind(AssertUnwindSafe(comparing));
                let panicked = caught.is_err();
                let result = caught.unwrap_or_else(|_| Err(DbError::new("Quary failed while it compared them")));
                compare.stop.disarm();
                if compare.stop.is_disconnected() {
                    return Event::Returned;
                }
                let gone = session.is_closed();
                let result = match result {
                    Err(err) if gone && !panicked && !compare.stop.is_requested() => {
                        return self.dropped(job, err, |err| err, !again);
                    }
                    result => result,
                };
                let was_idle = before == Transaction::Idle;
                let is_over = gone || (was_idle && (panicked || session.transaction_state() != Transaction::Idle));
                deliver(Report::Compared {
                    tab: compare.tab,
                    job: compare.job,
                    result,
                });
                if is_over {
                    self.close(gone, Lost::of(before));
                }
                Event::Returned
            }
            Job::Look(look) if look.stop.is_requested() => Event::Returned,
            Job::Look(look) => {
                let before = session.transaction_state();
                look.stop.arm(session.canceller());
                let reading = || changes::read_again(session, &look.sql);
                let caught = catch_unwind(AssertUnwindSafe(reading));
                let panicked = caught.is_err();
                let result = caught.unwrap_or_else(|_| Err(DbError::new("Quary failed while it read it")));
                look.stop.disarm();
                if look.stop.is_disconnected() {
                    return Event::Returned;
                }
                let gone = session.is_closed();
                let result = match result {
                    Err(err) if gone && !panicked && !look.stop.is_requested() => {
                        return self.dropped(job, err, |err| err, !again);
                    }
                    result => result,
                };
                deliver(Report::Looked {
                    tab: look.tab,
                    job: look.job,
                    result,
                });
                if panicked || gone {
                    self.close(gone, Lost::of(before));
                }
                Event::Returned
            }
            Job::Run(run) if run.stop.is_requested() => {
                deliver(Report::Run {
                    tab: run.tab,
                    job: run.job,
                    update: RunUpdate::Ended(Ok(())),
                });
                Event::Returned
            }
            Job::Run(run) => {
                let send = |update| {
                    deliver(Report::Run {
                        tab: run.tab,
                        job: run.job,
                        update,
                    })
                };
                let driver = &self.source.driver;
                let flavor = driver.dialect().flavor();
                let ending = |index: usize| {
                    let statement = run.statements.get(index)?.clone();
                    transaction_end(run.sql.get(statement)?, flavor)
                };
                let guard = run.guard(flavor);
                if let Some(guard) = guard {
                    let found = match guard.check(session, &run.sql, flavor) {
                        Ok(found) => found,
                        Err(err) if !again && self.transaction == Transaction::Idle => {
                            return self.dropped_unsent(err);
                        }
                        Err(err) => {
                            let lost = Lost::of(self.transaction);
                            return self.dropped(job, err, |_| unsent(lost), false);
                        }
                    };
                    if run.stop.is_requested() {
                        send(RunUpdate::Ended(Ok(())));
                        return Event::Returned;
                    }
                    let held = if self.loss.is_some() || guard.reopened {
                        Some(guard.on_new_connection(found))
                    } else {
                        found
                    };
                    if let Some(held) = held {
                        if let Some(loss) = &self.loss {
                            send(RunUpdate::Lost(loss.number));
                        }
                        send(RunUpdate::Definition(DefinitionUpdate::Held(held)));
                        send(RunUpdate::Ended(Ok(())));
                        return Event::Returned;
                    }
                    self.touched = true;
                    self.link.owes.store(true, Ordering::Relaxed);
                }
                let around = guard
                    .filter(|guard| guard.is_one_change(&run.sql, flavor))
                    .map(|_| Around::on(session));
                let mut sent = around.is_some();
                let mut course = Course::new(self.transaction);
                let mut finished = false;
                let mut failed = false;
                let started = match around {
                    Some(around) => {
                        run.stop.arm(Box::new(OnlyDisconnects(session.canceller())));
                        around.begin(session)
                    }
                    None => Ok(()),
                };
                run.stop.arm(session.canceller());
                let options = RunOptions {
                    row_cap: run.row_cap,
                    read_only: read_only || run.read_only,
                    leaves_no_settings: run.read_only,
                    ..RunOptions::default()
                };
                let stopped = || run.stop.is_requested();
                let on_error = if around.is_some() { OnError::Stop } else { run.on_error };
                let has_begun = started.is_ok();
                let mut has_ended = around.is_none();
                let mut result = match started {
                    Err(err) if session.is_closed() => Err(err),
                    Err(err) => {
                        failed = true;
                        diagnostics::statement_failed(&err);
                        send(RunUpdate::Event(DriverEvent::Statement(0)));
                        send(RunUpdate::Event(DriverEvent::Failed(err)));
                        Ok(())
                    }
                    Ok(()) => run_script(
                        session,
                        &run.sql,
                        &run.statements,
                        &options,
                        on_error,
                        &stopped,
                        &mut |event| {
                            sent |= !matches!(event, DriverEvent::Statement(_));
                            if around.is_some() && matches!(event, DriverEvent::Transaction(_)) {
                                return;
                            }
                            course.follow(&event, ending);
                            let mut refused = false;
                            match &event {
                                DriverEvent::Finished(finish) => finished |= *finish != Finish::Cancelled,
                                DriverEvent::Failed(err) => {
                                    failed = true;
                                    diagnostics::statement_failed(err);
                                    refused = guard.is_some() && driver.refuses_replace(err);
                                }
                                _ => {}
                            }
                            send(RunUpdate::Event(event));
                            if refused {
                                send(RunUpdate::Definition(DefinitionUpdate::Refused));
                            }
                        },
                    ),
                };
                if let Some(around) = around.filter(|_| has_begun)
                    && !session.is_closed()
                {
                    run.stop.arm(Box::new(OnlyDisconnects(session.canceller())));
                    let keep = !failed && !stopped();
                    let ended = around.end(session, keep);
                    let is_undone = !keep || ended.is_err();
                    match ended {
                        Err(err) if session.is_closed() => result = Err(err),
                        Err(err) => {
                            failed = true;
                            diagnostics::statement_failed(&err);
                            send(RunUpdate::Event(DriverEvent::Failed(err)));
                        }
                        Ok(()) => has_ended = true,
                    }
                    if !session.is_closed() {
                        if is_undone && finished {
                            send(RunUpdate::Event(DriverEvent::Notice(UNDONE.to_owned())));
                        }
                        send(RunUpdate::Event(DriverEvent::Transaction(session.transaction_state())));
                    }
                }
                run.stop.disarm();
                if run.stop.is_disconnected() {
                    return Event::Returned;
                }
                let is_undone = around.is_some() && failed;
                if let Some(guard) = guard
                    && finished
                    && !is_undone
                    && result.is_ok()
                    && !stopped()
                    && !session.is_closed()
                {
                    let found = match &guard.subject {
                        Guarded::Existing { target, .. } => {
                            session.editable_definition(target).ok().map(DefinitionUpdate::Now)
                        }
                        Guarded::New => find_created(session, &run.sql, flavor)
                            .map(|(target, definition)| DefinitionUpdate::Created(target, definition)),
                    };
                    if let Some(found) = found {
                        send(RunUpdate::Definition(found));
                    }
                }
                let (gone, stopped) = (session.is_closed(), run.stop.is_requested());
                if gone && !has_ended && result.is_ok() {
                    result = Err(DbError::new("the connection closed before the definition was saved"));
                }
                self.transaction = match around {
                    Some(_) if !gone => session.transaction_state(),
                    _ => course.transaction(),
                };
                let lost = course.lost();
                match result {
                    Err(err) if gone && !stopped => {
                        self.dropped_losing(lost, job, err, |err| cut_short(err, lost), !again && !sent)
                    }
                    Ok(()) if gone && !stopped && self.transaction != Transaction::Idle => {
                        deliver(Report::TransactionLost {
                            tab: run.tab,
                            may_be_saved: false,
                        });
                        let err = DbError::new("the connection closed after the statement was answered");
                        self.dropped_losing(lost, job, err, |err| cut_short(err, lost), false)
                    }
                    result => {
                        send(RunUpdate::Ended(result));
                        if gone {
                            self.let_go(run, lost);
                        }
                        Event::Returned
                    }
                }
            }
        }
    }

    /// Reports that `job` never ran or lost its connection, unless it has said so already: a commit,
    /// a run inside a transaction and a definition saved as one change do at once, before the wait for
    /// a new connection.
    fn fail(&self, job: &Job, err: DbError) {
        if self.answered {
            return;
        }
        (self.deliver)(match job {
            Job::Check(_) => return,
            Job::Open => Report::Opened {
                generation: self.generation,
                result: Err(err),
            },
            Job::Run(run) => Report::Run {
                tab: run.tab,
                job: run.job,
                update: RunUpdate::Ended(Err(err)),
            },
            Job::Commit(commit) => Report::Committed {
                tab: commit.tab,
                job: commit.job,
                result: Err(ApplyError::NotCommitted(Box::new(err))),
            },
            Job::Apply(apply) => Report::Applied {
                tab: apply.tab,
                job: apply.job,
                result: Err(CommitError::Unread(Box::new(err))),
            },
            Job::Compare(compare) => Report::Compared {
                tab: compare.tab,
                job: compare.job,
                result: Err(err),
            },
            Job::Look(look) => Report::Looked {
                tab: look.tab,
                job: look.job,
                result: Err(err),
            },
            Job::Describe(describe, stop) => Report::Described {
                generation: self.generation,
                answer: match stop.is_requested() {
                    true => describe.stopped(),
                    false => describe.failed(err),
                },
            },
            Job::Structure(structure) => Report::Structure {
                tab: structure.tab,
                job: structure.job,
                result: Err(err),
            },
            Job::Lookup(lookup) => Report::Lookup {
                tab: lookup.tab,
                job: lookup.job,
                result: Err(err),
            },
            Job::Details(details) => Report::Details {
                tab: details.tab,
                job: details.job,
                result: Err(err),
            },
            Job::Definition(definition) => Report::Definition {
                tab: definition.tab,
                job: definition.job,
                result: Err(err),
            },
        });
    }
}
