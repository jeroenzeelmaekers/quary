//! Carries out one session's jobs: steps its machine and does what each step asks, on whatever
//! thread owns the runner.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use quary_core::driver::{Event as DriverEvent, Finish, RunOptions, Session, Transaction};
use quary_core::error::DbError;
use quary_core::object::ObjectRef;
use quary_core::schema::Ticket;
use quary_core::script::{OnError, run_script};
use quary_core::session::{Stop, repeatable};
use rune::machine::Seq;

use crate::diagnostics;
use crate::source::Source;
use crate::workspace::TabId;

use super::machine::{Effect, Event, State, step};
use super::{Deliver, Described, Report, RunUpdate};

pub enum Job {
    /// Read what the sidebar and the status bar show.
    Open,
    Run(RunJob),
    Describe(Describe),
    /// Read one table's structure for a table tab.
    Structure(StructureJob),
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

/// Counts the connections a workspace's sessions lost, since one that drops tells the others that
/// theirs may be dead too, as after the server restarts.
#[derive(Clone, Default)]
pub struct Drops(Arc<AtomicU64>);

pub struct Runner {
    generation: u64,
    source: Source,
    deliver: Deliver,
    seq: Seq,
    state: State,
    session: Option<Box<dyn Session>>,
    /// The job in hand already ran once, on a connection that dropped under it.
    repeating: bool,
    /// Where the transaction stood after the last statement, on the open connection.
    transaction: Transaction,
    drops: Drops,
    /// What `drops` stood at when this connection was last known to work.
    seen: u64,
}

impl Runner {
    pub fn new(source: Source, deliver: Deliver, generation: u64, drops: Drops) -> Runner {
        Runner {
            generation,
            source,
            deliver,
            seq: Seq::default(),
            state: State::Idle,
            session: None,
            repeating: false,
            transaction: Transaction::Idle,
            drops,
            seen: 0,
        }
    }

    /// Takes `job` from start to end: connecting, reconnecting and reporting on the way.
    pub fn handle(&mut self, job: &Job) {
        self.repeating = false;
        let mut events = VecDeque::from([Event::Job]);
        while let Some(event) = events.pop_front() {
            for effect in step(&mut self.seq, &mut self.state, event) {
                events.extend(self.carry_out(effect, job));
            }
        }
    }

    fn carry_out(&mut self, effect: Effect, job: &Job) -> Option<Event> {
        match effect {
            Effect::Report(health) => {
                diagnostics::health(&health);
                (self.deliver)(Report::Health {
                    generation: self.generation,
                    health,
                });
                None
            }
            Effect::Connect { attempt } => {
                self.session = None;
                self.transaction = Transaction::Idle;
                self.seen = self.drops.0.load(Ordering::Relaxed);
                let (deliver, generation) = (&self.deliver, self.generation);
                let tunnel_open = || deliver(Report::TunnelOpened { generation });
                Some(match self.source.connect_noting(&tunnel_open) {
                    Ok(session) => {
                        self.session = Some(session);
                        Event::Opened { attempt }
                    }
                    Err(err) => {
                        diagnostics::connect_failed(&self.source, &err);
                        Event::OpenFailed { attempt, err }
                    }
                })
            }
            Effect::Wait { attempt, delay } => Some(match job {
                Job::Run(RunJob { stop, .. }) | Job::Structure(StructureJob { stop, .. }) if stop.wait(delay) => {
                    Event::Stopped { attempt }
                }
                Job::Run(_) | Job::Structure(_) => Event::Due { attempt },
                Job::Open | Job::Describe(_) => {
                    std::thread::sleep(delay);
                    Event::Due { attempt }
                }
            }),
            Effect::Run => {
                let ran = match self.found_dead(job) {
                    Some(dropped) => dropped,
                    None => {
                        let again = std::mem::replace(&mut self.repeating, true);
                        once(self.run(job, again), again)
                    }
                };
                if matches!(ran, Event::Dropped { .. }) {
                    self.drops.0.fetch_add(1, Ordering::Relaxed);
                }
                Some(ran)
            }
            Effect::Fail(err) => {
                self.fail(job, err);
                None
            }
        }
    }

    /// Looks whether the connection died while idle, before `job` is sent on it: only for a tab's
    /// job, and only after another session lost its connection. The job has not run, so it waits
    /// for the new connection whatever it does, unless it belongs to a transaction that is gone.
    fn found_dead(&mut self, job: &Job) -> Option<Event> {
        let drops = self.drops.0.load(Ordering::Relaxed);
        if self.repeating || drops == self.seen || !matches!(job, Job::Run(_) | Job::Structure(_)) {
            return None;
        }
        self.seen = drops;
        let session = self.session.as_deref_mut()?;
        let err = session.server_info().err()?;
        session.is_closed().then_some(Event::Dropped {
            err,
            repeatable: self.transaction == Transaction::Idle,
        })
    }

    /// Runs `job` on the open connection; `again` when a connection dropped under it before.
    fn run(&mut self, job: &Job, again: bool) -> Event {
        let Some(session) = self.session.as_deref_mut() else {
            return Event::Dropped {
                err: DbError::new("not connected"),
                repeatable: true,
            };
        };
        let (deliver, generation) = (&self.deliver, self.generation);
        match job {
            Job::Open => {
                let opened = session.server_info().and_then(|info| Ok((info, session.objects()?)));
                match opened {
                    Err(err) if session.is_closed() => Event::Dropped { err, repeatable: true },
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
                    return Event::Dropped {
                        err: err.clone(),
                        repeatable: true,
                    };
                }
                deliver(Report::Described { generation, answer });
                Event::Returned
            }
            Job::Structure(structure) if structure.stop.is_requested() => Event::Returned,
            Job::Structure(structure) => {
                let result = match session.table_structure(&structure.table) {
                    Err(err) if session.is_closed() => return Event::Dropped { err, repeatable: true },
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
                let mut transaction = self.transaction;
                run.stop.arm(session.canceller());
                let options = RunOptions {
                    row_cap: run.row_cap,
                    read_only: again,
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
                            DriverEvent::Transaction(now) => transaction = *now,
                            DriverEvent::Finished(Finish::Cancelled) => transaction = Transaction::Idle,
                            DriverEvent::Failed(err) => diagnostics::statement_failed(err),
                            _ => {}
                        }
                        send(RunUpdate::Event(event));
                    },
                );
                run.stop.disarm();
                self.transaction = transaction;
                match result {
                    Err(err) if session.is_closed() => Event::Dropped {
                        err,
                        repeatable: !sent
                            && self.transaction == Transaction::Idle
                            && repeatable(&run.sql, self.source.driver.dialect().flavor()),
                    },
                    result => {
                        send(RunUpdate::Ended(result));
                        Event::Returned
                    }
                }
            }
        }
    }

    fn fail(&self, job: &Job, err: DbError) {
        (self.deliver)(match job {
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

/// A job repeats once: a connection that drops under it a second time ends it with the reason.
fn once(ran: Event, again: bool) -> Event {
    match ran {
        Event::Dropped { err, .. } if again => Event::Dropped { err, repeatable: false },
        ran => ran,
    }
}
