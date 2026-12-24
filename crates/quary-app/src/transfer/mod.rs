//! Exporting saved connections to a file and importing them from one. A file never holds a
//! password, and an import asks before it changes a connection that is already saved. The merge
//! rules live in `quary_core::connection::Import`.

mod commands;
pub mod scenes;
mod view;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use quary_core::connection::{ConnectionId, FileStorage, Import, Merged, OnConflict, Storage, export_connections};
use rune::{FileDialogOptions, Tx};

use crate::prefs;
use crate::state::AppState;
use crate::welcome::{self, CONNECTIONS_FILE};

pub use commands::COMMANDS;
pub use view::{note, view};

const FILE_NAME: &str = "Quary connections.json";

/// What exporting and importing show over the welcome window.
#[derive(Default)]
pub struct Transfer {
    /// The connections ticked for export, while the sheet that picks them is open.
    pub export: Option<BTreeSet<ConnectionId>>,
    /// A file that differs from what is saved, waiting for an answer.
    pub import: Option<Import>,
    pub note: Option<Note>,
}

impl Transfer {
    pub fn is_asking(&self) -> bool {
        self.export.is_some() || self.import.is_some()
    }
}

/// How the last export or import ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub failed: bool,
}

fn say(s: &mut AppState, outcome: Result<String, String>) {
    let failed = outcome.is_err();
    let text = outcome.unwrap_or_else(|err| err);
    s.welcome.transfer.note = Some(Note { text, failed });
}

fn count(n: usize) -> String {
    match n {
        1 => "1 connection".to_owned(),
        n => format!("{n} connections"),
    }
}

/// Opens the sheet that picks what to export, with the selected connection ticked.
fn start_export(s: &mut AppState) {
    s.welcome.transfer.note = None;
    s.welcome.transfer.export = Some(s.welcome.selected.iter().cloned().collect());
    s.welcome.search.focused = false;
}

fn toggle(s: &mut AppState, id: &ConnectionId) {
    if let Some(ticked) = &mut s.welcome.transfer.export
        && !ticked.remove(id)
    {
        ticked.insert(id.clone());
    }
}

/// Ticks every connection, or none when all of them are.
fn toggle_all(s: &mut AppState) {
    let all: BTreeSet<ConnectionId> = s
        .welcome
        .store()
        .map(|store| store.connections().iter().map(|config| config.id.clone()).collect())
        .unwrap_or_default();
    if let Some(ticked) = &mut s.welcome.transfer.export {
        *ticked = if *ticked == all { BTreeSet::new() } else { all };
    }
}

/// Closes whichever sheet is open and changes nothing.
fn close(s: &mut AppState) {
    s.welcome.transfer.export = None;
    s.welcome.transfer.import = None;
    s.welcome.search.focused = true;
}

/// Asks where to write the ticked connections.
fn choose_destination(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Export Connections".to_owned(),
        file_name: Some(FILE_NAME.to_owned()),
        ..FileDialogOptions::default()
    }
    .filter("JSON", &["json"]);
    tx.save_file(options, |s: &mut AppState, chosen, _| match chosen {
        Ok(Some(path)) => export_to(s, path),
        Ok(None) => {}
        Err(err) => say(s, Err(err.to_string())),
    });
}

/// Whether `path` is the file Quary keeps the connections in, which an export would cut short.
fn is_own_file(path: &Path) -> bool {
    let Some(own) = prefs::folder().map(|folder| folder.join(CONNECTIONS_FILE)) else {
        return false;
    };
    own == path || matches!((own.canonicalize(), path.canonicalize()), (Ok(own), Ok(path)) if own == path)
}

/// Closes the sheet and writes the ticked connections to `path`, off the UI thread.
fn export_to(s: &mut AppState, path: PathBuf) {
    let Some(ids) = s.welcome.transfer.export.take() else {
        return;
    };
    s.welcome.search.focused = true;
    if is_own_file(&path) {
        let why = "Nothing was exported: Quary keeps your connections in that file. Choose another one.";
        return say(s, Err(why.to_owned()));
    }
    let Some(store) = s.welcome.store() else { return };
    let bytes = match export_connections(store, &ids) {
        Ok(bytes) => bytes,
        Err(err) => return say(s, Err(format!("Nothing was exported: {err}"))),
    };
    let exported = count(ids.len());
    welcome::off_ui(
        s,
        "quary.transfer.export",
        move || {
            FileStorage::new(path)
                .write(&bytes)
                .map(|()| format!("Exported {exported}, without passwords."))
                .map_err(|err| format!("Nothing was exported: {err}"))
        },
        say,
    );
}

/// Asks which file to import.
fn choose_file(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Import Connections".to_owned(),
        ..FileDialogOptions::default()
    }
    .filter("JSON", &["json"]);
    tx.open_file(options, |s: &mut AppState, chosen, _| match chosen {
        Ok(Some(path)) => import_from(s, path),
        Ok(None) => {}
        Err(err) => say(s, Err(err.to_string())),
    });
}

fn read(path: PathBuf) -> Result<Import, String> {
    let bytes = FileStorage::new(path)
        .read()
        .map_err(|err| err.to_string())?
        .ok_or("the file is gone")?;
    Import::read(&bytes).map_err(|err| err.to_string())
}

/// Reads `path` off the UI thread and merges it into the saved connections, asking first when
/// it holds one that is saved with other settings.
fn import_from(s: &mut AppState, path: PathBuf) {
    s.welcome.transfer.note = None;
    welcome::off_ui(
        s,
        "quary.transfer.import",
        move || read(path),
        |s, import| match import {
            Ok(import) => take(s, import),
            Err(err) => say(s, Err(format!("Nothing was imported: {err}."))),
        },
    );
}

fn take(s: &mut AppState, import: Import) {
    let Some(store) = s.welcome.store() else { return };
    if import.conflicts(store).next().is_none() {
        return merge(s, &import, OnConflict::KeepSaved);
    }
    s.welcome.transfer.import = Some(import);
    s.welcome.search.focused = false;
}

/// Answers the question an import asked.
fn settle(s: &mut AppState, on_conflict: OnConflict) {
    if let Some(import) = s.welcome.transfer.import.take() {
        s.welcome.search.focused = true;
        merge(s, &import, on_conflict);
    }
}

fn merge(s: &mut AppState, import: &Import, on_conflict: OnConflict) {
    let Some(store) = s.welcome.store_mut() else { return };
    match import.merge(store, on_conflict) {
        Ok((merged, outcome)) => {
            *store = merged;
            s.welcome.reselect();
            if outcome.added + outcome.replaced > 0 {
                welcome::persist(s);
            }
            say(s, Ok(summary(outcome)));
        }
        Err(err) => say(s, Err(format!("Nothing was imported: {err}."))),
    }
}

fn summary(outcome: Merged) -> String {
    let parts: Vec<String> = [
        (outcome.added, "added"),
        (outcome.replaced, "replaced"),
        (outcome.kept, "kept as saved"),
        (outcome.unchanged, "already saved"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{} {what}", count(n)))
    .collect();
    match parts.is_empty() {
        true => "The file holds no connections.".to_owned(),
        false => format!("{}.", parts.join(", ")),
    }
}

#[cfg(test)]
mod tests;
