//! Where one document's bytes are kept: a file replaced atomically, or memory.

use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How old a partial file has to be before it counts as left by a run that crashed.
const STALE_AFTER: Duration = Duration::from_secs(60 * 60);
/// How many symlinks are followed from one file to the next.
const MOST_LINKS: usize = 40;
const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

/// Where one document's bytes are kept.
pub trait Storage {
    /// The stored bytes, or `None` when nothing has been stored yet.
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError>;

    /// Replaces the stored bytes entirely or not at all.
    fn write(&self, bytes: &[u8]) -> Result<(), StorageError>;

    /// Moves the stored bytes out of the way without destroying them, and says where they went.
    fn set_aside(&self) -> Result<String, StorageError>;
}

impl<S: Storage + ?Sized> Storage for Arc<S> {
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

/// `bytes` without the byte order mark some editors put in front of UTF-8.
pub(crate) fn without_byte_order_mark(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(BYTE_ORDER_MARK).unwrap_or(bytes)
}

/// Keeps the document in one file, replacing it atomically on every write. A symlink is written
/// through, setting aside moves the file it names and keeps the link, and partial files a crashed run left beside the file are removed.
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

    /// The file itself, or the one it links to, whether or not that exists.
    fn destination(&self) -> PathBuf {
        let mut path = self.path.clone();
        for _ in 0..MOST_LINKS {
            let Ok(target) = fs::read_link(&path) else { break };
            path = match path.parent() {
                Some(directory) => directory.join(target),
                None => target,
            };
        }
        path
    }

    /// The folder a symlink on the way to the file leads to, when it is missing: its disk may not
    /// be mounted, so nothing can be said about the file and no folder may be made in its place.
    fn missing_behind_link(&self) -> Option<PathBuf> {
        let destination = self.destination();
        let folder = destination.parent().filter(|folder| !folder.as_os_str().is_empty())?;
        let missing = if destination == self.path {
            folder.ancestors().any(|above| above.is_symlink() && !above.exists())
        } else {
            !folder.is_dir()
        };
        missing.then(|| folder.to_path_buf())
    }

    fn write_with(&self, fill: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
        if let Some(folder) = self.missing_behind_link() {
            return Err(io::Error::new(io::ErrorKind::NotFound, linked_folder_missing(&folder)));
        }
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
            destination.sweep_partial_files(directory);
        }
        Ok(())
    }

    fn sweep_partial_files(&self, directory: &Path) {
        let (Some(name), Ok(entries)) = (self.path.file_name().and_then(OsStr::to_str), fs::read_dir(directory)) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let is_partial = entry
                .file_name()
                .to_str()
                .is_some_and(|other| is_temp_name(name, other));
            if is_partial && is_stale_file(&entry) {
                let _ = fs::remove_file(entry.path());
            }
        }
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

fn linked_folder_missing(folder: &Path) -> String {
    format!("it links to {}, which is missing", folder.display())
}

fn is_temp_name(name: &str, other: &str) -> bool {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    other
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix(".tmp-"))
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(pid, number)| is_number(pid) && is_number(number))
}

fn is_stale_file(entry: &fs::DirEntry) -> bool {
    entry.metadata().is_ok_and(|meta| {
        let age = meta.modified().ok().and_then(|modified| modified.elapsed().ok());
        meta.is_file() && age.is_some_and(|age| age >= STALE_AFTER)
    })
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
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
            Err(error) if error.kind() == io::ErrorKind::NotFound => match self.missing_behind_link() {
                Some(folder) => Err(StorageError::new(
                    "read",
                    self.path.display().to_string(),
                    linked_folder_missing(&folder),
                )),
                None => Ok(None),
            },
            Err(error) => Err(StorageError::io("read", &self.path, &error)),
        }
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StorageError> {
        self.write_with(|file| file.write_all(bytes))
            .map_err(|error| StorageError::io("write", &self.path, &error))
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        let file = FileStorage::new(self.destination());
        let stamp = unix_millis();
        let aside = (0u32..1000)
            .map(|attempt| match attempt {
                0 => file.sibling(&format!(".corrupt-{stamp}")),
                _ => file.sibling(&format!(".corrupt-{stamp}-{attempt}")),
            })
            .find(|candidate| !candidate.exists())
            .ok_or_else(|| {
                StorageError::new(
                    "set aside",
                    self.path.display().to_string(),
                    "no free name for the copy",
                )
            })?;
        fs::rename(&file.path, &aside).map_err(|error| StorageError::io("set aside", &self.path, &error))?;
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

    fn kept(&self) -> MutexGuard<'_, Kept> {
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
#[path = "storage_tests.rs"]
mod tests;
