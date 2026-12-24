//! TLS through rustls: the connector a session's settings ask for, and errors that say what to
//! change when the handshake fails.

use std::error::Error as StdError;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, aws_lc_rs};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use tokio_postgres_rustls::MakeRustlsConnect;

use quary_core::connection::{CertificateCheck, TlsMode, TlsSettings};
use quary_core::error::DbError;

/// The connector for `settings`. It reads the CA, certificate and key files now, so a missing
/// one fails before the server is contacted.
pub(crate) fn connector(settings: &TlsSettings, key_passphrase: bool) -> Result<MakeRustlsConnect, DbError> {
    if settings.mode.needs_ca_file() && settings.ca_cert.is_none() {
        return Err(DbError::new(format!(
            "sslmode={} needs the CA certificate to check against; set sslrootcert to its file, or use \
             sslmode=verify-full to trust the system's certificates",
            settings.mode.as_str()
        )));
    }
    let provider = Arc::new(aws_lc_rs::default_provider());
    let algorithms = provider.signature_verification_algorithms;
    let verifier: Arc<dyn ServerCertVerifier> = match settings.certificate_check() {
        _ if !settings.mode.asks_for_tls() => Arc::new(AnyCertificate(algorithms)),
        CertificateCheck::None => Arc::new(AnyCertificate(algorithms)),
        CertificateCheck::Chain => Arc::new(AnyHostName(trusted_roots(settings, &provider)?)),
        CertificateCheck::ChainAndHost => trusted_roots(settings, &provider)?,
    };
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| DbError::new(format!("TLS cannot be set up: {err}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let config = match client_identity(settings, key_passphrase)? {
        Some((certs, key)) => builder
            .with_client_auth_cert(certs, key)
            .map_err(|err| DbError::new(format!("the client certificate and key cannot be used together: {err}")))?,
        None => builder.with_no_client_auth(),
    };
    Ok(MakeRustlsConnect::new(config))
}

/// The CA file's certificates when there is one, as libpq does, else the macOS trust store.
fn trusted_roots(
    settings: &TlsSettings,
    provider: &Arc<CryptoProvider>,
) -> Result<Arc<dyn ServerCertVerifier>, DbError> {
    let Some(path) = &settings.ca_cert else {
        let verifier = rustls_platform_verifier::Verifier::new(provider.clone())
            .map_err(|err| DbError::new(format!("the system's certificates cannot be read: {err}")))?;
        return Ok(Arc::new(verifier));
    };
    let mut roots = RootCertStore::empty();
    for cert in certificates(path, "CA certificate file (sslrootcert)")? {
        roots.add(cert).map_err(|err| {
            DbError::new(format!(
                "the CA certificate file (sslrootcert) {} holds a certificate that cannot be used: {err}",
                path.display()
            ))
        })?;
    }
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|err| DbError::new(format!("the CA certificate file cannot be used: {err}")))?;
    Ok(verifier)
}

type Identity = (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>);

fn client_identity(settings: &TlsSettings, key_passphrase: bool) -> Result<Option<Identity>, DbError> {
    if settings.mode == TlsMode::Disable {
        return Ok(None);
    }
    let (cert, key) = match (&settings.client_cert, &settings.client_key) {
        (None, None) => return Ok(None),
        (Some(cert), Some(key)) => (cert, key),
        (Some(_), None) => {
            return Err(DbError::new(
                "a client certificate (sslcert) needs its private key; set sslkey too",
            ));
        }
        (None, Some(_)) => {
            return Err(DbError::new(
                "a client key (sslkey) needs its certificate; set sslcert too",
            ));
        }
    };
    let certs = certificates(cert, "client certificate file (sslcert)")?;
    let pem = read(key, "client key file (sslkey)")?;
    let encrypted = String::from_utf8_lossy(&pem).contains("ENCRYPTED");
    match PrivateKeyDer::from_pem_slice(&pem) {
        Ok(key) => Ok(Some((certs, key))),
        Err(_) if encrypted || key_passphrase => Err(DbError::new(format!(
            "the client key file (sslkey) {} is encrypted, which Quary cannot read yet; use an unencrypted key",
            key.display()
        ))),
        Err(_) => Err(DbError::new(format!(
            "the client key file (sslkey) {} holds no PEM private key",
            key.display()
        ))),
    }
}

fn certificates(path: &Path, what: &str) -> Result<Vec<CertificateDer<'static>>, DbError> {
    let pem = read(path, what)?;
    let certs: Vec<_> = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<_, _>>()
        .map_err(|err| DbError::new(format!("the {what} {} is not valid PEM: {err}", path.display())))?;
    if certs.is_empty() {
        return Err(DbError::new(format!(
            "the {what} {} holds no PEM certificate",
            path.display()
        )));
    }
    Ok(certs)
}

fn read(path: &Path, what: &str) -> Result<Vec<u8>, DbError> {
    fs::read(path).map_err(|err| {
        let reason = match err.kind() {
            io::ErrorKind::NotFound => "does not exist".to_string(),
            io::ErrorKind::PermissionDenied => "cannot be read: permission denied".to_string(),
            _ => format!("cannot be read: {err}"),
        };
        DbError::new(format!("the {what} {} {reason}", path.display()))
    })
}

/// Encrypts without checking who the server is, as libpq's `prefer` and `require` do; the
/// server must still prove it holds the certificate's key.
#[derive(Debug)]
struct AnyCertificate(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

/// `verify-ca`: the chain must lead to a trusted root, whichever host it names.
#[derive(Debug)]
struct AnyHostName(Arc<dyn ServerCertVerifier>);

impl ServerCertVerifier for AnyHostName {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self
            .0
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            Err(rustls::Error::InvalidCertificate(error)) if is_wrong_name(&error) => {
                Ok(ServerCertVerified::assertion())
            }
            verified => verified,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

fn is_wrong_name(error: &CertificateError) -> bool {
    matches!(
        error,
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. }
    )
}

/// Whether the server's own certificate is marked as a CA's, which webpki refuses before it looks
/// at the trusted roots. rustls passes the reason on only as text.
fn is_ca_certificate(error: &CertificateError) -> bool {
    matches!(error, CertificateError::Other(reason) if reason.to_string() == "CaUsedAsEndEntity")
}

const NO_TLS: &str = "server does not support TLS";

/// A connection error in words that say what to change, when TLS is what failed.
pub(crate) fn explain(err: &postgres::Error, settings: &TlsSettings, host: &str) -> Option<DbError> {
    let mut source: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(error) = source {
        if error.to_string() == NO_TLS {
            let plain = match (settings.mode, &settings.ca_cert) {
                (TlsMode::VerifyFull, None) => "use sslmode=prefer without sslrootcert",
                _ => "use sslmode=prefer",
            };
            return Some(DbError::new(format!(
                "the server does not accept TLS connections, and sslmode={} requires them; turn on ssl in \
                 the server's postgresql.conf, or {plain} to connect unencrypted",
                settings.mode.as_str()
            )));
        }
        if let Some(tls) = rustls_error(error) {
            return Some(describe(tls, settings, host));
        }
        source = error.source();
    }
    None
}

fn rustls_error<'a>(error: &'a (dyn StdError + 'static)) -> Option<&'a rustls::Error> {
    error.downcast_ref::<rustls::Error>().or_else(|| {
        error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
            .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    })
}

fn describe(error: &rustls::Error, settings: &TlsSettings, host: &str) -> DbError {
    let message = match error {
        rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => untrusted(settings, ""),
        rustls::Error::InvalidCertificate(own) if is_ca_certificate(own) => {
            "the server uses a CA certificate as its own, which Quary refuses even when sslrootcert holds that \
             certificate; give the server a certificate signed by the CA, or use sslmode=require without \
             sslrootcert to encrypt without checking the certificate"
                .to_string()
        }
        rustls::Error::InvalidCertificate(CertificateError::Other(reason)) if settings.ca_cert.is_none() => {
            untrusted(settings, &format!(" (macOS: {reason})"))
        }
        rustls::Error::InvalidCertificate(name) if is_wrong_name(name) => {
            let looser = match &settings.ca_cert {
                Some(_) => "use sslmode=verify-ca",
                None => "use sslmode=verify-ca with sslrootcert set to the CA that signed it",
            };
            format!(
                "the server's certificate is not valid for {host}; connect with a name or address the \
                 certificate lists, or {looser} to check the certificate but not the name"
            )
        }
        rustls::Error::InvalidCertificate(CertificateError::Expired | CertificateError::ExpiredContext { .. }) => {
            "the server's certificate has expired; renew it on the server".to_string()
        }
        rustls::Error::InvalidCertificate(
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. },
        ) => "the server's certificate is not valid yet; check the clocks of this Mac and the server".to_string(),
        rustls::Error::AlertReceived(alert) => format!(
            "the server ended the TLS handshake ({alert:?}); if it asks for a client certificate, set \
             sslcert and sslkey to one it trusts"
        ),
        other => format!("the TLS handshake with the server failed: {other}"),
    };
    DbError::new(message)
}

fn untrusted(settings: &TlsSettings, reason: &str) -> String {
    let trust = match &settings.ca_cert {
        Some(path) => format!("the CA certificate file {}", path.display()),
        None => "the system's trusted certificates".to_string(),
    };
    format!(
        "the server's certificate is not signed by a certificate authority in {trust}{reason}; set \
         sslrootcert to the CA that signed it, or use sslmode=require without sslrootcert to encrypt without \
         checking the certificate"
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;

    /// A generated certificate for `localhost` with `CA:TRUE`, as `openssl req -x509` makes them;
    /// its key was thrown away.
    const SELF_SIGNED_CA: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIIBRzCB7qADAgECAgkA0zt0mxi2xwcwCgYIKoZIzj0EAwIwFDESMBAGA1UEAwwJ\n\
bG9jYWxob3N0MB4XDTI2MTIyNDEzNDczNFoXDTM2MTIyMTEzNDczNFowFDESMBAG\n\
A1UEAwwJbG9jYWxob3N0MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE1HN0OUVx\n\
SSGzQXAFJUOuj4UHhxRsuH82d7PeQiHvtItj8nrjIj1QvQMrGOzD+vzJCrWGft0g\n\
1SC0HSSTGHjFfaMpMCcwDwYDVR0TAQH/BAUwAwEB/zAUBgNVHREEDTALgglsb2Nh\n\
bGhvc3QwCgYIKoZIzj0EAwIDSAAwRQIget9p6GgdmILmmHgPFZz72cVgzy0Y2Pf2\n\
tnWMLK7dresCIQDk6YT6AKwBxurfTcVg9UOdnWZkQQDX9/7Ac745a9nU0Q==\n\
-----END CERTIFICATE-----\n\
";

    fn settings(mode: TlsMode) -> TlsSettings {
        TlsSettings {
            mode,
            ..TlsSettings::default()
        }
    }

    fn message(result: Result<MakeRustlsConnect, DbError>) -> String {
        match result {
            Ok(_) => panic!("the connector was built"),
            Err(err) => err.message,
        }
    }

    #[test]
    fn every_mode_but_verify_ca_builds_a_connector_without_files() {
        for mode in TlsMode::ALL {
            let built = connector(&settings(mode), false);
            assert_eq!(built.is_ok(), mode != TlsMode::VerifyCa, "{mode:?}");
        }
    }

    #[test]
    fn verify_ca_without_a_ca_file_is_refused_and_says_what_to_set() {
        let text = message(connector(&settings(TlsMode::VerifyCa), false));
        assert!(text.contains("sslmode=verify-ca needs the CA certificate"), "{text}");
        assert!(
            text.contains("sslrootcert") && text.contains("sslmode=verify-full"),
            "{text}"
        );
    }

    #[test]
    fn a_missing_file_is_named_with_its_option() {
        for mode in [
            TlsMode::Prefer,
            TlsMode::Require,
            TlsMode::VerifyCa,
            TlsMode::VerifyFull,
        ] {
            let mut ca = settings(mode);
            ca.ca_cert = Some(PathBuf::from("missing/ca.pem"));
            let text = message(connector(&ca, false));
            assert!(
                text.contains("sslrootcert") && text.contains("missing/ca.pem") && text.contains("does not exist"),
                "{mode:?}: {text}"
            );
        }

        let mut client = settings(TlsMode::Require);
        client.client_cert = Some(PathBuf::from("missing/client.pem"));
        client.client_key = Some(PathBuf::from("missing/client.key"));
        let text = message(connector(&client, false));
        assert!(
            text.contains("sslcert") && text.contains("missing/client.pem"),
            "{text}"
        );
    }

    #[test]
    fn files_are_not_read_when_tls_is_off() {
        let mut off = settings(TlsMode::Disable);
        off.ca_cert = Some(PathBuf::from("missing/ca.pem"));
        off.client_cert = Some(PathBuf::from("missing/client.pem"));
        off.client_key = Some(PathBuf::from("missing/client.key"));
        assert!(connector(&off, false).is_ok());
    }

    #[test]
    fn a_certificate_without_a_key_says_which_is_missing() {
        let mut cert_only = settings(TlsMode::Require);
        cert_only.client_cert = Some(PathBuf::from("client.pem"));
        assert!(message(connector(&cert_only, false)).contains("set sslkey"));
        let mut key_only = settings(TlsMode::Require);
        key_only.client_key = Some(PathBuf::from("client.key"));
        assert!(message(connector(&key_only, false)).contains("set sslcert"));
    }

    #[test]
    fn handshake_errors_say_what_to_change() {
        let full = settings(TlsMode::VerifyFull);
        let untrusted = describe(
            &rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer),
            &full,
            "db.example.com",
        );
        assert!(untrusted.message.contains("system's trusted certificates"));
        assert!(untrusted.message.contains("sslrootcert"));

        let mut with_ca = full.clone();
        with_ca.ca_cert = Some(PathBuf::from("ca.pem"));
        let untrusted = describe(
            &rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer),
            &with_ca,
            "db.example.com",
        );
        assert!(untrusted.message.contains("ca.pem"));
        assert!(untrusted.message.contains("sslmode=require without sslrootcert"));

        let wrong_name = describe(
            &rustls::Error::InvalidCertificate(CertificateError::NotValidForName),
            &full,
            "db.example.com",
        );
        assert!(wrong_name.message.contains("db.example.com"));
        assert!(wrong_name.message.contains("verify-ca"));
    }

    #[test]
    fn a_self_signed_ca_certificate_used_by_the_server_itself_is_refused_with_its_own_advice() {
        let cert = CertificateDer::from_pem_slice(SELF_SIGNED_CA.as_bytes()).expect("the certificate is PEM");
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(cert.clone()).expect("a CA certificate can be trusted");
        let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .expect("one root is enough");
        let name = ServerName::try_from("localhost").expect("a valid name");
        let within_its_validity = UnixTime::since_unix_epoch(Duration::from_secs(1_900_000_000));
        let error = AnyHostName(verifier)
            .verify_server_cert(&cert, &[], &name, &[], within_its_validity)
            .expect_err("a CA certificate is not a server's");
        let mut trusting = settings(TlsMode::Prefer);
        trusting.ca_cert = Some(PathBuf::from("server.pem"));
        let text = describe(&error, &trusting, "localhost").message;
        assert!(text.contains("uses a CA certificate as its own"), "{text}");
        assert!(text.contains("sslmode=require without sslrootcert"), "{text}");
    }

    #[test]
    fn only_a_wrong_name_is_forgiven_by_verify_ca() {
        assert!(is_wrong_name(&CertificateError::NotValidForName));
        assert!(!is_wrong_name(&CertificateError::UnknownIssuer));
        assert!(!is_wrong_name(&CertificateError::Expired));
        assert!(!is_wrong_name(&CertificateError::BadSignature));
    }
}
