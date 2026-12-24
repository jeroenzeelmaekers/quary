//! Run SQL File: a file of any size, read and run on a worker and a session of its own, with a
//! sheet that starts it, follows it and says what became of it. The sheet can be put away while the
//! file runs; a line above the tabs then shows how far it is.

mod commands;
mod run;
pub mod scenes;
mod summary;
mod view;
mod worker;

use std::path::PathBuf;
use std::sync::Arc;

use quary_core::capabilities::Capabilities;
use quary_core::session::Stop;
use quary_core::sql_file::Mode;
use rune::machine::{Attempt, Seq};
use rune::{AppHandle, LiveRegion, Tx};

use crate::source::Source;
use crate::state::AppState;
use crate::workspace::{Workspace, WorkspaceId, settle};

pub use commands::{COMMANDS, RUN, SHEET_COMMANDS};
pub use view::{line, sheet};

use run::{Effect, Event, File, Phase, step};
use worker::{Deliver, Job, Update};

/// How much of the file is announced at a time, in percent.
const ANNOUNCED_STEP: u8 = 25;

/// A workspace's SQL file: at most one runs at a time.
#[derive(Default)]
pub struct SqlFile {
    seq: Seq,
    phase: Phase,
    /// The sheet is on screen, rather than the line above the tabs.
    pub is_shown: bool,
    mode: Mode,
    stop: Option<Arc<Stop>>,
    /// The part of the file VoiceOver has heard of, in percent.
    announced: u8,
}

/// Closing the workspace stops its file.
impl Drop for SqlFile {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            stop.request();
        }
    }
}

impl SqlFile {
    pub fn is_running(&self) -> bool {
        matches!(self.phase, Phase::Running { .. })
    }

    /// The name of the file while it runs.
    pub fn running(&self) -> Option<String> {
        match &self.phase {
            Phase::Running { file, .. } => Some(file.name()),
            _ => None,
        }
    }

    /// Whether there is a file to show, which a new one does not replace.
    pub fn is_put_away(&self) -> bool {
        !self.is_shown && self.phase != Phase::Idle
    }

    fn can_cancel(&self) -> bool {
        matches!(
            self.phase,
            Phase::Running {
                is_cancelling: false,
                ..
            }
        )
    }

    /// Shows the sheet for the file at `path`, to start it from.
    pub fn choose(&mut self, path: PathBuf) {
        self.step(Event::Choose(File { path }));
        self.is_shown = true;
    }

    /// Puts the sheet away: a file that runs goes on, and any other is done with.
    fn dismiss(&mut self) {
        self.is_shown = false;
        self.step(Event::Dismiss);
    }

    /// Asks the run in flight to stop, once.
    pub fn cancel(&mut self) {
        if !self.step(Event::Cancel).is_empty()
            && let Some(stop) = &self.stop
        {
            stop.request();
        }
    }

    fn step(&mut self, event: Event) -> Vec<Effect> {
        step(&mut self.seq, &mut self.phase, event).into_iter().collect()
    }

    /// Takes what the worker says of the run in flight, and gives what VoiceOver should say.
    fn receive(&mut self, attempt: Attempt, update: Update) -> Option<String> {
        match update {
            Update::Progress(seen) => {
                self.step(Event::Progress { attempt, seen });
                self.reached()
            }
            Update::Ended(report) => {
                let is_current = matches!(self.phase, Phase::Running { attempt: a, .. } if a == attempt);
                self.step(Event::Ended { attempt, report });
                let Phase::Ended { file, report, .. } = &self.phase else {
                    return None;
                };
                self.stop = None;
                is_current.then(|| summary::announcement(&file.name(), report))
            }
        }
    }

    /// The part of the file the run passed since the last announcement, a quarter at a time.
    fn reached(&mut self) -> Option<String> {
        let Phase::Running { file, seen, .. } = &self.phase else {
            return None;
        };
        let reached = seen.percent()? / ANNOUNCED_STEP * ANNOUNCED_STEP;
        if reached <= self.announced || reached >= 100 {
            return None;
        }
        self.announced = reached;
        Some(format!("{}: {reached} percent", file.name()))
    }
}

/// Whether the database can take a whole file back: its transactions cover the statements that
/// change the schema too.
fn can_run_whole(capabilities: &Capabilities) -> bool {
    capabilities.transactions && capabilities.transactional_ddl
}

impl Workspace {
    /// Starts the chosen file. Its statements go through [`quary_core::sql_file`] and nothing else.
    fn start_sql_file(&mut self, tx: &mut Tx) {
        let mode = match self.sql_file.mode {
            Mode::SingleTransaction if !can_run_whole(&self.capabilities()) => Mode::default(),
            mode => mode,
        };
        let place = self.place();
        for effect in self.sql_file.step(Event::Start(place)) {
            let Effect::Run { attempt, file } = effect else {
                continue;
            };
            let stop = Arc::new(Stop::default());
            self.sql_file.stop = Some(stop.clone());
            self.sql_file.announced = 0;
            let job = Job {
                source: self.source.clone(),
                path: file.path,
                mode,
                stop,
            };
            match self.app_handle() {
                Some(handle) => worker::start(job, self.farewell(), delivery(handle, self.id, attempt)),
                None => {
                    for update in worker::run_here(&job) {
                        let said = self.sql_file.receive(attempt, update);
                        announce(said, tx);
                    }
                }
            }
        }
    }
}

/// Hands a worker's updates to the workspace `id` on the UI thread.
fn delivery(handle: AppHandle<AppState>, id: WorkspaceId, attempt: Attempt) -> Deliver {
    Arc::new(move |update| {
        handle.update(move |s, tx| {
            if let Some(w) = s.workspace_mut(id) {
                let said = w.sql_file.receive(attempt, update);
                announce(said, tx);
                settle(s, tx);
            }
        });
    })
}

fn announce(said: Option<String>, tx: &mut Tx) {
    if let Some(said) = said {
        tx.announce(said, LiveRegion::Polite);
    }
}

#[cfg(test)]
mod tests;
