//! What the server says beside its answers.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use quary_core::driver::Event;

/// What the server says while a statement runs, kept until the run sends it on.
#[derive(Clone, Default)]
pub struct Notices(Arc<Mutex<Heard>>);

#[derive(Default)]
struct Heard {
    notices: Vec<String>,
    /// Nobody reads them, so none is kept: a statement can send any number.
    drops_all: bool,
}

impl Notices {
    pub fn push(&self, notice: &postgres::error::DbError) {
        let mut heard = self.heard();
        if !heard.drops_all {
            heard
                .notices
                .push(format!("{}: {}", notice.severity(), notice.message()));
        }
    }

    pub fn drop_all(&self, drops_all: bool) {
        self.heard().drops_all = drops_all;
    }

    pub fn clear(&self) {
        self.heard().notices.clear();
    }

    pub fn send(&self, sink: &mut dyn FnMut(Event)) {
        let notices = std::mem::take(&mut self.heard().notices);
        for notice in notices {
            sink(Event::Notice(notice));
        }
    }

    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
