use std::time::{Duration, Instant};

/// Decides when a run of changes should be saved: once they have been quiet for a while, and at
/// the latest a fixed time after the first of them. The caller supplies the time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Debounce {
    quiet: Duration,
    longest: Duration,
    first: Option<Instant>,
    latest: Option<Instant>,
}

impl Debounce {
    /// Saves `quiet` after the last change, and no later than `longest` after the first unsaved one.
    pub const fn new(quiet: Duration, longest: Duration) -> Debounce {
        Debounce {
            quiet,
            longest,
            first: None,
            latest: None,
        }
    }

    /// Records a change made at `now`.
    pub fn touch(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.latest = Some(now);
    }

    /// Whether a change is waiting to be saved.
    pub fn is_pending(&self) -> bool {
        self.first.is_some()
    }

    /// When the waiting changes should be saved, or `None` when there are none.
    pub fn deadline(&self) -> Option<Instant> {
        let (first, latest) = (self.first?, self.latest?);
        Some((latest + self.quiet).min(first + self.longest))
    }

    /// Whether the waiting changes should be saved at `now`.
    pub fn is_due(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|deadline| deadline <= now)
    }

    /// Forgets the waiting changes, once they are saved.
    pub fn clear(&mut self) {
        self.first = None;
        self.latest = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Duration = Duration::from_millis(400);
    const LONGEST: Duration = Duration::from_millis(2_000);

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn nothing_is_due_before_a_change() {
        let debounce = Debounce::new(QUIET, LONGEST);
        assert!(!debounce.is_pending());
        assert_eq!(debounce.deadline(), None);
        assert!(!debounce.is_due(Instant::now()));
    }

    #[test]
    fn one_change_is_due_after_the_quiet_period() {
        let start = Instant::now();
        let mut debounce = Debounce::new(QUIET, LONGEST);
        debounce.touch(start);
        assert!(debounce.is_pending());
        assert_eq!(debounce.deadline(), Some(at(start, 400)));
        assert!(!debounce.is_due(at(start, 399)));
        assert!(debounce.is_due(at(start, 400)));
    }

    #[test]
    fn each_change_restarts_the_quiet_period() {
        let start = Instant::now();
        let mut debounce = Debounce::new(QUIET, LONGEST);
        debounce.touch(start);
        debounce.touch(at(start, 300));
        debounce.touch(at(start, 600));
        assert!(!debounce.is_due(at(start, 700)));
        assert_eq!(debounce.deadline(), Some(at(start, 1_000)));
        assert!(debounce.is_due(at(start, 1_000)));
    }

    #[test]
    fn steady_changes_are_still_saved_after_the_longest_wait() {
        let start = Instant::now();
        let mut debounce = Debounce::new(QUIET, LONGEST);
        for step in 0..=19 {
            debounce.touch(at(start, step * 100));
        }
        assert_eq!(debounce.deadline(), Some(at(start, 2_000)));
        assert!(!debounce.is_due(at(start, 1_999)));
        assert!(debounce.is_due(at(start, 2_000)));
    }

    #[test]
    fn clearing_starts_over() {
        let start = Instant::now();
        let mut debounce = Debounce::new(QUIET, LONGEST);
        debounce.touch(start);
        debounce.clear();
        assert!(!debounce.is_pending());
        assert!(!debounce.is_due(at(start, 10_000)));
        debounce.touch(at(start, 5_000));
        assert_eq!(debounce.deadline(), Some(at(start, 5_400)));
    }
}
