//! The requests to end connections that are on their way to a server, so that quitting can wait
//! until they arrived, also those of a window that closed just before.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Clone, Default)]
pub struct Farewells(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    under_way: usize,
    /// What waits for all of them.
    waiting: Vec<Box<dyn Send>>,
}

/// One request, under way until it is dropped.
pub struct Farewell(Farewells);

impl Farewells {
    pub fn begin(&self) -> Farewell {
        self.state().under_way += 1;
        Farewell(self.clone())
    }

    /// Keeps `waiting` until no request is under way, and drops it then: at once when none is.
    pub fn hold(&self, waiting: impl Send + 'static) {
        let mut state = self.state();
        if state.under_way > 0 {
            state.waiting.push(Box::new(waiting));
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Farewell {
    fn drop(&mut self) {
        let over = {
            let mut state = self.0.state();
            state.under_way = state.under_way.saturating_sub(1);
            match state.under_way {
                0 => std::mem::take(&mut state.waiting),
                _ => Vec::new(),
            }
        };
        drop(over);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_waits_is_let_go_of_once_every_request_arrived() {
        let farewells = Farewells::default();
        let (first, second) = (farewells.begin(), farewells.begin());
        let waiting = Arc::new(());
        farewells.hold(waiting.clone());
        drop(first);
        assert_eq!(Arc::strong_count(&waiting), 2);
        drop(second);
        assert_eq!(Arc::strong_count(&waiting), 1);
        farewells.hold(waiting.clone());
        assert_eq!(Arc::strong_count(&waiting), 1, "nothing is under way");
    }
}
