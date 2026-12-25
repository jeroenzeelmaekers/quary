//! SQL files opened from outside: they open as text in the workspace in front.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use quary_core::connection::shown_file_name;

use crate::state::AppState;
use crate::transfer::O_NONBLOCK;
use crate::welcome;
use crate::windows;
use crate::workspace::WorkspaceId;

use super::{FILES, Item, ask, refuse};

/// The largest file the editor opens.
const MAX_BYTES: u64 = 5_000_000;
const BYTE_ORDER_MARK: char = '\u{feff}';

/// The text of a `.sql` file and what its tab is called.
#[derive(Clone, PartialEq)]
pub struct SqlFile {
    pub name: String,
    pub sql: String,
}

impl fmt::Debug for SqlFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SqlFile({} bytes)", self.sql.len())
    }
}

/// Why the file at `path` cannot open as SQL going by its name; `None` for a `.sql` file.
pub(super) fn wrong_kind(path: &Path) -> Option<String> {
    let extension = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    (extension != "sql").then(|| "Quary opens .sql files and SQLite databases.".to_owned())
}

fn read(path: &Path) -> Result<String, String> {
    let explain = |err: std::io::Error| match err.kind() {
        std::io::ErrorKind::NotFound => "the file or its folder is gone".to_owned(),
        _ => err.to_string(),
    };
    let too_large = || {
        format!(
            "it is larger than {} MB, the most the editor opens",
            MAX_BYTES / 1_000_000
        )
    };
    let file = File::options()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .map_err(explain)?;
    let found = file.metadata().map_err(explain)?;
    if !found.is_file() {
        return Err("it is not a file".to_owned());
    }
    if found.len() > MAX_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(explain)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(too_large());
    }
    let text = String::from_utf8(bytes).map_err(|_| "it is not UTF-8 text; convert it to UTF-8 first".to_owned())?;
    Ok(text.strip_prefix(BYTE_ORDER_MARK).map(str::to_owned).unwrap_or(text))
}

/// Reads the `.sql` files among `paths` off the UI thread and opens them, and says why the others
/// do not.
pub fn open(s: &mut AppState, paths: &[PathBuf]) {
    let mut sql = Vec::new();
    for path in paths {
        match wrong_kind(path) {
            Some(why) => refuse(s, format!("“{}” was not opened. {why}", shown_file_name(path))),
            None => sql.push(path.clone()),
        }
    }
    if sql.len() > FILES {
        let more = sql.split_off(FILES).len();
        let files = if more == 1 { "file was" } else { "files were" };
        refuse(
            s,
            format!("{more} more {files} not opened. Quary opens {FILES} at a time."),
        );
    }
    if sql.is_empty() {
        return;
    }
    welcome::off_ui(
        s,
        "quary.incoming.read",
        move || {
            let read = |path: &PathBuf| (shown_file_name(path), read(path));
            sql.iter().map(read).collect::<Vec<_>>()
        },
        arrived,
    );
}

fn arrived(s: &mut AppState, read: Vec<(String, Result<String, String>)>) {
    let mut files = Vec::new();
    for (name, text) in read {
        match text {
            Ok(sql) => files.push(SqlFile { name, sql }),
            Err(why) => refuse(s, format!("“{name}” was not opened: {why}.")),
        }
    }
    if files.is_empty() {
        return;
    }
    match s.windows.front_workspace() {
        Some(id) => show(s, id, files),
        None => ask(s, Item::Files(files)),
    }
}

/// Opens each of `files` in a tab of the workspace `id`, without running it.
pub fn show(s: &mut AppState, id: WorkspaceId, files: Vec<SqlFile>) {
    let Some(w) = s.workspace_mut(id) else { return };
    for file in files {
        w.open_text(file.name, file.sql);
    }
    windows::show_workspace(s, id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_known_by_its_extension() {
        for name in ["orders.sql", "ORDERS.SQL"] {
            assert_eq!(wrong_kind(Path::new(name)), None);
        }
        for name in ["orders.csv", "sql", ".sql", ""] {
            let why = wrong_kind(Path::new(name)).unwrap_or_default();
            assert!(why.contains(".sql files"), "{name}: {why}");
        }
    }

    #[test]
    fn what_is_no_regular_file_is_refused_without_waiting_for_it() {
        for path in ["/dev/zero", "/dev/null", "/"] {
            assert_eq!(read(Path::new(path)), Err("it is not a file".to_owned()), "{path}");
        }
        let why = read(Path::new("/nowhere/orders.sql"));
        assert_eq!(why, Err("the file or its folder is gone".to_owned()));
    }
}
