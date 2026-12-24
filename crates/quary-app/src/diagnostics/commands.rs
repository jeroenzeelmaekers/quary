//! The Help menu's commands: what to paste in a bug report, and where the logs are.

use rune::Tx;

use crate::commands::Command;
use crate::state::AppState;

use super::{LOG_FILE, RUNNING, reveal};

pub const COPY: &str = "help.copy_diagnostics";
pub const REVEAL: &str = "help.reveal_logs";

pub const COMMANDS: &[Command] = &[
    Command {
        id: COPY,
        title: "Copy Diagnostics",
        category: "Help",
        default_keys: "",
        enabled: |_| true,
        run: copy,
    },
    Command {
        id: REVEAL,
        title: "Reveal Logs",
        category: "Help",
        default_keys: "",
        enabled: |_| RUNNING.get().is_some(),
        run: |_, _| {
            if let Some(running) = RUNNING.get() {
                reveal(running.folder.join(LOG_FILE));
            }
        },
    },
];

fn copy(s: &mut AppState, tx: &mut Tx) {
    let (system, recent) = match RUNNING.get() {
        Some(running) => (running.system(), running.recent_public()),
        None => (std::env::consts::ARCH.to_owned(), Vec::new()),
    };
    tx.copy(summary(s, &system, &recent));
}

/// The version, the system, the kinds of database that are open and `recent`, the last log
/// lines in their public form: it is meant to be pasted where anyone can read it.
pub fn summary(s: &AppState, system: &str, recent: &[String]) -> String {
    let open: Vec<&str> = s.workspaces.iter().map(|w| w.source.driver.kind().label()).collect();
    let open = if open.is_empty() {
        "none".to_owned()
    } else {
        open.join(", ")
    };
    let build = if cfg!(debug_assertions) { "debug" } else { "release" };
    let mut out = format!(
        "Quary {} ({build})\nSystem: {system}\nOpen connections: {open}\n\nRecent log\n",
        env!("CARGO_PKG_VERSION")
    );
    for line in recent {
        out.push_str(line);
        out.push('\n');
    }
    out
}
