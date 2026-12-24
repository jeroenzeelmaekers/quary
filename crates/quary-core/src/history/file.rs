//! A history's file: one JSON object per line, readable by its owner only.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::connection::{ConnectionId, FileStorage, Storage, StorageError};

use super::{Entry, Write};

/// The folder in the app's own that holds a history file per connection.
const FOLDER: &str = "history";

/// What a history file held.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stored {
    /// Oldest first; a line that is not an entry is left out.
    pub entries: Vec<Entry>,
    pub bytes: usize,
    pub lines: usize,
    /// Whether another line can follow: the last one is whole.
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

    /// Reads the file; one that does not exist holds nothing.
    pub fn read(&self) -> Result<Stored, StorageError> {
        let bytes = FileStorage::new(&self.path).read()?.unwrap_or_default();
        let lines = bytes.split_inclusive(|byte| *byte == b'\n');
        Ok(Stored {
            entries: lines
                .clone()
                .filter_map(|line| serde_json::from_slice(line).ok())
                .collect(),
            bytes: bytes.len(),
            lines: lines.count(),
            intact: bytes.last().is_none_or(|byte| *byte == b'\n'),
        })
    }

    pub fn write(&self, write: &Write) -> Result<(), StorageError> {
        match write {
            Write::Append(lines) => self
                .prepare()
                .and_then(|()| self.append(lines))
                .map_err(|err| self.error("write", &err)),
            Write::Replace(lines) => {
                self.prepare().map_err(|err| self.error("write", &err))?;
                FileStorage::new(&self.path).write(lines.as_bytes())
            }
            Write::Remove => match fs::remove_file(&self.path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(self.error("delete", &err)),
                _ => Ok(()),
            },
        }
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

    fn append(&self, lines: &str) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.path)?;
        restrict(&file)?;
        file.write_all(lines.as_bytes())
    }

    fn error(&self, action: &'static str, err: &io::Error) -> StorageError {
        StorageError::new(action, self.path.display().to_string(), err.to_string())
    }
}

/// Takes a file others could read, such as one restored from a backup, back from them.
fn restrict(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = file.metadata()?.permissions();
        if permissions.mode() & 0o077 != 0 {
            permissions.set_mode(0o600);
            file.set_permissions(permissions)?;
        }
    }
    Ok(())
}
