//! The hook that writes a crash report when a thread panics.

use std::backtrace::Backtrace;
use std::collections::VecDeque;
use std::panic::PanicHookInfo;
use std::sync::TryLockError;

use quary_core::connection::Timestamp;
use quary_core::diagnostics::{CrashFolder, CrashReport, Level, Redacted, Redactor, line};

use super::{Noted, RUNNING, without_home};

/// Writes a report on every panic from now on, after the hook that was there has printed it.
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        report(info);
    }));
}

/// The panic's message when it is written in the source, as one with values in it is not.
pub fn fixed_message(info: &PanicHookInfo<'_>) -> Option<&'static str> {
    info.payload().downcast_ref::<&'static str>().copied()
}

fn report(info: &PanicHookInfo<'_>) {
    let Some(running) = RUNNING.get() else { return };
    let lines = |recent: &VecDeque<Noted>| -> Vec<String> { recent.iter().map(|noted| noted.line.clone()).collect() };
    let recent = match running.recent.try_lock() {
        Ok(recent) => lines(&recent),
        Err(TryLockError::Poisoned(poisoned)) => lines(&poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => Vec::new(),
    };
    let at = Timestamp::now();
    let thread = std::thread::current();
    let text = CrashReport {
        at,
        version: env!("CARGO_PKG_VERSION"),
        system: &running.system(),
        thread: thread.name().unwrap_or("unnamed"),
        location: &info.location().map(ToString::to_string).unwrap_or_default(),
        message: fixed_message(info),
        backtrace: &Backtrace::force_capture().to_string(),
        recent: &recent,
    }
    .render(&without_home(Redactor::default()));
    let message = match CrashFolder::new(running.folder.clone()).write(at, &text) {
        Ok(_) => "Quary panicked and wrote a crash report",
        Err(_) => "Quary panicked and could not write a crash report",
    };
    let _ = running.lines.send(line(at, Level::Error, &Redacted::fixed(message)));
}
