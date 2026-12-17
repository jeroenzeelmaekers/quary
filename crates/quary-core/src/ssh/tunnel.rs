use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::args::{Forward, ssh_arguments};
use super::error::{TunnelError, classify_stderr};
use super::log::SshLog;
use super::port::free_local_port;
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
const PROBE_TIMEOUT: Duration = Duration::from_millis(250);
const STDERR_GRACE: Duration = Duration::from_millis(500);
const PORT_ATTEMPTS: usize = 3;

/// How a [`Tunnel`] runs ssh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelOptions {
    /// The ssh binary; the system one unless a test replaces it.
    pub program: PathBuf,
    /// An ssh config file passed with `-F` in place of `~/.ssh/config`.
    pub config_file: Option<PathBuf>,
    /// How long to wait for the local port to accept a connection.
    pub ready_timeout: Duration,
}

impl Default for TunnelOptions {
    fn default() -> Self {
        TunnelOptions {
            program: PathBuf::from("/usr/bin/ssh"),
            config_file: None,
            ready_timeout: Duration::from_secs(20),
        }
    }
}

/// A running `ssh -N -L` that forwards a local port to a database host reachable from the SSH host.
///
/// Dropping it, or the process exiting in any way, stops ssh and everything it started.
#[derive(Debug)]
pub struct Tunnel {
    settings: SshSettings,
    remote_host: String,
    remote_port: u16,
    options: TunnelOptions,
    local_port: u16,
    process: SshProcess,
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
        let (local_port, process) = start_on_any_port(settings, remote_host, remote_port, &options, None)?;
        Ok(Tunnel {
            settings: settings.clone(),
            remote_host: remote_host.to_string(),
            remote_port,
            options,
            local_port,
            process,
        })
    }

    /// The port on 127.0.0.1 that reaches the database.
    pub fn local_port(&self) -> u16 {
        self.local_port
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

    /// Stops ssh and starts it again, on the same local port when that is still free, and returns the port.
    pub fn restart(&mut self) -> Result<u16, TunnelError> {
        self.process.stop();
        let (local_port, process) = start_on_any_port(
            &self.settings,
            &self.remote_host,
            self.remote_port,
            &self.options,
            Some(self.local_port),
        )?;
        self.local_port = local_port;
        self.process = process;
        Ok(local_port)
    }
}

fn start_on_any_port(
    settings: &SshSettings,
    remote_host: &str,
    remote_port: u16,
    options: &TunnelOptions,
    preferred: Option<u16>,
) -> Result<(u16, SshProcess), TunnelError> {
    let mut last = TunnelError::PortInUse;
    for attempt in 0..PORT_ATTEMPTS {
        let local_port = match preferred.filter(|_| attempt == 0) {
            Some(port) => port,
            None => free_local_port().map_err(|err| TunnelError::Spawn(err.to_string()))?,
        };
        let forward = Forward {
            local_port,
            remote_host,
            remote_port,
        };
        let args = ssh_arguments(settings, &forward, options.config_file.as_deref())?;
        let mut process = SshProcess::spawn(options, local_port, args)?;
        match process.wait_until_ready(local_port, options.ready_timeout) {
            Ok(()) => return Ok((local_port, process)),
            Err(TunnelError::PortInUse) => last = TunnelError::PortInUse,
            Err(err) => return Err(err),
        }
    }
    Err(last)
}

#[derive(Debug)]
struct SshProcess {
    child: Child,
    lifeline: Option<ChildStdin>,
    log: Arc<Mutex<SshLog>>,
    log_done: Receiver<()>,
}

enum Probe {
    Open,
    ClosedAtOnce,
    Refused,
}

impl SshProcess {
    fn spawn(options: &TunnelOptions, local_port: u16, args: Vec<OsString>) -> Result<SshProcess, TunnelError> {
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
        let lifeline = child.stdin.take();
        let log = Arc::new(Mutex::new(SshLog::new(local_port)));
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

    /// Ready once ssh itself reports the local forward listening, is still running, and the port accepts.
    fn wait_until_ready(&mut self, local_port: u16, timeout: Duration) -> Result<(), TunnelError> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, local_port));
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(failure) = self.exit_error() {
                return Err(failure);
            }
            if lock(&self.log).listening() {
                match probe(&address) {
                    Probe::Open => return Ok(()),
                    Probe::ClosedAtOnce => return self.forward_outcome(),
                    Probe::Refused => {}
                }
            }
            if Instant::now() >= deadline {
                return Err(TunnelError::TimedOut);
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn forward_outcome(&self) -> Result<(), TunnelError> {
        let deadline = Instant::now() + STDERR_GRACE;
        loop {
            if classify_stderr(lock(&self.log).text()) == TunnelError::ForwardRefused {
                return Err(TunnelError::ForwardRefused);
            }
            if Instant::now() >= deadline {
                return Ok(());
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
        drop(self.lifeline.take());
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

fn probe(address: &SocketAddr) -> Probe {
    let Ok(mut stream) = TcpStream::connect_timeout(address, PROBE_TIMEOUT) else {
        return Probe::Refused;
    };
    if stream.set_read_timeout(Some(PROBE_TIMEOUT)).is_err() {
        return Probe::Open;
    }
    match stream.read(&mut [0u8; 1]) {
        Ok(0) => Probe::ClosedAtOnce,
        _ => Probe::Open,
    }
}
