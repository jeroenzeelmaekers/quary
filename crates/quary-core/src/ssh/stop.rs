use std::process::ChildStdin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The pipe that keeps one ssh alive: its watcher terminates ssh's process group once it closes.
#[derive(Debug, Clone)]
pub(super) struct Lifeline(Arc<Mutex<Option<ChildStdin>>>);

impl Lifeline {
    pub(super) fn new(pipe: Option<ChildStdin>) -> Lifeline {
        Lifeline(Arc::new(Mutex::new(pipe)))
    }

    pub(super) fn cut(&self) {
        drop(lock(&self.0).take());
    }
}

/// Stops a tunnel for good from any thread, without waiting for the one that is opening it.
#[derive(Debug, Default)]
pub(super) struct StopSwitch {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    stopped: bool,
    lifeline: Option<Lifeline>,
}

impl StopSwitch {
    /// Puts a started ssh on the switch, cutting it at once when the switch was already used.
    pub(super) fn connect(&self, lifeline: &Lifeline) {
        let mut state = lock(&self.state);
        if state.stopped {
            lifeline.cut();
        } else {
            state.lifeline = Some(lifeline.clone());
        }
    }

    pub(super) fn stop(&self) {
        let mut state = lock(&self.state);
        state.stopped = true;
        if let Some(lifeline) = state.lifeline.take() {
            lifeline.cut();
        }
    }

    pub(super) fn is_stopped(&self) -> bool {
        lock(&self.state).stopped
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};

    use super::*;

    fn waits_for_its_stdin() -> (Child, Lifeline) {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let lifeline = Lifeline::new(child.stdin.take());
        (child, lifeline)
    }

    #[test]
    fn stopping_cuts_the_process_on_the_switch_and_any_that_starts_later() {
        let switch = StopSwitch::default();
        let (mut running, lifeline) = waits_for_its_stdin();
        switch.connect(&lifeline);
        assert!(!switch.is_stopped());
        assert!(running.try_wait().unwrap().is_none());
        switch.stop();
        assert!(switch.is_stopped());
        assert!(running.wait().unwrap().success());
        let (mut late, lifeline) = waits_for_its_stdin();
        switch.connect(&lifeline);
        assert!(late.wait().unwrap().success());
    }

    #[test]
    fn cutting_a_replaced_process_leaves_the_one_on_the_switch() {
        let switch = StopSwitch::default();
        let (mut old, old_lifeline) = waits_for_its_stdin();
        switch.connect(&old_lifeline);
        let (mut new, new_lifeline) = waits_for_its_stdin();
        switch.connect(&new_lifeline);
        old_lifeline.cut();
        assert!(old.wait().unwrap().success());
        assert!(new.try_wait().unwrap().is_none());
        switch.stop();
        assert!(new.wait().unwrap().success());
    }
}
