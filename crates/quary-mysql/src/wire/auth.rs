//! Signing in. A password only leaves this Mac scrambled, or where [`Channel::hides_a_password`] says.

use mysql_common::auth::plugins::caching_sha2_password::scramble_sha256;
use mysql_common::auth::plugins::mysql_native_password::scramble_native;
use mysql_common::constants::CapabilityFlags;
use mysql_common::io::ParseBuf;
use mysql_common::packets::{AuthMoreData, AuthPlugin, AuthSwitchRequest, HandshakeResponse};
use mysql_common::proto::MySerialize;

use super::Transport;
use super::error::{ServerError, WireError};
use super::frame::{Frames, ROW_LIMIT, SHORT_LIMIT};
use super::packet::{Hello, Outcome, TYPE_NAMES, nonce};

/// The most packets a server may take to sign a user in.
const MAX_STEPS: usize = 8;
/// What a server answers to a scramble: the password is right, or it needs the password itself.
const SCRAMBLE_WAS_ENOUGH: &[u8] = &[3];
const NEEDS_THE_PASSWORD: &[u8] = &[4];

const OK: u8 = 0;
const MORE: u8 = 1;
const SWITCH: u8 = 0xFE;

/// Who can read what is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Channel {
    /// Everyone on the way. An SSH tunnel is no better: it ends before the server.
    Plain,
    /// Whoever answers, which can be someone in between: TLS without a check of the certificate.
    Unverified,
    /// Nobody outside this Mac: a server's Unix socket.
    Local,
    /// Only the server that was meant: TLS with its certificate checked.
    Verified,
}

impl Channel {
    /// Whether a password may go out as it is when a server asks for it. An unverified server gets
    /// it, as from MySQL's own client: most servers have a certificate they made themselves, and could
    /// sign nobody in otherwise.
    fn hides_a_password(self) -> bool {
        match self {
            Channel::Plain => false,
            Channel::Unverified | Channel::Local | Channel::Verified => true,
        }
    }
}

pub(super) struct Account<'a> {
    pub user: &'a str,
    pub password: &'a str,
    pub database: Option<&'a str>,
}

pub(super) fn sign_in<S: Transport>(
    frames: &mut Frames<S>,
    hello: &Hello,
    account: &Account<'_>,
    capabilities: CapabilityFlags,
    channel: Channel,
) -> Result<Outcome, WireError> {
    let given = [account.user, account.password, account.database.unwrap_or_default()];
    if given.iter().any(|text| text.contains('\0')) {
        return Err(WireError::Refused(
            "the user, password or database holds a NUL character, where the server would end it".to_owned(),
        ));
    }
    let mut plugin = match &hello.plugin {
        known @ (AuthPlugin::MysqlNativePassword | AuthPlugin::CachingSha2Password) => known.clone(),
        _ => AuthPlugin::CachingSha2Password,
    };
    let response = HandshakeResponse::new(
        Some(answer(&plugin, &hello.nonce, account.password, channel)?),
        (8, 0, 0),
        Some(account.user.as_bytes()),
        account.database.map(str::as_bytes),
        Some(plugin.clone()),
        capabilities,
        None,
        ROW_LIMIT,
    );
    let mut packet = Vec::new();
    response
        .with_mariadb_ext_capabilities(hello.mariadb.unwrap_or_default() & TYPE_NAMES)
        .serialize(&mut packet);
    frames.write(&packet)?;
    for _ in 0..MAX_STEPS {
        let packet = frames.read(SHORT_LIMIT)?;
        match packet.first() {
            Some(&OK) => return Outcome::read_ok(&packet),
            Some(&MORE) => {
                let more: AuthMoreData<'_> = ParseBuf(&packet).parse(()).map_err(|_| UNKNOWN_STEP)?;
                match more.data() {
                    SCRAMBLE_WAS_ENOUGH if plugin == AuthPlugin::CachingSha2Password => {}
                    NEEDS_THE_PASSWORD if plugin == AuthPlugin::CachingSha2Password => {
                        if !channel.hides_a_password() {
                            return Err(WireError::Refused(NEEDS_TLS.to_owned()));
                        }
                        frames.write(&in_the_clear(account.password))?;
                    }
                    _ => return Err(UNKNOWN_STEP),
                }
            }
            Some(&SWITCH) => {
                let switch: AuthSwitchRequest<'_> = ParseBuf(&packet).parse(()).map_err(|_| UNKNOWN_STEP)?;
                plugin = switch.auth_plugin().into_owned();
                frames.write(&answer(&plugin, switch.plugin_data(), account.password, channel)?)?;
            }
            _ => return Err(ServerError::read(&packet).map_or(UNKNOWN_STEP, WireError::Server)),
        }
    }
    Err(WireError::Protocol("signing in does not end"))
}

const UNKNOWN_STEP: WireError = WireError::Protocol("a step of signing in is unknown");

const NEEDS_TLS: &str = "the server wants the password itself, and others could read it on this connection; set \
    ssl-mode to VERIFY_IDENTITY, or to VERIFY_CA with the server's CA in ssl-ca. With REQUIRED the connection is \
    encrypted, but the server is not verified. Without TLS the server also asks for this when the password is wrong";
const SHA256_NEEDS_TLS: &str = "the server wants the password itself (sha256_password), and others could read it on \
    this connection; set ssl-mode to VERIFY_IDENTITY, or to VERIFY_CA with the server's CA in ssl-ca. With REQUIRED \
    the connection is encrypted, but the server is not verified. MySQL also asks for this when it does not know the \
    user";
const CLEAR_NEEDS_A_CHECK: &str = "the server wants the password in the clear (mysql_clear_password), which Quary \
    sends only to a server whose certificate it checked; set ssl-mode to VERIFY_IDENTITY, or to VERIFY_CA with the \
    server's CA in ssl-ca";

/// What a plugin is sent first.
pub(super) fn answer(
    plugin: &AuthPlugin<'_>,
    data: &[u8],
    password: &str,
    channel: Channel,
) -> Result<Vec<u8>, WireError> {
    let refused = |why: &str| Err(WireError::Refused(why.to_owned()));
    match plugin {
        AuthPlugin::MysqlNativePassword => {
            let scrambled = scramble_native(&nonce(data)?, password.as_bytes());
            Ok(scrambled.map(Vec::from).unwrap_or_default())
        }
        AuthPlugin::CachingSha2Password => {
            let scrambled = scramble_sha256(&nonce(data)?, password.as_bytes());
            Ok(scrambled.map(Vec::from).unwrap_or_default())
        }
        AuthPlugin::Sha256Password if password.is_empty() || channel.hides_a_password() => Ok(in_the_clear(password)),
        AuthPlugin::Sha256Password => refused(SHA256_NEEDS_TLS),
        AuthPlugin::MysqlClearPassword if channel == Channel::Verified => Ok(in_the_clear(password)),
        AuthPlugin::MysqlClearPassword => refused(CLEAR_NEEDS_A_CHECK),
        other => {
            let name = String::from_utf8_lossy(other.as_bytes());
            let shown: String = name.chars().filter(char::is_ascii_graphic).take(64).collect();
            Err(WireError::Refused(format!(
                "the server signs this user in with {shown}, which Quary does not support; use an account with \
                 caching_sha2_password or mysql_native_password"
            )))
        }
    }
}

fn in_the_clear(password: &str) -> Vec<u8> {
    [password.as_bytes(), &[0]].concat()
}
