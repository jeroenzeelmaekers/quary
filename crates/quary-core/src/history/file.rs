//! A history's file: one JSON object per line, readable by its owner only.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::connection::ConnectionId;
use crate::storage::{FileStorage, Storage, StorageError};

use super::{Entry, Write};

/// The folder in the app's own that holds a history file per connection.
const FOLDER: &str = "history";

/// What a history file held.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stored {
    /// Oldest first.
    pub entries: Vec<Entry>,
    /// The size of the entries' lines.
    pub bytes: usize,
    /// The lines that are not entries: cut short by a crash, or written by a newer version.
    pub unread: Vec<u8>,
    /// Whether another line can follow: the last one ends in a line feed.
    pub intact: bool,
}

/// The history file of one connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryFile {
    path: PathBuf,
}

impl HistoryFile {
    /// `<app_folder>/history/<connection>.jsonl`.
    pub fn new(app_folder: &Path, connection: &ConnectionId) -> HistoryFile {
        HistoryFile {
            path: app_folder.join(FOLDER).join(format!("{connection}.jsonl")),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the file; one that does not exist holds nothing. Its bytes stay as they are, but
    /// others lose the access a restored backup may have given them.
    pub fn read(&self) -> Result<Stored, StorageError> {
        for path in self.path.parent().into_iter().chain([self.path()]) {
            let _ = File::open(path).and_then(|file| restrict(&file));
        }
        let bytes = FileStorage::new(&self.path).read()?.unwrap_or_default();
        let mut stored = Stored {
            intact: bytes.last().is_none_or(|byte| *byte == b'\n'),
            ..Stored::default()
        };
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            if let Ok(entry) = serde_json::from_slice(line) {
                stored.entries.push(entry);
                stored.bytes += line.len();
            } else if !line.trim_ascii().is_empty() {
                stored.unread.extend_from_slice(line);
                if !line.ends_with(b"\n") {
                    stored.unread.push(b'\n');
                }
            }
        }
        Ok(stored)
    }

    pub fn write(&self, write: &Write) -> Result<(), StorageError> {
        match write {
            Write::Append(lines) => self
                .prepare()
                .and_then(|()| self.append(lines))
                .map_err(|err| self.error("write", &err)),
            Write::Replace(lines) => {
                self.prepare().map_err(|err| self.error("write", &err))?;
                FileStorage::new(&self.path).write(lines)
            }
            Write::Remove => self.remove().map_err(|err| self.error("delete", &err)),
        }
    }

    /// Deletes the file and every partial copy a crash left of it, going on past one that fails.
    fn remove(&self) -> io::Result<()> {
        let mut removed = delete(&self.path);
        for copy in self.partial_copies() {
            removed = removed.and(delete(&copy));
        }
        removed
    }

    /// The files [`FileStorage`] was still filling when the app died.
    fn partial_copies(&self) -> Vec<PathBuf> {
        let (Some(folder), Some(name)) = (self.path.parent(), self.path.file_name()) else {
            return Vec::new();
        };
        let prefix = format!("{}.tmp-", name.to_string_lossy());
        let Ok(files) = fs::read_dir(folder) else {
            return Vec::new();
        };
        files
            .filter_map(Result::ok)
            .filter(|file| file.file_name().to_string_lossy().starts_with(&prefix))
            .map(|file| file.path())
            .collect()
    }

    /// Creates the folder, which only its owner can open.
    fn prepare(&self) -> io::Result<()> {
        let Some(folder) = self.path.parent() else {
            return Ok(());
        };
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(folder)
    }

    fn append(&self, lines: &[u8]) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.path)?;
        restrict(&file)?;
        file.write_all(lines)
    }

    fn error(&self, action: &'static str, err: &io::Error) -> StorageError {
        StorageError::new(action, self.path.display().to_string(), err.to_string())
    }
}

fn delete(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Takes a file or folder others could read, such as one restored from a backup, back from them.
fn restrict(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = file.metadata()?.permissions();
        if permissions.mode() & 0o077 != 0 {
            permissions.set_mode(permissions.mode() & !0o077);
            file.set_permissions(permissions)?;
        }
    }
    Ok(())
}
