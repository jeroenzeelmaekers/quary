//! "Test Connection": a real connect, through the tunnel when there is one, on a worker thread.
//! The phases are a machine so a stopped or outdated test cannot report over a newer one.

use quary_core::connection::{ConnectionConfig, Password};
use quary_core::error::DbError;
use rune::machine::{Attempt, Effects, Seq};

use crate::source::{Source, no_driver};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Testing {
        attempt: Attempt,
    },
    /// Connected; holds the server's version.
    Passed(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Start,
    Stop,
    /// A field changed, so a result no longer describes the form.
    Edited,
    Answered {
        attempt: Attempt,
        result: Result<String, String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Run { attempt: Attempt },
}

pub fn step(seq: &mut Seq, state: &mut State, event: Event) -> Effects<Effect> {
    match (&*state, event) {
        (State::Testing { .. }, Event::Start) => Effects::none(),
        (_, Event::Start) => {
            let attempt = seq.next();
            *state = State::Testing { attempt };
            Effects::one(Effect::Run { attempt })
        }
        (State::Testing { .. }, Event::Stop) => {
            *state = State::Idle;
            Effects::none()
        }
        (State::Passed(_) | State::Failed(_), Event::Edited) => {
            *state = State::Idle;
            Effects::none()
        }
        (State::Testing { attempt }, Event::Answered { attempt: a, result }) if *attempt == a => {
            *state = match result {
                Ok(version) => State::Passed(version),
                Err(message) => State::Failed(message),
            };
            Effects::none()
        }
        _ => Effects::none(),
    }
}

fn explain(err: DbError) -> String {
    match err.hint {
        Some(hint) => format!("{}. {hint}", err.message.trim_end_matches('.')),
        None => err.message,
    }
}

/// Connects as the saved connection would and asks the server its version. The password goes
/// only into the target the driver connects with, which never prints.
pub fn run(config: &ConnectionConfig, password: Option<&Password>) -> Result<String, String> {
    if let Some(reason) = no_driver(config.driver) {
        return Err(reason);
    }
    let source = Source::saved(config, password).ok_or_else(|| "Quary has no driver for it.".to_owned())?;
    let mut session = source.connect().map_err(|err| {
        crate::diagnostics::connect_failed(&source, &err);
        explain(err)
    })?;
    let info = session.server_info().map_err(explain)?;
    Ok(match info.note() {
        Some(note) => format!("{}. {note}", info.version),
        None => info.version,
    })
}

#[cfg(test)]
mod tests {
    use quary_core::connection::DriverKind;

    use super::*;

    fn started(seq: &mut Seq, state: &mut State) -> Attempt {
        match step(seq, state, Event::Start).into_iter().next() {
            Some(Effect::Run { attempt }) => attempt,
            None => panic!("starting runs a test"),
        }
    }

    #[test]
    fn a_test_reports_its_answer_and_an_edit_clears_it() {
        let (mut seq, mut state) = (Seq::default(), State::Idle);
        let attempt = started(&mut seq, &mut state);
        assert!(
            step(&mut seq, &mut state, Event::Start).is_empty(),
            "one test at a time"
        );
        let answer = Event::Answered {
            attempt,
            result: Ok("PostgreSQL 17.2".into()),
        };
        step(&mut seq, &mut state, answer);
        assert_eq!(state, State::Passed("PostgreSQL 17.2".into()));
        step(&mut seq, &mut state, Event::Edited);
        assert_eq!(state, State::Idle);
    }

    #[test]
    fn a_stopped_test_never_reports_its_late_success_and_a_new_one_starts_fresh() {
        let (mut seq, mut state) = (Seq::default(), State::Idle);
        let first = started(&mut seq, &mut state);
        step(&mut seq, &mut state, Event::Stop);
        assert_eq!(state, State::Idle);
        let late = Event::Answered {
            attempt: first,
            result: Ok("PostgreSQL 17.2".into()),
        };
        step(&mut seq, &mut state, late.clone());
        assert_eq!(state, State::Idle);
        let second = started(&mut seq, &mut state);
        assert_ne!(first, second);
        step(&mut seq, &mut state, late);
        assert_eq!(state, State::Testing { attempt: second });
        let answer = Event::Answered {
            attempt: second,
            result: Err("refused".into()),
        };
        step(&mut seq, &mut state, answer);
        assert_eq!(state, State::Failed("refused".into()));
        let again = started(&mut seq, &mut state);
        assert_eq!(state, State::Testing { attempt: again });
    }

    #[test]
    fn a_database_without_a_driver_is_not_tried() {
        let config = ConnectionConfig::new("Notes", DriverKind::Demo);
        assert_eq!(
            run(&config, None),
            Err("Quary cannot connect to Demo databases yet.".into())
        );
    }

    #[test]
    fn a_test_of_a_file_opens_it_and_never_makes_it() {
        let path = std::env::temp_dir().join(format!("quary-probe-{}.db", std::process::id()));
        let mut config = ConnectionConfig::new("Notes", DriverKind::Sqlite);
        config.database = Some(path.to_string_lossy().into_owned());
        let refused = run(&config, None).expect_err("there is no file");
        assert!(refused.contains("there is no file") && !path.exists(), "{refused}");
        std::fs::write(&path, "").expect("an empty file is an empty database");
        let version = run(&config, None);
        let _ = std::fs::remove_file(&path);
        assert!(version.as_ref().is_ok_and(|v| v.starts_with("3.")), "{version:?}");
    }

    #[test]
    #[ignore = "needs a Postgres server"]
    fn a_test_reaches_postgres_and_a_wrong_password_is_refused_without_repeating_it() {
        let Some(url) = quary_testkit::pg_url() else { return };
        let parsed = quary_core::connection::parse_connection_url(&url).expect("the test URL parses");
        let version = run(&parsed.config, parsed.password.as_ref());
        assert!(version.as_ref().is_ok_and(|v| !v.is_empty()), "{version:?}");
        let wrong = Password::new("generated-wrong-password");
        let refused = run(&parsed.config, Some(&wrong)).expect_err("a wrong password is refused");
        assert!(!refused.contains(wrong.expose()), "{refused}");
    }

    #[test]
    fn a_driver_hint_follows_its_message() {
        let mut err = DbError::new("password authentication failed for user \"app\"");
        assert_eq!(explain(err.clone()), err.message);
        err.hint = Some("Check the password.".into());
        assert_eq!(
            explain(err),
            "password authentication failed for user \"app\". Check the password."
        );
    }
}
