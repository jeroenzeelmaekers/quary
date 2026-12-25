//! A row the last commit missed, since someone else changed it: it is read again, and the user keeps
//! the edit over what it holds now or takes the row as it is.

use std::sync::Arc;

use quary_core::changes::{Clash, ReadRow, RowRef, RowState};
use quary_core::error::DbError;
use quary_core::grid::Row;
use quary_core::type_class::TypeClass;
use rune::machine::{Attempt, Effects, Seq};

use crate::session::{LookJob, TabJob};
use crate::workspace::TabId;

use super::super::edit::{sentence, shown as as_cell};
use super::{TableTab, brief};

/// The most columns the strip shows the values of.
const SHOWN: usize = 3;

/// What is known of the row a commit missed.
#[derive(Clone, Debug, Default)]
pub enum Conflict {
    /// No commit missed a row.
    #[default]
    None,
    Reading {
        attempt: Attempt,
    },
    Read(Found),
}

/// How the row is by now.
#[derive(Clone, Debug)]
pub enum Found {
    Theirs {
        now: ReadRow,
        clashes: Vec<Clash>,
    },
    /// It holds what was read, so something else keeps it from changing.
    Unchanged,
    Gone,
    Unread(String),
}

pub enum Event {
    Missed,
    Answered {
        attempt: Attempt,
        found: Found,
    },
    /// The tab's session is let go of, whatever it was doing.
    LetGo,
    /// The edits or the commit it was about are others by now.
    Settled,
}

/// Read the row again, as `attempt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Read {
    pub attempt: Attempt,
}

pub fn step(seq: &mut Seq, conflict: &mut Conflict, event: Event) -> Effects<Read> {
    match (&*conflict, event) {
        (_, Event::Missed) => {
            let attempt = seq.next();
            *conflict = Conflict::Reading { attempt };
            return Effects::one(Read { attempt });
        }
        (Conflict::Reading { attempt }, Event::Answered { attempt: a, found }) if *attempt == a => {
            *conflict = Conflict::Read(found);
        }
        (Conflict::Reading { .. }, Event::LetGo) => {
            *conflict = Conflict::Read(Found::Unread("Quary disconnected".to_owned()));
        }
        (_, Event::Settled) => *conflict = Conflict::None,
        _ => {}
    }
    Effects::none()
}

impl TableTab {
    pub(super) fn step_conflict(&mut self, event: Event) -> Effects<Read> {
        step(&mut self.commits.seq, &mut self.commits.conflict, event)
    }

    /// The row the last commit missed.
    fn missed_row(&self) -> Option<&RowRef> {
        self.problem().filter(|problem| problem.is_missed)?.row.as_ref()
    }

    /// Whether that row was to be deleted.
    fn missed_a_deletion(&self) -> bool {
        let state = self.edits.staged().zip(self.missed_row());
        state.is_some_and(|(staged, row)| staged.row_state(row) == RowState::Deleted)
    }

    /// Asks what the row the last commit missed holds now.
    pub(super) fn look_again(&mut self, tab: TabId) -> Vec<TabJob> {
        let Some(RowRef::Read(key)) = self.missed_row().cloned() else {
            return Vec::new();
        };
        let staged = self.edits.staged();
        let Some(Ok(sql)) = staged.map(|staged| staged.to_row_query(&key, self.dialect)) else {
            return Vec::new();
        };
        self.commits.stop = Arc::default();
        let stop = self.commits.stop.clone();
        let look = |read: Read| {
            TabJob::Look(LookJob {
                tab,
                job: u64::from(read.attempt.0),
                sql: sql.clone(),
                stop: stop.clone(),
            })
        };
        self.step_conflict(Event::Missed).into_iter().map(look).collect()
    }

    fn found(&self, result: Result<Option<Row>, DbError>) -> Found {
        let row = match result {
            Ok(Some(row)) => row,
            Ok(None) => return Found::Gone,
            Err(error) => return Found::Unread(error.message),
        };
        let (Some(RowRef::Read(key)), Some(staged)) = (self.missed_row(), self.edits.staged()) else {
            return Found::Gone;
        };
        match staged.row_read_again(key, row) {
            Err(error) => Found::Unread(error.to_string()),
            Ok(now) => {
                let clashes = staged.clashes(&now);
                if clashes.is_empty() {
                    Found::Unchanged
                } else if staged.finds_changed_rows() {
                    Found::Theirs { now, clashes }
                } else {
                    Found::Gone
                }
            }
        }
    }

    /// Hears what the row asked about as `job` holds now, `None` when it is gone.
    pub fn looked(&mut self, job: u64, result: Result<Option<Row>, DbError>) {
        let Conflict::Reading { attempt } = self.commits.conflict else {
            return;
        };
        if u64::from(attempt.0) != job {
            return;
        }
        let found = self.found(result);
        if let (Found::Theirs { clashes, .. }, Some(problem)) = (&found, &mut self.commits.problem) {
            let edited = clashes.iter().filter(|clash| clash.mine.is_some());
            problem.columns = edited.map(|clash| clash.column.clone()).collect();
        }
        self.step_conflict(Event::Answered { attempt, found });
        let line = self.commit_line().unwrap_or_default();
        let said: Vec<String> = std::iter::once(line).chain(self.clash_lines()).collect();
        self.tell(said.join("\n"));
    }

    /// Whether there is another edit of the row to keep the user's over.
    pub fn can_keep_mine(&self) -> bool {
        matches!(self.commits.conflict, Conflict::Read(Found::Theirs { .. }))
    }

    /// Whether the edits of the row the last commit missed can be dropped.
    pub fn can_use_theirs(&self) -> bool {
        self.missed_row().is_some() && self.commits.locked().is_none()
    }

    /// Stages the edits of the row anew on what it holds now, which the next commit replaces, and
    /// shows it so. Sends none of them.
    pub fn keep_mine(&mut self, tab: TabId) -> Vec<TabJob> {
        let Conflict::Read(Found::Theirs { now, .. }) = &self.commits.conflict else {
            return Vec::new();
        };
        let row = RowRef::Read(now.key().clone());
        let (now, name) = (now.clone(), self.name_of(&row));
        let Some(staged) = self.edits.staged_mut() else {
            return Vec::new();
        };
        let kept = staged.step("Keep My Edit", |edits| {
            edits.rebase(&now);
            Ok(())
        });
        let state = staged.row_state(&row);
        if let Err(error) = kept {
            self.tell(sentence(error));
            return Vec::new();
        }
        self.show_staged();
        self.tell(match state {
            RowState::Unchanged => format!("The server already has your edit of {name}"),
            RowState::Deleted => format!("Kept the deletion of {name}. It is not committed yet"),
            _ => format!("Kept your edit of {name}. It is not committed yet"),
        });
        self.read_page_again(tab)
    }

    /// Drops the edits of the row the last commit missed, and shows it as it is now. The error says
    /// why they stay.
    pub fn use_theirs(&mut self, tab: TabId) -> Result<Vec<TabJob>, String> {
        let Some(row) = self.missed_row().cloned() else {
            return Ok(Vec::new());
        };
        let name = self.name_of(&row);
        self.revert_rows(&[row])?;
        self.tell(format!("Reverted {name}"));
        Ok(self.read_page_again(tab))
    }

    fn read_page_again(&mut self, tab: TabId) -> Vec<TabJob> {
        self.go(tab, self.loading_page().unwrap_or(self.paging.page))
    }

    /// What dropping the edits of the row is called: it only takes a change of someone else when there
    /// is one.
    pub fn theirs_title(&self) -> &'static str {
        if self.can_keep_mine() {
            "Use Theirs"
        } else {
            "Revert Row"
        }
    }

    /// What became of the row, in place of what the server said, which cannot tell why it missed it.
    pub(super) fn conflict_line(&self) -> Option<String> {
        let has_key = self.edits.staged().is_some_and(|staged| staged.finds_changed_rows());
        let is_deletion = self.missed_a_deletion();
        let deletes_others = self.staged_counts().deleted > usize::from(is_deletion);
        Some(match &self.commits.conflict {
            Conflict::None => return None,
            Conflict::Reading { .. } => "The server did not find the row as it was read. Reading it again…".to_owned(),
            Conflict::Read(Found::Theirs { .. }) if is_deletion => {
                "Someone else changed this row. Keep My Edit deletes the row all the same at the next commit; Use Theirs \
                 keeps it."
                    .to_owned()
            }
            Conflict::Read(Found::Theirs { .. }) => {
                "Someone else changed this row. Keep My Edit saves your values over theirs at the next commit, in \
                 the columns you edited; Use Theirs drops your edit."
                    .to_owned()
            }
            Conflict::Read(Found::Unchanged) if deletes_others => {
                "The row is as you read it, but the server did not let it change. If this commit deletes rows it is \
                 related to, take the deletions back, commit, and delete them after that."
                    .to_owned()
            }
            Conflict::Read(Found::Unchanged) if is_deletion => {
                "The row is as you read it, but the server does not let it be deleted.".to_owned()
            }
            Conflict::Read(Found::Unchanged) => {
                "The row is as you read it, but the server does not let it change.".to_owned()
            }
            Conflict::Read(Found::Gone) if has_key && is_deletion => {
                "The row is no longer there, so there is nothing left to delete. Revert it to go on.".to_owned()
            }
            Conflict::Read(Found::Gone) if has_key => {
                "The row is no longer there, so its edits cannot be saved.".to_owned()
            }
            Conflict::Read(Found::Gone) => {
                "Someone else changed or deleted the row, and in a table without a key it cannot be found again."
                    .to_owned()
            }
            Conflict::Read(Found::Unread(why)) => format!(
                "The row was changed or deleted since it was read, or the server does not let it change. It could \
                 not be read again: {}.",
                why.trim_end_matches('.')
            ),
        })
    }

    /// The values that differ, a line for each column: what was read, what someone else made of it and
    /// what it is edited to.
    pub fn clash_lines(&self) -> Vec<String> {
        let Conflict::Read(Found::Theirs { clashes, .. }) = &self.commits.conflict else {
            return Vec::new();
        };
        let line = |clash: &Clash| {
            let class = self
                .column_info(&clash.column)
                .map_or(TypeClass::Other, |c| c.type_class);
            let (was, theirs) = (clash.was.as_deref().into(), clash.theirs.as_deref().into());
            let read = format!(
                "{}: was {}, theirs {}",
                clash.column,
                brief(was, class),
                brief(theirs, class)
            );
            match &clash.mine {
                Some(mine) => format!("{read}, mine {}", brief(as_cell(mine), class)),
                None => read,
            }
        };
        let mut lines: Vec<String> = clashes.iter().take(SHOWN).map(line).collect();
        match clashes.len().saturating_sub(SHOWN) {
            0 => {}
            1 => lines.push("And 1 more column".to_owned()),
            more => lines.push(format!("And {more} more columns")),
        }
        lines
    }
}
