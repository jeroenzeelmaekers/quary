//! The log in `~/Library/Logs/Quary/`, the crash reports beside it, and the Help commands that
//! hand them to the user. Nothing is sent anywhere.
//!
//! A failed connection is logged with its message, cleaned of credentials. A failed statement is
//! logged with its SQLSTATE alone, since the server's message can quote a row.

mod commands;
mod panic;
mod prompt;

use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock, PoisonError};

use quary_core::connection::Timestamp;
use quary_core::diagnostics::{CrashFolder, Level, Redacted, Redactor, RotatingLog, line};
use quary_core::driver::Disconnected;
use quary_core::error::DbError;
use quary_core::session::Health;

use crate::source::Source;
use crate::state::AppState;
use crate::welcome::off_ui;

pub use commands::COMMANDS;
pub use prompt::{prompt, scene};

const FOLDER: &str = "Quary";
const LOG_FILE: &str = "quary.log";
const LOG_BYTES: u64 = 1_000_000;
/// The full log files kept beside the current one.
const FULL_LOGS: usize = 3;
/// The log lines kept in memory, for a crash report and Copy Diagnostics.
const RECENT: usize = 200;
/// The most characters of a failed connection's message that are logged: ssh's can hold a whole
/// server banner.
const MESSAGE_CHARS: usize = 500;

/// What the interface knows of the last run's end.
#[derive(Default)]
pub struct Diagnostics {
    /// The crash report the user has not answered for yet.
    pub crash: Option<PathBuf>,
}

/// A line of the log, and the same line without the names of servers and users.
#[derive(Clone)]
struct Noted {
    line: String,
    public: String,
}

struct Running {
    folder: PathBuf,
    lines: Sender<String>,
    recent: Mutex<VecDeque<Noted>>,
    /// The macOS version, once it has been asked for.
    system: OnceLock<String>,
}

/// `None` in tests and headless runs, which write no log.
static RUNNING: OnceLock<Running> = OnceLock::new();

impl Running {
    fn system(&self) -> String {
        let version = self.system.get().map_or("version unknown", String::as_str);
        format!("macOS {version}, {}", std::env::consts::ARCH)
    }

    /// The last lines of the log, without the names of servers and users.
    fn recent_public(&self) -> Vec<String> {
        let recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        recent.iter().map(|noted| noted.public.clone()).collect()
    }
}

/// Starts the log and the crash reports, when `args` start the app itself rather than one of
/// Rune's headless tools.
pub fn start(args: &[String]) {
    if !starts_the_app(args) {
        return;
    }
    let Some(dirs) = rune::dirs::AppDirs::new(FOLDER) else {
        return;
    };
    let folder = dirs.logs().to_path_buf();
    let log = RotatingLog::new(folder.join(LOG_FILE), LOG_BYTES, FULL_LOGS);
    let (lines, queue) = mpsc::channel::<String>();
    let served = rune::task::serve("quary.log", queue, move |line: String| {
        let _ = log.append(&line);
        ControlFlow::Continue(())
    });
    if served.is_err() {
        return;
    }
    let running = Running {
        folder,
        lines,
        recent: Mutex::default(),
        system: OnceLock::new(),
    };
    if RUNNING.set(running).is_err() {
        return;
    }
    panic::install();
    note(
        Level::Info,
        &Redacted::fixed(concat!("Quary ", env!("CARGO_PKG_VERSION"), " started")),
    );
    let _ = rune::task::spawn("quary.system", || {
        if let (Some(running), Some(version)) = (RUNNING.get(), macos_version()) {
            let _ = running.system.set(version);
        }
    });
}

/// Whether every flag among `args` is one of Quary's own. `-h` asks Rune for help; macOS passes
/// other single-dash arguments to an app it opens.
fn starts_the_app(args: &[String]) -> bool {
    args.iter()
        .skip(1)
        .filter(|arg| arg.starts_with("--") || *arg == "-h")
        .all(|arg| arg == "--demo" || arg == "--url" || arg.starts_with("--url="))
}

fn macos_version() -> Option<String> {
    let output = Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok()?;
    let version = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!version.is_empty()).then_some(version)
}

/// Adds a line to the log. Returns at once: a thread of its own writes the file.
pub fn note(level: Level, message: &Redacted) {
    note_naming(level, message, message);
}

/// [`note`] for a message that can name a server or a user, with the `public` one that Copy
/// Diagnostics has in its place.
fn note_naming(level: Level, message: &Redacted, public: &Redacted) {
    let at = Timestamp::now();
    let noted = Noted {
        line: line(at, level, message),
        public: line(at, level, public),
    };
    #[cfg(test)]
    tests::NOTED.with_borrow_mut(|all| all.push(noted.clone()));
    let Some(running) = RUNNING.get() else { return };
    {
        let mut recent = running.recent.lock().unwrap_or_else(PoisonError::into_inner);
        if recent.len() == RECENT {
            recent.pop_front();
        }
        recent.push_back(noted.clone());
    }
    let _ = running.lines.send(noted.line);
}

/// `redactor` that also shows the home folder as `~`.
fn without_home(redactor: Redactor) -> Redactor {
    match rune::dirs::home() {
        Some(home) => redactor.home(&home.to_string_lossy()),
        None => redactor,
    }
}

/// `what` failed, with the SQLSTATE of `err` when it has a valid one.
fn failed(what: &'static str, err: &DbError) -> Redacted {
    let code = err
        .sqlstate
        .as_deref()
        .filter(|code| code.len() == 5 && code.bytes().all(|b| b.is_ascii_alphanumeric()));
    match code {
        Some(code) => Redactor::default().clean(&format!("{what} with SQLSTATE {code}")),
        None => Redacted::fixed(what),
    }
}

/// Logs why `source` could not be reached, without its credentials. The message can name the
/// server and the user, so Copy Diagnostics leaves it out.
pub fn connect_failed(source: &Source, err: &DbError) {
    let message = without_home(source.redactor())
        .clean(&format!("Could not connect: {err}"))
        .shortened(MESSAGE_CHARS);
    note_naming(Level::Warn, &message, &failed("A connection failed", err));
}

/// Logs that a statement failed, by its SQLSTATE: neither its text nor the server's message.
pub fn statement_failed(err: &DbError) {
    note(Level::Warn, &failed("A statement failed", err));
}

/// Logs that nobody knows whether the server ended a connection no tab waits for any more.
pub fn disconnected(what: Disconnected) {
    if what == Disconnected::Unconfirmed {
        note(
            Level::Warn,
            &Redacted::fixed("A connection may not have ended; its transaction stays open until its statement ends"),
        );
    }
}

/// Logs a change in how a session's connection is doing.
pub fn health(health: &Health) {
    let (level, message) = match health {
        Health::Connecting | Health::NoRoom => return,
        Health::Connected => (Level::Info, "A session connected"),
        Health::Reconnecting => (Level::Warn, "A session's connection dropped; reconnecting"),
        Health::Lost(_) => (Level::Error, "A session gave up on its connection"),
        Health::Stopped(_) => (Level::Info, "A session stopped waiting for its connection"),
    };
    note(level, &Redacted::fixed(message));
}

/// Looks, off the UI thread, for a crash report the user has not been told about.
pub fn look_for_crash(s: &mut AppState) {
    let Some(running) = RUNNING.get() else { return };
    off_ui(
        s,
        "quary.crash",
        move || CrashFolder::new(running.folder.clone()).take_new(),
        |s, crash| s.diagnostics.crash = crash,
    );
}

/// Shows `path` in the Finder, or the folder it belongs in when it is gone.
fn reveal(path: PathBuf) {
    let spawned = rune::task::spawn("quary.reveal", move || {
        let shown = Command::new("/usr/bin/open").args(reveal_args(&path)).status();
        if !shown.is_ok_and(|status| status.success()) {
            note(Level::Warn, &Redacted::fixed("The Finder could not show the logs"));
        }
    });
    if spawned.is_err() {
        note(Level::Warn, &Redacted::fixed("The Finder could not show the logs"));
    }
}

fn reveal_args(path: &Path) -> Vec<PathBuf> {
    match path.parent() {
        Some(folder) if !path.exists() => vec![folder.to_path_buf()],
        _ => vec![PathBuf::from("-R"), path.to_path_buf()],
    }
}

#[cfg(test)]
mod tests;
