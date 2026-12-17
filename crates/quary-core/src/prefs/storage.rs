use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Where one document's bytes are kept.
pub trait Storage {
    /// The stored bytes, or `None` when nothing has been stored yet.
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError>;

    /// Replaces the stored bytes entirely or not at all.
    fn write(&self, bytes: &[u8]) -> Result<(), StorageError>;

    /// Moves the stored bytes out of the way without destroying them, and says where they went.
    fn set_aside(&self) -> Result<String, StorageError>;
}

impl<S: Storage + ?Sized> Storage for std::sync::Arc<S> {
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
        (**self).read()
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StorageError> {
        (**self).write(bytes)
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        (**self).set_aside()
    }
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

    fn write_with(&self, fill: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
        let directory = self.path.parent().filter(|dir| !dir.as_os_str().is_empty());
        if let Some(directory) = directory {
            fs::create_dir_all(directory)?;
        }
        let temp = self.sibling(&format!(
            ".tmp-{}-{}",
            std::process::id(),
            TEMP_FILES.fetch_add(1, Ordering::Relaxed)
        ));
        let written = create_private(&temp).and_then(|mut file| {
            fill(&mut file)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &self.path)
        });
        if written.is_err() {
            let _ = fs::remove_file(&temp);
            return written;
        }
        if let Some(directory) = directory {
            let _ = File::open(directory).and_then(|dir| dir.sync_all());
        }
        Ok(())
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

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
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
        let stamp = unix_millis();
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

/// Keeps the document in memory, for tests and for runs that must leave the disk alone.
#[derive(Debug, Default)]
pub struct MemoryStorage {
    kept: Mutex<Kept>,
}

#[derive(Debug, Default)]
struct Kept {
    bytes: Option<Vec<u8>>,
    aside: Vec<Vec<u8>>,
    writes: usize,
}

impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }

    /// A storage that already holds `bytes`.
    pub fn holding(bytes: &[u8]) -> Self {
        let storage = Self::default();
        storage.kept().bytes = Some(bytes.to_vec());
        storage
    }

    /// How many times the document was written.
    pub fn writes(&self) -> usize {
        self.kept().writes
    }

    /// Every document that was set aside, oldest first.
    pub fn aside(&self) -> Vec<Vec<u8>> {
        self.kept().aside.clone()
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Storage for MemoryStorage {
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.kept().bytes.clone())
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StorageError> {
        let mut kept = self.kept();
        kept.bytes = Some(bytes.to_vec());
        kept.writes += 1;
        Ok(())
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        let mut kept = self.kept();
        let bytes = kept
            .bytes
            .take()
            .ok_or_else(|| StorageError::new("set aside", "memory", "nothing is stored"))?;
        kept.aside.push(bytes);
        Ok(format!("memory.corrupt-{}", kept.aside.len()))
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
                "quary-core-prefs-{label}-{}-{}",
                std::process::id(),
                DIRECTORIES.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub(crate) fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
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
        let storage = FileStorage::new(dir.0.join("settings.json"));
        assert_eq!(storage.read(), Ok(None));
    }

    #[test]
    fn write_creates_missing_directories_and_replaces_the_file() {
        let dir = TempDir::new("write");
        let storage = FileStorage::new(dir.0.join("nested/deeper/settings.json"));
        assert_eq!(storage.write(b"first"), Ok(()));
        assert_eq!(storage.read(), Ok(Some(b"first".to_vec())));
        assert_eq!(storage.write(b"second, longer"), Ok(()));
        assert_eq!(storage.read(), Ok(Some(b"second, longer".to_vec())));
        let nested = TempDir(dir.0.join("nested/deeper"));
        assert_eq!(nested.names(), ["settings.json"]);
        std::mem::forget(nested);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("mode");
        let storage = FileStorage::new(dir.0.join("settings.json"));
        assert_eq!(storage.write(b"{}"), Ok(()));
        let mode = fs::metadata(storage.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn a_write_that_fails_midway_leaves_the_old_file_and_no_partial_file() {
        let dir = TempDir::new("midway");
        let storage = FileStorage::new(dir.0.join("settings.json"));
        assert_eq!(storage.write(b"the good old contents"), Ok(()));

        let failed = storage.write_with(|file| {
            file.write_all(b"half of the new cont")?;
            Err(io::Error::other("disk full"))
        });

        assert_eq!(failed.map_err(|error| error.to_string()), Err("disk full".to_string()));
        assert_eq!(storage.read(), Ok(Some(b"the good old contents".to_vec())));
        assert_eq!(dir.names(), ["settings.json"]);
    }

    #[test]
    fn a_write_whose_rename_fails_cleans_up_and_reports_the_path() {
        let dir = TempDir::new("rename");
        let target = dir.0.join("settings.json");
        fs::create_dir_all(target.join("occupied")).unwrap();
        let storage = FileStorage::new(&target);

        let message = storage.write(b"new").unwrap_err().to_string();

        assert!(message.starts_with("could not write "), "{message}");
        assert!(message.contains("settings.json"), "{message}");
        assert_eq!(dir.names(), ["settings.json"]);
        assert!(target.is_dir());
    }

    #[test]
    fn set_aside_keeps_the_bytes_under_a_new_name_each_time() {
        let dir = TempDir::new("aside");
        let storage = FileStorage::new(dir.0.join("settings.json"));
        let mut kept = Vec::new();
        for contents in [&b"bad one"[..], b"bad two", b"bad three"] {
            assert_eq!(storage.write(contents), Ok(()));
            let aside = storage.set_aside().unwrap();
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
                .all(|name| name.starts_with("settings.json.corrupt-"))
        );
    }

    #[test]
    fn set_aside_of_a_missing_file_is_an_error() {
        let dir = TempDir::new("aside-missing");
        let storage = FileStorage::new(dir.0.join("settings.json"));
        let message = storage.set_aside().unwrap_err().to_string();
        assert!(message.starts_with("could not set aside "), "{message}");
    }

    #[test]
    fn memory_storage_counts_writes_and_keeps_what_is_set_aside() {
        let storage = MemoryStorage::holding(b"old");
        assert_eq!(storage.read(), Ok(Some(b"old".to_vec())));
        assert!(storage.set_aside().is_ok());
        assert_eq!(storage.read(), Ok(None));
        assert!(storage.set_aside().is_err());
        assert_eq!(storage.write(b"new"), Ok(()));
        assert_eq!(storage.writes(), 1);
        assert_eq!(storage.aside(), [b"old".to_vec()]);
    }
}
