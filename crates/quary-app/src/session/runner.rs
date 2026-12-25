//! Carries out one session's jobs: steps its machine and does what each step asks, on whatever
//! thread owns the runner.

use std::collections::VecDeque;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use quary_core::changes::{self, ApplyError, Checks, CommitError, commit_open};
use quary_core::driver::{Cancel, Event as DriverEvent, OnDisconnected, RunOptions, Session, Transaction};
use quary_core::error::DbError;
use quary_core::object::ObjectRef;
use quary_core::schema::{SchemaObject, TableStructure, Ticket};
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
    /// Commit the transaction the tab's runs left open.
    Commit(CommitJob),
    /// Commit the edits staged in a table tab.
    Apply(Box<ApplyJob>),
    /// Ask how the rows of a commit nobody confirmed stand now.
    Compare(CompareJob),
    /// Read a row a commit missed again.
    Look(LookJob),
    Describe(Describe),
    /// Read one table's structure for a table tab.
    Structure(StructureJob),
    /// Read what the structure side of a table tab shows.
    Details(DetailsJob),
}

impl Job {
    /// What ends the wait for a new connection, for a job that can be stopped.
    fn stop(&self) -> Option<&Stop> {
        match self {
            Job::Open | Job::Describe(_) | Job::Details(_) => None,
            Job::Run(run) => Some(&run.stop),
            Job::Commit(commit) => Some(&commit.stop),
            Job::Apply(apply) => Some(&apply.stop),
            Job::Compare(compare) => Some(&compare.stop),
            Job::Look(look) => Some(&look.stop),
            Job::Structure(structure) => Some(&structure.stop),
        }
    }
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

    /// The answer when the piece could not be read.
    pub fn failed(&self, err: DbError) -> Described {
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

pub struct DetailsJob {
    pub tab: TabId,
    /// The structure side's count of reads, so it can drop what a replaced one still sends.
    pub job: u64,
    pub object: SchemaObject,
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
        let kind = self.object.kind;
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
    /// The job in hand already ran once, on a connection that dropped under it.
    repeating: bool,
    /// The job in hand has said how it ended, although its connection dropped.
    answered: bool,
    /// Where the transaction stood after the last job, on the open connection.
    transaction: Transaction,
}

impl Runner {
    pub fn new(source: Source, deliver: Deliver, generation: u64) -> Runner {
        Runner {
            generation,
            source,
            deliver,
            seq: Seq::default(),
            state: State::Idle,
            session: None,
            repeating: false,
            answered: false,
            transaction: Transaction::Idle,
        }
    }

    /// Takes `job` from start to end: connecting, reconnecting and reporting on the way.
    pub fn handle(&mut self, job: &Job) {
        self.repeating = false;
        self.answered = false;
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
                Some(match self.source.connect() {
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
            Effect::Wait { attempt, delay } => Some(match job.stop() {
                Some(stop) if stop.wait(delay) => Event::Stopped { attempt },
                Some(_) => Event::Due { attempt },
                None => {
                    std::thread::sleep(delay);
                    Event::Due { attempt }
                }
            }),
            Effect::Run => {
                let was_connected = self.session.is_some();
                let ran = self.run(job);
                self.repeating |= was_connected;
                Some(ran)
            }
            Effect::Fail(err) => {
                self.fail(job, err);
                None
            }
        }
    }

    /// Runs `job` on the open connection. A commit of edits leaves no transaction of its own
    /// behind: when it is not known to have ended, the connection is closed, which rolls it back,
    /// and the next job opens another. One the user opened before it is never ended.
    fn run(&mut self, job: &Job) -> Event {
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
                if answer.is_err() && session.is_closed() {
                    return Event::Dropped {
                        err: DbError::new("the connection closed"),
                        repeatable: true,
                    };
                }
                deliver(Report::Described { generation, answer });
                Event::Returned
            }
            Job::Details(details) => match details.read(session) {
                Err(err) if session.is_closed() => Event::Dropped {
                    err,
                    repeatable: !self.repeating,
                },
                result => {
                    deliver(Report::Details {
                        tab: details.tab,
                        job: details.job,
                        result,
                    });
                    Event::Returned
                }
            },
            Job::Structure(structure) if structure.stop.is_requested() => Event::Returned,
            Job::Structure(structure) => {
                structure.stop.arm(session.canceller());
                let result = session.table_structure(&structure.table);
                structure.stop.disarm();
                if structure.stop.is_requested() {
                    return Event::Returned;
                }
                if result.is_err() && session.is_closed() {
                    return Event::Dropped {
                        err: DbError::new("the connection closed"),
                        repeatable: true,
                    };
                }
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
                let lost = session.is_closed();
                self.transaction = if lost {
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
                if lost {
                    Event::Dropped {
                        err: DbError::new("the connection closed"),
                        repeatable: false,
                    }
                } else {
                    Event::Returned
                }
            }
            Job::Apply(apply) => {
                let was_open = session.transaction_state() != Transaction::Idle;
                let is_users = was_open && apply.may_meet_users_transaction;
                apply.stop.arm(session.canceller());
                let stopped = || apply.stop.is_requested();
                let committing = || changes::commit(session, &apply.commit, &stopped, &mut |_| {});
                let result = catch_unwind(AssertUnwindSafe(committing)).unwrap_or(Err(CommitError::Panicked));
                apply.stop.disarm();
                if apply.stop.is_disconnected() {
                    return Event::Returned;
                }
                let lost = session.is_closed();
                if lost && matches!(result, Err(CommitError::Unread(_))) && !stopped() {
                    return Event::Dropped {
                        err: DbError::new("the connection closed"),
                        repeatable: true,
                    };
                }
                if let Some(err) = result.as_ref().err().and_then(CommitError::server_error) {
                    diagnostics::statement_failed(err);
                }
                let is_unconfirmed = result.as_ref().is_err_and(CommitError::is_unconfirmed);
                let left = session.transaction_state();
                let is_over = lost || (!is_users && (is_unconfirmed || left != Transaction::Idle));
                self.transaction = if is_over { Transaction::Idle } else { left };
                deliver(Report::Applied {
                    tab: apply.tab,
                    job: apply.job,
                    result,
                });
                if is_over {
                    self.session = None;
                }
                Event::Returned
            }
            Job::Compare(compare) if compare.stop.is_requested() => Event::Returned,
            Job::Compare(compare) => {
                let was_open = session.transaction_state() != Transaction::Idle;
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
                let lost = session.is_closed();
                if lost && !panicked && result.is_err() && !compare.stop.is_requested() {
                    return Event::Dropped {
                        err: DbError::new("the connection closed"),
                        repeatable: true,
                    };
                }
                let is_over = lost || (!was_open && (panicked || session.transaction_state() != Transaction::Idle));
                deliver(Report::Compared {
                    tab: compare.tab,
                    job: compare.job,
                    result,
                });
                if is_over {
                    self.session = None;
                }
                Event::Returned
            }
            Job::Look(look) if look.stop.is_requested() => Event::Returned,
            Job::Look(look) => {
                look.stop.arm(session.canceller());
                let reading = || changes::read_again(session, &look.sql);
                let caught = catch_unwind(AssertUnwindSafe(reading));
                let panicked = caught.is_err();
                let result = caught.unwrap_or_else(|_| Err(DbError::new("Quary failed while it read it")));
                look.stop.disarm();
                if look.stop.is_disconnected() {
                    return Event::Returned;
                }
                if !panicked && result.is_err() && session.is_closed() && !look.stop.is_requested() {
                    return Event::Dropped {
                        err: DbError::new("the connection closed"),
                        repeatable: true,
                    };
                }
                deliver(Report::Looked {
                    tab: look.tab,
                    job: look.job,
                    result,
                });
                if panicked {
                    self.session = None;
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
                let mut sent = false;
                let mut held = self.transaction;
                run.stop.arm(session.canceller());
                let options = RunOptions {
                    row_cap: run.row_cap,
                    read_only: self.repeating,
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
                            DriverEvent::Failed(err) => diagnostics::statement_failed(err),
                            DriverEvent::Transaction(transaction) => held = *transaction,
                            _ => {}
                        }
                        send(RunUpdate::Event(event));
                    },
                );
                run.stop.disarm();
                if run.stop.is_disconnected() {
                    return Event::Returned;
                }
                let closed = session.is_closed();
                match result {
                    result if closed && held != Transaction::Idle => {
                        let answered = || DbError::new("the connection closed after the statement was answered");
                        let err = result.err().unwrap_or_else(answered);
                        send(RunUpdate::Ended(Err(err.clone())));
                        self.answered = true;
                        self.transaction = Transaction::Idle;
                        Event::Dropped { err, repeatable: false }
                    }
                    Err(err) if closed && !run.stop.is_requested() => Event::Dropped {
                        err,
                        repeatable: !sent && repeatable(&run.sql, self.source.driver.dialect().flavor()),
                    },
                    result => {
                        self.transaction = session.transaction_state();
                        send(RunUpdate::Ended(result));
                        Event::Returned
                    }
                }
            }
        }
    }

    /// Reports that `job` never ran or lost its connection, unless it has said so already: a commit
    /// and a run inside a transaction do at once, before the wait for a new connection.
    fn fail(&self, job: &Job, err: DbError) {
        if self.answered {
            return;
        }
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
            Job::Describe(describe) => Report::Described {
                generation: self.generation,
                answer: describe.failed(err),
            },
            Job::Structure(structure) => Report::Structure {
                tab: structure.tab,
                job: structure.job,
                result: Err(err),
            },
            Job::Details(details) => Report::Details {
                tab: details.tab,
                job: details.job,
                result: Err(err),
            },
        });
    }
}
