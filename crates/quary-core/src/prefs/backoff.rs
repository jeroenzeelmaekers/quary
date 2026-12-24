use std::time::{Duration, Instant};

/// How long to wait before trying again something that keeps failing: twice as long after each
/// failure, up to a limit. The caller supplies the time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    first: Duration,
    longest: Duration,
    failures: u32,
    until: Option<Instant>,
}

impl Backoff {
    /// Waits `first` after the first failure, and never more than `longest`.
    pub const fn new(first: Duration, longest: Duration) -> Backoff {
        Backoff {
            first,
            longest,
            failures: 0,
            until: None,
        }
    }

    /// Records a failure at `now`.
    pub fn failed(&mut self, now: Instant) {
        let wait = self.first.saturating_mul(2u32.saturating_pow(self.failures));
        self.failures = self.failures.saturating_add(1);
        self.until = Some(now + wait.min(self.longest));
    }

    /// Forgets the failures, once a try succeeded.
    pub fn succeeded(&mut self) {
        self.failures = 0;
        self.until = None;
    }

    /// Whether the last try failed.
    pub fn is_failing(&self) -> bool {
        self.failures > 0
    }

    /// When to try again, or `None` when the last try did not fail.
    pub fn until(&self) -> Option<Instant> {
        self.until
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_failure_doubles_the_wait_up_to_the_longest() {
        let now = Instant::now();
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(10));
        assert_eq!(backoff.until(), None);
        for seconds in [1, 2, 4, 8, 10, 10] {
            backoff.failed(now);
            assert_eq!(backoff.until(), Some(now + Duration::from_secs(seconds)));
        }
        for _ in 0..100 {
            backoff.failed(now);
        }
        assert_eq!(backoff.until(), Some(now + Duration::from_secs(10)));
    }

    #[test]
    fn a_success_starts_over() {
        let now = Instant::now();
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(10));
        backoff.failed(now);
        backoff.failed(now);
        assert!(backoff.is_failing());
        backoff.succeeded();
        assert!(!backoff.is_failing());
        assert_eq!(backoff.until(), None);
        backoff.failed(now);
        assert_eq!(backoff.until(), Some(now + Duration::from_secs(1)));
    }
}
