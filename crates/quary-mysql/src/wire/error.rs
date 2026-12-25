//! What can go wrong between Quary and a server.

use std::fmt;
use std::io;

use quary_core::error::DbError;

/// The most of an error's text that is kept; servers write at most 512 characters.
const MESSAGE_LIMIT: usize = 4 * 1024;

/// The server's error for a wait for a lock that took too long.
pub(crate) const LOCK_WAIT_TIMEOUT: u16 = 1205;

/// The SQLSTATE Quary knows such a wait by. The servers give it the one for every error without a state.
/// MySQL's answer to `NOWAIT`; MariaDB's is the one above.
const LOCK_NOT_GIVEN: u16 = 3572;
pub(crate) const LOCK_NOT_AVAILABLE: &str = "55P03";

/// What a server says is wrong, in text that is safe to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerError {
    pub code: u16,
    pub sqlstate: Option<String>,
    pub message: String,
}

impl ServerError {
    /// Reads an error packet, with or without an SQLSTATE: a server that refuses a connection before
    /// the handshake sends none.
    pub(super) fn read(packet: &[u8]) -> Option<ServerError> {
        let [0xFF, low, high, rest @ ..] = packet else {
            return None;
        };
        let (sqlstate, message) = match rest {
            [b'#', rest @ ..] if rest.len() >= 5 => {
                let (state, message) = rest.split_at(5);
                let state = std::str::from_utf8(state).ok();
                let state = state.filter(|state| state.bytes().all(|byte| byte.is_ascii_alphanumeric()));
                (state.map(str::to_owned), message)
            }
            message => (None, message),
        };
        Some(ServerError {
            code: u16::from_le_bytes([*low, *high]),
            sqlstate,
            message: shown(message),
        })
    }
}

/// The start of a server's text without the characters that hide, move or reorder what stands around
/// them. Line breaks and tabs stay.
pub(super) fn shown(text: &[u8]) -> String {
    let start = text.get(..MESSAGE_LIMIT).unwrap_or(text);
    let hides = |c: char| match c {
        '\n' | '\t' => false,
        '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => true,
        c => c.is_control(),
    };
    String::from_utf8_lossy(start).chars().filter(|c| !hides(*c)).collect()
}

#[derive(Debug)]
pub enum WireError {
    /// The server refused a statement or the login. After a statement the connection goes on.
    Server(ServerError),
    /// The server ended the connection and said why.
    Ended(ServerError),
    /// The connection failed.
    Io(io::Error),
    /// The server sent something the protocol does not allow here.
    Protocol(&'static str),
    /// Quary did not go on, in words that say what to do.
    Refused(String),
}

impl WireError {
    /// Whether the connection cannot be used after it.
    pub fn is_fatal(&self) -> bool {
        match self {
            WireError::Server(_) | WireError::Refused(_) => false,
            WireError::Ended(_) | WireError::Io(_) | WireError::Protocol(_) => true,
        }
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::Server(err) => f.write_str(&err.message),
            WireError::Ended(err) => write!(f, "the server ended the connection: {}", err.message),
            WireError::Io(err) => match err.kind() {
                io::ErrorKind::UnexpectedEof => f.write_str("the server closed the connection"),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => f.write_str("the server did not answer in time"),
                _ => write!(f, "the connection failed: {err}"),
            },
            WireError::Protocol(what) => write!(f, "the server's answer cannot be read: {what}"),
            WireError::Refused(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for WireError {}

impl From<io::Error> for WireError {
    fn from(err: io::Error) -> WireError {
        WireError::Io(err)
    }
}

impl From<WireError> for DbError {
    fn from(err: WireError) -> DbError {
        let sqlstate = match &err {
            WireError::Server(server) if matches!(server.code, LOCK_WAIT_TIMEOUT | LOCK_NOT_GIVEN) => {
                Some(LOCK_NOT_AVAILABLE.to_owned())
            }
            WireError::Server(server) | WireError::Ended(server) => server.sqlstate.clone(),
            WireError::Io(_) | WireError::Protocol(_) | WireError::Refused(_) => None,
        };
        DbError {
            sqlstate,
            ..DbError::new(err.to_string())
        }
    }
}
