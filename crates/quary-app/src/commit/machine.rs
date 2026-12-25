//! Committing staged changes: one commit at a time, and none after one whose outcome is unknown
//! until what they change turns out to be as it was read or they are discarded.

use quary_core::changes::Standing;
use rune::machine::{Attempt, Effects, Seq};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// The edits, if any, were not sent.
    #[default]
    Idle,
    /// The server has the edits; `stopping` once it was asked to stop.
    Running { attempt: Attempt, stopping: bool },
    /// The last commit changed nothing.
    Refused,
    /// The connection dropped before the server answered the commit, so the edits may be saved.
    Unknown,
    /// Asking the server how the rows of that commit stand.
    Comparing { attempt: Attempt },
    /// The server said how they stand.
    Compared(Standing),
}

/// How a commit ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Saved,
    Refused,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Commit,
    /// The edits could not be written as SQL, so there was nothing to send.
    NotSent,
    Stop,
    Ended {
        attempt: Attempt,
        end: End,
    },
    Compare,
    /// The comparison came back, `None` when it failed.
    Compared {
        attempt: Attempt,
        standing: Option<Standing>,
    },
    /// The tab's session is let go of, whatever it was doing.
    LetGo,
    /// An edit was staged or taken back, so what was said of the last commit is about others.
    Edited,
    /// Every edit was dropped.
    Discarded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Apply {
        attempt: Attempt,
    },
    Compare {
        attempt: Attempt,
    },
    /// Ask the server to stop what it is doing for the tab.
    Cancel,
    /// The edits are saved: drop them and read again what they changed.
    Saved,
    /// Read again what the edits change.
    Reload,
}

impl Phase {
    pub fn is_running(self) -> bool {
        matches!(self, Phase::Running { .. })
    }

    /// Whether the edits may be saved already and nobody can tell yet, or ever.
    pub fn is_unconfirmed(self) -> bool {
        matches!(
            self,
            Phase::Unknown
                | Phase::Comparing { .. }
                | Phase::Compared(Standing::Changed | Standing::Mixed { .. } | Standing::Busy | Standing::Unknown)
        )
    }

    /// Whether asking how the rows stand can tell something new.
    pub fn can_compare(self) -> bool {
        matches!(
            self,
            Phase::Unknown | Phase::Compared(Standing::Busy | Standing::Mixed { .. })
        )
    }

    /// Whether a commit can start, and with it whether the edits can be changed.
    pub fn is_free(self) -> bool {
        !self.is_running() && !self.is_unconfirmed()
    }

    /// The attempt it waits for.
    pub fn attempt(self) -> Option<Attempt> {
        match self {
            Phase::Running { attempt, .. } | Phase::Comparing { attempt } => Some(attempt),
            _ => None,
        }
    }
}

pub fn step(seq: &mut Seq, phase: &mut Phase, event: Event) -> Effects<Effect> {
    match (*phase, event) {
        (from, Event::Commit) if from.is_free() => {
            let attempt = seq.next();
            *phase = Phase::Running {
                attempt,
                stopping: false,
            };
            Effects::one(Effect::Apply { attempt })
        }
        (from, Event::NotSent) if from.is_free() => {
            *phase = Phase::Refused;
            Effects::none()
        }
        (Phase::Running { attempt, .. }, Event::Stop) => {
            *phase = Phase::Running {
                attempt,
                stopping: true,
            };
            Effects::one(Effect::Cancel)
        }
        (Phase::Running { attempt, .. }, Event::Ended { attempt: a, end }) if attempt == a => match end {
            End::Saved => {
                *phase = Phase::Idle;
                Effects::one(Effect::Saved)
            }
            End::Refused => {
                *phase = Phase::Refused;
                Effects::none()
            }
            End::Unknown => {
                *phase = Phase::Unknown;
                Effects::none()
            }
        },
        (from, Event::Compare) if from.can_compare() => {
            let attempt = seq.next();
            *phase = Phase::Comparing { attempt };
            Effects::one(Effect::Compare { attempt })
        }
        (Phase::Comparing { .. }, Event::Stop) => {
            *phase = Phase::Unknown;
            Effects::one(Effect::Cancel)
        }
        (Phase::Comparing { attempt }, Event::Compared { attempt: a, standing }) if attempt == a => match standing {
            Some(standing) => {
                *phase = Phase::Compared(standing);
                match standing {
                    Standing::Busy => Effects::none(),
                    _ => Effects::one(Effect::Reload),
                }
            }
            None => {
                *phase = Phase::Unknown;
                Effects::none()
            }
        },
        (Phase::Running { .. } | Phase::Comparing { .. }, Event::LetGo) => {
            *phase = Phase::Unknown;
            Effects::none()
        }
        (from, Event::Edited) if from.is_free() => {
            *phase = Phase::Idle;
            Effects::none()
        }
        (from, Event::Discarded) if from.attempt().is_none() => {
            *phase = Phase::Idle;
            Effects::none()
        }
        _ => Effects::none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: Attempt = Attempt(1);

    fn stepped(mut phase: Phase, event: Event) -> (Phase, Vec<Effect>) {
        let effects = step(&mut Seq::default(), &mut phase, event).into_iter().collect();
        (phase, effects)
    }

    fn running(stopping: bool) -> Phase {
        Phase::Running {
            attempt: FIRST,
            stopping,
        }
    }

    #[test]
    fn a_commit_runs_and_ends_in_one_of_three_ways() {
        let (phase, effects) = stepped(Phase::Idle, Event::Commit);
        assert!(phase.is_running() && matches!(effects[..], [Effect::Apply { .. }]));
        for (end, phase, effects) in [
            (End::Saved, Phase::Idle, vec![Effect::Saved]),
            (End::Refused, Phase::Refused, vec![]),
            (End::Unknown, Phase::Unknown, vec![]),
        ] {
            let ended = |attempt| Event::Ended { attempt, end };
            assert_eq!(stepped(running(true), ended(FIRST)), (phase, effects));
            assert_eq!(stepped(running(false), ended(Attempt(9))), (running(false), vec![]));
        }
    }

    #[test]
    fn no_commit_or_edit_starts_while_one_runs_or_its_outcome_is_unknown() {
        for phase in [
            running(false),
            running(true),
            Phase::Unknown,
            Phase::Comparing { attempt: FIRST },
            Phase::Compared(Standing::Unknown),
            Phase::Compared(Standing::Changed),
            Phase::Compared(Standing::Busy),
            Phase::Compared(Standing::Mixed { as_read: 1, rows: 2 }),
        ] {
            assert!(!phase.is_free());
            for event in [Event::Commit, Event::NotSent, Event::Edited] {
                assert_eq!(stepped(phase, event), (phase, vec![]), "{event:?}");
            }
        }
    }

    #[test]
    fn a_stop_is_sent_as_often_as_it_is_asked_for() {
        for stopping in [false, true] {
            assert_eq!(
                stepped(running(stopping), Event::Stop),
                (running(true), vec![Effect::Cancel])
            );
        }
        assert_eq!(stepped(Phase::Idle, Event::Stop), (Phase::Idle, vec![]));
    }

    #[test]
    fn an_unknown_outcome_is_settled_only_by_comparing_or_discarding() {
        let (phase, effects) = stepped(Phase::Unknown, Event::Compare);
        assert!(matches!(phase, Phase::Comparing { .. }) && matches!(effects[..], [Effect::Compare { .. }]));
        let comparing = Phase::Comparing { attempt: FIRST };
        let compared = |standing| Event::Compared {
            attempt: FIRST,
            standing,
        };
        assert_eq!(
            stepped(comparing, compared(Some(Standing::AsRead))),
            (Phase::Compared(Standing::AsRead), vec![Effect::Reload])
        );
        assert_eq!(stepped(comparing, compared(None)), (Phase::Unknown, vec![]));
        assert_eq!(stepped(comparing, Event::Stop), (Phase::Unknown, vec![Effect::Cancel]));
        assert_eq!(stepped(Phase::Unknown, Event::Discarded), (Phase::Idle, vec![]));
        assert_eq!(stepped(comparing, Event::Discarded), (comparing, vec![]));
    }

    #[test]
    fn only_rows_that_are_all_as_they_were_read_let_the_edits_be_committed_again() {
        let (phase, effects) = stepped(Phase::Compared(Standing::AsRead), Event::Commit);
        assert!(phase.is_running() && effects.len() == 1);
    }

    #[test]
    fn rows_that_are_held_can_be_compared_again() {
        let comparing = Phase::Comparing { attempt: FIRST };
        let busy = Event::Compared {
            attempt: FIRST,
            standing: Some(Standing::Busy),
        };
        let (phase, effects) = stepped(comparing, busy);
        assert_eq!((phase, effects), (Phase::Compared(Standing::Busy), vec![]));
        assert_eq!(stepped(phase, Event::Compare).1.len(), 1);
        assert_eq!(stepped(Phase::Compared(Standing::Changed), Event::Compare).1, []);
    }

    #[test]
    fn letting_the_session_go_leaves_the_outcome_unknown() {
        for phase in [running(false), Phase::Comparing { attempt: FIRST }] {
            assert_eq!(stepped(phase, Event::LetGo), (Phase::Unknown, vec![]));
        }
        assert_eq!(stepped(Phase::Refused, Event::LetGo), (Phase::Refused, vec![]));
    }

    #[test]
    fn an_edit_puts_away_what_was_said_of_the_last_commit() {
        for phase in [Phase::Refused, Phase::Compared(Standing::AsRead)] {
            assert_eq!(stepped(phase, Event::Edited), (Phase::Idle, vec![]));
        }
    }
}
