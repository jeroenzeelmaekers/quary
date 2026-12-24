use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::args::{Forward, ssh_arguments};
use super::error::{TunnelError, classify_stderr};
use super::log::SshLog;
use super::socket_dir::{SOCKET_PREFIX, SocketDir};
use super::stop::{Lifeline, StopSwitch};
use crate::connection::SshSettings;

/// Runs ssh in its own process group and gives it a lifeline: a watcher in the same group reads the
/// pipe Quary holds open, and when Quary closes it or dies the watcher terminates the whole group.
/// Descriptors above 3 that leaked in from a spawn on another thread are closed first.
const LIFELINE_SCRIPT: &str = "exec 3<&0; \
    for fd in /dev/fd/*; do n=${fd##*/}; case $n in 0|1|2|3) ;; *) eval \"exec $n<&-\" ;; esac; done; \
    (read -r _ <&3; kill -TERM 0) </dev/null >/dev/null 2>&1 & \
    exec \"$@\" </dev/null 3<&-";
const SCRIPT_NAME: &str = "quary-ssh-tunnel";
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const STDERR_GRACE: Duration = Duration::from_millis(500);

/// How a [`Tunnel`] runs ssh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelOptions {
    /// The ssh binary; the system one unless a test replaces it.
    pub program: PathBuf,
    /// An ssh config file passed with `-F` in place of `~/.ssh/config`.
    pub config_file: Option<PathBuf>,
    /// How long to wait for ssh to listen on the tunnel's socket.
    pub ready_timeout: Duration,
    /// How long the readiness connection waits for ssh to close it, which it does when the server
    /// refuses the forward, and how long a failed connect waits for ssh to say so.
    pub refusal_wait: Duration,
}

impl Default for TunnelOptions {
    fn default() -> Self {
        TunnelOptions {
            program: PathBuf::from("/usr/bin/ssh"),
            config_file: None,
            ready_timeout: Duration::from_secs(20),
            refusal_wait: Duration::from_millis(500),
        }
    }
}

/// Where a driver connects to reach the database through a tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelEndpoint {
    /// The private directory holding the socket: the `host` for Postgres, which looks for
    /// `.s.PGSQL.<port>` in it.
    pub socket_dir: PathBuf,
    /// The socket itself, for clients such as MySQL's that take the whole path.
    pub socket_path: PathBuf,
    /// The database's port, which names the socket.
    pub port: u16,
}

/// A running `ssh -N -L <socket>:<host>:<port>` that forwards a Unix socket in a private directory to a
/// database reachable from the SSH host.
///
/// Dropping it, or the process exiting in any way, stops ssh and everything it started.
#[derive(Debug)]
pub struct Tunnel {
    settings: SshSettings,
    remote_host: String,
    remote_port: u16,
    options: TunnelOptions,
    socket_path: PathBuf,
    process: SshProcess,
    dir: SocketDir,
    stop: Arc<StopSwitch>,
}

impl Tunnel {
    /// Opens a tunnel with the system ssh, `~/.ssh/config` and the SSH agent.
    pub fn open(settings: &SshSettings, remote_host: &str, remote_port: u16) -> Result<Tunnel, TunnelError> {
        Tunnel::open_with(settings, remote_host, remote_port, TunnelOptions::default())
    }

    pub fn open_with(
        settings: &SshSettings,
        remote_host: &str,
        remote_port: u16,
        options: TunnelOptions,
    ) -> Result<Tunnel, TunnelError> {
        Tunnel::open_on(settings, remote_host, remote_port, options, Arc::default())
    }

    /// [`Tunnel::open_with`], stopped by `stop` from the moment ssh starts.
    pub(super) fn open_on(
        settings: &SshSettings,
        remote_host: &str,
        remote_port: u16,
        options: TunnelOptions,
        stop: Arc<StopSwitch>,
    ) -> Result<Tunnel, TunnelError> {
        let socket_name = format!("{SOCKET_PREFIX}{remote_port}");
        let dir = SocketDir::create(&socket_name).map_err(|err| TunnelError::Spawn(err.to_string()))?;
        let socket_path = dir.path().join(socket_name);
        let process = start(settings, remote_host, remote_port, &options, &socket_path, &stop)?;
        Ok(Tunnel {
            settings: settings.clone(),
            remote_host: remote_host.to_string(),
            remote_port,
            options,
            socket_path,
            process,
            dir,
            stop,
        })
    }

    /// Where to connect to reach the database.
    pub fn endpoint(&self) -> TunnelEndpoint {
        TunnelEndpoint {
            socket_dir: self.dir.path().to_path_buf(),
            socket_path: self.socket_path.clone(),
            port: self.remote_port,
        }
    }

    /// The Unix socket ssh listens on.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// The process id of ssh, which is also its process group id.
    pub fn pid(&self) -> u32 {
        self.process.child.id()
    }

    /// Whether ssh is still running.
    pub fn is_running(&mut self) -> bool {
        matches!(self.process.child.try_wait(), Ok(None))
    }

    /// Why ssh stopped, from what it wrote to stderr, or `None` while it runs.
    pub fn exit_error(&mut self) -> Option<TunnelError> {
        self.process.exit_error()
    }

    /// Stops ssh and starts it again on the same socket.
    pub fn restart(&mut self) -> Result<(), TunnelError> {
        self.process.stop();
        let _ = fs::remove_file(&self.socket_path);
        self.process = start(
            &self.settings,
            &self.remote_host,
            self.remote_port,
            &self.options,
            &self.socket_path,
            &self.stop,
        )?;
        Ok(())
    }

    /// Notices the forwards the server refuses from now on.
    pub(super) fn refusals(&self) -> Refusals {
        let log = Arc::clone(&self.process.log);
        let seen = lock(&log).refused_forwards();
        Refusals { log, seen }
    }
}

/// The refused forwards ssh reports after a point in time.
#[derive(Debug)]
pub(super) struct Refusals {
    log: Arc<Mutex<SshLog>>,
    seen: usize,
}

impl Refusals {
    pub(super) fn arrive_within(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        while lock(&self.log).refused_forwards() <= self.seen {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(POLL_INTERVAL);
        }
        true
    }
}

fn start(
    settings: &SshSettings,
    remote_host: &str,
    remote_port: u16,
    options: &TunnelOptions,
    socket_path: &Path,
    stop: &StopSwitch,
) -> Result<SshProcess, TunnelError> {
    let forward = Forward {
        local_socket: socket_path,
        remote_host,
        remote_port,
    };
    let args = ssh_arguments(settings, &forward, options.config_file.as_deref())?;
    let mut process = SshProcess::spawn(options, args, stop)?;
    process.wait_until_ready(socket_path, options, stop)?;
    Ok(process)
}

#[derive(Debug)]
struct SshProcess {
    child: Child,
    lifeline: Lifeline,
    log: Arc<Mutex<SshLog>>,
    log_done: Receiver<()>,
}

enum Probe {
    Open,
    ClosedAtOnce,
    Refused,
}

impl SshProcess {
    fn spawn(options: &TunnelOptions, args: Vec<OsString>, stop: &StopSwitch) -> Result<SshProcess, TunnelError> {
        if !options.program.is_file() {
            return Err(TunnelError::Spawn(format!(
                "{} does not exist",
                options.program.display()
            )));
        }
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(LIFELINE_SCRIPT)
            .arg(SCRIPT_NAME)
            .arg(&options.program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|err| TunnelError::Spawn(err.to_string()))?;
        let lifeline = Lifeline::new(child.stdin.take());
        stop.connect(&lifeline);
        let log = Arc::new(Mutex::new(SshLog::default()));
        let (done, log_done) = mpsc::channel();
        if let Some(pipe) = child.stderr.take() {
            let sink = Arc::clone(&log);
            thread::spawn(move || {
                let mut reader = BufReader::new(pipe);
                let mut line = Vec::new();
                while matches!(reader.read_until(b'\n', &mut line), Ok(read) if read > 0) {
                    lock(&sink).push_line(&String::from_utf8_lossy(&line));
                    line.clear();
                }
                drop(done);
            });
        }
        Ok(SshProcess {
            child,
            lifeline,
            log,
            log_done,
        })
    }

    /// Ready once ssh is running and its socket, in a directory only this user can write, accepts.
    fn wait_until_ready(
        &mut self,
        socket_path: &Path,
        options: &TunnelOptions,
        stop: &StopSwitch,
    ) -> Result<(), TunnelError> {
        let deadline = Instant::now() + options.ready_timeout;
        loop {
            if stop.is_stopped() {
                return Err(TunnelError::Closed);
            }
            if let Some(failure) = self.exit_error() {
                return Err(failure);
            }
            if is_socket(socket_path) {
                match probe(socket_path, options.refusal_wait) {
                    Probe::Open => return Ok(()),
                    Probe::ClosedAtOnce => {
                        let refusals = Refusals {
                            log: Arc::clone(&self.log),
                            seen: 0,
                        };
                        return if refusals.arrive_within(options.refusal_wait) {
                            Err(TunnelError::ForwardRefused)
                        } else {
                            Ok(())
                        };
                    }
                    Probe::Refused => {}
                }
            }
            if Instant::now() >= deadline {
                return Err(TunnelError::TimedOut);
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn exit_error(&mut self) -> Option<TunnelError> {
        match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(_)) => {
                let _ = self.log_done.recv_timeout(STDERR_GRACE);
                Some(classify_stderr(lock(&self.log).text()))
            }
            Err(err) => Some(TunnelError::Spawn(err.to_string())),
        }
    }

    fn stop(&mut self) {
        self.lifeline.cut();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for SshProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lock(log: &Mutex<SshLog>) -> MutexGuard<'_, SshLog> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

fn probe(path: &Path, refusal_wait: Duration) -> Probe {
    let Ok(mut stream) = UnixStream::connect(path) else {
        return Probe::Refused;
    };
    if stream.set_read_timeout(Some(refusal_wait)).is_err() {
        return Probe::Open;
    }
    match stream.read(&mut [0u8; 1]) {
        Ok(0) => Probe::ClosedAtOnce,
        _ => Probe::Open,
    }
}
