//! Runs a file on a thread of its own, on a session of its own, and tells how far it is ten times a
//! second at most.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use quary_core::diagnostics::{Level, Redacted};
use quary_core::error::DbError;
use quary_core::session::Stop;
use quary_core::sql_file::{Changes, End, FileError, Mode, Progress, Report, Watched, run_file};

use crate::diagnostics;
use crate::source::Source;

use super::run::Seen;

const TICK: Duration = Duration::from_millis(100);

/// The ticks between two requests to stop the statement in flight. Each opens a connection of its
/// own to the server.
const ASK_AGAIN: u32 = 20;

pub struct Job {
    pub source: Source,
    pub path: PathBuf,
    pub mode: Mode,
    pub stop: Arc<Stop>,
}

/// What a run says of itself.
pub enum Update {
    Progress(Seen),
    /// The only end of a run.
    Ended(Report),
}

pub type Deliver = Arc<dyn Fn(Update) + Send + Sync>;

/// The latest progress, which the run writes as often as it likes and the ticker takes.
#[derive(Default)]
struct Latest(Mutex<Held>);

#[derive(Default)]
struct Held {
    seen: Seen,
    is_new: bool,
}

impl Latest {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn keep(&self, seen: Seen) {
        *self.held() = Held { seen, is_new: true };
    }

    /// The progress nobody took yet.
    fn take(&self) -> Option<Seen> {
        let mut held = self.held();
        std::mem::take(&mut held.is_new).then(|| held.seen.clone())
    }
}

/// Ends the ticker and hands over the report when the run returns, also when it panicked: the
/// window would show it as running for ever otherwise.
struct Finished {
    ticker: Arc<Stop>,
    latest: Arc<Latest>,
    deliver: Deliver,
    report: Option<Report>,
}

impl Drop for Finished {
    fn drop(&mut self) {
        self.ticker.request();
        let report = self.report.take();
        let report = report.unwrap_or_else(|| interrupted(&self.latest.held().seen.progress));
        (self.deliver)(Update::Ended(report));
    }
}

/// The report of a run that broke off after `progress` through a fault of Quary's own. Nothing says
/// whether a transaction was open or being saved then.
fn interrupted(progress: &Progress) -> Report {
    let fault = FileError {
        statement: progress.statements + progress.failed + 1,
        line: progress.line,
        text: progress.current.clone(),
        error: DbError::new("Quary ran into a problem of its own and closed the connection"),
    };
    Report {
        end: End::Lost(Box::new(fault)),
        changes: Changes::Unknown,
        statements: progress.statements,
        failed: progress.failed,
        rows: progress.rows,
        errors: Vec::new(),
        held: 0,
    }
}

/// Starts `job` and hands its updates to `deliver`, from threads of its own. `farewell` is let go of
/// once the run's connection is closed, so quitting waits for that.
pub fn start(job: Job, farewell: impl Send + 'static, deliver: Deliver) {
    let latest = Arc::new(Latest::default());
    let finished = Arc::new(Stop::default());
    let ticker = (finished.clone(), job.stop.clone(), latest.clone(), deliver.clone());
    let done = deliver.clone();
    let spawned = rune::task::spawn("quary.sql_file", move || {
        let mut finished = Finished {
            ticker: finished,
            latest: latest.clone(),
            deliver: done,
            report: None,
        };
        finished.report = Some(run(&job, &latest));
        drop(farewell);
    });
    if let Err(err) = spawned {
        deliver(Update::Ended(Report::not_started(DbError::new(err.to_string()))));
        return;
    }
    let _ = rune::task::spawn("quary.sql_file.progress", move || {
        let (finished, stop, latest, deliver) = ticker;
        tick(&finished, &stop, &latest, &deliver, ASK_AGAIN);
    });
}

/// Runs `job` on this thread, for a window without an app.
pub fn run_here(job: &Job) -> Vec<Update> {
    let latest = Latest::default();
    let report = run(job, &latest);
    latest
        .take()
        .map(Update::Progress)
        .into_iter()
        .chain([Update::Ended(report)])
        .collect()
}

/// Hands on the latest progress until the run returns. A stop is asked for again every `again`
/// ticks: one that came between two statements reached neither.
fn tick(finished: &Stop, stop: &Stop, latest: &Latest, deliver: &Deliver, again: u32) {
    let mut since_asked = 0;
    while !finished.wait(TICK) {
        if stop.is_requested() {
            since_asked += 1;
            if since_asked == again {
                since_asked = 0;
                stop.request();
            }
        }
        if let Some(seen) = latest.take() {
            deliver(Update::Progress(seen));
        }
    }
}

fn run(job: &Job, latest: &Latest) -> Report {
    diagnostics::note(Level::Info, &Redacted::fixed("A SQL file started"));
    let report = attempt(job, latest);
    note_end(&report);
    report
}

fn attempt(job: &Job, latest: &Latest) -> Report {
    let file = match Watched::open(&job.path) {
        Ok(file) => file,
        Err(err) => return Report::not_started(DbError::new(format!("The file could not be opened: {err}"))),
    };
    let total = file.size();
    let mut keep = |progress: &Progress| {
        latest.keep(Seen {
            progress: progress.clone(),
            total,
        });
    };
    keep(&Progress::default());
    let mut session = match job.source.connect() {
        Ok(session) => session,
        Err(err) => {
            diagnostics::connect_failed(&job.source, &err);
            return Report::not_started(err);
        }
    };
    job.stop.arm(session.canceller());
    let report = run_file(
        session.as_mut(),
        &file,
        job.source.driver.dialect().flavor().into(),
        job.mode,
        &|| job.stop.is_requested(),
        &|| file.check(),
        &mut keep,
    );
    job.stop.disarm();
    report
}

/// Logs how a run ended, and the SQLSTATE of its first error: neither the file's name nor a word
/// of what it holds.
fn note_end(report: &Report) {
    let (level, message) = match &report.end {
        End::Completed if report.failed > 0 => (Level::Warn, "A SQL file ran with errors"),
        End::Completed => (Level::Info, "A SQL file ran"),
        End::Stopped(_) | End::CopyFailed(_) => (Level::Warn, "A SQL file stopped at an error"),
        End::Cancelled => (Level::Info, "A SQL file was cancelled"),
        End::Changed => (Level::Warn, "A SQL file changed while it ran"),
        End::Lost(_) => (Level::Warn, "A SQL file lost its connection"),
    };
    diagnostics::note(level, &Redacted::fixed(message));
    let first = match &report.end {
        End::Stopped(fault) | End::CopyFailed(fault) | End::Lost(fault) => {
            report.errors.first().or(Some(fault.as_ref()))
        }
        End::Completed | End::Cancelled | End::Changed => report.errors.first(),
    };
    if let Some(first) = first.filter(|first| first.statement > 0) {
        diagnostics::statement_failed(&first.error);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    use quary_core::driver::Cancel;

    use super::*;

    #[test]
    fn progress_is_handed_on_once_and_a_stop_is_asked_for_until_the_run_returns() {
        struct Counting(Arc<AtomicUsize>);
        impl Cancel for Counting {
            fn cancel(&self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let asked = Arc::new(AtomicUsize::new(0));
        let (finished, stop, latest) = (Arc::new(Stop::default()), Stop::default(), Latest::default());
        stop.arm(Box::new(Counting(asked.clone())));
        stop.request();
        latest.keep(Seen::default());
        let (sent, seen) = mpsc::channel();
        let deliver: Deliver = Arc::new(move |update| {
            let _ = sent.send(matches!(update, Update::Progress(_)));
        });
        let ending = finished.clone();
        let ended = std::thread::spawn(move || {
            std::thread::sleep(TICK * 6);
            ending.request();
        });
        tick(&finished, &stop, &latest, &deliver, 2);
        ended.join().expect("the ending thread does not panic");
        assert!(asked.load(Ordering::Relaxed) >= 2, "one request and at least one more");
        assert_eq!(seen.try_iter().collect::<Vec<_>>(), [true]);
    }

    #[test]
    fn a_run_that_breaks_off_still_ends_with_where_it_was() {
        let (sent, seen) = mpsc::channel();
        let latest = Arc::new(Latest::default());
        latest.keep(Seen {
            progress: Progress {
                statements: 7,
                line: 12,
                ..Progress::default()
            },
            total: None,
        });
        drop(Finished {
            ticker: Arc::default(),
            latest,
            deliver: Arc::new(move |update| {
                if let Update::Ended(report) = update {
                    let _ = sent.send(report);
                }
            }),
            report: None,
        });
        let report = seen.try_recv().expect("a report was handed over");
        assert_eq!((report.statements, report.changes), (7, Changes::Unknown));
        assert!(matches!(report.end, End::Lost(fault) if fault.line == 12));
    }
}
