//! A blocking client for the MySQL protocol, which MariaDB speaks too: [`connect`], [`Connection::query`],
//! then its rows and results in order. `mysql_common` reads the packets; what a server may make the
//! client do is decided here:
//!
//! - It sends a password only as `auth` allows, and never asks a server for its public key.
//! - Signing in has one deadline for all of it, and can be ended from another thread.
//! - It never offers to send a file, so a server that asks for one ends the connection.
//! - It takes one statement at a time.
//! - A length a server claims reserves no memory, and a packet that makes no sense ends the connection.

mod auth;
mod error;
mod frame;
mod packet;
mod stream;
mod tls;

#[cfg(test)]
mod connect_tests;
#[cfg(test)]
mod tests;

use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use mysql_common::constants::{CapabilityFlags, Command, MariadbCapabilities};
use mysql_common::packets::SslRequest;
use mysql_common::proto::MySerialize;
use quary_core::connection::Password;

pub use mysql_common::constants::{ColumnFlags, ColumnType};

pub(crate) use error::{LOCK_NOT_AVAILABLE, LOCK_WAIT_TIMEOUT};
pub use error::{ServerError, WireError};
pub use packet::{BINARY, Column, Outcome, TextRow};
pub use stream::{Closer, Endpoint, Stream, Transport};
pub use tls::Tls;

use auth::{Account, Channel};
use frame::{Frames, ROW_LIMIT, SHORT_LIMIT};
use packet::{Hello, TYPE_NAMES};
use stream::Socket;

/// The character set text is sent and wanted in, as the handshake numbers it: `utf8mb4`.
const UTF8MB4: u8 = 45;

/// The most the descriptions of a result's columns may take together.
const COLUMNS_LIMIT: usize = 16 * 1024 * 1024;

/// What a client that ends a connection waits for at most to say so.
const GOODBYE: Duration = Duration::from_millis(500);

/// What Quary uses of what a server can do: no local files, no several statements at once and no
/// compression. MariaDB leaves out `CLIENT_LONG_PASSWORD`, and a client that does the same is asked for
/// its MariaDB capabilities.
const WANTED: CapabilityFlags = CapabilityFlags::CLIENT_LONG_PASSWORD
    .union(CapabilityFlags::CLIENT_FOUND_ROWS)
    .union(CapabilityFlags::CLIENT_LONG_FLAG)
    .union(CapabilityFlags::CLIENT_PROTOCOL_41)
    .union(CapabilityFlags::CLIENT_TRANSACTIONS)
    .union(CapabilityFlags::CLIENT_SECURE_CONNECTION)
    .union(CapabilityFlags::CLIENT_MULTI_RESULTS)
    .union(CapabilityFlags::CLIENT_PLUGIN_AUTH)
    .union(CapabilityFlags::CLIENT_PLUGIN_AUTH_LENENC_CLIENT_DATA);

/// Where to connect and as whom.
#[derive(Clone, Debug)]
pub struct Options {
    pub endpoint: Endpoint,
    /// Where the host answered before, as [`Connection::address`] has it: a second connection that is
    /// about the first must not reach another server of the same name.
    pub address: Option<SocketAddr>,
    pub user: String,
    pub password: Password,
    pub database: Option<String>,
    /// `None` connects unencrypted.
    pub tls: Option<Tls>,
    /// How long everything may take until the user is signed in. A statement takes as long as it needs.
    pub timeout: Duration,
}

/// What a query or a call answers with, one after another.
#[derive(Debug)]
pub enum Reply {
    /// Rows follow, which [`Connection::next_row`] reads.
    Rows(Vec<Column>),
    Done(Outcome),
}

/// What the server sends next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// Nothing, until it is asked something.
    Nothing,
    Reply,
    /// A row with this many values, or the end of the rows.
    Row(usize),
}

pub struct Connection<S: Transport = Stream> {
    /// `None` once the connection ended.
    frames: Option<Frames<S>>,
    next: Next,
    id: u64,
    address: Option<SocketAddr>,
    version: String,
    is_mariadb: bool,
    is_encrypted: bool,
    has_type_names: bool,
    last: Outcome,
}

/// Connects and signs in.
pub fn connect(options: &Options) -> Result<Connection, WireError> {
    connect_stoppable(options, |_| {})
}

/// [`connect`], which gives `hand_out` what ends the attempt from another thread as soon as the server
/// can be reached. It ends the connection too, once there is one.
pub fn connect_stoppable(options: &Options, hand_out: impl FnOnce(Closer)) -> Result<Connection, WireError> {
    let deadline = Instant::now() + options.timeout;
    let socket = Socket::connect(&options.endpoint, options.address, deadline)?;
    hand_out(socket.closer()?);
    let address = socket.address();
    let mut frames = Frames::new(Stream::plain(socket));
    let hello = Hello::read(&frames.read(SHORT_LIMIT)?)?;
    let mut capabilities = WANTED & hello.capabilities;
    let mut channel = options.endpoint.channel();
    if let Some(tls) = &options.tls {
        if hello.capabilities.contains(CapabilityFlags::CLIENT_SSL) {
            capabilities.insert(CapabilityFlags::CLIENT_SSL);
            frames = secure(frames, &hello, capabilities, tls, &options.endpoint)?;
            channel = if tls.is_checked() {
                Channel::Verified
            } else {
                Channel::Unverified
            };
        } else if !tls.accepts_plain() {
            return Err(WireError::Refused(tls.not_offered()));
        }
    }
    let account = Account {
        user: &options.user,
        password: options.password.expose(),
        database: options.database.as_deref(),
    };
    let signed_in = auth::sign_in(&mut frames, &hello, &account, capabilities, channel);
    let signed_in = signed_in.map_err(|err| match (err, &options.tls) {
        (WireError::Io(err), Some(tls)) if err.kind() == io::ErrorKind::InvalidData => {
            WireError::Refused(tls.explain(&err, options.endpoint.certificate_name()))
        }
        (err, _) => err,
    })?;
    let mut connection = Connection::signed_in(frames, hello, signed_in);
    connection.address = address;
    connection.is_encrypted = capabilities.contains(CapabilityFlags::CLIENT_SSL);
    connection.id = connection.ask_id()?;
    connection.set_deadline(None)?;
    Ok(connection)
}

fn secure(
    mut frames: Frames<Stream>,
    hello: &Hello,
    capabilities: CapabilityFlags,
    tls: &Tls,
    endpoint: &Endpoint,
) -> Result<Frames<Stream>, WireError> {
    let host = endpoint.certificate_name();
    let client = tls.client(host).map_err(|err| WireError::Refused(err.message))?;
    let mut request = Vec::new();
    SslRequest::new(capabilities, ROW_LIMIT, UTF8MB4)
        .with_mariadb_capabilities(hello.mariadb.unwrap_or_default() & TYPE_NAMES)
        .serialize(&mut request);
    frames.write(&request)?;
    frames.over(|stream| {
        stream.secured(client).map_err(|err| match err.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => WireError::Io(err),
            _ => WireError::Refused(tls.explain(&err, host)),
        })
    })
}

impl Connection {
    /// A handle that ends the connection from another thread, which a read on it then notices.
    pub fn closer(&self) -> io::Result<Closer> {
        match &self.frames {
            Some(frames) => frames.stream().socket().closer(),
            None => Err(io::ErrorKind::NotConnected.into()),
        }
    }

    /// Closes the connection when the server ended it, looked up without sending anything: a server that is
    /// asked nothing only speaks to say goodbye.
    pub fn notice_end(&mut self) {
        let has_news = |frames: &Frames<Stream>| frames.stream().socket().has_news();
        if self.next == Next::Nothing && self.frames.as_ref().is_some_and(has_news) {
            self.close();
        }
    }
}

impl<S: Transport> Connection<S> {
    fn signed_in(frames: Frames<S>, hello: Hello, last: Outcome) -> Connection<S> {
        let offered = hello.mariadb.unwrap_or_else(MariadbCapabilities::empty);
        Connection {
            frames: Some(frames),
            next: Next::Nothing,
            id: 0,
            address: None,
            version: hello.version,
            is_mariadb: hello.mariadb.is_some(),
            is_encrypted: false,
            has_type_names: offered.contains(TYPE_NAMES),
            last,
        }
    }

    /// What `KILL` calls this connection. The server was asked for it after signing in, since the
    /// greeting that has it too can be changed on the way.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The address that answered, `None` for a socket.
    pub fn address(&self) -> Option<SocketAddr> {
        self.address
    }

    /// The server's version as it introduced itself, such as `8.4.13` or `11.8.10-MariaDB-ubu2404`.
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn is_mariadb(&self) -> bool {
        self.is_mariadb
    }

    /// Whether the connection uses TLS.
    pub fn is_encrypted(&self) -> bool {
        self.is_encrypted
    }

    pub fn is_closed(&self) -> bool {
        self.frames.is_none()
    }

    /// How the last statement, result or question ended, where the transaction stands included. An
    /// error does not say, so [`Connection::ping`] asks after one.
    pub fn last(&self) -> Outcome {
        self.last
    }

    /// Sends one statement and reads the start of its first result.
    pub fn query(&mut self, sql: &str) -> Result<Reply, WireError> {
        if sql.contains('\0') {
            return Err(WireError::Refused(
                "the statement holds a NUL character, where the server would end it".to_owned(),
            ));
        }
        self.command(Command::COM_QUERY, sql.as_bytes())?;
        self.next = Next::Reply;
        self.ended_by(Self::read_reply)
    }

    /// The next row of the result, `None` after the last.
    pub fn next_row(&mut self) -> Result<Option<TextRow>, WireError> {
        match self.next {
            Next::Row(columns) => self.ended_by(|connection| connection.read_row(columns)),
            Next::Nothing | Next::Reply => Ok(None),
        }
    }

    /// The next result of the same statement, which a call can have several of, `None` after the
    /// last. Rows of the one before that were not read are passed over.
    pub fn next_result(&mut self) -> Result<Option<Reply>, WireError> {
        while self.next_row()?.is_some() {}
        match self.next {
            Next::Reply => self.ended_by(Self::read_reply).map(Some),
            Next::Nothing | Next::Row(_) => Ok(None),
        }
    }

    /// Asks whether the server is there, which also tells where the transaction stands.
    pub fn ping(&mut self) -> Result<Outcome, WireError> {
        self.command(Command::COM_PING, &[])?;
        self.ended_by(|connection| {
            let packet = connection.answer(SHORT_LIMIT)?;
            Outcome::read_ok(&packet)
        })
        .inspect(|outcome| self.last = *outcome)
    }

    /// [`Connection::ping`], after which a server that did not answer within `limit` has lost its
    /// connection.
    pub fn ping_within(&mut self, limit: Duration) -> Result<Outcome, WireError> {
        self.set_deadline(Some(Instant::now() + limit))?;
        let answer = self.ping();
        self.set_deadline(None)?;
        answer
    }

    /// Ends the connection when an answer is not there by `deadline`; `None` waits as long as it takes.
    pub fn set_deadline(&mut self, deadline: Option<Instant>) -> Result<(), WireError> {
        match &self.frames {
            Some(frames) => frames.stream().set_deadline(deadline).map_err(WireError::from),
            None => Ok(()),
        }
    }

    /// Ends the connection at once.
    pub fn close(&mut self) {
        if let Some(frames) = self.frames.take() {
            frames.stream().hang_up();
        }
        self.next = Next::Nothing;
    }

    fn command(&mut self, command: Command, argument: &[u8]) -> Result<(), WireError> {
        if self.next != Next::Nothing {
            return Err(WireError::Refused(
                "the results of the statement before were not read yet".to_owned(),
            ));
        }
        let packet = [&[command as u8][..], argument].concat();
        self.ended_by(|connection| {
            let frames = connection.frames.as_mut().ok_or_else(closed)?;
            frames.restart();
            frames.write(&packet)
        })
    }

    /// The next packet of an answer, which an error can take the place of anywhere.
    fn answer(&mut self, limit: usize) -> Result<Vec<u8>, WireError> {
        let packet = self.frames.as_mut().ok_or_else(closed)?.read(limit)?;
        match ServerError::read(&packet) {
            Some(refused) => Err(WireError::Server(refused)),
            None => Ok(packet),
        }
    }

    /// What `work` answers. An error ends the statement, and one that is fatal the connection.
    fn ended_by<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T, WireError>) -> Result<T, WireError> {
        let answer = work(self);
        if let Err(err) = &answer {
            self.next = Next::Nothing;
            if err.is_fatal() {
                self.close();
            }
        }
        answer
    }

    fn read_reply(&mut self) -> Result<Reply, WireError> {
        const OK: u8 = 0;
        const WANTS_A_FILE: u8 = 0xFB;
        let packet = self.answer(SHORT_LIMIT)?;
        match packet.first() {
            Some(&OK) => {
                let outcome = Outcome::read_ok(&packet)?;
                self.finish(outcome);
                Ok(Reply::Done(outcome))
            }
            Some(&WANTS_A_FILE) => Err(WireError::Protocol("it asks for a file of this Mac")),
            _ => {
                let count = packet::column_count(&packet)?;
                let (mut columns, mut taken) = (Vec::new(), 0);
                for _ in 0..count {
                    let description = self.answer(SHORT_LIMIT)?;
                    taken += description.len();
                    if taken > COLUMNS_LIMIT {
                        return Err(WireError::Protocol("the columns take too much room"));
                    }
                    columns.push(Column::read(&description, self.has_type_names)?);
                }
                if Outcome::read_end(&self.answer(SHORT_LIMIT)?).is_none() {
                    return Err(WireError::Protocol("the columns do not end"));
                }
                self.next = Next::Row(count);
                Ok(Reply::Rows(columns))
            }
        }
    }

    fn read_row(&mut self, columns: usize) -> Result<Option<TextRow>, WireError> {
        let packet = self.answer(ROW_LIMIT as usize)?;
        if let Some(outcome) = Outcome::read_end(&packet) {
            self.finish(outcome);
            return Ok(None);
        }
        TextRow::read(packet, columns).map(Some)
    }

    fn ask_id(&mut self) -> Result<u64, WireError> {
        let unknown = || WireError::Protocol("it does not say which connection this is");
        self.query("SELECT CONNECTION_ID()")?;
        let row = self.next_row()?.ok_or_else(unknown)?;
        let id = row.values().next().flatten();
        let id = id.and_then(|id| std::str::from_utf8(id).ok()?.parse().ok());
        self.next_result()?;
        id.ok_or_else(unknown)
    }

    fn finish(&mut self, outcome: Outcome) {
        self.last = outcome;
        self.next = if outcome.more_results() {
            Next::Reply
        } else {
            Next::Nothing
        };
    }
}

fn closed() -> WireError {
    WireError::Io(io::ErrorKind::UnexpectedEof.into())
}

impl<S: Transport> Drop for Connection<S> {
    /// Says goodbye when the server listens, so that it does not count the connection as broken off.
    fn drop(&mut self) {
        if self.next == Next::Nothing
            && let Some(frames) = &mut self.frames
        {
            let _ = frames.stream().set_deadline(Some(Instant::now() + GOODBYE));
            frames.restart();
            let _ = frames.write(&[Command::COM_QUIT as u8]);
        }
        self.close();
    }
}
