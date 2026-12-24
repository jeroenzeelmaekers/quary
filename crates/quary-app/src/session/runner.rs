//! Carries out one session's jobs: steps its machine and does what each step asks, on whatever
//! thread owns the runner.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use quary_core::driver::{Event as DriverEvent, RunOptions, Session, Transaction};
use quary_core::error::DbError;
use quary_core::object::ObjectRef;
use quary_core::schema::Ticket;
use quary_core::script::{OnError, run_script};
use quary_core::session::{Health, Stop, only_reads};
use rune::machine::Seq;

use crate::diagnostics;
use crate::source::Source;
use crate::workspace::TabId;

use super::drops::{Drops, Link, Loss, cut_short, unsent};
use super::machine::{Effect, Event, State, Then, step};
use super::{Deliver, Described, Report, RunUpdate};

/// How long a session that may be dead has to give a sign of life.
const CHECK_LIMIT: Duration = Duration::from_secs(5);

pub enum Job {
    /// Read what the sidebar and the status bar show.
    Open,
    Run(RunJob),
    Describe(Describe),
    /// Read one table's structure for a table tab.
    Structure(StructureJob),
    /// Look whether the connection that holds this tab's transaction is still there.
    Check(TabId),
}

/// A piece of the catalog the sidebar asked for, with the ticket its answer is stored under.
#[derive(Clone, Debug)]
pub enum Describe {
    Schemas(Ticket),
    Objects(Ticket, Option<String>),
}

impl Describe {
    fn answer(&self, session: &mut dyn Session) -> Described {
        match self {
            Describe::Schemas(ticket) => Described::Schemas(*ticket, session.schemas()),
            Describe::Objects(ticket, schema) => {
                Described::Objects(*ticket, schema.clone(), session.schema_objects(schema.as_deref()))
            }
        }
    }

    fn failed(&self, err: DbError) -> Described {
        match self {
            Describe::Schemas(ticket) => Described::Schemas(*ticket, Err(err)),
            Describe::Objects(ticket, schema) => Described::Objects(*ticket, schema.clone(), Err(err)),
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
}

pub struct StructureJob {
    pub tab: TabId,
    /// The tab's count of jobs, so it can drop what a replaced one still sends.
    pub job: u64,
    pub table: ObjectRef,
    pub stop: Arc<Stop>,
}

/// A job for one tab's own session, or for its second one: a count, so it never holds up a
/// page.
pub enum TabJob {
    Run(RunJob),
    Structure(StructureJob),
    Count(RunJob),
}

impl TabJob {
    pub fn tab(&self) -> TabId {
        match self {
            TabJob::Run(run) | TabJob::Count(run) => run.tab,
            TabJob::Structure(structure) => structure.tab,
        }
    }

    pub fn stop(&self) -> &Arc<Stop> {
        match self {
            TabJob::Run(run) | TabJob::Count(run) => &run.stop,
            TabJob::Structure(structure) => &structure.stop,
        }
    }

    pub(super) fn into_job(self) -> Job {
        match self {
            TabJob::Run(run) | TabJob::Count(run) => Job::Run(run),
            TabJob::Structure(structure) => Job::Structure(structure),
        }
    }
}

pub struct Runner {
    generation: u64,
    source: Source,
    deliver: Deliver,
    seq: Seq,
    state: State,
    session: Option<Box<dyn Session>>,
    /// The job in hand already ran once, on a connection that dropped under it.
    repeating: bool,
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
    pub fn new(source: Source, deliver: Deliver, generation: u64, drops: Drops, link: Arc<Link>) -> Runner {
        Runner {
            generation,
            source,
            deliver,
            seq: Seq::default(),
            state: State::Idle,
            session: None,
            repeating: false,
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
        self.lose(false);
    }

    /// Takes `job` from start to end: connecting, reconnecting and reporting on the way.
    pub fn handle(&mut self, job: &Job) {
        if let Job::Check(tab) = job {
            self.check(*tab);
            return;
        }
        self.repeating = false;
        self.held = false;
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
                if matches!(health, Health::Connected | Health::Lost(_)) {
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
                let (deliver, generation) = (&self.deliver, self.generation);
                let tunnel_open = || deliver(Report::TunnelOpened { generation });
                Some(match self.source.connect_noting(&tunnel_open) {
                    Ok(session) => {
                        self.session = Some(session);
                        self.link.open.store(true, Ordering::Relaxed);
                        Event::Opened { attempt }
                    }
                    Err(err) => {
                        diagnostics::connect_failed(&self.source, &err);
                        Event::OpenFailed { attempt, err }
                    }
                })
            }
            Effect::Wait { attempt, delay } => {
                self.held = true;
                let stop = match job {
                    Job::Run(RunJob { stop, .. }) | Job::Structure(StructureJob { stop, .. }) => Some(&**stop),
                    Job::Open | Job::Describe(_) | Job::Check(_) => None,
                };
                Some(if self.drops.wait(stop, delay) {
                    Event::Stopped { attempt }
                } else {
                    Event::Due { attempt }
                })
            }
            Effect::Run => Some(self.start(job)),
            Effect::Fail(err) => {
                self.fail(job, err);
                None
            }
        }
    }

    /// Runs `job` unless its tab has to hear of a loss first, or the connection died while idle.
    fn start(&mut self, job: &Job) -> Event {
        if let Job::Run(run) = job {
            if self.tells_loss(run) {
                return Event::Returned;
            }
            let flavor = self.source.driver.dialect().flavor();
            let mut statements = run.statements.iter().filter_map(|range| run.sql.get(range.clone()));
            let touches = run.heard.is_some() && !statements.all(|sql| only_reads(sql, flavor));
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
    /// on are gone. The tab drops this when another run replaced this one, and the next is told.
    fn tells_loss(&mut self, run: &RunJob) -> bool {
        let (Some(heard), Some(loss)) = (run.heard, &self.loss) else {
            return false;
        };
        if loss.number == heard {
            self.loss = None;
            self.note_owed();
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

    fn lose(&mut self, transaction: bool) -> u64 {
        let loss = Loss::new(transaction);
        let number = loss.number;
        self.loss = Some(loss);
        self.touched = false;
        self.transaction = Transaction::Idle;
        self.note_owed();
        number
    }

    /// The driver gave the connection up after `run` was stopped, and opens another for the next
    /// one, which its tab has to hear of first when it kept anything on the old one.
    fn let_go(&mut self, run: &RunJob, transaction: bool) {
        if !self.touched {
            return;
        }
        self.lose(transaction);
        if transaction {
            (self.deliver)(Report::TransactionLost { tab: run.tab });
        }
    }

    /// Whether `job` may wait for a new connection by itself: it only reads, and its tab kept
    /// nothing on the old one.
    fn may_wait(&self, job: &Job) -> bool {
        match job {
            Job::Open | Job::Describe(_) | Job::Structure(_) | Job::Check(_) => true,
            Job::Run(run) => {
                !self.touched
                    && self.transaction == Transaction::Idle
                    && self.loss.is_none()
                    && only_reads(&run.sql, self.source.driver.dialect().flavor())
            }
        }
    }

    /// Looks whether the connection died while idle, before `job` is sent on it: only for a tab's
    /// job, and only after another session lost its connection. A session that may hold a
    /// transaction is sent nothing, since even a question could change what the transaction may
    /// still do.
    fn found_dead(&mut self, job: &Job) -> Option<Event> {
        let drops = self.drops.count();
        if self.repeating || drops == self.seen || !matches!(job, Job::Run(_) | Job::Structure(_)) {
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
        let transaction = self.transaction != Transaction::Idle;
        Some(self.dropped(job, err, |_| unsent(transaction), true))
    }

    /// The connection under `job` is gone. A job that may not wait for the next one ends now, with
    /// what `told` makes of the error, and its tab hears what it lost.
    fn dropped(&mut self, job: &Job, err: DbError, told: impl FnOnce(DbError) -> DbError, may_run: bool) -> Event {
        self.drops.add();
        self.link.open.store(false, Ordering::Relaxed);
        let waits = may_run && self.may_wait(job);
        match job {
            _ if waits => Event::Dropped { err, then: Then::Run },
            Job::Run(run) => {
                let is_plain = self.may_wait(job);
                if run.heard.is_some() && !is_plain {
                    let number = self.lose(self.transaction != Transaction::Idle);
                    self.send(run, RunUpdate::Lost(number));
                }
                Event::Dropped {
                    err: if is_plain { err } else { told(err) },
                    then: Then::Ended,
                }
            }
            Job::Structure(_) | Job::Check(_) => Event::Dropped { err, then: Then::Ended },
            Job::Open | Job::Describe(_) => Event::Dropped {
                then: Then::Fail(err.clone()),
                err,
            },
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
        self.lose(true);
        let err = DbError::new("the connection closed");
        step(&mut self.seq, &mut self.state, Event::FoundDead { err });
        (self.deliver)(Report::TransactionLost { tab });
    }

    /// Runs `job` on the open connection; `again` when a connection dropped under it before.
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
            Job::Describe(describe) => {
                let answer = describe.answer(session);
                if let Some(err) = answer.error().filter(|_| session.is_closed()) {
                    let err = err.clone();
                    return self.dropped(job, err, |err| err, !again);
                }
                deliver(Report::Described { generation, answer });
                Event::Returned
            }
            Job::Check(_) => Event::Returned,
            Job::Structure(structure) if structure.stop.is_requested() => Event::Returned,
            Job::Structure(structure) => {
                let result = match session.table_structure(&structure.table) {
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
            Job::Run(run) if run.stop.is_requested() => Event::Returned,
            Job::Run(run) => {
                let send = |update| {
                    deliver(Report::Run {
                        tab: run.tab,
                        job: run.job,
                        update,
                    })
                };
                let mut sent = false;
                let (mut before, mut transaction) = (self.transaction, self.transaction);
                run.stop.arm(session.canceller());
                let options = RunOptions {
                    row_cap: run.row_cap,
                    read_only,
                    ..RunOptions::default()
                };
                let stopped = || run.stop.is_requested();
                let result = run_script(
                    session,
                    &run.sql,
                    &run.statements,
                    &options,
                    run.on_error,
                    &stopped,
                    &mut |event| {
                        sent |= !matches!(event, DriverEvent::Statement(_));
                        match &event {
                            DriverEvent::Transaction(now) => (before, transaction) = (transaction, *now),
                            DriverEvent::Failed(err) => diagnostics::statement_failed(err),
                            _ => {}
                        }
                        send(RunUpdate::Event(event));
                    },
                );
                run.stop.disarm();
                self.transaction = transaction;
                match result {
                    Err(err) if session.is_closed() => {
                        let held = self.transaction != Transaction::Idle;
                        self.dropped(job, err, |err| cut_short(err, held), !again && !sent)
                    }
                    result => {
                        let replaced = session.is_closed();
                        send(RunUpdate::Ended(result));
                        if replaced {
                            self.let_go(run, before != Transaction::Idle);
                        }
                        Event::Returned
                    }
                }
            }
        }
    }

    fn fail(&self, job: &Job, err: DbError) {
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
            Job::Describe(describe) => Report::Described {
                generation: self.generation,
                answer: describe.failed(err),
            },
            Job::Structure(structure) => Report::Structure {
                tab: structure.tab,
                job: structure.job,
                result: Err(err),
            },
        });
    }
}
