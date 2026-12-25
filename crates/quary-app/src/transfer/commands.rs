//! Exporting and importing connections, as commands for the File menu.

use crate::commands::Command;
use crate::state::AppState;

pub const EXPORT: &str = "transfer.export";
pub const IMPORT: &str = "transfer.import";

pub const COMMANDS: &[Command] = &[
    Command {
        id: IMPORT,
        title: "Import Connections…",
        category: "File",
        default_keys: "",
        enabled: ready,
        run: |_, tx| super::choose_file(tx),
    },
    Command {
        id: EXPORT,
        title: "Export Connections…",
        category: "File",
        default_keys: "",
        enabled: |s| ready(s) && s.welcome.store().is_some_and(|store| !store.connections().is_empty()),
        run: |s, _| super::start_export(s),
    },
];

/// Whether the welcome window lists the connections and asks nothing.
fn ready(s: &AppState) -> bool {
    s.windows.welcome_active() && s.welcome.store().is_some() && !s.welcome.has_overlay()
}
