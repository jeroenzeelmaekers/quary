//! One session's life: connecting when work first arrives, running one job at a time, opening a
//! new connection with backoff when the old one drops, and giving up as lost.

use std::time::Duration;

use quary_core::error::DbError;
use quary_core::session::{Health, reconnect_delay};
use rune::machine::{Attempt, Effects, Seq};

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing opened yet.
    Idle,
    Connecting {
        attempt: Attempt,
    },
    /// Open, waiting for work.
    Ready,
    Running,
    /// The connection dropped under a job; `tries` reconnects have been started for it.
    Reconnecting {
        attempt: Attempt,
        tries: u32,
        /// Whether the job runs again on the new connection, else it fails with `cause`.
        repeat: bool,
        cause: DbError,
    },
    /// Every reconnect failed, or the job that waited for one was stopped. The next job starts
    /// over.
    Lost(DbError),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A job was taken from the queue.
    Job,
    Opened {
        attempt: Attempt,
    },
    OpenFailed {
        attempt: Attempt,
        err: DbError,
    },
    /// The wait before a reconnect is over.
    Due {
        attempt: Attempt,
    },
    /// The job was stopped while it waited to reconnect.
    Stopped {
        attempt: Attempt,
    },
    /// The job returned, with the connection still open.
    Returned,
    /// The job failed because the connection is gone. `repeatable` when it may run again.
    Dropped {
        err: DbError,
        repeatable: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Connect {
        attempt: Attempt,
    },
    /// Wait `delay`, then send [`Event::Due`].
    Wait {
        attempt: Attempt,
        delay: Duration,
    },
    /// Run the job on the open connection.
    Run,
    /// End the job with this failure, without running it.
    Fail(DbError),
    Report(Health),
}

pub fn step(seq: &mut Seq, state: &mut State, event: Event) -> Effects<Effect> {
    match (&*state, event) {
        (State::Idle | State::Lost(_), Event::Job) => {
            let attempt = seq.next();
            *state = State::Connecting { attempt };
            Effects::two(Effect::Report(Health::Connecting), Effect::Connect { attempt })
        }
        (State::Ready, Event::Job) => {
            *state = State::Running;
            Effects::one(Effect::Run)
        }
        (State::Connecting { attempt }, Event::Opened { attempt: a }) if *attempt == a => {
            *state = State::Running;
            Effects::two(Effect::Report(Health::Connected), Effect::Run)
        }
        (State::Connecting { attempt }, Event::OpenFailed { attempt: a, err }) if *attempt == a => {
            *state = State::Lost(err.clone());
            Effects::two(Effect::Report(Health::Lost(err.clone())), Effect::Fail(err))
        }
        (State::Running, Event::Returned) => {
            *state = State::Ready;
            Effects::none()
        }
        (State::Running, Event::Dropped { err, repeatable }) => reconnect(seq, state, 1, repeatable, err),
        (State::Reconnecting { attempt, .. }, Event::Due { attempt: a }) if *attempt == a => {
            Effects::one(Effect::Connect { attempt: a })
        }
        (State::Reconnecting { attempt, cause, .. }, Event::Stopped { attempt: a }) if *attempt == a => {
            let cause = cause.clone();
            *state = State::Lost(cause.clone());
            Effects::two(Effect::Report(Health::Lost(cause.clone())), Effect::Fail(cause))
        }
        (
            State::Reconnecting {
                attempt, repeat, cause, ..
            },
            Event::Opened { attempt: a },
        ) if *attempt == a => {
            let then = if *repeat {
                Effect::Run
            } else {
                Effect::Fail(cause.clone())
            };
            *state = if *repeat { State::Running } else { State::Ready };
            Effects::two(Effect::Report(Health::Connected), then)
        }
        (
            State::Reconnecting {
                attempt, tries, repeat, ..
            },
            Event::OpenFailed { attempt: a, err },
        ) if *attempt == a => {
            let (tries, repeat) = (*tries + 1, *repeat);
            reconnect(seq, state, tries, repeat, err)
        }
        _ => Effects::none(),
    }
}

/// Starts reconnect number `tries`, or gives up as lost with `cause` when none is left.
fn reconnect(seq: &mut Seq, state: &mut State, tries: u32, repeat: bool, cause: DbError) -> Effects<Effect> {
    let Some(delay) = reconnect_delay(tries) else {
        *state = State::Lost(cause.clone());
        return Effects::two(Effect::Report(Health::Lost(cause.clone())), Effect::Fail(cause));
    };
    let attempt = seq.next();
    let first = tries == 1;
    *state = State::Reconnecting {
        attempt,
        tries,
        repeat,
        cause,
    };
    let wait = Effect::Wait { attempt, delay };
    if first {
        Effects::two(Effect::Report(Health::Reconnecting), wait)
    } else {
        Effects::one(wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quary_core::session::RECONNECT_DELAYS;

    struct Machine {
        seq: Seq,
        state: State,
    }

    impl Machine {
        fn new() -> Machine {
            Machine {
                seq: Seq::default(),
                state: State::Idle,
            }
        }

        fn step(&mut self, event: Event) -> Vec<Effect> {
            step(&mut self.seq, &mut self.state, event).into_iter().collect()
        }

        fn attempt(&self) -> Attempt {
            match self.state {
                State::Connecting { attempt } | State::Reconnecting { attempt, .. } => attempt,
                _ => panic!("no attempt in {:?}", self.state),
            }
        }

        fn ready() -> Machine {
            let mut m = Machine::new();
            m.step(Event::Job);
            m.step(Event::Opened { attempt: m.attempt() });
            m.step(Event::Returned);
            m
        }

        fn dropped(repeatable: bool) -> Machine {
            let mut m = Machine::ready();
            m.step(Event::Job);
            m.step(Event::Dropped {
                err: closed(),
                repeatable,
            });
            m
        }
    }

    fn closed() -> DbError {
        DbError::new("connection closed")
    }

    fn refused() -> DbError {
        DbError::new("connection refused")
    }

    #[test]
    fn the_first_job_connects_then_runs() {
        let mut m = Machine::new();
        let effects = m.step(Event::Job);
        let attempt = m.attempt();
        assert_eq!(
            effects,
            [Effect::Report(Health::Connecting), Effect::Connect { attempt }]
        );
        assert_eq!(
            m.step(Event::Opened { attempt }),
            [Effect::Report(Health::Connected), Effect::Run]
        );
        assert_eq!(m.state, State::Running);
        assert_eq!(m.step(Event::Returned), []);
        assert_eq!(m.state, State::Ready);
    }

    #[test]
    fn later_jobs_reuse_the_open_connection() {
        let mut m = Machine::ready();
        for _ in 0..10 {
            assert_eq!(m.step(Event::Job), [Effect::Run]);
            assert_eq!(m.step(Event::Returned), []);
        }
        assert_eq!(m.state, State::Ready);
    }

    #[test]
    fn a_first_connection_that_fails_is_lost_and_fails_the_job() {
        let mut m = Machine::new();
        m.step(Event::Job);
        let effects = m.step(Event::OpenFailed {
            attempt: m.attempt(),
            err: refused(),
        });
        assert_eq!(
            effects,
            [Effect::Report(Health::Lost(refused())), Effect::Fail(refused())]
        );
        assert_eq!(m.state, State::Lost(refused()));
    }

    #[test]
    fn a_job_after_the_connection_was_lost_connects_again() {
        let mut m = Machine::new();
        m.step(Event::Job);
        m.step(Event::OpenFailed {
            attempt: m.attempt(),
            err: refused(),
        });
        let effects = m.step(Event::Job);
        assert_eq!(effects[0], Effect::Report(Health::Connecting));
        assert!(matches!(m.state, State::Connecting { .. }));
    }

    #[test]
    fn a_dropped_connection_waits_reconnects_and_runs_the_job_again() {
        let mut m = Machine::ready();
        m.step(Event::Job);
        let effects = m.step(Event::Dropped {
            err: closed(),
            repeatable: true,
        });
        let attempt = m.attempt();
        assert_eq!(
            effects,
            [
                Effect::Report(Health::Reconnecting),
                Effect::Wait {
                    attempt,
                    delay: RECONNECT_DELAYS[0]
                }
            ]
        );
        assert_eq!(m.step(Event::Due { attempt }), [Effect::Connect { attempt }]);
        assert_eq!(
            m.step(Event::Opened { attempt }),
            [Effect::Report(Health::Connected), Effect::Run]
        );
        assert_eq!(m.state, State::Running);
    }

    #[test]
    fn a_job_that_may_not_repeat_fails_once_the_connection_is_back() {
        let mut m = Machine::dropped(false);
        let attempt = m.attempt();
        m.step(Event::Due { attempt });
        assert_eq!(
            m.step(Event::Opened { attempt }),
            [Effect::Report(Health::Connected), Effect::Fail(closed())]
        );
        assert_eq!(m.state, State::Ready);
        assert_eq!(m.step(Event::Job), [Effect::Run]);
    }

    #[test]
    fn reconnects_back_off_and_then_give_up_as_lost() {
        let mut m = Machine::dropped(true);
        for delay in &RECONNECT_DELAYS[1..] {
            let attempt = m.attempt();
            m.step(Event::Due { attempt });
            let effects = m.step(Event::OpenFailed {
                attempt,
                err: refused(),
            });
            let next = m.attempt();
            assert_ne!(next, attempt);
            assert_eq!(
                effects,
                [Effect::Wait {
                    attempt: next,
                    delay: *delay
                }]
            );
        }
        let attempt = m.attempt();
        m.step(Event::Due { attempt });
        let effects = m.step(Event::OpenFailed {
            attempt,
            err: refused(),
        });
        assert_eq!(
            effects,
            [Effect::Report(Health::Lost(refused())), Effect::Fail(refused())]
        );
        assert_eq!(m.state, State::Lost(refused()));
    }

    #[test]
    fn a_stop_while_waiting_to_reconnect_gives_up_until_the_next_job() {
        let mut m = Machine::dropped(true);
        let attempt = m.attempt();
        assert_eq!(
            m.step(Event::Stopped { attempt }),
            [Effect::Report(Health::Lost(closed())), Effect::Fail(closed())]
        );
        assert_eq!(m.state, State::Lost(closed()));
        assert_eq!(m.step(Event::Due { attempt }), []);
        assert_eq!(m.step(Event::Job)[0], Effect::Report(Health::Connecting));
    }

    #[test]
    fn answers_to_an_earlier_attempt_change_nothing() {
        let mut m = Machine::dropped(true);
        let stale = m.attempt();
        m.step(Event::Due { attempt: stale });
        m.step(Event::OpenFailed {
            attempt: stale,
            err: refused(),
        });
        let before = m.state.clone();
        assert_eq!(m.step(Event::Opened { attempt: stale }), []);
        assert_eq!(m.step(Event::Due { attempt: stale }), []);
        assert_eq!(m.state, before);
    }

    #[test]
    fn events_that_mean_nothing_in_a_state_are_ignored() {
        let mut m = Machine::ready();
        assert_eq!(m.step(Event::Returned), []);
        assert_eq!(
            m.step(Event::Dropped {
                err: closed(),
                repeatable: true
            }),
            []
        );
        assert_eq!(m.state, State::Ready);
    }
}
