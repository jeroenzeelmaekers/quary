//! What the packets of a server say. Every length is checked against the bytes that are there.

use std::ops::Range;

use mysql_common::constants::{CapabilityFlags, ColumnFlags, ColumnType, MariadbCapabilities, StatusFlags};
use mysql_common::io::ParseBuf;
use mysql_common::packets::{self, AuthPlugin, HandshakePacket};

use super::error::{ServerError, WireError, shown};

/// The most columns a result may have. A table has up to 4,096, and a result those of several tables.
const MAX_COLUMNS: u64 = 65_535;
/// The version of the protocol every supported server speaks.
const PROTOCOL: u8 = 10;
/// Where the length of the sign-in data is, counted from the end of the server's version.
const SIGN_IN_LENGTH_AT: usize = 20;
/// The longest sign-in data the parser can count; servers send 21 bytes.
const MAX_SIGN_IN_LENGTH: u8 = 127;

/// How a server introduces itself.
#[derive(Debug)]
pub(super) struct Hello {
    pub version: String,
    pub capabilities: CapabilityFlags,
    /// What only MariaDB can do; `None` for MySQL.
    pub mariadb: Option<MariadbCapabilities>,
    pub plugin: AuthPlugin<'static>,
    pub nonce: [u8; 20],
}

impl Hello {
    pub(super) fn read(packet: &[u8]) -> Result<Hello, WireError> {
        if let Some(refused) = ServerError::read(packet) {
            return Err(WireError::Server(refused));
        }
        if packet.first() != Some(&PROTOCOL) {
            return Err(WireError::Protocol("this is not a MySQL or MariaDB server"));
        }
        let malformed = || WireError::Protocol("the greeting is malformed");
        let version_length = packet
            .iter()
            .skip(1)
            .position(|byte| *byte == 0)
            .ok_or_else(malformed)?;
        let after_version = version_length + 2;
        match packet.get(after_version + SIGN_IN_LENGTH_AT) {
            Some(0..=MAX_SIGN_IN_LENGTH) => {}
            _ => return Err(malformed()),
        }
        let hello: HandshakePacket<'_> = ParseBuf(packet).parse(()).map_err(|_| malformed())?;
        let capabilities = hello.capabilities();
        let needed = CapabilityFlags::CLIENT_PROTOCOL_41
            | CapabilityFlags::CLIENT_SECURE_CONNECTION
            | CapabilityFlags::CLIENT_PLUGIN_AUTH;
        if !capabilities.contains(needed) {
            return Err(WireError::Refused(
                "the server is too old: it cannot sign a user in the way every version since MySQL 5.5 does".to_owned(),
            ));
        }
        let is_mariadb = !capabilities.contains(CapabilityFlags::CLIENT_LONG_PASSWORD);
        Ok(Hello {
            version: version(&shown(hello.server_version_str().as_bytes())).to_owned(),
            capabilities,
            mariadb: is_mariadb.then(|| hello.mariadb_ext_capabilities()),
            plugin: hello
                .auth_plugin()
                .map_or(AuthPlugin::MysqlNativePassword, AuthPlugin::into_owned),
            nonce: nonce(&hello.nonce())?,
        })
    }
}

/// MariaDB can put a version of MySQL before its own, for replicas that refuse a major of two digits.
fn version(introduced: &str) -> &str {
    let own = introduced.strip_prefix("5.5.5-").filter(|own| own.contains("MariaDB"));
    own.unwrap_or(introduced)
}

/// The part of a plugin's data that a password is scrambled with.
pub(super) fn nonce(data: &[u8]) -> Result<[u8; 20], WireError> {
    let nonce = data.first_chunk::<20>().copied();
    nonce.ok_or(WireError::Protocol("the sign-in data is too short"))
}

/// How a statement that returns no rows ended, or a result set after its last row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The rows it changed, counting one that already had the value it was set to.
    pub changed: u64,
    pub warnings: u16,
    status: StatusFlags,
}

impl Outcome {
    pub(super) fn read_ok(packet: &[u8]) -> Result<Outcome, WireError> {
        let read = || {
            let mut rest = ParseBuf(packet.strip_prefix(&[0])?);
            let changed = rest.checked_eat_lenenc_int()?;
            rest.checked_eat_lenenc_int()?;
            let status = StatusFlags::from_bits_truncate(rest.checked_eat_u16_le()?);
            Some(Outcome {
                changed,
                warnings: rest.checked_eat_u16_le()?,
                status,
            })
        };
        read().ok_or(WireError::Protocol("an OK packet is malformed"))
    }

    /// The end of the columns or of the rows, `None` when `packet` is something else: a row can begin
    /// with the same byte, but is longer.
    pub(super) fn read_end(packet: &[u8]) -> Option<Outcome> {
        let [0xFE, warnings_low, warnings_high, status_low, status_high] = *packet else {
            return None;
        };
        Some(Outcome {
            changed: 0,
            warnings: u16::from_le_bytes([warnings_low, warnings_high]),
            status: StatusFlags::from_bits_truncate(u16::from_le_bytes([status_low, status_high])),
        })
    }

    pub fn in_transaction(&self) -> bool {
        self.status.contains(StatusFlags::SERVER_STATUS_IN_TRANS)
    }

    /// Whether each statement commits on its own.
    pub fn autocommits(&self) -> bool {
        self.status.contains(StatusFlags::SERVER_STATUS_AUTOCOMMIT)
    }

    pub(super) fn more_results(&self) -> bool {
        self.status.contains(StatusFlags::SERVER_MORE_RESULTS_EXISTS)
    }
}

/// The number of columns that follow.
pub(super) fn column_count(packet: &[u8]) -> Result<usize, WireError> {
    let mut rest = ParseBuf(packet);
    let count = rest.checked_eat_lenenc_int().filter(|_| rest.is_empty());
    match count {
        Some(count @ 1..=MAX_COLUMNS) => Ok(count as usize),
        _ => Err(WireError::Protocol("the number of columns is not possible")),
    }
}

/// The character set id of values that are bytes, or that no character set applies to.
pub const BINARY: u16 = 63;

/// What Quary asks of MariaDB beyond MySQL: the names of types.
pub(super) const TYPE_NAMES: MariadbCapabilities = MariadbCapabilities::MARIADB_CLIENT_EXTENDED_METADATA;

/// A column of a result set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub kind: ColumnType,
    pub flags: ColumnFlags,
    /// The id of the character set its values are sent in, [`BINARY`] for none.
    pub charset: u16,
    /// The most bytes a value takes; for `BIT` the number of bits.
    pub length: u32,
    /// What MariaDB calls the type when `kind` does not tell, such as `uuid` or `json`.
    pub type_name: Option<String>,
}

impl Column {
    /// Reads a column's description. MariaDB, once it was asked to, puts the type's name in the
    /// middle, which is cut out for the parser.
    pub(super) fn read(packet: &[u8], has_type_name: bool) -> Result<Column, WireError> {
        let malformed = || WireError::Protocol("a column's description is malformed");
        if !has_type_name {
            return Column::read_plain(packet, None).ok_or_else(malformed);
        }
        let mut rest = ParseBuf(packet);
        for _ in 0..6 {
            rest.checked_eat_lenenc_str().ok_or_else(malformed)?;
        }
        let (names, _) = packet.split_at(packet.len() - rest.len());
        let type_name = rest.checked_eat_lenenc_str().ok_or_else(malformed)?;
        Column::read_plain(&[names, rest.0].concat(), read_type_name(type_name)).ok_or_else(malformed)
    }

    fn read_plain(packet: &[u8], type_name: Option<String>) -> Option<Column> {
        let column: packets::Column = ParseBuf(packet).parse(()).ok()?;
        Some(Column {
            name: column.name_str().into_owned(),
            kind: column.column_type(),
            flags: column.flags(),
            charset: column.character_set(),
            length: column.column_length(),
            type_name,
        })
    }
}

/// The last of the names in `described`, each after a byte that says what it names and its length: a
/// type on its own, or the format of a type that has another name.
fn read_type_name(described: &[u8]) -> Option<String> {
    let mut rest = ParseBuf(described);
    let mut name = None;
    while rest.checked_eat_u8().is_some() {
        name = Some(rest.checked_eat_lenenc_str()?);
    }
    name.map(|name| String::from_utf8_lossy(name).into_owned())
}

/// A row as the server prints it.
#[derive(Debug)]
pub struct TextRow {
    packet: Vec<u8>,
    cells: Vec<Option<Range<usize>>>,
}

impl TextRow {
    pub(super) fn read(packet: Vec<u8>, columns: usize) -> Result<TextRow, WireError> {
        match read_cells(&packet, columns) {
            Some(cells) => Ok(TextRow { packet, cells }),
            None => Err(WireError::Protocol("a row does not match its columns")),
        }
    }

    /// The bytes of each value, `None` for `NULL`.
    pub fn values(&self) -> impl Iterator<Item = Option<&[u8]>> {
        self.cells
            .iter()
            .map(|cell| cell.as_ref().and_then(|range| self.packet.get(range.clone())))
    }
}

fn read_cells(packet: &[u8], columns: usize) -> Option<Vec<Option<Range<usize>>>> {
    const NULL: u8 = 0xFB;
    const INVALID: u8 = 0xFF;
    let mut rest = ParseBuf(packet);
    let mut cells = Vec::with_capacity(columns);
    for _ in 0..columns {
        match *rest.0.first()? {
            NULL => {
                rest.checked_eat_u8()?;
                cells.push(None);
            }
            INVALID => return None,
            _ => {
                let value = rest.checked_eat_lenenc_str()?;
                let end = packet.len() - rest.len();
                cells.push(Some(end - value.len()..end));
            }
        }
    }
    rest.is_empty().then_some(cells)
}
