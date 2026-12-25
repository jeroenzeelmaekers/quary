//! One session's life: connecting when work first arrives, running one job at a time, opening a
//! new connection with backoff when the old one drops, and giving up as lost.

use std::time::Duration;

use quary_core::error::DbError;
use quary_core::session::{Health, reconnect_delay};
use rune::machine::{Attempt, Effects, Seq};

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing opened yet, or closed because no job came.
    Idle,
    Connecting {
        attempt: Attempt,
        /// Whether the job waits and tries again when this fails, as after a drop.
        patient: bool,
    },
    /// Open, waiting for work.
    Ready,
    Running,
    /// The connection dropped under a job; `tries` reconnects have been started since.
    Reconnecting {
        attempt: Attempt,
        tries: u32,
        then: Then,
        /// Why there is no connection now.
        cause: DbError,
    },
    /// Every reconnect failed, or the job that waited for one was stopped. The next job starts
    /// over.
    Lost(DbError),
}

/// What becomes of the job whose connection dropped.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    /// It runs on the new connection.
    Run,
    /// It fails with this once the new connection is open.
    Fail(DbError),
    /// It failed at once: only the session waits for the new connection.
    Ended,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A job was taken from the queue.
    Job {
        patient: bool,
    },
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
    /// The job was stopped while it waited to reconnect, or for room on the server.
    Stopped {
        attempt: Attempt,
    },
    /// No job came for a while, or another session needs the connection.
    Rest,
    /// The job returned, with the connection still open.
    Returned,
    /// The connection under the job is gone.
    Dropped {
        err: DbError,
        then: Then,
    },
    /// The connection is gone, found out while no job was in hand.
    FoundDead {
        err: DbError,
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
    /// Let the open connection go.
    Close,
    /// End the job with this failure, without running it.
    Fail(DbError),
    Report(Health),
}

pub fn step(seq: &mut Seq, state: &mut State, event: Event) -> Effects<Effect> {
    match (&*state, event) {
        (State::Idle | State::Lost(_), Event::Job { patient }) => {
            let attempt = seq.next();
            *state = State::Connecting { attempt, patient };
            Effects::two(Effect::Report(Health::Connecting), Effect::Connect { attempt })
        }
        (State::Ready, Event::Job { .. }) => {
            *state = State::Running;
            Effects::one(Effect::Run)
        }
        (State::Ready, Event::Rest) => {
            *state = State::Idle;
            Effects::one(Effect::Close)
        }
        (State::Connecting { attempt, .. }, Event::Stopped { attempt: a }) if *attempt == a => {
            *state = State::Idle;
            let stopped = DbError::new("stopped before there was a connection");
            Effects::two(Effect::Report(Health::NoRoom), Effect::Fail(stopped))
        }
        (State::Connecting { attempt, .. }, Event::Opened { attempt: a }) if *attempt == a => {
            *state = State::Running;
            Effects::two(Effect::Report(Health::Connected), Effect::Run)
        }
        (State::Connecting { attempt, patient }, Event::OpenFailed { attempt: a, err }) if *attempt == a => {
            if *patient {
                return reconnect(seq, state, 1, Then::Run, err);
            }
            *state = State::Lost(err.clone());
            Effects::two(Effect::Report(Health::Lost(err.clone())), Effect::Fail(err))
        }
        (State::Running, Event::Returned) => {
            *state = State::Ready;
            Effects::none()
        }
        (State::Running, Event::Dropped { err, then }) => {
            let mut effects = Effects::none();
            if then == Then::Ended {
                effects.push(Effect::Fail(err.clone()));
            }
            effects.extend(reconnect(seq, state, 1, then, err));
            effects
        }
        (State::Ready, Event::FoundDead { err }) => {
            *state = State::Lost(err);
            Effects::none()
        }
        (State::Reconnecting { attempt, .. }, Event::Due { attempt: a }) if *attempt == a => {
            Effects::one(Effect::Connect { attempt: a })
        }
        (
            State::Reconnecting {
                attempt, then, cause, ..
            },
            Event::Stopped { attempt: a },
        ) if *attempt == a => {
            let (then, cause) = (then.clone(), cause.clone());
            *state = State::Lost(cause.clone());
            gave_up(Health::Stopped(cause.clone()), &then, cause)
        }
        (State::Reconnecting { attempt, then, .. }, Event::Opened { attempt: a }) if *attempt == a => {
            let then = then.clone();
            *state = if then == Then::Run {
                State::Running
            } else {
                State::Ready
            };
            let connected = Effect::Report(Health::Connected);
            match then {
                Then::Run => Effects::two(connected, Effect::Run),
                Then::Fail(err) => Effects::two(connected, Effect::Fail(err)),
                Then::Ended => Effects::one(connected),
            }
        }
        (
            State::Reconnecting {
                attempt, tries, then, ..
            },
            Event::OpenFailed { attempt: a, err },
        ) if *attempt == a => {
            let (tries, then) = (*tries + 1, then.clone());
            reconnect(seq, state, tries, then, err)
        }
        _ => Effects::none(),
    }
}

/// Starts reconnect number `tries`, or gives up as lost with `cause` when none is left.
fn reconnect(seq: &mut Seq, state: &mut State, tries: u32, then: Then, cause: DbError) -> Effects<Effect> {
    let Some(delay) = reconnect_delay(tries) else {
        *state = State::Lost(cause.clone());
        return gave_up(Health::Lost(cause.clone()), &then, cause);
    };
    let attempt = seq.next();
    let first = tries == 1;
    *state = State::Reconnecting {
        attempt,
        tries,
        then,
        cause,
    };
    let wait = Effect::Wait { attempt, delay };
    if first {
        Effects::two(Effect::Report(Health::Reconnecting), wait)
    } else {
        Effects::one(wait)
    }
}

fn gave_up(health: Health, then: &Then, cause: DbError) -> Effects<Effect> {
    let report = Effect::Report(health);
    match then {
        Then::Ended => Effects::one(report),
        Then::Run | Then::Fail(_) => Effects::two(report, Effect::Fail(cause)),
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
                State::Connecting { attempt, .. } | State::Reconnecting { attempt, .. } => attempt,
                _ => panic!("no attempt in {:?}", self.state),
            }
        }

        fn ready() -> Machine {
            let mut m = Machine::new();
            m.step(JOB);
            m.step(Event::Opened { attempt: m.attempt() });
            m.step(Event::Returned);
            m
        }

        fn dropped(then: Then) -> Machine {
            let mut m = Machine::ready();
            m.step(JOB);
            m.step(Event::Dropped { err: closed(), then });
            m
        }
    }

    const JOB: Event = Event::Job { patient: false };

    fn closed() -> DbError {
        DbError::new("connection closed")
    }

    fn refused() -> DbError {
        DbError::new("connection refused")
    }

    #[test]
    fn the_first_job_connects_then_runs() {
        let mut m = Machine::new();
        let effects = m.step(JOB);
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
            assert_eq!(m.step(JOB), [Effect::Run]);
            assert_eq!(m.step(Event::Returned), []);
        }
        assert_eq!(m.state, State::Ready);
    }

    #[test]
    fn a_session_at_rest_closes_and_the_next_job_connects_again() {
        let mut m = Machine::ready();
        assert_eq!(m.step(Event::Rest), [Effect::Close]);
        assert_eq!(m.state, State::Idle);
        assert_eq!(m.step(Event::Rest), []);
        assert_eq!(
            m.step(Event::Job { patient: false })[0],
            Effect::Report(Health::Connecting)
        );
        assert_eq!(m.step(Event::Rest), [], "it is not at rest while it connects");
    }

    #[test]
    fn a_job_stopped_before_there_is_room_loses_nothing() {
        let mut m = Machine::new();
        m.step(Event::Job { patient: false });
        let attempt = m.attempt();
        let stopped = Effect::Fail(DbError::new("stopped before there was a connection"));
        assert_eq!(
            m.step(Event::Stopped { attempt }),
            [Effect::Report(Health::NoRoom), stopped]
        );
        assert_eq!(m.state, State::Idle);
    }

    #[test]
    fn a_first_connection_that_fails_is_lost_and_fails_the_job() {
        let mut m = Machine::new();
        m.step(JOB);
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
        m.step(JOB);
        m.step(Event::OpenFailed {
            attempt: m.attempt(),
            err: refused(),
        });
        let effects = m.step(JOB);
        assert_eq!(effects[0], Effect::Report(Health::Connecting));
        assert!(matches!(m.state, State::Connecting { .. }));
    }

    #[test]
    fn a_dropped_connection_waits_reconnects_and_runs_the_job_again() {
        let mut m = Machine::ready();
        m.step(JOB);
        let effects = m.step(Event::Dropped {
            err: closed(),
            then: Then::Run,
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
    fn a_job_that_may_not_repeat_fails_with_its_own_error_once_the_connection_is_back() {
        let mut m = Machine::dropped(Then::Fail(closed()));
        let attempt = m.attempt();
        m.step(Event::Due { attempt });
        m.step(Event::OpenFailed {
            attempt,
            err: refused(),
        });
        let attempt = m.attempt();
        m.step(Event::Due { attempt });
        assert_eq!(
            m.step(Event::Opened { attempt }),
            [Effect::Report(Health::Connected), Effect::Fail(closed())]
        );
        assert_eq!(m.state, State::Ready);
        assert_eq!(m.step(JOB), [Effect::Run]);
    }

    #[test]
    fn a_job_that_ended_with_the_drop_fails_before_the_wait_and_only_then() {
        let drop = |m: &mut Machine| {
            m.step(JOB);
            m.step(Event::Dropped {
                err: closed(),
                then: Then::Ended,
            })
        };
        let mut m = Machine::ready();
        let effects = drop(&mut m);
        assert_eq!(
            effects[..2],
            [Effect::Fail(closed()), Effect::Report(Health::Reconnecting)]
        );
        assert!(matches!(effects[2], Effect::Wait { .. }));
        let attempt = m.attempt();
        assert_eq!(m.step(Event::Opened { attempt }), [Effect::Report(Health::Connected)]);
        assert_eq!(m.state, State::Ready);
        drop(&mut m);
        let attempt = m.attempt();
        assert_eq!(
            m.step(Event::Stopped { attempt }),
            [Effect::Report(Health::Stopped(closed()))]
        );
    }

    #[test]
    fn a_patient_job_waits_when_its_session_cannot_connect() {
        let mut m = Machine::new();
        m.step(Event::Job { patient: true });
        let effects = m.step(Event::OpenFailed {
            attempt: m.attempt(),
            err: refused(),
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
        assert_eq!(
            m.step(Event::Opened { attempt }),
            [Effect::Report(Health::Connected), Effect::Run]
        );
    }

    #[test]
    fn a_connection_found_dead_between_jobs_is_opened_for_the_next_one() {
        let mut m = Machine::ready();
        assert_eq!(m.step(Event::FoundDead { err: closed() }), []);
        assert_eq!(m.state, State::Lost(closed()));
        assert_eq!(m.step(JOB)[0], Effect::Report(Health::Connecting));
    }

    #[test]
    fn reconnects_back_off_and_then_give_up_as_lost() {
        let mut m = Machine::dropped(Then::Run);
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
        let mut m = Machine::dropped(Then::Run);
        let attempt = m.attempt();
        assert_eq!(
            m.step(Event::Stopped { attempt }),
            [Effect::Report(Health::Stopped(closed())), Effect::Fail(closed())]
        );
        assert_eq!(m.state, State::Lost(closed()));
        assert_eq!(m.step(Event::Due { attempt }), []);
        assert_eq!(m.step(JOB)[0], Effect::Report(Health::Connecting));
    }

    #[test]
    fn answers_to_an_earlier_attempt_change_nothing() {
        let mut m = Machine::dropped(Then::Run);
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
                then: Then::Run
            }),
            []
        );
        assert_eq!(m.state, State::Ready);
    }
}
