//! The commits a question started before it closes anything: waiting for the server to answer each
//! of them, and closing only once all went through.

use quary_core::changes::ApplyError;
use rune::machine::Effects;

use super::asking::At;
use super::{Risk, TabAt};

/// One tab whose open transaction is being committed.
#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub at: TabAt,
    /// What the question called the tab.
    pub name: String,
    /// `None` until the server answers.
    pub answer: Option<Result<(), ApplyError>>,
}

/// What a tab or the window was going to lose when the user said to close it.
pub type Loss = (At, Vec<Risk>);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Commits {
    /// The question waits for the user.
    #[default]
    None,
    /// The question waits for the server. `accepted` is what else the user let go.
    Waiting { tabs: Vec<Commit>, accepted: Vec<Loss> },
    /// At least one commit did not go through, so nothing closed and the user reads which.
    Refused { tabs: Vec<Commit> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Start {
        tabs: Vec<(TabAt, String)>,
        accepted: Vec<Loss>,
    },
    Answered {
        at: TabAt,
        answer: Result<(), ApplyError>,
    },
    /// The tab closed, after a question of its own.
    Closed {
        at: TabAt,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Every transaction was committed: close, unless that would now lose more than `accepted`.
    Close { accepted: Vec<Loss> },
}

impl Commits {
    pub fn is_waiting(&self) -> bool {
        matches!(self, Commits::Waiting { .. })
    }

    /// The tabs the server has not answered for.
    pub fn unanswered(&self) -> Vec<TabAt> {
        match self {
            Commits::Waiting { tabs, .. } => tabs.iter().filter(|c| c.answer.is_none()).map(|c| c.at).collect(),
            Commits::None | Commits::Refused { .. } => Vec::new(),
        }
    }

    pub fn step(&mut self, event: Event) -> Effects<Effect> {
        match (&mut *self, event) {
            (Commits::None, Event::Start { tabs, accepted }) if !tabs.is_empty() => {
                let tabs = tabs.into_iter().map(|(at, name)| Commit { at, name, answer: None });
                *self = Commits::Waiting {
                    tabs: tabs.collect(),
                    accepted,
                };
                Effects::none()
            }
            (Commits::Waiting { tabs, .. }, Event::Answered { at, answer }) => {
                if let Some(commit) = tabs.iter_mut().find(|c| c.at == at && c.answer.is_none()) {
                    commit.answer = Some(answer);
                }
                self.settle()
            }
            (Commits::Waiting { tabs, .. }, Event::Closed { at }) => {
                tabs.retain(|c| c.at != at);
                self.settle()
            }
            _ => Effects::none(),
        }
    }

    fn settle(&mut self) -> Effects<Effect> {
        let Commits::Waiting { tabs, accepted } = self else {
            return Effects::none();
        };
        if tabs.iter().any(|c| c.answer.is_none()) {
            return Effects::none();
        }
        if tabs.iter().any(|c| matches!(c.answer, Some(Err(_)))) {
            *self = Commits::Refused {
                tabs: std::mem::take(tabs),
            };
            return Effects::none();
        }
        let accepted = std::mem::take(accepted);
        *self = Commits::None;
        Effects::one(Effect::Close { accepted })
    }
}

#[cfg(test)]
mod tests {
    use quary_core::error::DbError;

    use super::*;
    use crate::workspace::{TabId, WorkspaceId};

    fn at(tab: u64) -> TabAt {
        TabAt {
            workspace: WorkspaceId(0),
            tab: TabId(tab),
        }
    }

    fn waiting(tabs: &[u64]) -> Commits {
        let mut commits = Commits::default();
        let tabs = tabs.iter().map(|&n| (at(n), format!("Query {n}"))).collect();
        let accepted = vec![(At::Tab(at(9)), vec![Risk::Unsaved])];
        assert_eq!(commits.step(Event::Start { tabs, accepted }), Effects::none());
        commits
    }

    fn answered(tab: u64, answer: Result<(), ApplyError>) -> Event {
        Event::Answered { at: at(tab), answer }
    }

    fn close() -> Effects<Effect> {
        Effects::one(Effect::Close {
            accepted: vec![(At::Tab(at(9)), vec![Risk::Unsaved])],
        })
    }

    #[test]
    fn it_closes_once_every_commit_went_through() {
        let mut commits = waiting(&[1, 2]);
        assert_eq!(commits.step(answered(1, Ok(()))), Effects::none());
        assert_eq!(commits.unanswered(), [at(2)]);
        assert_eq!(commits.step(answered(2, Ok(()))), close());
        assert_eq!(commits, Commits::None);
    }

    #[test]
    fn one_commit_that_did_not_go_through_keeps_everything_open() {
        let lost = ApplyError::Unconfirmed(Box::new(DbError::new("connection closed")));
        for first in [true, false] {
            let mut commits = waiting(&[1, 2]);
            let (bad, good) = if first { (1, 2) } else { (2, 1) };
            commits.step(answered(bad, Err(lost.clone())));
            assert!(commits.step(answered(good, Ok(()))).is_empty());
            let Commits::Refused { tabs } = &commits else {
                panic!("{commits:?}")
            };
            assert_eq!(tabs.iter().filter(|c| c.answer == Some(Ok(()))).count(), 1);
        }
    }

    #[test]
    fn a_tab_that_closed_meanwhile_is_not_waited_for() {
        let mut commits = waiting(&[1, 2]);
        commits.step(answered(1, Ok(())));
        assert_eq!(commits.step(Event::Closed { at: at(2) }), close());
    }

    #[test]
    fn without_a_transaction_there_is_nothing_to_wait_for() {
        assert_eq!(waiting(&[]), Commits::None);
    }
}
