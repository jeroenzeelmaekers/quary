use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::args::MAX_SOCKET_PATH;
use super::sweep::sweep;

const ATTEMPTS: u32 = 100;
const FALLBACK_BASE: &str = "/tmp";
const NAME_PREFIX: &str = "quary-tunnel-";
pub(super) const SOCKET_PREFIX: &str = ".s.PGSQL.";
/// Locked for as long as the process that made the directory lives.
pub(super) const OWNER_LOCK: &str = "owner.lock";
/// What [`OWNER_LOCK`] is called until it is locked, so a lock found free is always an abandoned one.
pub(super) const STARTING_LOCK: &str = "starting.lock";

/// A fresh directory only this user can enter, holding the tunnel's socket; removed on drop.
///
/// The directory is created by this process with mode 0700 and must not exist before, so no other
/// user can place a socket there for the tunnel to be mistaken for. Creating one also removes those
/// that a killed Quary left beside it.
#[derive(Debug)]
pub struct SocketDir {
    path: PathBuf,
    _owner_lock: Option<File>,
}

impl SocketDir {
    pub fn create(socket_name: &str) -> io::Result<SocketDir> {
        let temp = std::env::temp_dir();
        let base = if fits(&temp, socket_name) {
            temp
        } else {
            PathBuf::from(FALLBACK_BASE)
        };
        SocketDir::create_in(&base)
    }

    pub fn create_in(base: &Path) -> io::Result<SocketDir> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
        for _ in 0..ATTEMPTS {
            let path = base.join(dir_name(std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let _owner_lock = lock_as_owner(&path).ok();
                    sweep(base, &path);
                    return Ok(SocketDir { path, _owner_lock });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => last = err,
                Err(err) => return Err(err),
            }
        }
        Err(last)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn dir_name(pid: u32, number: u32) -> String {
    format!("{NAME_PREFIX}{pid}-{number}")
}

/// The process id in a name [`dir_name`] gives; `None` for any other name.
pub(super) fn owner_pid(name: &str) -> Option<u32> {
    let (pid, number) = name.strip_prefix(NAME_PREFIX)?.split_once('-')?;
    let (pid, number) = (pid.parse().ok()?, number.parse().ok()?);
    (dir_name(pid, number) == name).then_some(pid)
}

fn lock_as_owner(dir: &Path) -> io::Result<File> {
    let starting = dir.join(STARTING_LOCK);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&starting)?;
    file.lock()?;
    fs::rename(&starting, dir.join(OWNER_LOCK))?;
    Ok(file)
}

fn fits(base: &Path, socket_name: &str) -> bool {
    let longest_dir_name = dir_name(u32::MAX, u32::MAX).len();
    base.as_os_str().len() + 1 + longest_dir_name + 1 + socket_name.len() <= MAX_SOCKET_PATH
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn the_directory_is_private_fresh_and_removed_on_drop() {
        let first = SocketDir::create(".s.PGSQL.5432").unwrap();
        let second = SocketDir::create(".s.PGSQL.5432").unwrap();
        assert_ne!(first.path(), second.path());
        let mode = fs::metadata(first.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert!(first.path().join(".s.PGSQL.5432").as_os_str().len() <= MAX_SOCKET_PATH);
        let path = first.path().to_path_buf();
        fs::write(path.join("left"), "").unwrap();
        drop(first);
        assert!(!path.exists());
    }

    #[test]
    fn a_long_temp_dir_falls_back_to_tmp() {
        assert!(fits(
            Path::new("/var/folders/zd/abcdefghijklmnopqrstuvwxyz0000gn/T"),
            ".s.PGSQL.5432"
        ));
        assert!(!fits(Path::new(&format!("/{}", "x".repeat(80))), ".s.PGSQL.5432"));
    }
}
