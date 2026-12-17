use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::id::Timestamp;

/// Where the connection store keeps its one document.
pub trait Storage {
    /// The stored bytes, or `None` when nothing has been stored yet.
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError>;

    /// Replaces the stored bytes entirely or not at all.
    fn write(&self, bytes: &[u8]) -> Result<(), StorageError>;

    /// Moves the stored bytes out of the way without destroying them, and says where they went.
    fn set_aside(&self) -> Result<String, StorageError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError {
    action: &'static str,
    target: String,
    detail: String,
}

impl StorageError {
    pub fn new(action: &'static str, target: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            action,
            target: target.into(),
            detail: detail.into(),
        }
    }

    fn io(action: &'static str, path: &Path, error: &io::Error) -> Self {
        Self::new(action, path.display().to_string(), error.to_string())
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "could not {} {}: {}", self.action, self.target, self.detail)
    }
}

impl std::error::Error for StorageError {}

/// Keeps the document in one file, replacing it atomically on every write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStorage {
    path: PathBuf,
}

static TEMP_FILES: AtomicU64 = AtomicU64::new(0);

impl FileStorage {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(suffix);
        self.path.with_file_name(name)
    }

    fn destination(&self) -> PathBuf {
        let is_link = fs::symlink_metadata(&self.path).is_ok_and(|meta| meta.file_type().is_symlink());
        if !is_link {
            return self.path.clone();
        }
        fs::canonicalize(&self.path)
            .or_else(|_| {
                fs::read_link(&self.path).map(|target| match self.path.parent() {
                    Some(directory) => directory.join(target),
                    None => target,
                })
            })
            .unwrap_or_else(|_| self.path.clone())
    }

    fn write_with(&self, fill: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
        let destination = FileStorage::new(self.destination());
        let directory = destination.path.parent().filter(|dir| !dir.as_os_str().is_empty());
        if let Some(directory) = directory {
            fs::create_dir_all(directory)?;
        }
        let (temp, mut file) = destination.create_temp()?;
        let written = fill(&mut file)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temp, &destination.path));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
            return written;
        }
        if let Some(directory) = directory {
            let _ = File::open(directory).and_then(|dir| dir.sync_all());
        }
        Ok(())
    }

    fn temp_path(&self, number: u64) -> PathBuf {
        self.sibling(&format!(".tmp-{}-{number}", std::process::id()))
    }

    fn create_temp(&self) -> io::Result<(PathBuf, File)> {
        let mut attempts = 0;
        loop {
            let temp = self.temp_path(TEMP_FILES.fetch_add(1, Ordering::Relaxed));
            match create_private(&temp) {
                Ok(file) => return Ok((temp, file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempts < 100 => attempts += 1,
                Err(error) => return Err(error),
            }
        }
    }
}

fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

impl Storage for FileStorage {
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(StorageError::io("read", &self.path, &error)),
        }
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StorageError> {
        self.write_with(|file| file.write_all(bytes))
            .map_err(|error| StorageError::io("write", &self.path, &error))
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        let stamp = Timestamp::now().unix_millis();
        let aside = (0u32..1000)
            .map(|attempt| match attempt {
                0 => self.sibling(&format!(".corrupt-{stamp}")),
                _ => self.sibling(&format!(".corrupt-{stamp}-{attempt}")),
            })
            .find(|candidate| !candidate.exists())
            .ok_or_else(|| {
                StorageError::new(
                    "set aside",
                    self.path.display().to_string(),
                    "no free name for the copy",
                )
            })?;
        fs::rename(&self.path, &aside).map_err(|error| StorageError::io("set aside", &self.path, &error))?;
        Ok(aside.display().to_string())
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static DIRECTORIES: AtomicU64 = AtomicU64::new(0);

    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "quary-core-{label}-{}-{}",
                std::process::id(),
                DIRECTORIES.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap_or_else(|error| panic!("{error}"));
            Self(path)
        }

        pub(crate) fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap_or_else(|error| panic!("{error}"))
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl TempDir {
        pub(crate) fn forget_names(self) -> Vec<String> {
            let names = self.names();
            std::mem::forget(self);
            names
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::TempDir;
    use super::*;

    #[test]
    fn a_missing_file_reads_as_nothing() {
        let dir = TempDir::new("missing");
        let storage = FileStorage::new(dir.0.join("connections.json"));
        assert_eq!(storage.read(), Ok(None));
    }

    #[test]
    fn write_creates_missing_directories_and_replaces_the_file() {
        let dir = TempDir::new("write");
        let storage = FileStorage::new(dir.0.join("nested/deeper/connections.json"));
        assert_eq!(storage.write(b"first"), Ok(()));
        assert_eq!(storage.read(), Ok(Some(b"first".to_vec())));
        assert_eq!(storage.write(b"second, longer"), Ok(()));
        assert_eq!(storage.read(), Ok(Some(b"second, longer".to_vec())));
        let nested = TempDir(dir.0.join("nested/deeper"));
        assert_eq!(nested.names(), ["connections.json"]);
        std::mem::forget(nested);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("mode");
        let storage = FileStorage::new(dir.0.join("connections.json"));
        assert_eq!(storage.write(b"{}"), Ok(()));
        let mode = fs::metadata(storage.path())
            .map(|meta| meta.permissions().mode() & 0o777)
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn a_write_that_fails_midway_leaves_the_old_file_and_no_partial_file() {
        let dir = TempDir::new("midway");
        let storage = FileStorage::new(dir.0.join("connections.json"));
        assert_eq!(storage.write(b"the good old contents"), Ok(()));

        let failed = storage.write_with(|file| {
            file.write_all(b"half of the new cont")?;
            Err(io::Error::other("disk full"))
        });

        assert_eq!(failed.map_err(|error| error.to_string()), Err("disk full".to_string()));
        assert_eq!(storage.read(), Ok(Some(b"the good old contents".to_vec())));
        assert_eq!(dir.names(), ["connections.json"]);
    }

    #[test]
    fn a_write_whose_rename_fails_cleans_up_and_reports_the_path() {
        let dir = TempDir::new("rename");
        let target = dir.0.join("connections.json");
        fs::create_dir_all(target.join("occupied")).unwrap_or_else(|error| panic!("{error}"));
        let storage = FileStorage::new(&target);

        let error = storage.write(b"new").err().map(|error| error.to_string());

        let message = error.unwrap_or_default();
        assert!(message.starts_with("could not write "), "{message}");
        assert!(message.contains("connections.json"), "{message}");
        assert_eq!(dir.names(), ["connections.json"]);
        assert!(target.is_dir());
    }

    #[test]
    fn stale_temp_files_from_a_crashed_process_do_not_stop_a_save() {
        let dir = TempDir::new("stale");
        let storage = FileStorage::new(dir.0.join("connections.json"));
        let next = TEMP_FILES.load(Ordering::Relaxed);
        let stale: Vec<PathBuf> = (next..next + 40).map(|number| storage.temp_path(number)).collect();
        for path in &stale {
            fs::write(path, b"left behind").unwrap();
        }

        assert_eq!(storage.write(b"saved"), Ok(()));

        assert_eq!(storage.read(), Ok(Some(b"saved".to_vec())));
        assert!(stale.iter().all(|path| fs::read(path).unwrap() == b"left behind"));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_file_is_written_through_not_replaced() {
        let dir = TempDir::new("symlink");
        fs::create_dir_all(dir.0.join("dotfiles")).unwrap();
        fs::create_dir_all(dir.0.join("config")).unwrap();
        let real = dir.0.join("dotfiles/connections.json");
        let link = dir.0.join("config/connections.json");
        fs::write(&real, b"old").unwrap();
        std::os::unix::fs::symlink("../dotfiles/connections.json", &link).unwrap();
        let storage = FileStorage::new(&link);

        assert_eq!(storage.write(b"new"), Ok(()));

        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(storage.read(), Ok(Some(b"new".to_vec())));
        assert_eq!(TempDir(dir.0.join("dotfiles")).forget_names(), ["connections.json"]);
        assert_eq!(TempDir(dir.0.join("config")).forget_names(), ["connections.json"]);

        fs::remove_file(&real).unwrap();
        assert_eq!(storage.write(b"through a dangling link"), Ok(()));
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"through a dangling link");
    }

    #[test]
    fn set_aside_keeps_the_bytes_under_a_new_name_each_time() {
        let dir = TempDir::new("aside");
        let storage = FileStorage::new(dir.0.join("connections.json"));
        let mut kept = Vec::new();
        for contents in [&b"bad one"[..], b"bad two", b"bad three"] {
            assert_eq!(storage.write(contents), Ok(()));
            let aside = storage.set_aside().unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(fs::read(&aside).ok().as_deref(), Some(contents));
            kept.push(aside);
        }
        assert_eq!(storage.read(), Ok(None));
        kept.sort();
        kept.dedup();
        assert_eq!(kept.len(), 3);
        assert!(
            dir.names()
                .iter()
                .all(|name| name.starts_with("connections.json.corrupt-"))
        );
    }

    #[test]
    fn set_aside_of_a_missing_file_is_an_error() {
        let dir = TempDir::new("aside-missing");
        let storage = FileStorage::new(dir.0.join("connections.json"));
        let message = storage
            .set_aside()
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(message.starts_with("could not set aside "), "{message}");
    }
}
