use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::args::MAX_SOCKET_PATH;

const ATTEMPTS: u32 = 100;
const FALLBACK_BASE: &str = "/tmp";

/// A fresh directory only this user can enter, holding the tunnel's socket; removed on drop.
///
/// The directory is created by this process with mode 0700 and must not exist before, so no other
/// user can place a socket there for the tunnel to be mistaken for.
#[derive(Debug)]
pub struct SocketDir {
    path: PathBuf,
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
            let name = format!(
                "quary-tunnel-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let path = base.join(name);
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(SocketDir { path }),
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

fn fits(base: &Path, socket_name: &str) -> bool {
    let longest_dir_name = "quary-tunnel-4294967295-4294967295".len();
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
