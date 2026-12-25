//! What the bytes go through: a TCP connection or a Unix socket, with TLS over it or not.

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustls::{ClientConnection, StreamOwned};
use socket2::{SockRef, TcpKeepalive};

use super::auth::Channel;
use super::error::WireError;

/// When a connection that says nothing is asked whether it is still there, how often, and how many
/// questions may stay without an answer: a dead one is noticed within a minute.
const KEEPALIVE: TcpKeepalive = TcpKeepalive::new()
    .with_time(Duration::from_secs(30))
    .with_interval(Duration::from_secs(10))
    .with_retries(3);

/// Where a server listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Tcp {
        host: String,
        port: u16,
    },
    /// The socket of a server on this Mac.
    Unix(PathBuf),
    /// The socket of an SSH tunnel to the server at `host`. SSH protects what goes through it only as
    /// far as the SSH server.
    Tunnel {
        socket: PathBuf,
        host: String,
    },
}

impl Endpoint {
    /// Who can read what is sent there without TLS.
    pub(super) fn channel(&self) -> Channel {
        match self {
            Endpoint::Unix(_) => Channel::Local,
            Endpoint::Tcp { .. } | Endpoint::Tunnel { .. } => Channel::Plain,
        }
    }

    /// The name a server's certificate is checked against.
    pub(super) fn certificate_name(&self) -> &str {
        match self {
            Endpoint::Tcp { host, .. } | Endpoint::Tunnel { host, .. } => host,
            Endpoint::Unix(_) => "localhost",
        }
    }
}

/// A stream to a server, which can be ended while another thread waits for an answer on it.
pub trait Transport: Read + Write {
    fn hang_up(&self);
    /// Fails every read and write that is not done by `deadline`; `None` lets them take their time.
    fn set_deadline(&self, deadline: Option<Instant>) -> io::Result<()>;
}

#[derive(Debug)]
enum Line {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl Line {
    /// The longest a single read or write may take. macOS refuses this for a connection that has
    /// ended, on which nothing waits.
    fn set_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let set = match self {
            Line::Tcp(line) => line
                .set_read_timeout(timeout)
                .and_then(|()| line.set_write_timeout(timeout)),
            Line::Unix(line) => line
                .set_read_timeout(timeout)
                .and_then(|()| line.set_write_timeout(timeout)),
        };
        match set {
            Err(err) if err.kind() == io::ErrorKind::InvalidInput => Ok(()),
            set => set,
        }
    }

    /// Whether something arrived that nobody read, or the other side ended the line. It does not wait.
    fn has_news(&self) -> bool {
        let socket = match self {
            Line::Tcp(line) => SockRef::from(line),
            Line::Unix(line) => SockRef::from(line),
        };
        if socket.set_nonblocking(true).is_err() {
            return true;
        }
        let peeked = socket.peek(&mut [MaybeUninit::uninit()]);
        let is_quiet = matches!(&peeked, Err(err) if err.kind() == io::ErrorKind::WouldBlock);
        socket.set_nonblocking(false).is_err() || !is_quiet
    }

    fn shut_down(&self) {
        let _ = match self {
            Line::Tcp(line) => line.shutdown(Shutdown::Both),
            Line::Unix(line) => line.shutdown(Shutdown::Both),
        };
    }
}

#[derive(Debug)]
pub(super) struct Socket {
    line: Line,
    deadline: Cell<Option<Instant>>,
}

impl Socket {
    /// Connects by `deadline`: to `address` when it is given, else to the first address of the host
    /// that answers.
    pub(super) fn connect(
        endpoint: &Endpoint,
        address: Option<SocketAddr>,
        deadline: Instant,
    ) -> Result<Socket, WireError> {
        let line = match endpoint {
            Endpoint::Unix(path) | Endpoint::Tunnel { socket: path, .. } => Line::Unix(open(path)?),
            Endpoint::Tcp { host, port } => {
                let line = dial(host, *port, address, deadline)
                    .map_err(|err| WireError::Refused(format!("{host} on port {port} cannot be reached: {err}")))?;
                line.set_nodelay(true)?;
                SockRef::from(&line).set_tcp_keepalive(&KEEPALIVE)?;
                Line::Tcp(line)
            }
        };
        let socket = Socket {
            line,
            deadline: Cell::new(None),
        };
        socket.set_deadline(Some(deadline))?;
        Ok(socket)
    }

    pub(super) fn set_deadline(&self, deadline: Option<Instant>) -> io::Result<()> {
        self.deadline.set(deadline);
        match deadline {
            Some(_) => Ok(()),
            None => self.line.set_timeout(None),
        }
    }

    /// The address that answered, `None` for a Unix socket.
    pub(super) fn address(&self) -> Option<SocketAddr> {
        match &self.line {
            Line::Tcp(line) => line.peer_addr().ok(),
            Line::Unix(_) => None,
        }
    }

    pub(super) fn closer(&self) -> io::Result<Closer> {
        Ok(Closer(match &self.line {
            Line::Tcp(line) => Line::Tcp(line.try_clone()?),
            Line::Unix(line) => Line::Unix(line.try_clone()?),
        }))
    }

    pub(super) fn has_news(&self) -> bool {
        self.line.has_news()
    }

    /// Gives the next read or write what is left until the deadline.
    fn limit(&self) -> io::Result<()> {
        match self.deadline.get() {
            Some(deadline) => self.line.set_timeout(Some(left(deadline)?)),
            None => Ok(()),
        }
    }
}

fn open(path: &Path) -> Result<UnixStream, WireError> {
    UnixStream::connect(path)
        .map_err(|err| WireError::Refused(format!("the socket {} cannot be reached: {err}", path.display())))
}

/// The time until `deadline`, an error once it has passed.
fn left(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(left)
}

/// Tries each address in turn, with an equal share of the time that is left for those still to come.
fn dial(host: &str, port: u16, address: Option<SocketAddr>, deadline: Instant) -> io::Result<TcpStream> {
    let addresses = match address {
        Some(address) => vec![address],
        None => look_up(host, port, deadline)?,
    };
    let mut failed = io::Error::other("it has no address");
    for (to_come, address) in (1..=addresses.len() as u32).rev().zip(&addresses) {
        match TcpStream::connect_timeout(address, left(deadline)? / to_come) {
            Ok(line) => return Ok(line),
            Err(err) => failed = err,
        }
    }
    Err(failed)
}

/// The system cannot be told how long to look, so it does on a thread that is left behind when it takes
/// too long.
fn look_up(host: &str, port: u16, deadline: Instant) -> io::Result<Vec<SocketAddr>> {
    let (tell, hear) = mpsc::channel();
    let host = host.to_owned();
    std::thread::Builder::new()
        .name("quary.mysql.lookup".into())
        .spawn(move || {
            let found = (host.as_str(), port).to_socket_addrs();
            let _ = tell.send(found.map(|found| found.collect::<Vec<_>>()));
        })?;
    hear.recv_timeout(left(deadline)?)
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.limit()?;
        match &mut self.line {
            Line::Tcp(line) => line.read(buf),
            Line::Unix(line) => line.read(buf),
        }
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.limit()?;
        match &mut self.line {
            Line::Tcp(line) => line.write(buf),
            Line::Unix(line) => line.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.line {
            Line::Tcp(line) => line.flush(),
            Line::Unix(line) => line.flush(),
        }
    }
}

pub struct Stream(Layer);

enum Layer {
    Plain(Socket),
    Tls(Box<StreamOwned<ClientConnection, Socket>>),
}

impl Stream {
    pub(super) fn plain(socket: Socket) -> Stream {
        Stream(Layer::Plain(socket))
    }

    /// Shakes hands over TLS as `client`. `Err` when that fails, which rustls says why in.
    pub(super) fn secured(self, client: ClientConnection) -> io::Result<Stream> {
        let Layer::Plain(socket) = self.0 else {
            return Err(io::Error::other("TLS is on already"));
        };
        let mut stream = StreamOwned::new(client, socket);
        while stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock)?;
        }
        Ok(Stream(Layer::Tls(Box::new(stream))))
    }

    pub(super) fn socket(&self) -> &Socket {
        match &self.0 {
            Layer::Plain(socket) => socket,
            Layer::Tls(stream) => &stream.sock,
        }
    }
}

impl Transport for Stream {
    fn hang_up(&self) {
        self.socket().line.shut_down();
    }

    fn set_deadline(&self, deadline: Option<Instant>) -> io::Result<()> {
        self.socket().set_deadline(deadline)
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.0 {
            Layer::Plain(socket) => socket.read(buf),
            Layer::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match &mut self.0 {
            Layer::Plain(socket) => socket.write(buf),
            Layer::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.0 {
            Layer::Plain(socket) => socket.flush(),
            Layer::Tls(stream) => stream.flush(),
        }
    }
}

/// Ends a connection, or an attempt at one, from another thread.
#[derive(Debug)]
pub struct Closer(Line);

impl Closer {
    pub fn close(&self) {
        self.0.shut_down();
    }
}
