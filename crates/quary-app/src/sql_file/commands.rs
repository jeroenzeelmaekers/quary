//! What can be asked of a SQL file: pick one to run, or show the one that runs, and stop it.

use rune::{FileDialogOptions, Tx};

use crate::commands::Command;
use crate::state::AppState;

use super::SqlFile;

pub const RUN: &str = "sql_file.run";
pub const CANCEL: &str = "sql_file.cancel";

pub const COMMANDS: &[Command] = &[Command {
    id: RUN,
    title: "Run SQL File…",
    category: "File",
    default_keys: "mod+shift+o",
    enabled: |s| s.current().is_some(),
    run: choose,
}];

/// The command that acts on the sheet itself, which the sheet does not hold back.
pub const SHEET_COMMANDS: &[Command] = &[Command {
    id: CANCEL,
    title: "Cancel SQL File",
    category: "File",
    default_keys: "",
    enabled: |s| file(s).is_some_and(SqlFile::can_cancel),
    run: |s, _| {
        if let Some(w) = s.current_mut() {
            w.sql_file.cancel();
        }
    },
}];

fn file(s: &AppState) -> Option<&SqlFile> {
    s.current().map(|w| &w.sql_file)
}

/// Asks for a file and shows the sheet for it. A file that runs, or that ended unseen, is shown
/// instead.
fn choose(s: &mut AppState, tx: &mut Tx) {
    let Some(w) = s.current_mut() else { return };
    if w.sql_file.is_put_away() {
        w.sql_file.is_shown = true;
        return;
    }
    let id = w.id;
    let options = FileDialogOptions {
        title: "Run SQL File".to_owned(),
        ..FileDialogOptions::default()
    };
    tx.open_file(options, move |s: &mut AppState, chosen, _| {
        if let (Ok(Some(path)), Some(w)) = (chosen, s.workspace_mut(id)) {
            w.sql_file.choose(path);
        }
    });
}
