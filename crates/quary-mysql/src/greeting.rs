//! What a session settles and learns when it connects: the character set, whether the server is one Quary
//! can read, which server it is, and the settings that change what a script means.

use std::time::Instant;

use quary_core::split::Syntax;

use crate::ask::{rows, scalar, tell};
use crate::cancel::server_name;
use crate::wire::{Connection, Endpoint, Options, WireError};

/// Asked for after signing in, since a server can be told to pay no heed to what a client announces.
pub(crate) const SPEAK_UTF8: &str = "SET NAMES utf8mb4";
const SETTINGS: &str = "SELECT @@sql_mode, @@character_set_client, @@character_set_results";

/// Asked of the server itself, since a proxy in front of it introduces itself with a version of its own.
const VERSION: &str = "SELECT VERSION()";

/// The first versions whose `information_schema` has everything a table's structure is read from.
const OLDEST_MYSQL: [u32; 3] = [8, 0, 16];
const OLDEST_MARIADB: [u32; 3] = [10, 5, 0];

const CHARSET_NOTICE: &str = "This session no longer uses utf8mb4, so text can be shown or saved wrong. \
    SET NAMES utf8mb4 takes it back.";

/// The session's settings that say how its server reads a statement and writes a text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    has_plain_backslashes: bool,
    has_ansi_quotes: bool,
    speaks_otherwise: bool,
}

impl Settings {
    pub fn read(mode: &str, client: &str, results: &str) -> Settings {
        let has = |name: &str| mode.split(',').any(|mode| mode == name);
        Settings {
            has_plain_backslashes: has("NO_BACKSLASH_ESCAPES"),
            has_ansi_quotes: has("ANSI_QUOTES"),
            speaks_otherwise: [client, results].iter().any(|set| !set.starts_with("utf8")),
        }
    }

    /// Whether the session reads a backslash in a text as it is.
    pub fn has_plain_backslashes(self) -> bool {
        self.has_plain_backslashes
    }

    /// `known` with how the session reads quotes and backslashes.
    pub fn syntax(self, known: Syntax) -> Syntax {
        Syntax {
            backslash_escapes: !self.has_plain_backslashes,
            ansi_quotes: self.has_ansi_quotes,
            ..known
        }
    }

    /// What to say of settings that were `before` and are these now.
    pub fn notice_since(self, before: Settings) -> Option<&'static str> {
        (self.speaks_otherwise && !before.speaks_otherwise).then_some(CHARSET_NOTICE)
    }
}

/// What a new connection learned of its server.
pub(crate) struct Greeted {
    pub connection: Connection,
    pub server: Option<String>,
    pub settings: Settings,
}

/// Prepares a new connection for the session, by the same `deadline` as signing in: until it is over, what
/// ends the attempt to connect ends this too.
pub(crate) fn greet(mut connection: Connection, deadline: Instant) -> Result<Greeted, WireError> {
    connection.set_deadline(Some(deadline))?;
    tell(&mut connection, SPEAK_UTF8)?;
    let version = scalar(&mut connection, VERSION)?.unwrap_or_default();
    if let Some(why) = refused(&version, connection.is_mariadb()) {
        return Err(WireError::Refused(why));
    }
    let server = server_name(&mut connection)?;
    let settings = settings(&mut connection)?;
    connection.set_deadline(None)?;
    Ok(Greeted {
        connection,
        server,
        settings,
    })
}

/// Why a server of `version` is refused. One whose version cannot be read is taken for new enough. TiDB
/// calls itself an old MySQL whatever its own version is.
fn refused(version: &str, is_mariadb: bool) -> Option<String> {
    if version.contains("TiDB") {
        return Some(format!("the server is TiDB ({version}), which Quary does not support"));
    }
    let (name, oldest) = if is_mariadb || version.contains("MariaDB") {
        ("MariaDB", OLDEST_MARIADB)
    } else {
        ("MySQL", OLDEST_MYSQL)
    };
    let numbers = version.split(|c: char| !c.is_ascii_digit()).map(str::parse::<u32>);
    let numbers: Vec<u32> = numbers.map_while(Result::ok).take(oldest.len()).collect();
    let is_older = numbers.as_slice() < &oldest[..numbers.len()];
    is_older.then(|| {
        let [major, minor, patch] = oldest;
        format!("the server is {name} {version}, and Quary needs {name} {major}.{minor}.{patch} or newer")
    })
}

/// The server's version, and that the connection has no TLS when it was wanted. A server's own socket
/// needs none.
pub(crate) fn described_version(version: String, options: &Options, is_encrypted: bool) -> String {
    let lacks_tls = options.tls.is_some() && !is_encrypted && !matches!(options.endpoint, Endpoint::Unix(_));
    if lacks_tls {
        format!("{version}, without TLS")
    } else {
        version
    }
}

pub(crate) fn settings(connection: &mut Connection) -> Result<Settings, WireError> {
    let answer = rows(connection, SETTINGS)?;
    let field = |index: usize| {
        answer
            .first()
            .and_then(|row| row.get(index)?.as_deref())
            .unwrap_or_default()
    };
    Ok(Settings::read(field(0), field(1), field(2)))
}

#[cfg(test)]
mod tests {
    use quary_core::driver::ConnectionTarget;
    use quary_core::split::Flavor;

    use super::*;
    use crate::target;

    #[test]
    fn the_mode_says_what_a_quote_and_a_backslash_mean() {
        let read = |mode| {
            let syntax = Settings::read(mode, "utf8mb4", "utf8mb4").syntax(Flavor::MySql.into());
            (syntax.backslash_escapes, syntax.ansi_quotes)
        };
        assert_eq!(read("ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES"), (true, false));
        assert_eq!(read("NO_BACKSLASH_ESCAPES"), (false, false));
        assert_eq!(read("STRICT_TRANS_TABLES,ANSI_QUOTES"), (true, true));
        assert_eq!(read("ANSI_QUOTES,NO_BACKSLASH_ESCAPES"), (false, true));
        assert_eq!(Settings::default().syntax(Flavor::MySql.into()), Flavor::MySql.into());
    }

    #[test]
    fn a_character_set_that_loses_text_is_told_of() {
        for (client, results) in [("latin1", "utf8mb4"), ("utf8mb4", "")] {
            let settings = Settings::read("", client, results);
            assert_eq!(settings.notice_since(Settings::default()), Some(CHARSET_NOTICE));
            assert_eq!(settings.notice_since(settings), None, "it is said once");
        }
        assert_eq!(Settings::read("", "utf8mb3", "utf8mb3"), Settings::default());
    }

    #[test]
    fn a_server_older_than_what_quary_reads_is_refused() {
        for (version, is_mariadb) in [
            ("5.7.44-log", false),
            ("8.0.15", false),
            ("10.4.34-MariaDB-log", true),
            ("5.5.68-MariaDB", true),
            ("10.1.48-MariaDB", false),
        ] {
            let why = refused(version, is_mariadb).unwrap_or_default();
            assert!(why.contains(version) && why.contains("or newer"), "{version}: {why:?}");
        }
        let why = refused("8.0.11-TiDB-v8.5.1", false).unwrap_or_default();
        assert!(why.contains("TiDB") && !why.contains("or newer"), "{why}");
        for (version, is_mariadb) in [
            ("8.0.16", false),
            ("8.4.13", false),
            ("9.0", false),
            ("8.0.mysql_aurora.3.04.0", false),
            ("", false),
            ("10.5.0-MariaDB", true),
            ("11.8.10-MariaDB-ubu2404", true),
        ] {
            assert_eq!(refused(version, is_mariadb), None, "{version}");
        }
    }

    #[test]
    fn a_connection_that_should_have_had_tls_says_that_it_has_none() {
        let said = |url: &str, is_encrypted| {
            let options = target::options(&ConnectionTarget::new(url)).expect("the URL is valid");
            described_version("8.4.13".to_owned(), &options, is_encrypted)
        };
        assert_eq!(said("mysql://app@db/shop", false), "8.4.13, without TLS");
        assert_eq!(said("mysql://app@db/shop", true), "8.4.13");
        assert_eq!(said("mysql://app@db/shop?ssl-mode=DISABLED", false), "8.4.13");
        assert_eq!(said("mysql://app@%2Ftmp%2Fmysql.sock/shop", false), "8.4.13");
    }
}
