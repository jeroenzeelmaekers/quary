//! Tunnels with a stand-in `ssh` script, and, ignored by default, against a real sshd and Postgres:
//! `QUARY_TEST_SSH_CONFIG=<ssh config> QUARY_TEST_SSH_HOST=<host alias in it>
//! QUARY_TEST_SSH_DB=<postgres host:port seen from sshd> cargo test -p quary-core --test ssh_tunnel -- --ignored`.
//! The config names the key, user, port and a throwaway known_hosts file, so the real `~/.ssh` is never read.
//! `QUARY_TEST_SSH_JUMP_TARGET=<host alias reached through QUARY_TEST_SSH_HOST>` adds the jump host test.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::panic;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use quary_core::connection::SshSettings;
use quary_core::ssh::{Tunnel, TunnelError, TunnelOptions};

const LIFELINE_DIR: &str = "QUARY_TEST_TUNNEL_LIFELINE_DIR";
const STAND_IN_PORT: &str = "QUARY_TEST_STAND_IN_PORT";
const STAND_IN_REFUSES: &str = "QUARY_TEST_STAND_IN_REFUSES";

fn must<T, E: std::fmt::Debug>(result: Result<T, E>, what: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("could not {what}: {err:?}"),
    }
}

struct ScratchDir(PathBuf);

impl std::ops::Deref for ScratchDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scratch_dir() -> ScratchDir {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "quary-ssh-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    must(fs::create_dir_all(&dir), "create the scratch directory");
    ScratchDir(dir)
}

fn fake_ssh(dir: &Path, body: &str) -> TunnelOptions {
    let program = dir.join("ssh");
    must(
        fs::write(&program, format!("#!/bin/sh\n{body}\n")),
        "write the stand-in ssh",
    );
    must(
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)),
        "make the stand-in ssh executable",
    );
    TunnelOptions {
        program,
        config_file: None,
        ready_timeout: Duration::from_secs(5),
    }
}

/// A stand-in that binds the `-L` port the way ssh does, by running [`stand_in_listener`].
fn listening_ssh(dir: &Path) -> TunnelOptions {
    stand_in(dir, "")
}

fn stand_in(dir: &Path, extra_env: &str) -> TunnelOptions {
    let shown = dir.display();
    let exe = must(std::env::current_exe(), "find the test binary");
    let exe = exe.display();
    fake_ssh(
        dir,
        &format!(
            r#"for arg; do [ "$prev" = -L ] && spec=$arg; prev=$arg; done
port=${{spec#127.0.0.1:}}; port=${{port%%:*}}
sleep 600 & echo $! > "{shown}/grandchild.pid"
echo $$ > "{shown}/ssh.pid"
{STAND_IN_PORT}=$port {extra_env} exec '{exe}' --ignored --exact stand_in_listener --nocapture -q"#
        ),
    )
}

fn settings() -> SshSettings {
    SshSettings {
        host: "bastion".into(),
        ..SshSettings::default()
    }
}

fn pid_in(dir: &Path, name: &str) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = fs::read_to_string(dir.join(name))
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "{name} never wrote its pid");
        thread::sleep(Duration::from_millis(20));
    }
}

fn alive(pid: u32) -> bool {
    let status = Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status();
    must(status, "run kill -0").success()
}

fn process_group(pgid: u32) -> Vec<u32> {
    let output = must(
        Command::new("/usr/bin/pgrep").args(["-g", &pgid.to_string()]).output(),
        "run pgrep",
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect()
}

fn assert_gone(pids: &[u32]) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while pids.iter().any(|&pid| alive(pid)) {
        assert!(Instant::now() < deadline, "still running: {pids:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_tunnel_is_ready_when_its_port_accepts_and_dropping_it_stops_everything() {
    let dir = scratch_dir();
    let mut tunnel = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&dir)).unwrap();
    let pids = [pid_in(&dir, "ssh.pid"), pid_in(&dir, "grandchild.pid")];
    assert_eq!(pids[0], tunnel.pid());
    assert!(tunnel.is_running());
    TcpStream::connect(("127.0.0.1", tunnel.local_port())).unwrap();
    drop(tunnel);
    assert_gone(&pids);
}

#[test]
fn a_panic_stops_the_tunnel() {
    let dir = scratch_dir();
    let options = listening_ssh(&dir);
    let outcome = panic::catch_unwind(|| {
        let _tunnel = Tunnel::open_with(&settings(), "db", 5432, options).unwrap();
        panic!("the caller panics while the tunnel is open");
    });
    assert!(outcome.is_err());
    assert_gone(&[pid_in(&dir, "ssh.pid"), pid_in(&dir, "grandchild.pid")]);
}

#[test]
fn a_restart_brings_back_a_dead_tunnel_on_the_same_port() {
    let dir = scratch_dir();
    let mut tunnel = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&dir)).unwrap();
    let port = tunnel.local_port();
    let first = tunnel.pid();
    fs::remove_file(dir.join("ssh.pid")).unwrap();
    Command::new("/bin/kill")
        .args(["-KILL", &first.to_string()])
        .status()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while tunnel.is_running() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(tunnel.exit_error(), Some(TunnelError::Exited(String::new())));
    assert_eq!(tunnel.restart().unwrap(), port);
    assert_eq!(tunnel.exit_error(), None);
    assert_ne!(tunnel.pid(), first);
    assert!(tunnel.is_running());
}

#[test]
fn ssh_errors_become_tunnel_errors() {
    let cases = [
        (
            "echo 'deploy@bastion: Permission denied (publickey).' >&2; exit 255",
            TunnelError::PermissionDenied,
        ),
        (
            "echo 'Host key verification failed.' >&2; exit 255",
            TunnelError::HostKeyUnknown,
        ),
        (
            "echo 'ssh: connect to host bastion port 22: Connection refused' >&2; exit 255",
            TunnelError::ConnectionRefused,
        ),
        (
            "echo 'something new' >&2; exit 255",
            TunnelError::Exited("something new".into()),
        ),
        ("exit 0", TunnelError::Exited(String::new())),
    ];
    for (body, expected) in cases {
        let dir = scratch_dir();
        let outcome = Tunnel::open_with(&settings(), "db", 5432, fake_ssh(&dir, body));
        assert_eq!(outcome.unwrap_err(), expected, "{body}");
    }
}

#[test]
fn a_port_taken_before_ssh_binds_it_is_retried_on_another() {
    let dir = scratch_dir();
    let attempts = dir.join("attempts");
    let body = format!(
        "echo x >> '{}'; echo 'bind [127.0.0.1]:1: Address already in use' >&2; exit 255",
        attempts.display()
    );
    let outcome = Tunnel::open_with(&settings(), "db", 5432, fake_ssh(&dir, &body));
    assert_eq!(outcome.unwrap_err(), TunnelError::PortInUse);
    assert_eq!(fs::read_to_string(attempts).unwrap().lines().count(), 3);
}

#[test]
fn a_tunnel_that_never_listens_times_out_and_is_stopped() {
    let dir = scratch_dir();
    let mut options = fake_ssh(&dir, &format!("echo $$ > '{}/ssh.pid'; exec sleep 600", dir.display()));
    options.ready_timeout = Duration::from_secs(2);
    let outcome = Tunnel::open_with(&settings(), "db", 5432, options);
    assert_eq!(outcome.unwrap_err(), TunnelError::TimedOut);
    assert_gone(&[pid_in(&dir, "ssh.pid")]);
}

#[test]
fn a_missing_ssh_is_an_error() {
    let options = TunnelOptions {
        program: PathBuf::from("/nonexistent/ssh"),
        ..TunnelOptions::default()
    };
    let outcome = Tunnel::open_with(&settings(), "db", 5432, options);
    assert!(matches!(outcome, Err(TunnelError::Spawn(message)) if message.contains("/nonexistent/ssh")));
}

#[test]
fn no_ssh_outlives_a_killed_parent() {
    let dir = scratch_dir();
    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "lifeline_helper", "--nocapture"])
        .env(LIFELINE_DIR, dir.as_os_str())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pids = [pid_in(&dir, "ssh.pid"), pid_in(&dir, "grandchild.pid")];
    let ready = dir.join("ready");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "the helper never opened its tunnel");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(pids.iter().all(|&pid| alive(pid)));
    helper.kill().unwrap();
    helper.wait().unwrap();
    assert_gone(&pids);
}

#[test]
#[ignore = "run by the stand-in ssh"]
fn stand_in_listener() {
    let Some(port) = std::env::var(STAND_IN_PORT)
        .ok()
        .and_then(|port| port.parse::<u16>().ok())
    else {
        return;
    };
    let refuses = std::env::var_os(STAND_IN_REFUSES).is_some();
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(_) => {
            eprintln!("bind [127.0.0.1]:{port}: Address already in use");
            std::process::exit(255);
        }
    };
    eprintln!("debug1: Local forwarding listening on 127.0.0.1 port {port}.");
    let mut held = Vec::new();
    for stream in listener.incoming() {
        if refuses {
            eprintln!("channel 2: open failed: administratively prohibited: open failed");
        } else {
            held.push(stream);
        }
    }
}

#[test]
fn a_refused_forward_is_reported() {
    let dir = scratch_dir();
    let options = stand_in(&dir, &format!("{STAND_IN_REFUSES}=1"));
    let outcome = Tunnel::open_with(&settings(), "db", 5432, options);
    assert_eq!(outcome.unwrap_err(), TunnelError::ForwardRefused);
}

#[test]
fn a_port_that_accepts_before_ssh_listens_is_not_ready() {
    let dir = scratch_dir();
    let mut tunnel = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&dir)).unwrap();
    let port = tunnel.local_port();
    Command::new("/bin/kill")
        .args(["-KILL", &tunnel.pid().to_string()])
        .status()
        .unwrap();
    while tunnel.is_running() {
        thread::sleep(Duration::from_millis(20));
    }
    let _squatter = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let new_port = tunnel.restart().unwrap();
    assert_ne!(new_port, port);
    assert!(tunnel.is_running());
}

#[test]
fn concurrent_spawns_never_make_a_tunnel_look_ready() {
    let stop = Arc::new(AtomicBool::new(false));
    let spawners: Vec<_> = (0..4)
        .map(|_| {
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = Command::new("/bin/sleep").arg("0").status();
                }
            })
        })
        .collect();
    let dir = scratch_dir();
    let refused = fake_ssh(
        &dir,
        "echo 'deploy@bastion: Permission denied (publickey).' >&2; exit 255",
    );
    for _ in 0..30 {
        let outcome = Tunnel::open_with(&settings(), "db", 5432, refused.clone());
        assert_eq!(outcome.unwrap_err(), TunnelError::PermissionDenied);
    }
    let silent_dir = scratch_dir();
    let mut silent = fake_ssh(&silent_dir, "exec sleep 600");
    silent.ready_timeout = Duration::from_millis(150);
    for _ in 0..5 {
        let outcome = Tunnel::open_with(&settings(), "db", 5432, silent.clone());
        assert_eq!(outcome.unwrap_err(), TunnelError::TimedOut);
    }
    for _ in 0..5 {
        let listening_dir = scratch_dir();
        let tunnel = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&listening_dir)).unwrap();
        TcpStream::connect(("127.0.0.1", tunnel.local_port())).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    for spawner in spawners {
        spawner.join().unwrap();
    }
}

#[test]
#[ignore = "run by no_ssh_outlives_a_killed_parent"]
fn lifeline_helper() {
    let Some(dir) = std::env::var_os(LIFELINE_DIR).map(PathBuf::from) else {
        return;
    };
    let _tunnel = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&dir)).unwrap();
    fs::write(dir.join("ready"), "").unwrap();
    thread::sleep(Duration::from_secs(60));
}

struct RealServer {
    config: PathBuf,
    host: String,
    db_host: String,
    db_port: u16,
}

fn real_server() -> Option<RealServer> {
    let (Ok(config), Ok(host), Ok(db)) = (
        std::env::var("QUARY_TEST_SSH_CONFIG"),
        std::env::var("QUARY_TEST_SSH_HOST"),
        std::env::var("QUARY_TEST_SSH_DB"),
    ) else {
        eprintln!("QUARY_TEST_SSH_CONFIG, QUARY_TEST_SSH_HOST or QUARY_TEST_SSH_DB is not set: skipped");
        return None;
    };
    let Some((db_host, db_port)) = db.rsplit_once(':') else {
        panic!("QUARY_TEST_SSH_DB is not host:port: {db}");
    };
    Some(RealServer {
        config: PathBuf::from(config),
        host,
        db_host: db_host.into(),
        db_port: must(db_port.parse(), "read the port in QUARY_TEST_SSH_DB"),
    })
}

impl RealServer {
    fn settings(&self) -> SshSettings {
        SshSettings {
            host: self.host.clone(),
            ..SshSettings::default()
        }
    }

    fn options(&self, config: &Path) -> TunnelOptions {
        TunnelOptions {
            config_file: Some(config.to_path_buf()),
            ..TunnelOptions::default()
        }
    }

    fn open(&self) -> Result<Tunnel, TunnelError> {
        Tunnel::open_with(
            &self.settings(),
            &self.db_host,
            self.db_port,
            self.options(&self.config),
        )
    }
}

fn postgres_answers(port: u16) -> bool {
    let mut stream = must(TcpStream::connect(("127.0.0.1", port)), "connect to the tunnel");
    must(
        stream.set_read_timeout(Some(Duration::from_secs(5))),
        "set a read timeout",
    );
    let ssl_request = [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];
    must(stream.write_all(&ssl_request), "send an SSLRequest");
    let mut answer = [0u8; 1];
    stream.read_exact(&mut answer).is_ok() && matches!(&answer, b"N" | b"S")
}

#[test]
#[ignore = "needs an sshd and a Postgres server"]
fn a_real_tunnel_reaches_postgres_and_stops_on_drop() {
    let Some(server) = real_server() else { return };
    let mut tunnel = server.open().unwrap();
    assert!(postgres_answers(tunnel.local_port()));
    let pid = tunnel.pid();
    Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    while tunnel.is_running() {
        thread::sleep(Duration::from_millis(20));
    }
    let port = tunnel.restart().unwrap();
    assert!(postgres_answers(port));
    let group = process_group(tunnel.pid());
    assert!(group.contains(&tunnel.pid()), "{group:?}");
    drop(tunnel);
    assert_gone(&group);
}

#[test]
#[ignore = "needs an sshd and a Postgres server"]
fn a_real_tunnel_through_a_jump_host_stops_with_its_proxy() {
    let Some(server) = real_server() else { return };
    let Ok(target) = std::env::var("QUARY_TEST_SSH_JUMP_TARGET") else {
        eprintln!("QUARY_TEST_SSH_JUMP_TARGET is not set: skipped");
        return;
    };
    let through_jump = SshSettings {
        host: target,
        jump_host: Some(server.host.clone()),
        ..SshSettings::default()
    };
    let tunnel = Tunnel::open_with(
        &through_jump,
        &server.db_host,
        server.db_port,
        server.options(&server.config),
    )
    .unwrap();
    assert!(postgres_answers(tunnel.local_port()));
    let group = process_group(tunnel.pid());
    assert!(
        group.len() >= 3,
        "ssh, its jump proxy and the lifeline watcher: {group:?}"
    );
    drop(tunnel);
    assert_gone(&group);
}

#[test]
#[ignore = "needs an sshd and a Postgres server"]
fn a_real_tunnel_stops_on_panic() {
    let Some(server) = real_server() else { return };
    let dir = scratch_dir();
    let pid_file = dir.join("pid");
    let outcome = panic::catch_unwind(|| {
        let tunnel = server.open().unwrap();
        fs::write(&pid_file, tunnel.pid().to_string()).unwrap();
        panic!("the caller panics while the tunnel is open");
    });
    assert!(outcome.is_err());
    assert_gone(&[pid_in(&dir, "pid")]);
}

#[test]
#[ignore = "needs an sshd and a Postgres server"]
fn a_real_server_reports_auth_and_host_key_failures() {
    let Some(server) = real_server() else { return };
    let wrong_user = SshSettings {
        user: Some("nobody-here".into()),
        ..server.settings()
    };
    let outcome = Tunnel::open_with(
        &wrong_user,
        &server.db_host,
        server.db_port,
        server.options(&server.config),
    );
    assert_eq!(outcome.unwrap_err(), TunnelError::PermissionDenied);

    let dir = scratch_dir();
    let strict = dir.join("config");
    fs::write(
        &strict,
        format!(
            "StrictHostKeyChecking yes\nUserKnownHostsFile {}\nGlobalKnownHostsFile /dev/null\nInclude {}\n",
            dir.join("known_hosts").display(),
            server.config.display()
        ),
    )
    .unwrap();
    let outcome = Tunnel::open_with(
        &server.settings(),
        &server.db_host,
        server.db_port,
        server.options(&strict),
    );
    assert_eq!(outcome.unwrap_err(), TunnelError::HostKeyUnknown);
}

#[test]
#[ignore = "needs an sshd and a Postgres server"]
fn a_real_forward_to_a_closed_port_is_refused() {
    let Some(server) = real_server() else { return };
    let outcome = Tunnel::open_with(&server.settings(), &server.db_host, 1, server.options(&server.config));
    assert_eq!(outcome.unwrap_err(), TunnelError::ForwardRefused);
}
