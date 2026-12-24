use std::fs::Permissions;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::super::socket_dir::SocketDir;
use super::*;

const RELEASE_LIMIT: Duration = Duration::from_secs(10);

struct Base(PathBuf);

impl Drop for Base {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Base {
    fn new() -> Base {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("qsweep-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let base = Path::new("/tmp").join(name);
        fs::create_dir(&base).unwrap();
        Base(base)
    }

    fn dir(&self, name: &str) -> PathBuf {
        let dir = self.0.join(name);
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
        dir
    }

    fn dir_of(&self, pid: u32) -> PathBuf {
        self.dir(&format!("quary-tunnel-{pid}-9000"))
    }

    fn sweep(&self) {
        let own = SocketDir::create_in(&self.0).unwrap();
        assert!(own.path().is_dir());
    }
}

fn dead_pid() -> u32 {
    let mut child = Command::new("/bin/sh").args(["-c", "exit 0"]).spawn().unwrap();
    child.wait().unwrap();
    child.id()
}

fn leave_socket(dir: &Path) {
    drop(UnixListener::bind(dir.join(".s.PGSQL.5432")).unwrap());
}

/// Waits until nobody holds the lock on `path`, and leaves it free.
///
/// A process that another test is starting shares every open file until it runs its program, so a
/// lock can outlive its dropped handle by that long. The probe unlocks before it closes because that
/// frees the lock even while such a process shares it.
fn wait_until_free(path: &Path) {
    let probe = File::open(path).unwrap();
    let limit = Instant::now() + RELEASE_LIMIT;
    loop {
        match probe.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => {
                assert!(Instant::now() < limit, "{} is still locked", path.display());
                thread::yield_now();
            }
            Err(fs::TryLockError::Error(err)) => panic!("{}: {err}", path.display()),
        }
    }
    probe.unlock().unwrap();
}

#[test]
fn directories_of_a_dead_process_go_with_or_without_a_socket_or_lock() {
    let base = Base::new();
    let empty = base.dir_of(dead_pid());
    let pid = dead_pid();
    let with_socket = base.dir(&format!("quary-tunnel-{pid}-1"));
    leave_socket(&with_socket);
    let locked_once = base.dir(&format!("quary-tunnel-{pid}-2"));
    leave_socket(&locked_once);
    fs::write(locked_once.join(OWNER_LOCK), "").unwrap();
    let half_started = base.dir(&format!("quary-tunnel-{pid}-3"));
    fs::write(half_started.join(STARTING_LOCK), "").unwrap();
    base.sweep();
    for dir in [empty, with_socket, locked_once, half_started] {
        assert!(!dir.exists(), "{}", dir.display());
    }
}

#[test]
fn a_free_lock_proves_the_owner_gone_though_its_process_id_is_in_use_again() {
    let base = Base::new();
    let dir = base.dir_of(std::process::id());
    leave_socket(&dir);
    fs::write(dir.join(OWNER_LOCK), "").unwrap();
    base.sweep();
    assert!(!dir.exists());
}

#[test]
fn a_held_lock_keeps_the_directory_whatever_its_process_id_says() {
    let base = Base::new();
    let dir = base.dir_of(dead_pid());
    leave_socket(&dir);
    let owner = File::create(dir.join(OWNER_LOCK)).unwrap();
    owner.lock().unwrap();
    base.sweep();
    assert!(dir.join(".s.PGSQL.5432").exists());
    drop(owner);
    wait_until_free(&dir.join(OWNER_LOCK));
    base.sweep();
    assert!(!dir.exists());
}

#[test]
fn a_tunnel_that_is_just_starting_is_kept() {
    let base = Base::new();
    let bare = base.dir(&format!("quary-tunnel-{}-9001", std::process::id()));
    let locking = base.dir(&format!("quary-tunnel-{}-9002", std::process::id()));
    fs::write(locking.join(STARTING_LOCK), "").unwrap();
    base.sweep();
    assert!(bare.exists());
    assert!(locking.join(STARTING_LOCK).exists());
}

#[test]
fn an_open_tunnel_directory_survives_another_tunnel_opening() {
    let base = Base::new();
    let open = SocketDir::create_in(&base.0).unwrap();
    leave_socket(open.path());
    base.sweep();
    assert!(open.path().join(".s.PGSQL.5432").exists());
}

#[test]
fn a_symlink_is_neither_followed_nor_removed() {
    let base = Base::new();
    let target = base.dir("someone-elses");
    leave_socket(&target);
    let link = base.0.join(format!("quary-tunnel-{}-1", dead_pid()));
    symlink(&target, &link).unwrap();
    let linked_lock = base.dir_of(dead_pid());
    fs::write(target.join("file"), "").unwrap();
    symlink(target.join("file"), linked_lock.join(OWNER_LOCK)).unwrap();
    base.sweep();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(target.join(".s.PGSQL.5432").exists());
    assert!(target.join("file").exists());
    assert!(linked_lock.exists());
}

#[test]
fn a_directory_holding_anything_else_is_left_whole() {
    let base = Base::new();
    let with_file = base.dir(&format!("quary-tunnel-{}-1", dead_pid()));
    leave_socket(&with_file);
    fs::write(with_file.join("notes.txt"), "keep").unwrap();
    let with_dir = base.dir(&format!("quary-tunnel-{}-2", dead_pid()));
    fs::create_dir(with_dir.join(OWNER_LOCK)).unwrap();
    let not_a_socket = base.dir(&format!("quary-tunnel-{}-3", dead_pid()));
    fs::write(not_a_socket.join(".s.PGSQL.5432"), "keep").unwrap();
    base.sweep();
    assert!(with_file.join("notes.txt").exists());
    assert!(with_file.join(".s.PGSQL.5432").exists());
    assert!(with_dir.join(OWNER_LOCK).exists());
    assert!(not_a_socket.join(".s.PGSQL.5432").exists());
}

#[test]
fn names_quary_does_not_give_and_plain_files_are_left() {
    let base = Base::new();
    let pid = dead_pid();
    let mut kept: Vec<PathBuf> = [
        format!("quary-tunnel-{pid}"),
        format!("quary-tunnel-0{pid}-1"),
        format!("quary-tunnel-{pid}-+1"),
        format!("quary-tunnel-{pid}-1-2"),
        format!("quary-tunnel-{pid}-1.bak"),
        format!("other-quary-tunnel-{pid}-1"),
        "quary-tunnel-notes-1".to_string(),
    ]
    .iter()
    .map(|name| base.dir(name))
    .collect();
    let file = base.0.join(format!("quary-tunnel-{pid}-7"));
    fs::write(&file, "").unwrap();
    kept.push(file);
    base.sweep();
    for path in kept {
        assert!(path.exists(), "{}", path.display());
    }
}

#[test]
fn only_a_directory_private_to_this_user_counts() {
    let base = Base::new();
    let shared = base.dir_of(dead_pid());
    fs::set_permissions(&shared, Permissions::from_mode(0o755)).unwrap();
    base.sweep();
    assert!(shared.exists());

    fs::set_permissions(&shared, Permissions::from_mode(0o700)).unwrap();
    let uid = fs::symlink_metadata(&shared).unwrap().uid();
    assert!(Leftover::private_to(shared.clone(), uid).is_some());
    assert!(Leftover::private_to(shared, uid.wrapping_add(1)).is_none());
}

fn found(dir: &Path) -> Leftover {
    let uid = fs::symlink_metadata(dir).unwrap().uid();
    Leftover::private_to(dir.to_path_buf(), uid).unwrap()
}

#[test]
fn a_file_added_after_the_check_is_kept_with_its_directory() {
    let base = Base::new();
    let dir = base.dir_of(dead_pid());
    leave_socket(&dir);
    let leftover = found(&dir);
    let checked = leftover.tunnel_files().unwrap();
    fs::write(dir.join("notes.txt"), "keep").unwrap();
    leftover.remove(&checked);
    assert!(!dir.join(".s.PGSQL.5432").exists());
    assert_eq!(fs::read_to_string(dir.join("notes.txt")).unwrap(), "keep");
}

#[test]
fn a_socket_replaced_after_the_check_is_kept() {
    let base = Base::new();
    let dir = base.dir_of(dead_pid());
    leave_socket(&dir);
    let leftover = found(&dir);
    let checked = leftover.tunnel_files().unwrap();
    fs::remove_file(dir.join(".s.PGSQL.5432")).unwrap();
    fs::write(dir.join(".s.PGSQL.5432"), "keep").unwrap();
    leftover.remove(&checked);
    assert_eq!(fs::read_to_string(dir.join(".s.PGSQL.5432")).unwrap(), "keep");
}

#[test]
fn a_directory_swapped_for_a_symlink_after_the_check_leaves_its_target_alone() {
    let base = Base::new();
    let target = base.dir("someone-elses");
    leave_socket(&target);
    let dir = base.dir_of(dead_pid());
    leave_socket(&dir);
    let leftover = found(&dir);
    let checked = leftover.tunnel_files().unwrap();
    fs::rename(&dir, base.0.join("moved")).unwrap();
    symlink(&target, &dir).unwrap();
    leftover.remove(&checked);
    assert!(target.join(".s.PGSQL.5432").exists());
    assert!(fs::symlink_metadata(&dir).unwrap().is_symlink());
}

#[test]
fn a_base_where_others_can_replace_directories_is_not_swept() {
    let base = Base::new();
    let dir = base.dir_of(dead_pid());
    fs::set_permissions(&base.0, Permissions::from_mode(0o777)).unwrap();
    base.sweep();
    assert!(dir.exists());
    fs::set_permissions(&base.0, Permissions::from_mode(0o1777)).unwrap();
    base.sweep();
    assert!(!dir.exists());
}

#[test]
fn the_process_list_holds_this_process_and_no_dead_one() {
    let dead = dead_pid();
    let running = running_processes().unwrap();
    assert!(running.contains(&std::process::id()));
    assert!(!running.contains(&dead));
}
