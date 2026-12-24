use std::cell::OnceCell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::socket_dir::{OWNER_LOCK, SOCKET_PREFIX, STARTING_LOCK, owner_pid};

const WRITABLE_BY_OTHERS: u32 = 0o022;
const STICKY: u32 = 0o1000;
const ROOT: u32 = 0;

/// Removes the socket directories in `base` whose Quary was killed before it could.
///
/// A directory counts only when its name is one Quary gives, it is a real directory of the user who
/// owns `own`, closed to everyone else, and it holds nothing but tunnel sockets and lock files. Its
/// owner is gone when the owner's lock is free, which holds however process ids are reused. Without a
/// lock the directory is still being set up or comes from an older Quary, so its process id decides.
///
/// Nothing is removed from a `base` where another user could replace a directory while it is swept.
pub(super) fn sweep(base: &Path, own: &Path) {
    let (Ok(own_meta), Ok(entries)) = (fs::symlink_metadata(own), fs::read_dir(base)) else {
        return;
    };
    let uid = own_meta.uid();
    if !only_owners_replace_entries(base, uid) {
        return;
    }
    let leftovers: Vec<(Leftover, u32)> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path() != own)
        .filter_map(|entry| {
            let pid = owner_pid(entry.file_name().to_str()?)?;
            Some((Leftover::private_to(entry.path(), uid)?, pid))
        })
        .collect();
    let running = OnceCell::new();
    for (leftover, pid) in leftovers {
        let may_run = || {
            running
                .get_or_init(running_processes)
                .as_ref()
                .is_none_or(|pids: &HashSet<u32>| pids.contains(&pid))
        };
        leftover.remove_if_abandoned(may_run);
    }
}

fn only_owners_replace_entries(base: &Path, uid: u32) -> bool {
    fs::metadata(base).is_ok_and(|meta| {
        let mode = meta.mode();
        (meta.uid() == uid || meta.uid() == ROOT) && (mode & WRITABLE_BY_OTHERS == 0 || mode & STICKY != 0)
    })
}

/// A directory as it was first seen, so one put in its place later is told apart.
struct Leftover {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Leftover {
    fn private_to(path: PathBuf, uid: u32) -> Option<Leftover> {
        let meta = fs::symlink_metadata(&path).ok()?;
        (meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0).then(|| Leftover {
            path,
            device: meta.dev(),
            inode: meta.ino(),
        })
    }

    fn is_in_place(&self) -> bool {
        fs::symlink_metadata(&self.path)
            .is_ok_and(|meta| meta.is_dir() && meta.dev() == self.device && meta.ino() == self.inode)
    }

    fn remove_if_abandoned(&self, owner_may_run: impl Fn() -> bool) {
        let lock_path = self.path.join(OWNER_LOCK);
        let _held = match fs::symlink_metadata(&lock_path) {
            Ok(_) => match take_free_lock(&lock_path) {
                Some(lock) => Some(lock),
                None => return,
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound && !owner_may_run() => None,
            Err(_) => return,
        };
        if let Some(files) = self.tunnel_files() {
            self.remove(&files);
        }
    }

    /// The files in the directory with the owner's lock last, or `None` when any is not a tunnel's.
    fn tunnel_files(&self) -> Option<Vec<PathBuf>> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&self.path).ok()? {
            let path = entry.ok()?.path();
            if !is_tunnel_file(&path) {
                return None;
            }
            files.push(path);
        }
        files.sort_by_key(|path| path.ends_with(OWNER_LOCK));
        Some(files)
    }

    /// Removes exactly `files`, each looked at again first, and then the directory if that emptied it.
    fn remove(&self, files: &[PathBuf]) {
        for file in files {
            if !self.is_in_place() || !is_tunnel_file(file) || fs::remove_file(file).is_err() {
                return;
            }
        }
        if self.is_in_place() {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

fn is_tunnel_file(path: &Path) -> bool {
    let (Some(name), Ok(meta)) = (path.file_name().and_then(OsStr::to_str), fs::symlink_metadata(path)) else {
        return false;
    };
    if name == OWNER_LOCK || name == STARTING_LOCK {
        return meta.is_file();
    }
    meta.file_type().is_socket()
        && name
            .strip_prefix(SOCKET_PREFIX)
            .is_some_and(|port| port.parse::<u16>().is_ok())
}

fn take_free_lock(path: &Path) -> Option<File> {
    let named = fs::symlink_metadata(path).ok()?;
    if !named.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    file.try_lock().ok()?;
    let locked = file.metadata().ok()?;
    let current = fs::symlink_metadata(path).ok()?;
    (locked.dev() == current.dev() && locked.ino() == current.ino()).then_some(file)
}

/// Every process id in use, or `None` when `ps` cannot be trusted to have listed them all.
fn running_processes() -> Option<HashSet<u32>> {
    let output = Command::new("/bin/ps")
        .args(["-axo", "pid="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let pids: HashSet<u32> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect();
    (output.status.success() && pids.contains(&std::process::id())).then_some(pids)
}

#[cfg(test)]
#[path = "sweep_tests.rs"]
mod tests;
