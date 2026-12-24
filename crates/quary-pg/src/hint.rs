//! What to try when a connection fails, for a cause the server gives no hint for itself. Each hint
//! follows the server's code or the system's error, so it never points at another setting.

use std::error::Error as StdError;
use std::io::ErrorKind;

use quary_core::connection::TlsMode;
use quary_core::error::DbError;

use crate::session::describe;

/// A connection failure that is not about certificates, with what it was caused by and a hint.
pub(crate) fn connect_failure(err: postgres::Error, tls: TlsMode) -> DbError {
    let mut kind = None;
    let mut causes = Vec::new();
    if err.as_db_error().is_none() {
        let mut source = err.source();
        while let Some(cause) = source {
            let io = cause.downcast_ref::<std::io::Error>();
            kind = kind.or(io.map(std::io::Error::kind));
            causes.push(cause.to_string());
            source = cause.source();
        }
    }
    let mut failure = describe(err);
    for cause in causes {
        if !failure.message.contains(&cause) {
            failure.message = format!("{}: {cause}", failure.message);
        }
    }
    if failure.hint.is_none() {
        failure.hint = match failure.sqlstate.as_deref() {
            Some(code) => for_code(code, &failure.message, tls),
            None => for_system(kind, &failure.message),
        }
        .map(str::to_owned);
    }
    failure
}

/// The hint for a refusal the server gave the SQLSTATE `code`. One code covers several refusals to
/// log in, which only the message tells apart.
fn for_code(code: &str, message: &str, tls: TlsMode) -> Option<&'static str> {
    Some(match code {
        "28P01" => "Check the user name and the password.",
        "28000" if message.contains("no encryption") || message.contains("SSL off") => match tls {
            TlsMode::Disable => {
                "TLS is off for this connection, and the server may let this user in only over TLS. Set TLS to \
                 require (sslmode=require)."
            }
            _ => {
                "The server does not offer TLS and lets nobody in unencrypted with this user, database and address. \
                 Its administrator has to turn on TLS or change pg_hba.conf."
            }
        },
        "28000" if message.contains("pg_hba.conf") => {
            "The server lets nobody in with this user, database and address. Its administrator has to add them to \
             pg_hba.conf."
        }
        "28000" if message.contains("certificate") => {
            "Set a client certificate and its key (sslcert and sslkey) that the server accepts for this user."
        }
        "28000" => "Check the user name, and that the server lets it log in.",
        "3D000" => "Check the name of the database.",
        "53300" => "The server has no connection left. Close one, or try again later.",
        "57P03" => "The server is starting or stopping. Try again in a moment.",
        _ => return None,
    })
}

fn for_system(kind: Option<ErrorKind>, message: &str) -> Option<&'static str> {
    if message.contains("password missing") {
        return Some("The server asks for a password, and this connection has none.");
    }
    if message.contains("failed to lookup address") {
        return Some("Check the host name, and that this computer is on the network that knows it.");
    }
    match kind? {
        ErrorKind::ConnectionRefused => Some("Check that the server is running, and its host and port."),
        ErrorKind::TimedOut | ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => {
            Some("Check the host and port, and that no firewall or missing VPN is in the way.")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNENCRYPTED: &str =
        "no pg_hba.conf entry for host \"127.0.0.1\", user \"app\", database \"shop\", no encryption";
    const ENCRYPTED: &str =
        "no pg_hba.conf entry for host \"127.0.0.1\", user \"app\", database \"shop\", SSL encryption";

    #[test]
    fn a_server_that_wants_tls_is_told_from_one_that_does_not_know_the_user() {
        let off = for_code("28000", UNENCRYPTED, TlsMode::Disable).unwrap();
        assert!(off.contains("sslmode=require"), "{off}");
        let prefer = for_code("28000", UNENCRYPTED, TlsMode::Prefer).unwrap();
        assert!(prefer.contains("does not offer TLS"), "{prefer}");
        for mode in TlsMode::ALL {
            let on = for_code("28000", ENCRYPTED, mode).unwrap();
            assert!(on.contains("pg_hba.conf") && !on.contains("TLS"), "{on}");
        }
    }

    #[test]
    fn a_refused_login_points_at_the_login_and_never_at_tls() {
        for (code, message, about) in [
            ("28P01", "password authentication failed for user \"app\"", "password"),
            ("28000", "role \"app\" does not exist", "user name"),
            (
                "28000",
                "connection requires a valid client certificate",
                "client certificate",
            ),
            ("3D000", "database \"shop\" does not exist", "database"),
        ] {
            let hint = for_code(code, message, TlsMode::Prefer).unwrap();
            assert!(hint.contains(about), "{message}: {hint}");
            assert!(!hint.contains("TLS"), "{message}: {hint}");
        }
        assert_eq!(for_code("XX000", "cache lookup failed", TlsMode::Prefer), None);
    }

    #[test]
    fn a_server_out_of_reach_points_at_the_address() {
        let refused = for_system(Some(ErrorKind::ConnectionRefused), "connection refused").unwrap();
        assert!(refused.contains("running"), "{refused}");
        let missing = for_system(None, "invalid configuration: password missing").unwrap();
        assert!(missing.contains("password"), "{missing}");
        let host = for_system(
            Some(ErrorKind::Other),
            "failed to lookup address information: nodename nor servname provided",
        );
        assert!(host.unwrap().contains("host name"));
        assert_eq!(for_system(None, "error performing TLS handshake"), None);
    }
}
