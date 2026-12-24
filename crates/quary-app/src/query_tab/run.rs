//! A query tab's run: idle until one starts, running one statement after another until it
//! returns or is stopped. A run started while another is in flight stops the one before it. A
//! stopped run whose session holds a transaction stays in flight until the session answers, and so
//! does a commit: nothing else starts meanwhile.

use std::ops::Range;

use rune::machine::{Attempt, Effects, Seq};

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Idle,
    /// A run is in flight: the bytes `ran` of the editor's SQL, sent as `attempt`, and the
    /// index of the statement it is running once one started.
    Running {
        attempt: Attempt,
        ran: Range<usize>,
        statement: Option<usize>,
    },
    /// The run was asked to stop, and the session that holds its transaction has not returned.
    Stopping {
        attempt: Attempt,
        ran: Range<usize>,
        statement: Option<usize>,
    },
    /// The session was asked to commit its transaction and has not answered.
    Committing {
        attempt: Attempt,
    },
    /// The last run returned, failed or was stopped.
    Ended {
        ran: Range<usize>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Start {
        ran: Range<usize>,
    },
    /// Stop the run in flight, and wait for it to return when its session holds a transaction. Once
    /// more asks again, since the first request may not have arrived.
    Stop {
        in_transaction: bool,
    },
    Commit,
    /// The session is gone, with whatever it was doing.
    LetGo,
    /// The run `attempt` started its statement `index`.
    Statement {
        attempt: Attempt,
        index: usize,
    },
    /// The session finished the run `attempt`, however it ended.
    Returned {
        attempt: Attempt,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Ask the run in flight to stop, and drop whatever it still sends.
    Cancel,
    /// Ask the run in flight to stop, and take what it still sends.
    Interrupt,
    /// Ask the tab's session to commit, as `attempt`.
    Commit { attempt: Attempt },
    /// Send the run to the tab's session as `attempt`.
    Submit { attempt: Attempt },
}

impl Phase {
    /// The attempt in flight, whose reports the tab takes.
    pub fn running(&self) -> Option<Attempt> {
        match self {
            Phase::Running { attempt, .. } | Phase::Stopping { attempt, .. } | Phase::Committing { attempt } => {
                Some(*attempt)
            }
            Phase::Idle | Phase::Ended { .. } => None,
        }
    }

    /// The bytes of the editor's SQL the run in flight was sent.
    pub fn running_range(&self) -> Option<&Range<usize>> {
        match self {
            Phase::Running { ran, .. } | Phase::Stopping { ran, .. } => Some(ran),
            _ => None,
        }
    }

    /// The statement the run in flight is running.
    pub fn running_statement(&self) -> Option<usize> {
        match self {
            Phase::Running { statement, .. } | Phase::Stopping { statement, .. } => *statement,
            _ => None,
        }
    }
}

pub fn step(seq: &mut Seq, phase: &mut Phase, event: Event) -> Effects<Effect> {
    match (&*phase, event) {
        (Phase::Running { .. }, Event::Start { ran }) => {
            let attempt = seq.next();
            *phase = Phase::Running {
                attempt,
                ran,
                statement: None,
            };
            Effects::two(Effect::Cancel, Effect::Submit { attempt })
        }
        (Phase::Idle | Phase::Ended { .. }, Event::Start { ran }) => {
            let attempt = seq.next();
            *phase = Phase::Running {
                attempt,
                ran,
                statement: None,
            };
            Effects::one(Effect::Submit { attempt })
        }
        (Phase::Idle | Phase::Ended { .. }, Event::Commit) => {
            let attempt = seq.next();
            *phase = Phase::Committing { attempt };
            Effects::one(Effect::Commit { attempt })
        }
        (
            Phase::Running {
                attempt,
                ran,
                statement,
            },
            Event::Stop { in_transaction: true },
        ) => {
            *phase = Phase::Stopping {
                attempt: *attempt,
                ran: ran.clone(),
                statement: *statement,
            };
            Effects::one(Effect::Interrupt)
        }
        (Phase::Stopping { .. }, Event::Stop { .. }) => Effects::one(Effect::Interrupt),
        (Phase::Running { ran, .. }, Event::Stop { .. }) => {
            *phase = Phase::Ended { ran: ran.clone() };
            Effects::one(Effect::Cancel)
        }
        (Phase::Running { attempt, ran, .. }, Event::Statement { attempt: a, index }) if *attempt == a => {
            *phase = Phase::Running {
                attempt: a,
                ran: ran.clone(),
                statement: Some(index),
            };
            Effects::none()
        }
        (Phase::Stopping { attempt, ran, .. }, Event::Statement { attempt: a, index }) if *attempt == a => {
            *phase = Phase::Stopping {
                attempt: a,
                ran: ran.clone(),
                statement: Some(index),
            };
            Effects::none()
        }
        (
            Phase::Running { attempt, ran, .. } | Phase::Stopping { attempt, ran, .. },
            Event::Returned { attempt: a },
        ) if *attempt == a => {
            *phase = Phase::Ended { ran: ran.clone() };
            Effects::none()
        }
        (Phase::Committing { attempt }, Event::Returned { attempt: a }) if *attempt == a => {
            *phase = Phase::Idle;
            Effects::none()
        }
        (Phase::Running { ran, .. } | Phase::Stopping { ran, .. }, Event::LetGo) => {
            *phase = Phase::Ended { ran: ran.clone() };
            Effects::one(Effect::Cancel)
        }
        (Phase::Committing { .. }, Event::LetGo) => {
            *phase = Phase::Idle;
            Effects::none()
        }
        _ => Effects::none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STOP: Event = Event::Stop { in_transaction: false };

    struct Machine {
        seq: Seq,
        phase: Phase,
    }

    impl Machine {
        fn new() -> Machine {
            Machine {
                seq: Seq::default(),
                phase: Phase::Idle,
            }
        }

        fn step(&mut self, event: Event) -> Vec<Effect> {
            step(&mut self.seq, &mut self.phase, event).into_iter().collect()
        }

        fn attempt(&self) -> Attempt {
            self.phase.running().expect("a run is in flight")
        }
    }

    #[test]
    fn a_run_is_submitted_and_ends_when_it_returns() {
        let mut m = Machine::new();
        let effects = m.step(Event::Start { ran: 0..8 });
        let attempt = m.attempt();
        assert_eq!(effects, [Effect::Submit { attempt }]);
        assert_eq!(m.phase.running_range(), Some(&(0..8)));
        assert_eq!(m.step(Event::Returned { attempt }), []);
        assert_eq!(m.phase, Phase::Ended { ran: 0..8 });
        assert_eq!(m.phase.running(), None);
    }

    #[test]
    fn starting_while_running_stops_the_run_before_it() {
        let mut m = Machine::new();
        m.step(Event::Start { ran: 0..8 });
        let first = m.attempt();
        let effects = m.step(Event::Start { ran: 10..18 });
        let second = m.attempt();
        assert_ne!(first, second);
        assert_eq!(effects, [Effect::Cancel, Effect::Submit { attempt: second }]);
        assert_eq!(m.step(Event::Returned { attempt: first }), []);
        assert_eq!(m.phase.running(), Some(second));
    }

    #[test]
    fn stopping_ends_the_run_and_its_late_return_changes_nothing() {
        let mut m = Machine::new();
        m.step(Event::Start { ran: 0..8 });
        let attempt = m.attempt();
        assert_eq!(m.step(STOP), [Effect::Cancel]);
        assert_eq!(m.phase, Phase::Ended { ran: 0..8 });
        assert_eq!(m.step(Event::Returned { attempt }), []);
        assert_eq!(m.step(STOP), []);
        assert_eq!(m.phase, Phase::Ended { ran: 0..8 });
    }

    #[test]
    fn a_run_follows_its_statements_and_ignores_those_of_a_replaced_run() {
        let mut m = Machine::new();
        m.step(Event::Start { ran: 0..20 });
        let first = m.attempt();
        assert_eq!(m.phase.running_statement(), None);
        assert_eq!(
            m.step(Event::Statement {
                attempt: first,
                index: 1
            }),
            []
        );
        assert_eq!(m.phase.running_statement(), Some(1));
        m.step(Event::Start { ran: 0..20 });
        m.step(Event::Statement {
            attempt: first,
            index: 2,
        });
        assert_eq!(m.phase.running_statement(), None);
        m.step(Event::Returned { attempt: m.attempt() });
        assert_eq!(m.phase.running_statement(), None);
    }

    #[test]
    fn a_new_run_after_one_ended_is_a_new_attempt() {
        let mut m = Machine::new();
        m.step(Event::Start { ran: 0..8 });
        let first = m.attempt();
        m.step(Event::Returned { attempt: first });
        assert_eq!(m.step(STOP), []);
        m.step(Event::Start { ran: 0..8 });
        assert_ne!(m.attempt(), first);
    }

    #[test]
    fn a_run_stopped_inside_a_transaction_stays_in_flight_until_it_returns() {
        let mut m = Machine::new();
        m.step(Event::Start { ran: 0..8 });
        let attempt = m.attempt();
        assert_eq!(m.step(Event::Stop { in_transaction: true }), [Effect::Interrupt]);
        assert_eq!(m.attempt(), attempt);
        assert_eq!(m.step(Event::Start { ran: 0..8 }), []);
        assert_eq!(m.step(Event::Commit), []);
        assert_eq!(m.step(Event::Stop { in_transaction: true }), [Effect::Interrupt]);
        assert_eq!(m.step(Event::Returned { attempt }), []);
        assert_eq!(m.phase, Phase::Ended { ran: 0..8 });
    }

    #[test]
    fn a_commit_waits_for_its_answer_and_nothing_starts_meanwhile() {
        let mut m = Machine::new();
        let effects = m.step(Event::Commit);
        let attempt = m.attempt();
        assert_eq!(effects, [Effect::Commit { attempt }]);
        assert_eq!(m.step(Event::Start { ran: 0..8 }), []);
        assert_eq!(m.step(STOP), []);
        assert_eq!(m.step(Event::Commit), []);
        assert_eq!(m.attempt(), attempt);
        m.step(Event::Returned { attempt });
        assert_eq!(m.phase, Phase::Idle);
    }

    #[test]
    fn letting_the_session_go_ends_whatever_it_was_doing() {
        let mut m = Machine::new();
        assert_eq!(m.step(Event::LetGo), []);
        m.step(Event::Commit);
        assert_eq!(m.step(Event::LetGo), []);
        assert_eq!(m.phase, Phase::Idle);
        m.step(Event::Start { ran: 0..8 });
        m.step(Event::Stop { in_transaction: true });
        assert_eq!(m.step(Event::LetGo), [Effect::Cancel]);
        assert_eq!(m.phase, Phase::Ended { ran: 0..8 });
    }
}
