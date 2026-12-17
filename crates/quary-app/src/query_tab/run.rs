//! A query tab's run: idle until one starts, running one statement after another until it
//! returns or is stopped. A run started while another is in flight stops the one before it.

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
    Stop,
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
    /// Send the run to the tab's session as `attempt`.
    Submit { attempt: Attempt },
}

impl Phase {
    /// The attempt in flight, whose reports the tab takes.
    pub fn running(&self) -> Option<Attempt> {
        match self {
            Phase::Running { attempt, .. } => Some(*attempt),
            _ => None,
        }
    }

    /// The bytes of the editor's SQL the run in flight was sent.
    pub fn running_range(&self) -> Option<&Range<usize>> {
        match self {
            Phase::Running { ran, .. } => Some(ran),
            _ => None,
        }
    }

    /// The statement the run in flight is running.
    pub fn running_statement(&self) -> Option<usize> {
        match self {
            Phase::Running { statement, .. } => *statement,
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
        (_, Event::Start { ran }) => {
            let attempt = seq.next();
            *phase = Phase::Running {
                attempt,
                ran,
                statement: None,
            };
            Effects::one(Effect::Submit { attempt })
        }
        (Phase::Running { ran, .. }, Event::Stop) => {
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
        (Phase::Running { attempt, ran, .. }, Event::Returned { attempt: a }) if *attempt == a => {
            *phase = Phase::Ended { ran: ran.clone() };
            Effects::none()
        }
        _ => Effects::none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(m.step(Event::Stop), [Effect::Cancel]);
        assert_eq!(m.phase, Phase::Ended { ran: 0..8 });
        assert_eq!(m.step(Event::Returned { attempt }), []);
        assert_eq!(m.step(Event::Stop), []);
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
        assert_eq!(m.step(Event::Stop), []);
        m.step(Event::Start { ran: 0..8 });
        assert_ne!(m.attempt(), first);
    }
}
