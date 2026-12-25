//! What a table tab says of its edits and their commit. The strip, the bottom bar and the cells take
//! their words from here. The closing question has its own (`workspace/confirm.rs`), for the same phases.

use quary_core::changes::Standing;
use quary_core::grid::thousands;

use super::{Phase, TableTab, changes_label};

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

impl TableTab {
    /// How the staged edits stand, in the words that go after them.
    pub fn state_word(&self) -> &'static str {
        match self.commits.phase {
            Phase::Compared(Standing::Changed) => "probably saved",
            phase if phase.is_unconfirmed() => "not confirmed",
            _ => "not committed",
        }
    }

    /// What the tooltip over that says.
    pub fn state_help(&self) -> &'static str {
        match self.commits.phase {
            Phase::Compared(Standing::Changed) => "The last commit most likely saved the changes.",
            phase if phase.is_unconfirmed() => "The last commit may have saved the changes.",
            _ => "The changes are only in this tab until you commit them.",
        }
    }

    /// Whether the last commit was most likely saved, though the server did not say so.
    pub fn is_probably_saved(&self) -> bool {
        self.commits.phase == Phase::Compared(Standing::Changed)
    }

    /// What the tab says of the commit in flight, or of the last one.
    pub fn commit_line(&self) -> Option<String> {
        Some(match self.commits.phase {
            Phase::Idle => return None,
            Phase::Running { stopping: true, .. } => "Stopping the commit…".to_owned(),
            Phase::Running { .. } => format!("Committing: {}…", changes_label(self.staged_counts())),
            Phase::Refused => return self.refused_line(),
            Phase::Unknown => {
                let failed = self.problem().map(|problem| format!("{} ", problem.why));
                format!(
                    "{}{}, so the edits may or may not be saved.",
                    failed.unwrap_or_default(),
                    self.commits.cause.sentence()
                )
            }
            Phase::Comparing { .. } => "Comparing the rows with what was read…".to_owned(),
            Phase::Compared(Standing::AsRead) => "The rows are as they were read, so you can commit again.".to_owned(),
            Phase::Compared(Standing::Changed) => {
                "The rows are no longer as they were read, so the commit was most likely saved. Look at the page, \
                 then discard the edits."
                    .to_owned()
            }
            Phase::Compared(Standing::Mixed { as_read, rows }) => format!(
                "{} of {} rows are as they were read, which does not tell whether the commit was saved. Look at the \
                 page, then discard the edits.",
                thousands(as_read),
                thousands(rows)
            ),
            Phase::Compared(Standing::Busy) => {
                "Another transaction holds the rows, perhaps the commit itself. Compare them again in a moment."
                    .to_owned()
            }
            Phase::Compared(Standing::Unknown) => {
                "Nothing tells whether the new rows were saved. Look for them in the table, then discard the edits."
                    .to_owned()
            }
        })
    }

    fn refused_line(&self) -> Option<String> {
        let problem = self.problem()?;
        let mut about = problem.name.iter().cloned().collect::<Vec<_>>();
        about.extend(problem.columns.iter().map(|name| format!("\"{name}\"")));
        let about = if about.is_empty() {
            String::new()
        } else {
            format!(" {}:", about.join(", "))
        };
        let why = self.conflict_line().unwrap_or_else(|| problem.why.clone());
        let way_out = if problem.is_altered {
            ". Discard the edits to read the table again."
        } else {
            ""
        };
        Some(format!("Nothing was committed.{about} {why}{way_out}"))
    }
}
