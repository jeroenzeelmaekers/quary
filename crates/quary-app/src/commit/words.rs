//! What is said of a commit. The strip and the cells of its owner take their words from here. The
//! closing question has its own (`workspace/confirm.rs`), for the same phases.

use std::fmt::Display;

use quary_core::changes::Standing;

use super::{Failure, Flow, Phase};

const COMMITTING: &str = "A commit is running";

/// `why` as a sentence of its own.
pub fn sentence(why: impl Display) -> String {
    let why = why.to_string();
    let mut chars = why.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => why,
    }
}

/// The sentences that name what the changes are about.
pub struct Words {
    /// Why the changes cannot be edited while nobody knows whether the last commit was saved.
    pub locked: &'static str,
    /// The same once comparing tells nothing new.
    pub locked_unknown: &'static str,
    /// The same once the commit was most likely saved.
    pub locked_saved: &'static str,
    /// What follows the reason that nobody confirmed the commit, after a comma.
    pub doubt: &'static str,
    pub comparing: &'static str,
    pub as_read: &'static str,
    pub changed: &'static str,
    /// So many are as they were read, of so many.
    pub mixed: fn(u64, u64) -> String,
    pub busy: &'static str,
    pub unknown: &'static str,
}

/// Why nobody knows whether a commit was saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cause {
    #[default]
    Dropped,
    Disconnected,
    Panicked,
}

impl Cause {
    fn sentence(self) -> &'static str {
        match self {
            Cause::Dropped => "The connection dropped before the server confirmed the commit",
            Cause::Disconnected => "You disconnected before the server confirmed the commit",
            Cause::Panicked => "Quary failed before the server confirmed the commit",
        }
    }
}

impl Flow {
    /// Why the staged changes cannot be edited now.
    pub fn locked(&self) -> Option<&'static str> {
        match self.phase {
            phase if phase.is_free() => None,
            Phase::Running { .. } => Some(COMMITTING),
            Phase::Compared(Standing::Changed) => Some(self.words.locked_saved),
            Phase::Compared(Standing::Unknown) => Some(self.words.locked_unknown),
            _ => Some(self.words.locked),
        }
    }

    /// Whether the last commit was most likely saved, though the server did not say so.
    pub fn is_probably_saved(&self) -> bool {
        self.phase == Phase::Compared(Standing::Changed)
    }

    /// How the staged changes stand, in the words that go after them.
    pub fn state_word(&self) -> &'static str {
        if self.is_probably_saved() {
            "probably saved"
        } else if self.phase.is_unconfirmed() {
            "not confirmed"
        } else {
            "not committed"
        }
    }

    /// What the tooltip over that says.
    pub fn state_help(&self) -> &'static str {
        if self.is_probably_saved() {
            "The last commit most likely saved the changes."
        } else if self.phase.is_unconfirmed() {
            "The last commit may have saved the changes."
        } else {
            "The changes are only in this tab until you commit them."
        }
    }

    /// What is said of the commit in flight, or of the last one. `changes` counts what is being
    /// committed, and `refused` says why nothing was.
    pub fn line(&self, changes: impl FnOnce() -> String, refused: impl FnOnce(&Failure) -> String) -> Option<String> {
        let words = self.words;
        Some(match self.phase {
            Phase::Idle => return None,
            Phase::Running { stopping: true, .. } => "Stopping the commit…".to_owned(),
            Phase::Running { .. } => format!("Committing: {}…", changes()),
            Phase::Refused => refused(self.failure()?),
            Phase::Unknown => {
                let failed = self.failure().map(|failure| format!("{} ", failure.why));
                let cause = self.cause.sentence();
                format!("{}{cause}, {}", failed.unwrap_or_default(), words.doubt)
            }
            Phase::Comparing { .. } => words.comparing.to_owned(),
            Phase::Compared(Standing::AsRead) => words.as_read.to_owned(),
            Phase::Compared(Standing::Changed) => words.changed.to_owned(),
            Phase::Compared(Standing::Mixed { as_read, rows }) => (words.mixed)(as_read, rows),
            Phase::Compared(Standing::Busy) => words.busy.to_owned(),
            Phase::Compared(Standing::Unknown) => words.unknown.to_owned(),
        })
    }
}
