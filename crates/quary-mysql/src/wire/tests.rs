//! The client against bytes recorded from MySQL 8.4 and MariaDB 11.8, and against ones no server
//! should send. The account they are of was made for the recording.

use std::cell::{Cell, RefCell};
use std::io::{Cursor, Read, Write};
use std::rc::Rc;

use mysql_common::packets::AuthPlugin;

use super::*;

pub(super) const MYSQL_HELLO: &str = "4a0000000a382e342e3133001800000033147b6572407a7100ffffff0200ffdf1500000000000000000000\
                           0b20312c4a551d770f0e1a360063616368696e675f736861325f70617373776f726400";
const MARIADB_HELLO: &str = "5b0000000a31312e382e31302d4d6172696144422d756275323430340011000000752f277437537c36\
                             00feff2d0200ff81150000000000003d00000039572e7b452424294046216c006d7973716c5f6e6174\
                             6976655f70617373776f726400";
const MYSQL_SCRAMBLE: &str = "491951eb7a7ce5eee7566f53d7efd380e684c62af1a845f30aafe20ffc2beefe";
const MARIADB_SCRAMBLE: &str = "d81b904d004fdf9ca16fccddb3f5632f48f4d7e5";

const FAST_PATH_WORKED: &str = "020000020103";
pub(super) const FULL_SIGN_IN: &str = "020000020104";
const MYSQL_SIGNED_IN: &str = "0700000300000002000000";
const MARIADB_SIGNED_IN: &str = "0700000200000002000000";

const MYSQL_VALUES: &str = "01000001041700000203646566000000016e000c3f001400000008a100000000170000030364656600\
                            00000174000cff0004000000fd01001f00001700000403646566000000017a000c3f00000000000680\
                            0000000017000005036465660000000162000c3f0002000000fda10000000005000006fe000002001c\
                            00000714313834343637343430373337303935353136313502c3a9fb0200ff05000008fe00000200";
const MARIADB_VALUES: &str = "01000001041800000203646566000000016e00000c3f001400000008a100000000180000030364656600\
                              0000017400000ce00004000000fd01002700001800000403646566000000017a00000c3f000000000006\
                              80000000001800000503646566000000016200000c3f0002000000fda10000000005000006fe00000200\
                              1c00000714313834343637343430373337303935353136313502c3a9fb0200ff05000008fe00000200";
const MYSQL_CALL: &str = "010000010117000002036465660000000161000c3f000200000008810000000005000003fe00000a00020000\
                          04013105000005fe00000a00010000060117000007036465660000000162000cff0004000000fd01001f0000\
                          05000008fe00000a000200000901780500000afe00000a000700000b00000002000000";
const MARIADB_CALL: &str = "01000001011800000203646566000000016100000c3f000100000003810000000005000003fe00000a000200\
                            0004013105000005fe00000a0001000006011800000703646566000000016200000ce00004000000fd010027\
                            000005000008fe00000a000200000901780500000afe00000a000700000b00000002000000";
const MARIADB_UUID: &str = "01000001011e00000203646566000000017500060004757569640ce00090000000fe210000000005000003fe\
                            00000200250000042431323365343536372d653839622d313264332d613435362d3432363635353434303030\
                            3005000005fe00000200";
const UNKNOWN_COLUMN: &str = "2e000001ff1e04233432533232556e6b6e6f776e20636f6c756d6e20276e6f70652720696e20276669656c\
                              64206c69737427";
const BEGUN: &str = "0700000100000003000000";
const ROLLED_BACK: &str = "0700000100000002000000";

pub(super) fn bytes(hex: &str) -> Vec<u8> {
    let digits: Vec<u32> = hex.chars().map(|digit| digit.to_digit(16).unwrap()).collect();
    digits.chunks(2).map(|pair| (pair[0] * 16 + pair[1]) as u8).collect()
}

fn frame(number: u8, packet: &[u8]) -> Vec<u8> {
    let length = (packet.len() as u32).to_le_bytes();
    [&length[..3], &[number], packet].concat()
}

#[derive(Default)]
struct Seen {
    sent: RefCell<Vec<u8>>,
    hung_up: Cell<bool>,
}

impl Seen {
    fn has_sent(&self, wanted: &[u8]) -> bool {
        self.sent.borrow().windows(wanted.len()).any(|part| part == wanted)
    }
}

/// A server that says what it was given, whatever it is asked.
struct Recorded {
    says: Cursor<Vec<u8>>,
    seen: Rc<Seen>,
}

impl Read for Recorded {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.says.read(buf)
    }
}

impl Write for Recorded {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.seen.sent.borrow_mut().extend(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Transport for Recorded {
    fn hang_up(&self) {
        self.seen.hung_up.set(true);
    }

    fn set_deadline(&self, _deadline: Option<Instant>) -> io::Result<()> {
        Ok(())
    }
}

fn frames(says: Vec<u8>) -> (Frames<Recorded>, Rc<Seen>) {
    let seen = Rc::new(Seen::default());
    let stream = Recorded {
        says: Cursor::new(says),
        seen: seen.clone(),
    };
    (Frames::new(stream), seen)
}

fn sign_in(says: Vec<u8>, channel: Channel) -> (Result<Connection<Recorded>, WireError>, Rc<Seen>) {
    let (mut frames, seen) = frames(says);
    let mut work = || -> Result<(Hello, Outcome), WireError> {
        let hello = Hello::read(&frames.read(SHORT_LIMIT)?)?;
        let account = Account {
            user: "quary",
            password: "quary",
            database: Some("shop"),
        };
        let capabilities = WANTED & hello.capabilities;
        let signed_in = auth::sign_in(&mut frames, &hello, &account, capabilities, channel)?;
        Ok((hello, signed_in))
    };
    let answer = work();
    (
        answer.map(|(hello, last)| Connection::signed_in(frames, hello, last)),
        seen,
    )
}

/// A signed in connection to which the server then answers `says`, and what it was sent since.
fn mysql(says: &str) -> (Connection<Recorded>, Rc<Seen>) {
    connected([MYSQL_HELLO, FAST_PATH_WORKED, MYSQL_SIGNED_IN, says].concat())
}

fn mariadb(says: &str) -> (Connection<Recorded>, Rc<Seen>) {
    connected([MARIADB_HELLO, MARIADB_SIGNED_IN, says].concat())
}

fn connected(says: String) -> (Connection<Recorded>, Rc<Seen>) {
    let (connection, seen) = sign_in(bytes(&says), Channel::Plain);
    seen.sent.borrow_mut().clear();
    (connection.unwrap(), seen)
}

pub(super) fn error<T>(answer: Result<T, WireError>) -> WireError {
    match answer {
        Ok(_) => panic!("it went well"),
        Err(err) => err,
    }
}

fn columns(reply: Reply) -> Vec<Column> {
    match reply {
        Reply::Rows(columns) => columns,
        Reply::Done(outcome) => panic!("no rows: {outcome:?}"),
    }
}

fn values(row: &TextRow) -> Vec<Option<Vec<u8>>> {
    row.values().map(|value| value.map(<[u8]>::to_vec)).collect()
}

#[test]
fn both_servers_introduce_themselves() {
    let hello = Hello::read(&bytes(MYSQL_HELLO)[4..]).unwrap();
    assert_eq!(hello.version, "8.4.13");
    assert!(hello.mariadb.is_none());
    assert_eq!(hello.nonce.to_vec(), bytes("33147b6572407a710b20312c4a551d770f0e1a36"));
    let hello = Hello::read(&bytes(MARIADB_HELLO)[4..]).unwrap();
    assert_eq!(hello.version, "11.8.10-MariaDB-ubu2404");
    assert!(hello.mariadb.is_some_and(|offered| offered.contains(TYPE_NAMES)));
    assert_eq!(hello.nonce.to_vec(), bytes("752f277437537c3639572e7b452424294046216c"));
}

#[test]
fn a_greeting_that_is_cut_or_changed_never_panics() {
    for (hello, plugin) in [
        (MYSQL_HELLO, "caching_sha2_password"),
        (MARIADB_HELLO, "mysql_native_password"),
    ] {
        let whole = bytes(hello)[4..].to_vec();
        for length in 0..whole.len() {
            let read = Hello::read(&whole[..length]);
            assert!(length >= whole.len() - plugin.len() - 1 || read.is_err(), "{length}");
        }
        for at in 0..whole.len() {
            for byte in 0..=u8::MAX {
                let mut changed = whole.clone();
                changed[at] = byte;
                let _ = Hello::read(&changed);
            }
        }
    }
}

#[test]
fn a_server_can_refuse_before_it_introduces_itself() {
    let packet = [&[0xFF, 0x10, 0x04][..], b"Too many connections"].concat();
    let refused = error(Hello::read(&packet));
    assert_eq!(refused.to_string(), "Too many connections");
    let other = error(Hello::read(b"SSH-2.0-OpenSSH"));
    assert!(matches!(other, WireError::Protocol(_)));
}

#[test]
fn a_password_that_the_server_remembers_is_only_sent_scrambled() {
    let says = [MYSQL_HELLO, FAST_PATH_WORKED, MYSQL_SIGNED_IN].concat();
    let (connection, seen) = sign_in(bytes(&says), Channel::Plain);
    let connection = connection.unwrap();
    assert_eq!(connection.version(), "8.4.13");
    assert!(!connection.is_mariadb());
    assert!(connection.last().autocommits() && !connection.last().in_transaction());
    let scrambled = [
        &[32][..],
        bytes(MYSQL_SCRAMBLE).as_slice(),
        b"shop\0caching_sha2_password\0",
    ]
    .concat();
    assert!(seen.has_sent(&[&b"quary\0"[..], &scrambled].concat()));
    let answered = frame(1, &[]).len() + 4 + 4 + 1 + 23 + 6 + scrambled.len();
    assert_eq!(seen.sent.borrow().len(), answered);
}

#[test]
fn mariadb_gets_a_native_scramble_and_is_asked_for_type_names() {
    let says = [MARIADB_HELLO, MARIADB_SIGNED_IN].concat();
    let (connection, seen) = sign_in(bytes(&says), Channel::Plain);
    assert!(connection.unwrap().is_mariadb());
    assert!(seen.has_sent(&[&[20][..], bytes(MARIADB_SCRAMBLE).as_slice(), b"shop\0"].concat()));
    assert_eq!(seen.sent.borrow()[32..36], [8, 0, 0, 0]);
}

#[test]
fn what_quary_never_offers_is_not_in_what_it_announces() {
    let says = [MYSQL_HELLO, FAST_PATH_WORKED, MYSQL_SIGNED_IN].concat();
    let (_connection, seen) = sign_in(bytes(&says), Channel::Plain);
    let sent = seen.sent.borrow();
    let announced = CapabilityFlags::from_bits_truncate(u32::from_le_bytes([sent[4], sent[5], sent[6], sent[7]]));
    let never = CapabilityFlags::CLIENT_LOCAL_FILES
        | CapabilityFlags::CLIENT_MULTI_STATEMENTS
        | CapabilityFlags::CLIENT_COMPRESS
        | CapabilityFlags::CLIENT_DEPRECATE_EOF
        | CapabilityFlags::CLIENT_CONNECT_ATTRS
        | CapabilityFlags::CLIENT_SSL;
    assert!(!announced.intersects(never), "{announced:?}");
    assert!(announced.contains(CapabilityFlags::CLIENT_FOUND_ROWS | CapabilityFlags::CLIENT_MULTI_RESULTS));
}

#[test]
fn a_password_is_only_sent_itself_where_nobody_can_listen() {
    let says = [MYSQL_HELLO, FULL_SIGN_IN, "0700000400000002000000"].concat();
    let (refused, seen) = sign_in(bytes(&says), Channel::Plain);
    let refused = error(refused);
    assert!(matches!(refused, WireError::Refused(_)));
    assert!(refused.to_string().contains("ssl-mode"), "{refused}");
    assert!(!seen.sent.borrow().ends_with(b"quary\0"));
    for channel in [Channel::Unverified, Channel::Local, Channel::Verified] {
        let (connection, seen) = sign_in(bytes(&says), channel);
        drop(connection.unwrap());
        assert!(seen.has_sent(&frame(3, b"quary\0")), "{channel:?}");
    }
}

/// The server asks for `plugin` after the first answer, then signs in.
fn switched_to(plugin: &str, channel: Channel) -> (Result<Connection<Recorded>, WireError>, Rc<Seen>) {
    let switch = [&[0xFE][..], plugin.as_bytes(), &[0], &[b'n'; 20], &[0]].concat();
    let says = [
        bytes(MYSQL_HELLO),
        frame(2, &switch),
        frame(4, &bytes("00000002000000")),
    ];
    sign_in(says.concat(), channel)
}

#[test]
fn a_switch_to_another_plugin_keeps_the_same_rules() {
    let (connection, seen) = switched_to("mysql_native_password", Channel::Plain);
    drop(connection.unwrap());
    assert!(!seen.has_sent(&frame(3, b"quary\0")));
    for (plugin, channel, is_sent) in [
        ("sha256_password", Channel::Plain, false),
        ("sha256_password", Channel::Unverified, true),
        ("mysql_clear_password", Channel::Plain, false),
        ("mysql_clear_password", Channel::Unverified, false),
        ("mysql_clear_password", Channel::Local, false),
        ("mysql_clear_password", Channel::Verified, true),
    ] {
        let (answer, seen) = switched_to(plugin, channel);
        assert_eq!(answer.is_ok(), is_sent, "{plugin} {channel:?}");
        drop(answer);
        assert_eq!(seen.has_sent(&frame(3, b"quary\0")), is_sent, "{plugin} {channel:?}");
    }
    let (refused, _) = switched_to("client_ed25519", Channel::Verified);
    let refused = error(refused).to_string();
    assert!(refused.contains("client_ed25519"), "{refused}");
}

#[test]
fn signing_in_ends_whatever_the_server_does() {
    let mut endless = bytes(MYSQL_HELLO);
    for number in 2..100 {
        endless.extend(frame(number, &[1, 3]));
    }
    let (answer, _) = sign_in(endless, Channel::Plain);
    assert!(matches!(error(answer), WireError::Protocol(_)));
    for step in [&[][..], &[1], &[1, 9], &[0xFE], &[0xFE, b'x'], &[7], &[0, 0]] {
        let says = [bytes(MYSQL_HELLO), frame(2, step)].concat();
        assert!(sign_in(says, Channel::Verified).0.is_err(), "{step:?}");
    }
    let denied = [&[0xFF, 0x15, 0x04][..], b"#28000Access denied"].concat();
    let says = [bytes(MYSQL_HELLO), frame(2, &denied)].concat();
    let WireError::Server(denied) = error(sign_in(says, Channel::Plain).0) else {
        panic!("the server refused");
    };
    assert_eq!((denied.code, denied.sqlstate.as_deref()), (1045, Some("28000")));
    assert_eq!(denied.message, "Access denied");
}

#[test]
fn values_arrive_as_the_server_sent_them() {
    for (mut connection, charset) in [(mysql(MYSQL_VALUES).0, 255), (mariadb(MARIADB_VALUES).0, 224)] {
        let columns = columns(connection.query("SELECT 1").unwrap());
        let names: Vec<&str> = columns.iter().map(|column| column.name.as_str()).collect();
        assert_eq!(names, ["n", "t", "z", "b"]);
        assert_eq!(columns[0].kind, ColumnType::MYSQL_TYPE_LONGLONG);
        assert!(columns[0].flags.contains(ColumnFlags::UNSIGNED_FLAG));
        assert_eq!((columns[1].charset, columns[3].charset), (charset, BINARY));
        let row = connection.next_row().unwrap().unwrap();
        let expected = [
            Some(&b"18446744073709551615"[..]),
            Some("é".as_bytes()),
            None,
            Some(&[0, 255][..]),
        ];
        assert_eq!(values(&row), expected.map(|value| value.map(<[u8]>::to_vec)));
        assert!(connection.next_row().unwrap().is_none());
        assert!(connection.next_row().unwrap().is_none());
        assert!(connection.next_result().unwrap().is_none());
    }
}

#[test]
fn mariadb_names_a_type_that_its_number_does_not() {
    let (mut connection, _) = mariadb(MARIADB_UUID);
    let columns = columns(connection.query("SELECT 1").unwrap());
    assert_eq!(columns[0].type_name.as_deref(), Some("uuid"));
    assert_eq!((columns[0].name.as_str(), columns[0].length), ("u", 144));
}

#[test]
fn a_call_answers_with_each_of_its_results() {
    for (mut connection, _) in [mysql(MYSQL_CALL), mariadb(MARIADB_CALL)] {
        assert_eq!(columns(connection.query("CALL two()").unwrap())[0].name, "a");
        let second = connection.next_result().unwrap().unwrap();
        assert_eq!(columns(second)[0].name, "b");
        let row = connection.next_row().unwrap().unwrap();
        assert_eq!(values(&row), [Some(b"x".to_vec())]);
        let last = connection.next_result().unwrap().unwrap();
        assert!(matches!(last, Reply::Done(_)));
        assert!(connection.next_result().unwrap().is_none());
    }
}

#[test]
fn a_statement_waits_for_the_results_of_the_one_before() {
    let (mut connection, seen) = mysql(MYSQL_CALL);
    connection.query("CALL two()").unwrap();
    let sent = seen.sent.borrow().len();
    assert!(matches!(error(connection.query("SELECT 1")), WireError::Refused(_)));
    assert!(matches!(error(connection.ping()), WireError::Refused(_)));
    assert_eq!(seen.sent.borrow().len(), sent);
    connection.next_row().unwrap().unwrap();
}

#[test]
fn an_error_leaves_the_connection_usable() {
    let (mut connection, seen) = mysql(&[UNKNOWN_COLUMN, BEGUN, ROLLED_BACK].concat());
    let WireError::Server(unknown) = error(connection.query("SELECT nope")) else {
        panic!("the server refused");
    };
    assert_eq!((unknown.code, unknown.sqlstate.as_deref()), (1054, Some("42S22")));
    assert!(!connection.is_closed() && !seen.hung_up.get());
    assert!(matches!(connection.query("BEGIN").unwrap(), Reply::Done(outcome) if outcome.in_transaction()));
    assert!(!connection.ping().unwrap().in_transaction());
    assert!(!connection.last().in_transaction());
}

#[test]
fn a_server_that_wants_a_file_gets_nothing() {
    let wants = frame(1, &[&[0xFB][..], b"/etc/passwd"].concat());
    let says = [bytes(&[MYSQL_HELLO, FAST_PATH_WORKED, MYSQL_SIGNED_IN].concat()), wants];
    let (connection, seen) = sign_in(says.concat(), Channel::Plain);
    let mut connection = connection.unwrap();
    seen.sent.borrow_mut().clear();
    assert!(error(connection.query("SELECT 1")).is_fatal());
    assert!(connection.is_closed() && seen.hung_up.get());
    assert_eq!(*seen.sent.borrow(), frame(0, b"\x03SELECT 1"));
    assert!(error(connection.query("SELECT 1")).is_fatal());
}

#[test]
fn an_answer_that_is_cut_ends_the_connection() {
    for (login, answer) in [
        ([MYSQL_HELLO, FAST_PATH_WORKED, MYSQL_SIGNED_IN].concat(), MYSQL_VALUES),
        ([MARIADB_HELLO, MARIADB_SIGNED_IN].concat(), MARIADB_VALUES),
    ] {
        let whole = bytes(answer);
        for length in 0..whole.len() {
            let says = [bytes(&login).as_slice(), &whole[..length]].concat();
            let mut connection = sign_in(says, Channel::Plain).0.unwrap();
            let read = connection.query("SELECT 1").and_then(|_| {
                while connection.next_row()?.is_some() {}
                Ok(())
            });
            assert!(error(read).is_fatal(), "{length}");
            assert!(connection.is_closed(), "{length}");
        }
    }
}

#[test]
fn an_answer_with_a_wrong_byte_never_panics() {
    let login = bytes(&[MARIADB_HELLO, MARIADB_SIGNED_IN].concat());
    for answer in [MARIADB_UUID, MARIADB_CALL] {
        let whole = bytes(answer);
        for at in 0..whole.len() {
            for byte in 0..=u8::MAX {
                let mut changed = whole.clone();
                changed[at] = byte;
                let says = [login.as_slice(), &changed].concat();
                let mut connection = sign_in(says, Channel::Plain).0.unwrap();
                let mut answer = connection.query("SELECT 1").map(Some);
                while let Ok(Some(_)) = answer {
                    answer = connection.next_result();
                }
            }
        }
    }
}

#[test]
fn a_row_has_a_value_for_each_column_and_nothing_more() {
    assert!(TextRow::read(vec![1, b'a', 0xFB], 2).is_ok());
    assert!(TextRow::read(vec![1, b'a', 0xFB], 1).is_err());
    assert!(TextRow::read(vec![1, b'a', 0xFB], 3).is_err());
    assert!(TextRow::read(vec![2, b'a'], 1).is_err());
    assert!(TextRow::read(vec![0xFF, b'a'], 1).is_err());
    assert!(TextRow::read(vec![0xFE, 255, 255, 255, 255, 255, 255, 255, 255, 1], 1).is_err());
}

#[test]
fn an_impossible_number_of_columns_is_refused() {
    assert_eq!(packet::column_count(&[0xFC, 0xFF, 0xFF]).unwrap(), 65_535);
    for count in [
        &[0][..],
        &[0xFD, 0x00, 0x00, 0x01],
        &[0xFE, 255, 255, 255, 255, 255, 255, 255, 255],
        &[1, 1],
        &[],
    ] {
        assert!(packet::column_count(count).is_err(), "{count:?}");
    }
}

#[test]
fn a_statement_with_a_nul_is_not_sent() {
    let (mut connection, seen) = mysql(BEGUN);
    assert!(matches!(
        error(connection.query("SELECT 1\0; DROP")),
        WireError::Refused(_)
    ));
    assert!(seen.sent.borrow().is_empty());
    assert!(!connection.is_closed());
}

#[test]
fn a_large_packet_comes_in_parts() {
    const FULL: usize = 0xFF_FFFF;
    for extra in [0, 5] {
        let packet = vec![b'x'; FULL + extra];
        let (mut out, seen) = frames(Vec::new());
        out.write(&packet).unwrap();
        let sent = seen.sent.borrow().clone();
        assert_eq!(sent.len(), packet.len() + 8);
        assert_eq!(sent[..4], [255, 255, 255, 0]);
        assert_eq!(sent[FULL + 4..FULL + 8], [extra as u8, 0, 0, 1]);
        let (mut back, _) = frames(sent.clone());
        assert!(back.read(ROW_LIMIT as usize).unwrap() == packet);
        let (mut small, _) = frames(sent);
        assert!(matches!(error(small.read(FULL - 1)), WireError::Protocol(_)));
    }
}

#[test]
fn a_claimed_length_reserves_nothing() {
    let (mut claims, _) = frames(vec![255, 255, 255, 0, 1, 2, 3]);
    let mut packet = Vec::new();
    let read = claims.read_into(&mut packet, ROW_LIMIT as usize);
    assert!(matches!(error(read), WireError::Io(_)));
    assert_eq!(packet, [1, 2, 3]);
    assert!(packet.capacity() < 100_000, "{} bytes", packet.capacity());
    let (mut claims, _) = frames(vec![255, 255, 255, 0, 1, 2, 3]);
    assert!(matches!(error(claims.read(SHORT_LIMIT)), WireError::Protocol(_)));
}

#[test]
fn a_server_that_ends_the_connection_says_why() {
    let why = [&[0xFF, 0xC7, 0x04][..], b"#08S01Idle for too long"].concat();
    let (mut late, _) = frames(frame(7, &why));
    let WireError::Ended(why) = error(late.read(SHORT_LIMIT)) else {
        panic!("the server ended it");
    };
    assert_eq!((why.code, why.message.as_str()), (1223, "Idle for too long"));
    let (mut late, _) = frames(frame(7, &[0, 0, 0, 2, 0, 0, 0]));
    assert!(matches!(error(late.read(SHORT_LIMIT)), WireError::Protocol(_)));
}

#[test]
fn bytes_sent_ahead_of_tls_are_refused() {
    let (mut early, _) = frames([frame(0, b"hello"), frame(1, b"injected")].concat());
    early.read(SHORT_LIMIT).unwrap();
    assert!(matches!(error(early.over(Ok)), WireError::Protocol(_)));
    let (mut quiet, _) = frames(frame(0, b"hello"));
    quiet.read(SHORT_LIMIT).unwrap();
    assert!(quiet.over(Ok).is_ok());
}

#[test]
fn a_connection_says_goodbye_unless_a_statement_runs() {
    let (connection, seen) = mysql("");
    drop(connection);
    assert_eq!(*seen.sent.borrow(), frame(0, &[1]));
    assert!(seen.hung_up.get());
    let (mut connection, seen) = mysql(MYSQL_CALL);
    connection.query("CALL two()").unwrap();
    let sent = seen.sent.borrow().len();
    drop(connection);
    assert_eq!(seen.sent.borrow().len(), sent);
    assert!(seen.hung_up.get());
}

#[test]
fn a_version_mariadb_hides_behind_an_older_one_is_found() {
    for (introduced, version) in [
        ("5.5.5-10.6.12-MariaDB", "10.6.12-MariaDB"),
        ("5.5.5-log00", "5.5.5-log00"),
    ] {
        let hello = bytes(MYSQL_HELLO)[4..].to_vec();
        let (protocol, rest) = hello.split_at(1);
        let after = &rest[b"8.4.13".len()..];
        let hello = Hello::read(&[protocol, introduced.as_bytes(), after].concat()).unwrap();
        assert_eq!(hello.version, version);
    }
}

#[test]
fn a_password_that_is_empty_hides_nothing() {
    for (password, is_answered) in [("", true), ("secret", false)] {
        let sent = auth::answer(&AuthPlugin::Sha256Password, &[], password, Channel::Plain);
        assert_eq!(sent.is_ok(), is_answered, "{password:?}");
    }
}

#[test]
fn the_text_of_an_error_is_short_and_safe_to_show() {
    let text = format!("line one\nline\u{1b}[2J \u{202e}two\0{}", "x".repeat(100_000));
    let long = ServerError::read(&[&[0xFF, 1, 0][..], b"#HY\x1b00", text.as_bytes()].concat()).unwrap();
    assert!(
        long.message.starts_with("line one\nline[2J twox"),
        "{:?}",
        &long.message[..40]
    );
    assert!(long.message.len() <= 4096);
    assert_eq!(long.sqlstate, None);
}

/// A column's description with a name of `length` bytes.
fn described(length: u16) -> Vec<u8> {
    let letters = vec![b'n'; length.into()];
    let name = [&[0xFC][..], &length.to_le_bytes(), letters.as_slice()].concat();
    let kind: [u8; 13] = [0x0C, 0x3F, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0];
    [&b"\x03def\0\0\0"[..], name.as_slice(), &[0], &kind].concat()
}

#[test]
fn columns_take_a_limited_amount_of_memory() {
    let answer = |count: u16, length: u16| {
        let login = bytes(&[MYSQL_HELLO, FAST_PATH_WORKED, MYSQL_SIGNED_IN].concat());
        let count_packet = [&[0xFC][..], &count.to_le_bytes()].concat();
        let mut says = [login, frame(1, &count_packet)].concat();
        for number in 0..count {
            says.extend(frame((number + 2) as u8, &described(length)));
        }
        says.extend(frame((count + 2) as u8, &[0xFE, 0, 0, 2, 0]));
        sign_in(says, Channel::Plain).0.unwrap().query("SELECT 1").map(drop)
    };
    assert!(answer(2, 300).is_ok());
    assert!(answer(300, 1_000).is_ok());
    assert!(matches!(error(answer(1, u16::MAX)), WireError::Protocol(why) if why.contains("packet")));
    assert!(matches!(error(answer(300, 60_000)), WireError::Protocol(why) if why.contains("columns")));
}

#[test]
fn a_connection_asks_which_one_it_is() {
    let (mut connection, seen) = mysql(MYSQL_VALUES);
    assert_eq!(connection.ask_id().unwrap(), u64::MAX);
    assert_eq!(*seen.sent.borrow(), frame(0, b"\x03SELECT CONNECTION_ID()"));
    assert!(matches!(error(mysql(BEGUN).0.ask_id()), WireError::Protocol(_)));
}
