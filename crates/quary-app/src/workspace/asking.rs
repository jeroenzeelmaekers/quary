//! What a window's question remembers while it waits for its answer: what it showed, so an answer
//! counts only for that, and when it last changed, so a press on its way to a button that was
//! there before does nothing.

use rune::machine::Effects;

use super::commits::{Effect, Event};
use super::{Commits, Question, Risk, TabAt, WorkspaceId};

/// How long after the question changed a press may still be meant for what it replaced, in
/// milliseconds.
const SETTLE_MS: i64 = 700;

/// Whose work a question is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    Tab(TabAt),
    /// The window's own, such as a SQL file.
    Window(WorkspaceId),
}

/// Work a question is about.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub at: At,
    /// What the question calls it.
    pub name: String,
    /// What it would lose.
    pub risks: Vec<Risk>,
    /// What committing its edits does beyond its own rows.
    pub also: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Asking {
    pub question: Question,
    /// What it is about with what each would lose, as the user reads it.
    pub shown: Vec<Asked>,
    /// Everything it has shown since it was asked, also what is no longer at risk.
    read: Vec<(At, Risk)>,
    /// The commits it started, which it waits for.
    pub commits: Commits,
    /// Whether a Commit button may show by its end, so it has a place no other button takes.
    has_commit_place: bool,
    /// The wall clock when it last changed under the user, in milliseconds.
    changed_at: Option<i64>,
}

impl Asking {
    pub fn new(question: Question, shown: Vec<Asked>) -> Asking {
        let mut asking = Asking {
            question,
            shown: Vec::new(),
            read: Vec::new(),
            commits: Commits::None,
            has_commit_place: false,
            changed_at: None,
        };
        asking.show(shown);
        asking
    }

    fn show(&mut self, shown: Vec<Asked>) {
        let may_commit =
            |risk: &Risk| risk.rolls_back() || matches!(risk, Risk::Running | Risk::Saving | Risk::Edited(_));
        self.has_commit_place |= !matches!(self.question, Question::Disconnect(_))
            && shown.iter().any(|tab| tab.risks.iter().any(may_commit));
        for tab in &shown {
            for risk in &tab.risks {
                if !self.has_read(tab.at, *risk) {
                    self.read.push((tab.at, *risk));
                }
            }
        }
        self.shown = shown;
    }

    fn has_read(&self, at: At, risk: Risk) -> bool {
        self.read.contains(&(at, risk))
    }

    /// Shows `present`, and returns what would lose something it had not shown before. Only
    /// those hold presses off for a moment, so a script whose transactions come and go does not keep
    /// the question from being answered.
    pub fn show_anew(&mut self, present: Vec<Asked>, now: i64) -> Vec<Asked> {
        let is_new = |tab: &&Asked| tab.risks.iter().any(|risk| !self.has_read(tab.at, *risk));
        let new: Vec<Asked> = present.iter().filter(is_new).cloned().collect();
        if self.shown != present {
            self.show(present);
        }
        if !new.is_empty() {
            self.changed_at = Some(now);
        }
        new
    }

    /// Takes a commit's news, which may replace the buttons.
    pub fn step(&mut self, event: Event, now: i64) -> Effects<Effect> {
        let was_waiting = self.commits.is_waiting();
        let effects = self.commits.step(event);
        if was_waiting && !self.commits.is_waiting() {
            self.changed_at = Some(now);
        }
        effects
    }

    /// Whether the question changed so recently that a press may be meant for what it replaced.
    pub fn is_settling(&self, now: i64) -> bool {
        self.changed_at
            .is_some_and(|changed| (0..SETTLE_MS).contains(&now.saturating_sub(changed)))
    }

    pub fn has_commit_place(&self) -> bool {
        self.has_commit_place
    }
}

#[cfg(test)]
mod tests {
    use quary_core::changes::Counts;

    use super::*;
    use crate::workspace::TabId;

    fn tab(risks: &[Risk]) -> Vec<Asked> {
        vec![Asked {
            at: At::Tab(TabAt {
                workspace: WorkspaceId(0),
                tab: TabId(1),
            }),
            name: "Query".to_owned(),
            risks: risks.to_vec(),
            also: None,
        }]
    }

    #[test]
    fn a_change_holds_presses_off_for_a_moment_and_showing_the_same_does_not() {
        let mut asking = Asking::new(Question::Window, tab(&[Risk::Running, Risk::Held]));
        assert!(!asking.is_settling(1_000));
        assert!(asking.show_anew(tab(&[Risk::Running, Risk::Held]), 1_000).is_empty());
        assert!(!asking.is_settling(1_000));
        assert_eq!(asking.show_anew(tab(&[Risk::Open]), 1_000), tab(&[Risk::Open]));
        assert!(asking.is_settling(1_000) && asking.is_settling(1_699));
        assert!(!asking.is_settling(1_700));
        assert!(!asking.is_settling(400), "the clock was set back");
    }

    #[test]
    fn only_what_was_not_shown_before_holds_presses_off() {
        let mut asking = Asking::new(Question::Quit, tab(&[Risk::Running]));
        assert_eq!(asking.show_anew(tab(&[Risk::Running, Risk::Saving]), 0).len(), 1);
        for now in (100..2_000).step_by(100) {
            let risks: &[Risk] = match now / 100 % 2 {
                0 => &[Risk::Running, Risk::Saving],
                _ => &[Risk::Running],
            };
            assert!(asking.show_anew(tab(risks), now).is_empty());
            assert_eq!(asking.shown, tab(risks));
            assert_eq!(asking.is_settling(now), now < SETTLE_MS);
        }
        assert!(asking.show_anew(Vec::new(), 2_000).is_empty());
        assert_eq!(asking.show_anew(tab(&[Risk::Failed]), 3_000).len(), 1);
    }

    #[test]
    fn a_place_for_commit_is_kept_from_the_first_run_on() {
        let place = |risks: &[Risk]| Asking::new(Question::Window, tab(risks)).has_commit_place();
        assert!(!place(&[Risk::Unsaved]));
        let disconnect = Asking::new(Question::Disconnect(TabId(1)), tab(&[Risk::Running, Risk::Held]));
        assert!(!disconnect.has_commit_place(), "it never offers to commit");
        for risk in [
            Risk::Running,
            Risk::Held,
            Risk::Open,
            Risk::Failed,
            Risk::Saving,
            Risk::Edited(Counts::default()),
        ] {
            assert!(place(&[risk]), "{risk:?}");
        }
        let mut asking = Asking::new(Question::Window, tab(&[Risk::Running]));
        asking.show_anew(tab(&[Risk::Unsaved]), 0);
        assert!(asking.has_commit_place());
    }
}
