//! The phases of running a SQL file: chosen, running, ended. A report of a run that is no longer
//! the one in flight changes nothing.

use std::path::PathBuf;

use quary_core::sql_file::{Progress, Report};
use rune::machine::{Attempt, Effects, Seq};

use crate::workspace::Place;

/// The file a run reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: PathBuf,
}

impl File {
    pub fn name(&self) -> String {
        let name = self.path.file_name().unwrap_or(self.path.as_os_str());
        name.to_string_lossy().into_owned()
    }
}

/// How far the run in flight is, as its worker last said.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub progress: Progress,
    /// The file's size in bytes; `None` until it is open, and for one that has none.
    pub total: Option<u64>,
}

impl Seen {
    /// The part of the file behind the run, from 0 to 1.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.filter(|total| *total > 0)?;
        Some((self.progress.bytes as f64 / total as f64).min(1.0) as f32)
    }

    pub fn percent(&self) -> Option<u8> {
        let total = u128::from(self.total.filter(|total| *total > 0)?);
        u8::try_from((u128::from(self.progress.bytes) * 100 / total).min(100)).ok()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Idle,
    /// The user picked a file and has not started it.
    Chosen {
        file: File,
    },
    Running {
        attempt: Attempt,
        file: File,
        /// Where it runs.
        place: Place,
        seen: Seen,
        /// The run was asked to stop, and the server has not let go of it yet.
        is_cancelling: bool,
    },
    Ended {
        file: File,
        place: Place,
        report: Report,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Choose(File),
    Start(Place),
    Cancel,
    Progress { attempt: Attempt, seen: Seen },
    Ended { attempt: Attempt, report: Report },
    Dismiss,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Run the file on a session of its own as `attempt`.
    Run { attempt: Attempt, file: File },
    /// Ask the run in flight to stop.
    Stop,
}

pub fn step(seq: &mut Seq, phase: &mut Phase, event: Event) -> Effects<Effect> {
    match (&mut *phase, event) {
        (Phase::Running { .. }, Event::Choose(_)) => Effects::none(),
        (_, Event::Choose(file)) => {
            *phase = Phase::Chosen { file };
            Effects::none()
        }
        (Phase::Chosen { file }, Event::Start(place)) => {
            let (attempt, file) = (seq.next(), file.clone());
            *phase = Phase::Running {
                attempt,
                file: file.clone(),
                place,
                seen: Seen::default(),
                is_cancelling: false,
            };
            Effects::one(Effect::Run { attempt, file })
        }
        (Phase::Running { is_cancelling, .. }, Event::Cancel) if !*is_cancelling => {
            *is_cancelling = true;
            Effects::one(Effect::Stop)
        }
        (Phase::Running { attempt, seen, .. }, Event::Progress { attempt: a, seen: now }) if *attempt == a => {
            *seen = now;
            Effects::none()
        }
        (
            Phase::Running {
                attempt, file, place, ..
            },
            Event::Ended { attempt: a, report },
        ) if *attempt == a => {
            *phase = Phase::Ended {
                file: file.clone(),
                place: place.clone(),
                report,
            };
            Effects::none()
        }
        (Phase::Chosen { .. } | Phase::Ended { .. }, Event::Dismiss) => {
            *phase = Phase::Idle;
            Effects::none()
        }
        _ => Effects::none(),
    }
}

#[cfg(test)]
mod tests {
    use quary_core::error::DbError;

    use super::*;

    fn file() -> File {
        File {
            path: PathBuf::from("dumps/shop.sql"),
        }
    }

    fn report() -> Report {
        Report::not_started(DbError::new("connection refused"))
    }

    fn started(seq: &mut Seq, phase: &mut Phase) -> Attempt {
        step(seq, phase, Event::Choose(file()));
        match step(seq, phase, Event::Start(Place::default())).into_iter().next() {
            Some(Effect::Run { attempt, .. }) => attempt,
            other => panic!("starting runs the file, not {other:?}"),
        }
    }

    #[test]
    fn a_chosen_file_runs_once_and_ends_with_its_report() {
        let (mut seq, mut phase) = (Seq::default(), Phase::Idle);
        assert!(
            step(&mut seq, &mut phase, Event::Start(Place::default())).is_empty(),
            "nothing is chosen"
        );
        let attempt = started(&mut seq, &mut phase);
        assert!(step(&mut seq, &mut phase, Event::Start(Place::default())).is_empty());
        step(
            &mut seq,
            &mut phase,
            Event::Ended {
                attempt,
                report: report(),
            },
        );
        assert!(matches!(phase, Phase::Ended { .. }));
        step(&mut seq, &mut phase, Event::Dismiss);
        assert_eq!(phase, Phase::Idle);
    }

    #[test]
    fn a_run_is_asked_to_stop_once_and_stays_until_it_has() {
        let (mut seq, mut phase) = (Seq::default(), Phase::Idle);
        let attempt = started(&mut seq, &mut phase);
        let effects: Vec<Effect> = step(&mut seq, &mut phase, Event::Cancel).into_iter().collect();
        assert_eq!(effects, [Effect::Stop]);
        assert!(step(&mut seq, &mut phase, Event::Cancel).is_empty());
        step(&mut seq, &mut phase, Event::Dismiss);
        assert!(matches!(
            phase,
            Phase::Running {
                is_cancelling: true,
                ..
            }
        ));
        step(
            &mut seq,
            &mut phase,
            Event::Ended {
                attempt,
                report: report(),
            },
        );
        assert!(matches!(phase, Phase::Ended { .. }));
    }

    #[test]
    fn a_running_file_is_not_replaced_and_an_earlier_run_s_reports_change_nothing() {
        let (mut seq, mut phase) = (Seq::default(), Phase::Idle);
        let first = started(&mut seq, &mut phase);
        step(&mut seq, &mut phase, Event::Choose(file()));
        assert!(matches!(phase, Phase::Running { .. }));
        step(
            &mut seq,
            &mut phase,
            Event::Ended {
                attempt: first,
                report: report(),
            },
        );
        let second = started(&mut seq, &mut phase);
        assert_ne!(first, second);
        let before = phase.clone();
        let seen = Seen {
            total: Some(5),
            ..Seen::default()
        };
        step(&mut seq, &mut phase, Event::Progress { attempt: first, seen });
        step(
            &mut seq,
            &mut phase,
            Event::Ended {
                attempt: first,
                report: report(),
            },
        );
        assert_eq!(phase, before);
    }

    #[test]
    fn the_part_done_is_known_once_the_size_is() {
        let seen = |bytes, total| Seen {
            progress: Progress {
                bytes,
                ..Progress::default()
            },
            total,
        };
        assert_eq!(seen(5, None).fraction(), None);
        assert_eq!(seen(0, Some(0)).fraction(), None);
        assert_eq!(seen(1, Some(4)).percent(), Some(25));
        assert_eq!(seen(9, Some(4)).percent(), Some(100), "a file that grew meanwhile");
    }
}
