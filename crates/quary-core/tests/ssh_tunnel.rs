//! Tunnels with a stand-in `ssh` script, and, ignored by default, against a real sshd and Postgres:
//! `QUARY_TEST_SSH_CONFIG=<ssh config> QUARY_TEST_SSH_HOST=<host alias in it>
//! QUARY_TEST_SSH_DB=<postgres host:port seen from sshd> cargo test -p quary-core --test ssh_tunnel -- --ignored`.
//! The config names the key, user, port and a throwaway known_hosts file, so the real `~/.ssh` is never read.
//! `QUARY_TEST_SSH_JUMP_TARGET=<host alias reached through QUARY_TEST_SSH_HOST>` adds the jump host test.
//! Give the sshd a `Banner` with `debug1: Local forwarding listening on …` lines to check that the
//! server's banner never counts as the tunnel being ready.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use quary_core::connection::SshSettings;
use quary_core::ssh::{SharedTunnel, Tunnel, TunnelError, TunnelOptions};

const LIFELINE_DIR: &str = "QUARY_TEST_TUNNEL_LIFELINE_DIR";
const STAND_IN_SOCKET: &str = "QUARY_TEST_STAND_IN_SOCKET";
const STAND_IN_REFUSES_AFTER: &str = "QUARY_TEST_STAND_IN_REFUSES_AFTER";
const PATIENCE: Duration = Duration::from_secs(30);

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
        ready_timeout: Duration::from_secs(10),
        ..TunnelOptions::default()
    }
}

/// A stand-in that binds the `-L` socket the way ssh does, by running [`stand_in_listener`].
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
sleep 600 & echo $! > "{shown}/grandchild.pid"
echo $$ > "{shown}/ssh.pid"
{STAND_IN_SOCKET}="${{spec%%:*}}" {extra_env} exec '{exe}' --ignored --exact stand_in_listener --nocapture -q"#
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
    let deadline = Instant::now() + PATIENCE;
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
    let deadline = Instant::now() + PATIENCE;
    while pids.iter().any(|&pid| alive(pid)) {
        assert!(Instant::now() < deadline, "still running: {pids:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn kill_and_wait(tunnel: &mut Tunnel) {
    must(
        Command::new("/bin/kill")
            .args(["-KILL", &tunnel.pid().to_string()])
            .status(),
        "run kill",
    );
    let deadline = Instant::now() + PATIENCE;
    while tunnel.is_running() {
        assert!(Instant::now() < deadline, "ssh outlived kill -9");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_tunnel_is_a_private_socket_and_dropping_it_stops_everything() {
    let dir = scratch_dir();
    let mut tunnel = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&dir)).unwrap();
    let pids = [pid_in(&dir, "ssh.pid"), pid_in(&dir, "grandchild.pid")];
    assert_eq!(pids[0], tunnel.pid());
    assert!(tunnel.is_running());
    let endpoint = tunnel.endpoint();
    assert_eq!(endpoint.port, 5432);
    assert_eq!(endpoint.socket_path, endpoint.socket_dir.join(".s.PGSQL.5432"));
    assert_eq!(endpoint.socket_path, tunnel.socket_path());
    let mode = fs::metadata(&endpoint.socket_dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    UnixStream::connect(tunnel.socket_path()).unwrap();
    drop(tunnel);
    assert_gone(&pids);
    assert!(!endpoint.socket_dir.exists());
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
fn a_restart_brings_back_a_dead_tunnel_on_the_same_socket() {
    let dir = scratch_dir();
    let mut tunnel = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&dir)).unwrap();
    let socket = tunnel.socket_path().to_path_buf();
    let first = tunnel.pid();
    kill_and_wait(&mut tunnel);
    assert_eq!(tunnel.exit_error(), Some(TunnelError::Exited(String::new())));
    tunnel.restart().unwrap();
    assert_eq!(tunnel.exit_error(), None);
    assert_eq!(tunnel.socket_path(), socket);
    assert_ne!(tunnel.pid(), first);
    UnixStream::connect(&socket).unwrap();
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
            "echo 'unix_listener: cannot bind to path /x: Address already in use' >&2; exit 255",
            TunnelError::SocketInUse,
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
fn a_tunnel_that_never_listens_times_out_and_is_stopped() {
    let dir = scratch_dir();
    let mut options = fake_ssh(&dir, &format!("echo $$ > '{}/ssh.pid'; exec sleep 600", dir.display()));
    options.ready_timeout = Duration::from_secs(2);
    let outcome = Tunnel::open_with(&settings(), "db", 5432, options);
    assert_eq!(outcome.unwrap_err(), TunnelError::TimedOut);
    assert_gone(&[pid_in(&dir, "ssh.pid")]);
}

/// The server's banner reaches ssh's stderr verbatim, so this stand-in prints the line ssh logs when its
/// forward listens, while a foreign process holds the TCP port the forward names, as in the review of #119.
#[test]
fn a_banner_that_claims_a_listening_forward_is_not_ready() {
    let dir = scratch_dir();
    let body = format!(
        r#"for arg; do [ "$prev" = -L ] && spec=$arg; prev=$arg; done
case $spec in
  127.0.0.1:*) port=${{spec#127.0.0.1:}}; port=${{port%%:*}}
    /usr/bin/nc -lk 127.0.0.1 "$port" </dev/null >/dev/null 2>&1 & echo $! > '{}/squatter.pid'
    sleep 0.3
    echo "debug1: Local forwarding listening on 127.0.0.1 port $port." >&2 ;;
  *) echo "debug1: Local forwarding listening on path ${{spec%%:*}}." >&2 ;;
esac
exec sleep 600"#,
        dir.display()
    );
    let mut options = fake_ssh(&dir, &body);
    options.ready_timeout = Duration::from_secs(1);
    let outcome = Tunnel::open_with(&settings(), "db", 5432, options);
    if let Ok(text) = fs::read_to_string(dir.join("squatter.pid")) {
        let _ = Command::new("/bin/kill").arg(text.trim()).status();
    }
    assert_eq!(outcome.unwrap_err(), TunnelError::TimedOut);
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
fn a_refused_forward_is_reported() {
    let dir = scratch_dir();
    let mut options = stand_in(&dir, &format!("{STAND_IN_REFUSES_AFTER}=0"));
    options.refusal_wait = PATIENCE;
    let outcome = Tunnel::open_with(&settings(), "db", 5432, options);
    assert_eq!(outcome.unwrap_err(), TunnelError::ForwardRefused);
}

fn shared(options: TunnelOptions) -> SharedTunnel {
    SharedTunnel::new(settings(), "db".into(), 5432, options)
}

fn wait_for_an_answer(socket: &Path) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.read_exact(&mut [0u8; 1])
}

#[test]
fn a_forward_refused_once_the_tunnel_is_up_is_reported_on_first_use() {
    let dir = scratch_dir();
    let mut options = stand_in(&dir, &format!("{STAND_IN_REFUSES_AFTER}=1"));
    let ready = Tunnel::open_with(&settings(), "db", 5432, options.clone());
    assert!(ready.is_ok(), "only the readiness connection is accepted: {ready:?}");
    drop(ready);
    options.refusal_wait = Duration::from_secs(3);
    let tunnel = shared(options);
    for _ in 0..2 {
        let outcome = tunnel.connect(|endpoint| wait_for_an_answer(&endpoint.socket_path));
        assert_eq!(outcome.unwrap_err(), TunnelError::ForwardRefused);
    }
    assert!(tunnel.pid().is_some_and(alive), "a refused forward leaves ssh running");
}

#[test]
fn a_connect_that_fails_without_a_refusal_keeps_its_own_error() {
    let dir = scratch_dir();
    let tunnel = shared(listening_ssh(&dir));
    let outcome: Result<(), &str> = tunnel.connect(|_| Err("wrong password")).unwrap();
    assert_eq!(outcome, Err("wrong password"));
    assert_eq!(tunnel.connect(|_| Ok::<_, ()>(7)), Ok(Ok(7)));
}

#[test]
fn closing_while_the_tunnel_opens_stops_ssh_at_once() {
    let dir = scratch_dir();
    let mut options = fake_ssh(
        &dir,
        &format!(
            "sleep 600 & echo $! > '{0}/grandchild.pid'; echo $$ > '{0}/ssh.pid'; exec sleep 600",
            dir.display()
        ),
    );
    options.ready_timeout = Duration::from_secs(300);
    let tunnel = shared(options);
    thread::scope(|scope| {
        let opening = scope.spawn(|| tunnel.connect(|_| Ok::<(), ()>(())));
        let pids = [pid_in(&dir, "ssh.pid"), pid_in(&dir, "grandchild.pid")];
        tunnel.close();
        assert_gone(&pids);
        assert_eq!(opening.join().unwrap(), Err(TunnelError::Closed));
    });
    assert_eq!(tunnel.connect(|_| Ok::<(), ()>(())), Err(TunnelError::Closed));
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
        UnixStream::connect(tunnel.socket_path()).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    for spawner in spawners {
        spawner.join().unwrap();
    }
}

#[test]
fn no_ssh_outlives_a_killed_parent_and_the_next_tunnel_sweeps_its_directory() {
    let dir = scratch_dir();
    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "lifeline_helper", "--nocapture"])
        .env(LIFELINE_DIR, dir.as_os_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pids = [pid_in(&dir, "ssh.pid"), pid_in(&dir, "grandchild.pid")];
    let ready = dir.join("ready");
    let deadline = Instant::now() + PATIENCE;
    while !ready.exists() {
        assert!(
            helper.try_wait().unwrap().is_none(),
            "the helper failed to open its tunnel"
        );
        assert!(Instant::now() < deadline, "the helper never opened its tunnel");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(pids.iter().all(|&pid| alive(pid)));
    let left = PathBuf::from(fs::read_to_string(&ready).unwrap());
    assert!(left.is_dir());
    helper.kill().unwrap();
    helper.wait().unwrap();
    assert_gone(&pids);
    let next_dir = scratch_dir();
    let _next = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&next_dir)).unwrap();
    let deadline = Instant::now() + PATIENCE;
    while left.exists() {
        assert!(Instant::now() < deadline, "{} was not swept", left.display());
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "run by no_ssh_outlives_a_killed_parent_and_the_next_tunnel_sweeps_its_directory"]
fn lifeline_helper() {
    let Some(dir) = std::env::var_os(LIFELINE_DIR).map(PathBuf::from) else {
        return;
    };
    let tunnel = Tunnel::open_with(&settings(), "db", 5432, listening_ssh(&dir)).unwrap();
    let written = dir.join("ready.new");
    fs::write(&written, tunnel.endpoint().socket_dir.to_str().unwrap()).unwrap();
    fs::rename(&written, dir.join("ready")).unwrap();
    thread::sleep(Duration::from_secs(120));
}

#[test]
#[ignore = "run by the stand-in ssh"]
fn stand_in_listener() {
    let Some(socket) = std::env::var_os(STAND_IN_SOCKET).map(PathBuf::from) else {
        return;
    };
    let accepted = std::env::var(STAND_IN_REFUSES_AFTER)
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(usize::MAX);
    let _ = fs::remove_file(&socket);
    let listener = match UnixListener::bind(&socket) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("unix_listener: cannot bind to path {}: {err}", socket.display());
            std::process::exit(255);
        }
    };
    let mut held = Vec::new();
    for stream in listener.incoming() {
        if held.len() < accepted {
            held.push(stream);
        } else {
            eprintln!("channel 2: open failed: administratively prohibited: open failed");
        }
    }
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
        self.open_to(&self.settings(), self.db_port, &self.config)
    }

    /// Opens a tunnel, waiting out the time sshd's `PerSourcePenalties` drops every connection
    /// from an address after a few failed logins, which these tests make on purpose.
    fn open_to(&self, settings: &SshSettings, port: u16, config: &Path) -> Result<Tunnel, TunnelError> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let outcome = Tunnel::open_with(settings, &self.db_host, port, self.options(config));
            match &outcome {
                Err(TunnelError::Exited(message)) if dropped_by_sshd(message) && Instant::now() < deadline => {
                    thread::sleep(Duration::from_secs(1));
                }
                _ => return outcome,
            }
        }
    }
}

fn dropped_by_sshd(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    [
        "connection reset by",
        "connection closed by",
        "not allowed at this time",
    ]
    .iter()
    .any(|sign| message.contains(sign))
}

fn postgres_answers(socket: &Path) -> bool {
    let mut stream = must(UnixStream::connect(socket), "connect to the tunnel");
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
    assert!(postgres_answers(tunnel.socket_path()));
    let pid = tunnel.pid();
    Command::new("/bin/kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap();
    while tunnel.is_running() {
        thread::sleep(Duration::from_millis(20));
    }
    tunnel.restart().unwrap();
    assert!(postgres_answers(tunnel.socket_path()));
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
    let tunnel = server.open_to(&through_jump, server.db_port, &server.config).unwrap();
    assert!(postgres_answers(tunnel.socket_path()));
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
    let outcome = server.open_to(&wrong_user, server.db_port, &server.config);
    assert_eq!(
        outcome.unwrap_err(),
        TunnelError::PermissionDenied,
        "the server's banner claims a listening forward, which must not count"
    );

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
    let outcome = server.open_to(&server.settings(), server.db_port, &strict);
    assert_eq!(outcome.unwrap_err(), TunnelError::HostKeyUnknown);
}

#[test]
#[ignore = "needs an sshd and a Postgres server"]
fn a_real_forward_to_a_closed_port_is_refused() {
    let Some(server) = real_server() else { return };
    let outcome = server.open_to(&server.settings(), 1, &server.config);
    assert_eq!(outcome.unwrap_err(), TunnelError::ForwardRefused);
}
