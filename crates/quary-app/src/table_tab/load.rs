//! A table tab's loading: it reads the table's structure once, then one page at a time. Asking
//! for another page while one loads replaces it; a failure waits for Retry, which repeats what
//! failed.

use rune::machine::{Attempt, Effects, Seq};

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// Nothing asked for yet.
    Idle,
    /// Reading the table's structure, as `attempt`, to load page `page` after it.
    Describing {
        attempt: Attempt,
        page: u64,
    },
    /// Loading page `page`, as `attempt`.
    Fetching {
        attempt: Attempt,
        page: u64,
    },
    /// The page asked for last is shown.
    Ready,
    Failed {
        error: String,
        retry: Retry,
    },
}

/// What a Retry repeats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    /// Reading the structure, and then the page.
    Describe(u64),
    Page(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Show the table: read its structure, then its first page.
    Open,
    /// Read the structure of a table that was shown again, then its first page.
    Reopen,
    /// Show page `page`, counted from 0.
    Go {
        page: u64,
    },
    /// The structure read as `attempt` arrived, or failed with `error`.
    Described {
        attempt: Attempt,
        error: Option<String>,
    },
    /// The page loaded as `attempt` arrived, or failed with `error`.
    Fetched {
        attempt: Attempt,
        error: Option<String>,
    },
    Retry,
    /// Retry a page that failed because the table changed: read its structure first.
    Reread,
    /// Give up what is loading, until Retry.
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Stop the work in flight and drop what it still sends.
    Cancel,
    Describe {
        attempt: Attempt,
    },
    Fetch {
        attempt: Attempt,
        page: u64,
    },
}

/// Why nothing arrived after [`Event::Stop`].
const STOPPED: &str = "Stopped before it had arrived.";

impl Phase {
    /// Whether something is loading.
    pub fn is_loading(&self) -> bool {
        matches!(self, Phase::Describing { .. } | Phase::Fetching { .. })
    }

    /// The page loading, if one is.
    pub fn fetching(&self) -> Option<(Attempt, u64)> {
        match self {
            Phase::Fetching { attempt, page } => Some((*attempt, *page)),
            _ => None,
        }
    }

    pub fn describing(&self) -> Option<Attempt> {
        match self {
            Phase::Describing { attempt, .. } => Some(*attempt),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Phase::Failed { error, .. } => Some(error),
            _ => None,
        }
    }
}

fn describe(seq: &mut Seq, phase: &mut Phase, page: u64) -> Effects<Effect> {
    let attempt = seq.next();
    *phase = Phase::Describing { attempt, page };
    Effects::one(Effect::Describe { attempt })
}

fn fetch(seq: &mut Seq, phase: &mut Phase, page: u64) -> Effects<Effect> {
    let cancel = phase.fetching().is_some();
    let attempt = seq.next();
    *phase = Phase::Fetching { attempt, page };
    let fetch = Effect::Fetch { attempt, page };
    if cancel {
        Effects::two(Effect::Cancel, fetch)
    } else {
        Effects::one(fetch)
    }
}

pub fn step(seq: &mut Seq, phase: &mut Phase, event: Event) -> Effects<Effect> {
    match (&*phase, event) {
        (Phase::Idle, Event::Open | Event::Retry) => describe(seq, phase, 0),
        (
            Phase::Failed {
                retry: Retry::Describe(page),
                ..
            },
            Event::Open | Event::Retry | Event::Reread,
        )
        | (
            Phase::Failed {
                retry: Retry::Page(page),
                ..
            },
            Event::Reread,
        ) => {
            let page = *page;
            describe(seq, phase, page)
        }
        (Phase::Fetching { .. } | Phase::Ready | Phase::Failed { .. }, Event::Reopen) => describe(seq, phase, 0),
        (
            Phase::Failed {
                retry: Retry::Page(page),
                ..
            },
            Event::Retry,
        ) => {
            let page = *page;
            fetch(seq, phase, page)
        }
        (
            Phase::Fetching { .. }
            | Phase::Ready
            | Phase::Failed {
                retry: Retry::Page(_), ..
            },
            Event::Go { page },
        ) => fetch(seq, phase, page),
        (Phase::Describing { attempt, .. }, Event::Go { page }) => {
            let attempt = *attempt;
            *phase = Phase::Describing { attempt, page };
            Effects::none()
        }
        (Phase::Describing { attempt, page }, Event::Described { attempt: a, error }) if *attempt == a => {
            let page = *page;
            match error {
                None => fetch(seq, phase, page),
                Some(error) => {
                    *phase = Phase::Failed {
                        error,
                        retry: Retry::Describe(page),
                    };
                    Effects::none()
                }
            }
        }
        (Phase::Fetching { attempt, page }, Event::Fetched { attempt: a, error }) if *attempt == a => {
            *phase = match error {
                None => Phase::Ready,
                Some(error) => Phase::Failed {
                    error,
                    retry: Retry::Page(*page),
                },
            };
            Effects::none()
        }
        (Phase::Describing { page, .. }, Event::Stop) => {
            *phase = Phase::Failed {
                error: STOPPED.to_owned(),
                retry: Retry::Describe(*page),
            };
            Effects::one(Effect::Cancel)
        }
        (Phase::Fetching { page, .. }, Event::Stop) => {
            *phase = Phase::Failed {
                error: STOPPED.to_owned(),
                retry: Retry::Page(*page),
            };
            Effects::one(Effect::Cancel)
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

        fn described(&mut self) -> Vec<Effect> {
            let attempt = self.phase.describing().expect("the structure is loading");
            self.step(Event::Described { attempt, error: None })
        }

        fn fetched(&mut self, error: Option<&str>) -> Vec<Effect> {
            let (attempt, _) = self.phase.fetching().expect("a page is loading");
            self.step(Event::Fetched {
                attempt,
                error: error.map(str::to_owned),
            })
        }

        fn ready() -> Machine {
            let mut m = Machine::new();
            m.step(Event::Open);
            m.described();
            m.fetched(None);
            m
        }
    }

    #[test]
    fn opening_reads_the_structure_then_the_first_page() {
        let mut m = Machine::new();
        let effects = m.step(Event::Open);
        let attempt = m.phase.describing().expect("the structure is loading");
        assert_eq!(effects, [Effect::Describe { attempt }]);
        assert!(m.phase.is_loading());
        let effects = m.described();
        let (fetch, page) = m.phase.fetching().expect("the first page loads");
        assert_eq!(page, 0);
        assert_eq!(
            effects,
            [Effect::Fetch {
                attempt: fetch,
                page: 0
            }]
        );
        assert_eq!(m.fetched(None), []);
        assert_eq!(m.phase, Phase::Ready);
        assert!(!m.phase.is_loading());
    }

    #[test]
    fn no_page_is_asked_for_before_the_structure_arrives() {
        let mut m = Machine::new();
        assert_eq!(m.step(Event::Go { page: 3 }), []);
        m.step(Event::Open);
        assert_eq!(m.step(Event::Go { page: 3 }), []);
        assert!(m.phase.describing().is_some());
        assert_eq!(m.step(Event::Open), []);
    }

    #[test]
    fn another_page_replaces_the_one_loading_and_its_late_answer_is_dropped() {
        let mut m = Machine::ready();
        assert_eq!(m.step(Event::Go { page: 1 }).len(), 1);
        let (first, _) = m.phase.fetching().expect("page 1 loads");
        let effects = m.step(Event::Go { page: 2 });
        let (second, page) = m.phase.fetching().expect("page 2 loads");
        assert_eq!(page, 2);
        assert_eq!(
            effects,
            [
                Effect::Cancel,
                Effect::Fetch {
                    attempt: second,
                    page: 2
                }
            ]
        );
        assert_eq!(
            m.step(Event::Fetched {
                attempt: first,
                error: None
            }),
            []
        );
        assert_eq!(m.phase.fetching(), Some((second, 2)));
    }

    #[test]
    fn a_failed_page_waits_for_retry_and_loads_it_again() {
        let mut m = Machine::ready();
        m.step(Event::Go { page: 4 });
        m.fetched(Some("canceling statement due to statement timeout"));
        assert_eq!(m.phase.error(), Some("canceling statement due to statement timeout"));
        let effects = m.step(Event::Retry);
        let (attempt, page) = m.phase.fetching().expect("the page loads again");
        assert_eq!(
            (effects.as_slice(), page),
            ([Effect::Fetch { attempt, page: 4 }].as_slice(), 4)
        );
    }

    #[test]
    fn a_failed_page_can_be_left_for_another() {
        let mut m = Machine::ready();
        m.step(Event::Go { page: 4 });
        m.fetched(Some("timeout"));
        m.step(Event::Go { page: 0 });
        assert_eq!(m.phase.fetching().map(|(_, page)| page), Some(0));
    }

    #[test]
    fn a_structure_that_failed_is_read_again_on_retry() {
        let mut m = Machine::new();
        m.step(Event::Open);
        let attempt = m.phase.describing().expect("the structure is loading");
        m.step(Event::Described {
            attempt,
            error: Some("permission denied for table orders".into()),
        });
        assert_eq!(m.phase.error(), Some("permission denied for table orders"));
        assert_eq!(m.step(Event::Go { page: 1 }), []);
        let effects = m.step(Event::Retry);
        let again = m.phase.describing().expect("the structure loads again");
        assert_ne!(again, attempt);
        assert_eq!(effects, [Effect::Describe { attempt: again }]);
    }

    #[test]
    fn a_page_of_a_table_that_changed_waits_for_the_structure_and_keeps_its_number() {
        let mut m = Machine::ready();
        m.step(Event::Go { page: 4 });
        m.fetched(Some("column \"note\" does not exist"));
        let effects = m.step(Event::Reread);
        let attempt = m.phase.describing().expect("the structure loads again");
        assert_eq!(effects, [Effect::Describe { attempt }]);
        assert_eq!(m.step(Event::Stop), [Effect::Cancel]);
        m.step(Event::Retry);
        m.described();
        assert_eq!(m.phase.fetching().map(|(_, page)| page), Some(4));
    }

    #[test]
    fn the_page_asked_for_last_loads_once_the_structure_is_there() {
        let mut m = Machine::ready();
        m.step(Event::Go { page: 4 });
        m.fetched(Some("column \"note\" does not exist"));
        m.step(Event::Reread);
        assert_eq!(m.step(Event::Go { page: 0 }), []);
        m.described();
        assert_eq!(m.phase.fetching().map(|(_, page)| page), Some(0));
    }

    #[test]
    fn stopping_drops_what_loads_and_retry_asks_for_it_again() {
        let mut m = Machine::ready();
        assert_eq!(m.step(Event::Stop), []);
        assert_eq!(m.phase, Phase::Ready);
        m.step(Event::Go { page: 3 });
        let (stopped, _) = m.phase.fetching().expect("page 3 loads");
        assert_eq!(m.step(Event::Stop), [Effect::Cancel]);
        assert_eq!(m.phase.error(), Some(STOPPED));
        let late = Event::Fetched {
            attempt: stopped,
            error: None,
        };
        assert_eq!(m.step(late), []);
        assert_eq!(m.phase.error(), Some(STOPPED));
        m.step(Event::Retry);
        assert_eq!(m.phase.fetching().map(|(_, page)| page), Some(3));
        let mut m = Machine::new();
        m.step(Event::Open);
        m.step(Event::Stop);
        m.step(Event::Retry);
        assert!(m.phase.describing().is_some());
    }

    #[test]
    fn retry_does_nothing_unless_something_failed() {
        let mut m = Machine::ready();
        assert_eq!(m.step(Event::Retry), []);
        assert_eq!(m.phase, Phase::Ready);
    }
}
