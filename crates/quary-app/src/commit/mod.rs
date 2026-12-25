//! One commit of staged changes, whatever they change: how it goes, what is said of it, and the
//! sheets that show it before it is sent and before it is dropped. [`Flow`] is the state; its owner
//! holds the changes, sends them and hears from the server.

mod machine;
mod preview;
mod view;
mod words;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use quary_core::changes::{CommitError, Standing};
use quary_core::session::Stop;
use rune::machine::{Effects, Seq};

pub use machine::Phase;
pub use preview::Preview;
pub use view::{DiscardSheet, Item, PreviewSheet, Strip, button};
pub use words::{Cause, Words, sentence};

use machine::{Effect, End, Event};

/// Why a commit or a comparison came to nothing, for the user to read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failure {
    pub why: String,
    /// What the server adds to it.
    pub details: Vec<String>,
}

impl Failure {
    pub fn new(why: impl Into<String>) -> Failure {
        Failure {
            why: why.into(),
            details: Vec::new(),
        }
    }
}

/// How a commit ended. `error` is for the question that waits for it, which says itself that nothing
/// was committed or that nobody knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Saved,
    Refused { failure: Failure, error: String },
    Unknown { cause: Cause, error: String },
}

impl From<Result<(), CommitError>> for Outcome {
    fn from(result: Result<(), CommitError>) -> Outcome {
        let Err(error) = result else {
            return Outcome::Saved;
        };
        if error.is_unconfirmed() {
            let cause = match error {
                CommitError::Panicked => Cause::Panicked,
                _ => Cause::Dropped,
            };
            return Outcome::Unknown {
                cause,
                error: error.to_string(),
            };
        }
        let server = error.server_error();
        let details = server.map(|error| error.detail.iter().chain(&error.hint).cloned().collect());
        Outcome::Refused {
            failure: Failure {
                why: sentence(&error),
                details: details.unwrap_or_default(),
            },
            error: error.to_string(),
        }
    }
}

/// What the owner of the changes does next.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    /// The changes are saved: drop them and read again what they changed.
    Saved,
    /// Read again what the changes are about.
    Reload,
}

/// What a job carries to the server: the number its answer comes back with and how it is stopped.
#[derive(Clone)]
pub struct Begun {
    pub job: u64,
    pub stop: Arc<Stop>,
}

/// The commit in flight, or how the last one ended.
pub struct Flow {
    words: &'static Words,
    seq: Seq,
    phase: Phase,
    stop: Arc<Stop>,
    failure: Option<Failure>,
    /// Why the last commit nobody confirmed was not.
    cause: Cause,
    /// What became of the last commit asked for, for a question that waits for it.
    answer: Option<Result<(), String>>,
}

fn not_committed(why: &str) -> String {
    format!("Not committed: {why}")
}

impl Flow {
    pub fn new(words: &'static Words) -> Flow {
        Flow {
            words,
            seq: Seq::default(),
            phase: Phase::default(),
            stop: Arc::default(),
            failure: None,
            cause: Cause::default(),
            answer: None,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Whether the server is asked to commit, or how what was committed stands.
    pub fn is_waiting(&self) -> bool {
        self.phase.attempt().is_some()
    }

    /// Whether the commit in flight was asked to stop before.
    pub fn is_stopping(&self) -> bool {
        matches!(self.phase, Phase::Running { stopping: true, .. })
    }

    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    /// What became of the last commit asked for: nothing, or what is said of it.
    pub fn answer(&self) -> Option<&Result<(), String>> {
        self.answer.as_ref()
    }

    /// Starts a commit, unless one runs or nobody knows how the last one ended.
    #[must_use = "the server does not hear of the commit unless its job is sent"]
    pub fn begin(&mut self) -> Option<Begun> {
        let begun = self.start(Event::Commit)?;
        self.failure = None;
        self.answer = None;
        Some(begun)
    }

    /// Starts to ask how what was committed stands, where that can tell something new.
    #[must_use = "the server is not asked unless the job is sent"]
    pub fn begin_compare(&mut self) -> Option<Begun> {
        self.start(Event::Compare)
    }

    fn start(&mut self, event: Event) -> Option<Begun> {
        let effect = self.step(event).into_iter().next()?;
        let (Effect::Apply { attempt } | Effect::Compare { attempt }) = effect else {
            return None;
        };
        self.stop = Arc::default();
        Some(Begun {
            job: u64::from(attempt.0),
            stop: self.stop.clone(),
        })
    }

    /// The changes could not be written as SQL, so there was nothing to send. Says nothing while a
    /// commit runs or its outcome is unknown.
    pub fn not_written(&mut self, failure: Failure) {
        if self.phase.is_free() {
            self.step(Event::NotSent);
            self.failure = Some(failure);
        }
    }

    /// A commit was asked for and nothing was sent, unless the last one is still open.
    pub fn refuse(&mut self, why: &str) {
        if self.phase.is_free() {
            self.answer = Some(Err(not_committed(why)));
        }
    }

    /// The job of the commit in flight.
    pub fn committing(&self) -> Option<u64> {
        let attempt = self.phase.attempt().filter(|_| self.phase.is_running())?;
        Some(u64::from(attempt.0))
    }

    /// Hears how the commit `job` ended; `None` when that is not the one in flight, such as one that was
    /// let go of.
    #[must_use = "the changes are still staged after a commit that saved them"]
    pub fn ended(&mut self, job: u64, outcome: Outcome) -> Option<Next> {
        let attempt = self.phase.attempt().filter(|_| self.phase.is_running())?;
        if u64::from(attempt.0) != job {
            return None;
        }
        self.failure = None;
        let (end, answer) = match outcome {
            Outcome::Saved => (End::Saved, Ok(())),
            Outcome::Refused { failure, error } => {
                self.failure = Some(failure);
                (End::Refused, Err(not_committed(&error)))
            }
            Outcome::Unknown { cause, error } => {
                self.cause = cause;
                (End::Unknown, Err(format!("Commit not confirmed: {error}")))
            }
        };
        self.answer = Some(answer);
        Some(self.next(Event::Ended { attempt, end }))
    }

    /// Hears what comparing said as `job`; `None` when that is not the one awaited. The error says
    /// what kept the server from telling.
    #[must_use = "what the changes are about may have to be read again"]
    pub fn compared(&mut self, job: u64, result: Result<Standing, String>) -> Option<Next> {
        let attempt = self.phase.attempt().filter(|_| !self.phase.is_running())?;
        if u64::from(attempt.0) != job {
            return None;
        }
        let standing = result.as_ref().ok().copied();
        self.failure = result.err().map(Failure::new);
        Some(self.next(Event::Compared { attempt, standing }))
    }

    /// Asks the server to stop the commit, or gives up comparing.
    pub fn stop(&mut self) {
        for effect in self.step(Event::Stop) {
            if effect == Effect::Cancel {
                self.stop.request();
            }
        }
    }

    /// The session is let go of, with whatever it was doing for the changes.
    pub fn let_go(&mut self) {
        if self.phase.is_running() {
            let why = "Commit not confirmed: Quary disconnected before the server answered";
            self.answer = Some(Err(why.to_owned()));
            self.cause = Cause::Disconnected;
        }
        self.step(Event::LetGo);
    }

    /// Something was staged or taken back. Returns whether that put away what was said of the last
    /// commit.
    pub fn edited(&mut self) -> bool {
        self.step(Event::Edited);
        let is_put_away = self.phase == Phase::Idle;
        if is_put_away {
            self.failure = None;
            self.answer = None;
        }
        is_put_away
    }

    /// Every change was dropped. Returns whether the last commit may have saved them all the same,
    /// or `None` when the server is still asked about them, so they cannot be dropped.
    #[must_use = "the changes cannot be dropped while the server is asked about them"]
    pub fn discarded(&mut self) -> Option<bool> {
        if self.is_waiting() {
            return None;
        }
        let may_be_saved = !self.phase.is_free();
        self.step(Event::Discarded);
        self.failure = None;
        self.answer = None;
        Some(may_be_saved)
    }

    fn step(&mut self, event: Event) -> Effects<Effect> {
        machine::step(&mut self.seq, &mut self.phase, event)
    }

    fn next(&mut self, event: Event) -> Next {
        match self.step(event).into_iter().next() {
            Some(Effect::Saved) => Next::Saved,
            Some(Effect::Reload) => Next::Reload,
            _ => Next::Nothing,
        }
    }
}
