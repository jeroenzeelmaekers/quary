use std::cell::OnceCell;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::socket_dir::{OWNER_LOCK, SOCKET_PREFIX, STARTING_LOCK, owner_pid};

/// Removes the socket directories in `base` whose Quary was killed before it could.
///
/// A directory counts only when its name is one Quary gives, it is a real directory of the user who
/// owns `own`, closed to everyone else, and it holds nothing but tunnel sockets and lock files. Its
/// owner is gone when the owner's lock is free, which holds however process ids are reused. Without a
/// lock the directory is still being set up or comes from an older Quary, so its process id decides.
pub(super) fn sweep(base: &Path, own: &Path) {
    let (Ok(own_meta), Ok(entries)) = (fs::symlink_metadata(own), fs::read_dir(base)) else {
        return;
    };
    let leftovers: Vec<(PathBuf, u32)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| Some((entry.path(), owner_pid(entry.file_name().to_str()?)?)))
        .filter(|(path, _)| path != own && is_private_dir_of(path, own_meta.uid()))
        .collect();
    let running = OnceCell::new();
    for (dir, pid) in leftovers {
        let may_run = || {
            running
                .get_or_init(running_processes)
                .as_ref()
                .is_none_or(|pids: &HashSet<u32>| pids.contains(&pid))
        };
        remove_if_abandoned(&dir, may_run);
    }
}

fn is_private_dir_of(path: &Path, uid: u32) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0)
}

fn remove_if_abandoned(dir: &Path, owner_may_run: impl Fn() -> bool) {
    let lock_path = dir.join(OWNER_LOCK);
    let _held = match fs::symlink_metadata(&lock_path) {
        Ok(_) => match take_free_lock(&lock_path) {
            Some(lock) => Some(lock),
            None => return,
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound && !owner_may_run() => None,
        Err(_) => return,
    };
    if holds_only_tunnel_files(dir) {
        let _ = remove_tunnel_files(dir);
    }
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

fn holds_only_tunnel_files(dir: &Path) -> bool {
    let Ok(mut entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.all(|entry| {
        entry.is_ok_and(|entry| {
            let name = entry.file_name();
            let (Some(name), Ok(kind)) = (name.to_str(), entry.file_type()) else {
                return false;
            };
            if name == OWNER_LOCK || name == STARTING_LOCK {
                kind.is_file()
            } else {
                kind.is_socket()
                    && name
                        .strip_prefix(SOCKET_PREFIX)
                        .is_some_and(|port| port.parse::<u16>().is_ok())
            }
        })
    })
}

fn remove_tunnel_files(dir: &Path) -> io::Result<()> {
    let lock_path = dir.join(OWNER_LOCK);
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path != lock_path {
            fs::remove_file(path)?;
        }
    }
    match fs::remove_file(&lock_path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    fs::remove_dir(dir)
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
