//! The loading of a table tab's structure side: read the first time it is shown, read again on
//! Refresh, and after a failure when it is shown again or retried. Asking again while a read is
//! in flight replaces it. A query tab reads the definition it edits the same way.

use rune::machine::{Attempt, Effects, Seq};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phase {
    /// Never shown.
    #[default]
    Idle,
    Loading {
        attempt: Attempt,
    },
    Ready,
    Failed {
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Show,
    Refresh,
    /// What was read is no longer how the table is, so it is read again when it is shown.
    Outdated,
    /// The read made as `attempt` arrived, or failed with `error`.
    Loaded {
        attempt: Attempt,
        error: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Read { attempt: Attempt },
}

impl Phase {
    pub fn loading(&self) -> Option<Attempt> {
        match self {
            Phase::Loading { attempt } => Some(*attempt),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Phase::Failed { error } => Some(error),
            _ => None,
        }
    }
}

pub fn step(seq: &mut Seq, phase: &mut Phase, event: Event) -> Effects<Effect> {
    match (&*phase, event) {
        (Phase::Idle | Phase::Failed { .. }, Event::Show) | (_, Event::Refresh) => {
            let attempt = seq.next();
            *phase = Phase::Loading { attempt };
            Effects::one(Effect::Read { attempt })
        }
        (_, Event::Outdated) => {
            *phase = Phase::Idle;
            Effects::none()
        }
        (Phase::Loading { attempt }, Event::Loaded { attempt: a, error }) if *attempt == a => {
            *phase = match error {
                None => Phase::Ready,
                Some(error) => Phase::Failed { error },
            };
            Effects::none()
        }
        _ => Effects::none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Machine {
        seq: Seq,
        phase: Phase,
    }

    impl Machine {
        fn step(&mut self, event: Event) -> Vec<Effect> {
            step(&mut self.seq, &mut self.phase, event).into_iter().collect()
        }

        fn loaded(&mut self, attempt: Attempt, error: Option<&str>) {
            let effects = self.step(Event::Loaded {
                attempt,
                error: error.map(str::to_owned),
            });
            assert_eq!(effects, []);
        }

        fn reading(&self) -> Attempt {
            self.phase.loading().expect("a read is in flight")
        }
    }

    #[test]
    fn the_structure_is_read_the_first_time_it_is_shown_and_not_again() {
        let mut m = Machine::default();
        let effects = m.step(Event::Show);
        assert_eq!(effects, [Effect::Read { attempt: m.reading() }]);
        assert_eq!(m.step(Event::Show), [], "showing it again waits for the same read");
        m.loaded(m.reading(), None);
        assert_eq!(m.phase, Phase::Ready);
        assert_eq!(m.step(Event::Show), []);
    }

    #[test]
    fn an_outdated_structure_is_read_again_when_it_is_shown() {
        for is_loading in [true, false] {
            let mut m = Machine::default();
            m.step(Event::Show);
            let first = m.reading();
            if !is_loading {
                m.loaded(first, None);
            }
            assert_eq!(m.step(Event::Outdated), []);
            m.loaded(first, None);
            assert_eq!(m.phase, Phase::Idle, "an answer from before does not count");
            assert_eq!(m.step(Event::Show).len(), 1);
        }
    }

    #[test]
    fn a_refresh_replaces_the_read_in_flight_and_its_late_answer_is_dropped() {
        let mut m = Machine::default();
        m.step(Event::Show);
        let first = m.reading();
        let effects = m.step(Event::Refresh);
        let second = m.reading();
        assert_ne!(first, second);
        assert_eq!(effects, [Effect::Read { attempt: second }]);
        m.loaded(first, Some("late"));
        assert_eq!(m.phase.loading(), Some(second));
        m.loaded(second, None);
        assert_eq!(m.phase, Phase::Ready);
    }

    #[test]
    fn a_failure_is_read_again_when_retried_or_shown_again() {
        for again in [Event::Refresh, Event::Show] {
            let mut m = Machine::default();
            m.step(Event::Show);
            m.loaded(m.reading(), Some("permission denied"));
            assert_eq!(m.phase.error(), Some("permission denied"));
            assert_eq!(m.step(again).len(), 1);
            assert_eq!(m.phase.error(), None);
        }
    }
}
