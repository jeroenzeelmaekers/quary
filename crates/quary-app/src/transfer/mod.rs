//! Exporting saved connections to a file and importing them from one. A file never holds a
//! password, and an import asks before it changes a connection that is already saved. The merge
//! rules live in `quary_core::connection::Import`.

mod commands;
pub mod scenes;
mod view;

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use quary_core::connection::{
    ConnectionConfig, ConnectionId, ConnectionStore, Import, ImportError, Merged, OnConflict, Review,
    export_connections,
};
use quary_core::storage::{FileStorage, Storage};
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
    pub import: Option<Review>,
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
        Ok(Some(path)) => export_to(s, path, own_file().as_deref()),
        Ok(None) => {}
        Err(err) => say(s, Err(err.to_string())),
    });
}

/// The file Quary keeps the connections in, which an export would cut short.
fn own_file() -> Option<PathBuf> {
    prefs::folder().map(|folder| folder.join(CONNECTIONS_FILE))
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Closes the sheet and writes the ticked connections to `path`, off the UI thread, unless it
/// is `own`, Quary's own file.
fn export_to(s: &mut AppState, path: PathBuf, own: Option<&Path>) {
    let Some(ids) = s.welcome.transfer.export.take() else {
        return;
    };
    s.welcome.search.focused = true;
    if own.is_some_and(|own| is_same_file(own, &path)) {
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

/// Opens a pipe nobody writes to at once, instead of waiting for a writer.
pub(crate) const O_NONBLOCK: i32 = if cfg!(target_os = "linux") { 0o4000 } else { 0x4 };

/// Reads the connections of a regular file, and of one that is or grows too large no more than it
/// takes to know.
fn read(path: &Path) -> Result<Import, String> {
    let limit = Import::MAX_BYTES as u64;
    let explain = |err: io::Error| match err.kind() {
        io::ErrorKind::NotFound => "the file is gone".to_owned(),
        _ => err.to_string(),
    };
    let file = File::options()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .map_err(explain)?;
    let found = file.metadata().map_err(explain)?;
    if !found.is_file() {
        return Err("it is not a regular file".to_owned());
    }
    if found.len() > limit {
        return Err(ImportError::TooLarge.to_string());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).map_err(explain)?;
    Import::read(&bytes).map_err(|err| err.to_string())
}

/// Reads `path` off the UI thread and merges it into the saved connections, asking first when
/// it holds one that is saved with other settings.
fn import_from(s: &mut AppState, path: PathBuf) {
    s.welcome.transfer.note = None;
    compare(s, move || read(&path));
}

/// Compares what `import` gives with the saved connections, off the UI thread, and goes on with
/// the result.
fn compare(s: &mut AppState, import: impl FnOnce() -> Result<Import, String> + Send + 'static) {
    let Some(store) = s.welcome.store().cloned() else {
        return;
    };
    welcome::off_ui(
        s,
        "quary.transfer.import",
        move || import().map(|import| import.review(store)),
        |s, review| match review {
            Ok(review) => take(s, review),
            Err(err) => say(s, Err(format!("Nothing was imported: {err}."))),
        },
    );
}

/// Whether what is saved changed since the comparison, which then no longer holds.
fn is_outdated(s: &AppState, review: &Review) -> bool {
    s.welcome.store().is_some_and(|store| !review.is_current(store))
}

fn take(s: &mut AppState, review: Review) {
    if is_outdated(s, &review) {
        return compare(s, move || Ok(review.into_import()));
    }
    if review.conflicts().is_empty() {
        return merge(s, &review, OnConflict::KeepSaved);
    }
    s.welcome.transfer.import = Some(review);
    s.welcome.search.focused = false;
}

/// Answers the question an import asked, or asks again when what is saved changed meanwhile.
fn settle(s: &mut AppState, on_conflict: OnConflict) {
    let Some(review) = s.welcome.transfer.import.take() else {
        return;
    };
    s.welcome.search.focused = true;
    match is_outdated(s, &review) {
        true => take(s, review),
        false => merge(s, &review, on_conflict),
    }
}

/// The connections that are saved in both and differ, as they were and as they are now.
fn edited(before: &ConnectionStore, after: &ConnectionStore) -> Vec<(ConnectionConfig, ConnectionConfig)> {
    after
        .connections()
        .iter()
        .filter_map(|now| {
            let old = before.connection(&now.id).filter(|old| *old != now)?;
            Some((old.clone(), now.clone()))
        })
        .collect()
}

fn merge(s: &mut AppState, review: &Review, on_conflict: OnConflict) {
    let Some(store) = s.welcome.store_mut() else { return };
    match review.merge(on_conflict) {
        Ok((merged, outcome)) => {
            let edits = match outcome.replaced {
                0 => Vec::new(),
                _ => edited(store, &merged),
            };
            *store = merged;
            for (before, after) in &edits {
                s.connection_edited(before, after);
            }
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
