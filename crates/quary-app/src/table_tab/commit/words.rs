//! What a table tab says of its edits and their commit. The strip, the bottom bar and the cells take
//! their words from here.

use quary_core::grid::thousands;

use crate::commit::{Failure, Words};

use super::{TableTab, changes_label};

pub(super) static ROWS: Words = Words {
    locked: "Nobody knows yet whether the last commit was saved. Compare the rows or discard the edits.",
    locked_unknown: "Nobody knows whether the last commit was saved. Discard the edits to go on.",
    locked_saved: "The last commit was most likely saved. Discard the edits to go on.",
    doubt: "so the edits may or may not be saved.",
    comparing: "Comparing the rows with what was read…",
    as_read: "The rows are as they were read, so you can commit again.",
    changed: "The rows are no longer as they were read, so the commit was most likely saved. Look at the page, then \
              discard the edits.",
    mixed: |as_read, rows| {
        format!(
            "{} of {} rows are as they were read, which does not tell whether the commit was saved. Look at the \
             page, then discard the edits.",
            thousands(as_read),
            thousands(rows)
        )
    },
    busy: "Another transaction holds the rows, perhaps the commit itself. Compare them again in a moment.",
    unknown: "Nothing tells whether the new rows were saved. Look for them in the table, then discard the edits.",
};

impl TableTab {
    /// How the staged edits stand, in the words that go after them.
    pub fn state_word(&self) -> &'static str {
        self.commits.flow.state_word()
    }

    /// What the tooltip over that says.
    pub fn state_help(&self) -> &'static str {
        self.commits.flow.state_help()
    }

    /// Whether the last commit was most likely saved, though the server did not say so.
    pub fn is_probably_saved(&self) -> bool {
        self.commits.flow.is_probably_saved()
    }

    /// What the tab says of the commit in flight, or of the last one.
    pub fn commit_line(&self) -> Option<String> {
        let flow = &self.commits.flow;
        flow.line(
            || changes_label(self.staged_counts()),
            |failure| self.refused_line(failure),
        )
    }

    fn refused_line(&self, failure: &Failure) -> String {
        let problem = &self.commits.problem;
        let mut about = problem.name.iter().cloned().collect::<Vec<_>>();
        about.extend(problem.columns.iter().map(|name| format!("\"{name}\"")));
        let about = if about.is_empty() {
            String::new()
        } else {
            format!(" {}:", about.join(", "))
        };
        let why = self.conflict_line().unwrap_or_else(|| failure.why.clone());
        let way_out = if problem.is_altered {
            ". Discard the edits to read the table again."
        } else {
            ""
        };
        format!("Nothing was committed.{about} {why}{way_out}")
    }
}
