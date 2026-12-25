//! TLS through rustls: what a connection's settings ask for, and errors that say what to change when
//! the handshake fails. The checks are those of `quary-pg`, whose options have other names.

use std::error::Error as StdError;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use quary_core::connection::{CertificateCheck, TlsMode, TlsSettings};
use quary_core::error::DbError;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, aws_lc_rs};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme};

/// How a connection uses TLS.
#[derive(Clone, Debug)]
pub struct Tls {
    config: Arc<ClientConfig>,
    settings: TlsSettings,
}

impl Tls {
    /// TLS as `settings` ask for it, `None` when they turn it off. It reads the CA, certificate and
    /// key files now, so a missing one fails before the server is contacted.
    pub fn new(settings: &TlsSettings, key_passphrase: bool) -> Result<Option<Tls>, DbError> {
        if !settings.mode.asks_for_tls() {
            return Ok(None);
        }
        if settings.mode.needs_ca_file() && settings.ca_cert.is_none() {
            return Err(DbError::new(
                "ssl-mode=VERIFY_CA needs the CA certificate to check against; set ssl-ca to its file, or use \
                 ssl-mode=VERIFY_IDENTITY to trust the system's certificates",
            ));
        }
        let provider = Arc::new(aws_lc_rs::default_provider());
        let algorithms = provider.signature_verification_algorithms;
        let verifier: Arc<dyn ServerCertVerifier> = match settings.certificate_check() {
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
            Some((certs, key)) => builder.with_client_auth_cert(certs, key).map_err(|err| {
                DbError::new(format!("the client certificate and key cannot be used together: {err}"))
            })?,
            None => builder.with_no_client_auth(),
        };
        Ok(Some(Tls {
            config: Arc::new(config),
            settings: settings.clone(),
        }))
    }

    pub(super) fn client(&self, host: &str) -> Result<ClientConnection, DbError> {
        let name = ServerName::try_from(host.to_owned())
            .map_err(|_| DbError::new("the host is not a name or address that TLS can check"))?;
        ClientConnection::new(self.config.clone(), name)
            .map_err(|err| DbError::new(format!("TLS cannot be set up: {err}")))
    }

    /// Whether the connection goes on unencrypted when the server has no TLS.
    pub(super) fn accepts_plain(&self) -> bool {
        self.settings.mode.accepts_plain()
    }

    /// Whether whoever answers proved to be a server the settings trust.
    pub(super) fn is_checked(&self) -> bool {
        self.settings.certificate_check() != CertificateCheck::None
    }

    pub(super) fn not_offered(&self) -> String {
        let plain = match (self.settings.mode, &self.settings.ca_cert) {
            (TlsMode::VerifyFull, None) => "use ssl-mode=PREFERRED without ssl-ca",
            _ => "use ssl-mode=PREFERRED",
        };
        format!(
            "the server does not accept TLS connections, and ssl-mode requires them; give the server a certificate \
             (ssl_cert and ssl_key), or {plain} to connect unencrypted, which lets others read what is sent"
        )
    }

    /// Why a handshake with `host` failed, in words that say what to change.
    pub(super) fn explain(&self, err: &io::Error, host: &str) -> String {
        let mut source: Option<&(dyn StdError + 'static)> = Some(err);
        while let Some(error) = source {
            if let Some(tls) = rustls_error(error) {
                return describe(tls, &self.settings, host);
            }
            source = error.source();
        }
        format!("the TLS handshake with the server failed: {err}")
    }
}

/// The CA file's certificates when there is one, as the server's own client does, else the macOS trust store.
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
    for cert in certificates(path, "CA certificate file (ssl-ca)")? {
        roots.add(cert).map_err(|err| {
            DbError::new(format!(
                "the CA certificate file (ssl-ca) {} holds a certificate that cannot be used: {err}",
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
    let (cert, key) = match (&settings.client_cert, &settings.client_key) {
        (None, None) => return Ok(None),
        (Some(cert), Some(key)) => (cert, key),
        (Some(_), None) => {
            return Err(DbError::new(
                "a client certificate (ssl-cert) needs its private key; set ssl-key too",
            ));
        }
        (None, Some(_)) => {
            return Err(DbError::new(
                "a client key (ssl-key) needs its certificate; set ssl-cert too",
            ));
        }
    };
    let certs = certificates(cert, "client certificate file (ssl-cert)")?;
    let pem = read(key, "client key file (ssl-key)")?;
    let encrypted = String::from_utf8_lossy(&pem).contains("ENCRYPTED");
    match PrivateKeyDer::from_pem_slice(&pem) {
        Ok(key) => Ok(Some((certs, key))),
        Err(_) if encrypted || key_passphrase => Err(DbError::new(format!(
            "the client key file (ssl-key) {} is encrypted, which Quary cannot read yet; use an unencrypted key",
            key.display()
        ))),
        Err(_) => Err(DbError::new(format!(
            "the client key file (ssl-key) {} holds no PEM private key",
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

/// Encrypts without checking who the server is, as `PREFERRED` and `REQUIRED` do in MySQL's own client;
/// the server must still prove it holds the certificate's key.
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

/// `VERIFY_CA`: the chain must lead to a trusted root, whichever host it names.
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

fn rustls_error<'a>(error: &'a (dyn StdError + 'static)) -> Option<&'a rustls::Error> {
    error.downcast_ref::<rustls::Error>().or_else(|| {
        error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
            .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    })
}

fn describe(error: &rustls::Error, settings: &TlsSettings, host: &str) -> String {
    match error {
        rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => untrusted(settings, ""),
        rustls::Error::InvalidCertificate(own) if is_ca_certificate(own) => {
            "the server uses a CA certificate as its own, which Quary refuses even when ssl-ca holds that \
             certificate; give the server a certificate signed by the CA, or use ssl-mode=REQUIRED without \
             ssl-ca, which is encrypted, but the server is not verified"
                .to_string()
        }
        rustls::Error::InvalidCertificate(CertificateError::Other(reason)) if settings.ca_cert.is_none() => {
            untrusted(settings, &format!(" (macOS: {reason})"))
        }
        rustls::Error::InvalidCertificate(name) if is_wrong_name(name) => {
            let looser = match &settings.ca_cert {
                Some(_) => "use ssl-mode=VERIFY_CA",
                None => "use ssl-mode=VERIFY_CA with ssl-ca set to the CA that signed it",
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
             ssl-cert and ssl-key to one it trusts"
        ),
        other => format!("the TLS handshake with the server failed: {other}"),
    }
}

fn untrusted(settings: &TlsSettings, reason: &str) -> String {
    let trust = match &settings.ca_cert {
        Some(path) => format!("the CA certificate file {}", path.display()),
        None => "the system's trusted certificates".to_string(),
    };
    format!(
        "the server's certificate is not signed by a certificate authority in {trust}{reason}; set \
         ssl-ca to the CA that signed it, or use ssl-mode=REQUIRED without ssl-ca, which is encrypted, but \
         the server is not verified"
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

    fn refused(settings: &TlsSettings) -> String {
        match Tls::new(settings, false) {
            Ok(_) => panic!("TLS was set up"),
            Err(err) => err.message,
        }
    }

    #[test]
    fn a_mode_says_whether_tls_is_used_checked_and_needed() {
        for (mode, checked, plain) in [
            (TlsMode::Prefer, false, true),
            (TlsMode::Require, false, false),
            (TlsMode::VerifyFull, true, false),
        ] {
            let tls = Tls::new(&settings(mode), false).unwrap().unwrap();
            assert_eq!((tls.is_checked(), tls.accepts_plain()), (checked, plain), "{mode:?}");
            assert!(tls.client("127.0.0.1").is_ok() && tls.client("localhost").is_ok());
        }
        let mut off = settings(TlsMode::Disable);
        off.ca_cert = Some(PathBuf::from("missing/ca.pem"));
        assert!(Tls::new(&off, false).unwrap().is_none());
    }

    #[test]
    fn files_that_are_missing_are_named_with_their_option() {
        let text = refused(&settings(TlsMode::VerifyCa));
        assert!(text.contains("ssl-mode=VERIFY_CA needs"), "{text}");
        let mut ca = settings(TlsMode::Prefer);
        ca.ca_cert = Some(PathBuf::from("missing/ca.pem"));
        let text = refused(&ca);
        assert!(text.contains("ssl-ca") && text.contains("missing/ca.pem"), "{text}");
        let mut half = settings(TlsMode::Require);
        half.client_cert = Some(PathBuf::from("missing/client.pem"));
        assert!(refused(&half).contains("set ssl-key too"));
    }

    #[test]
    fn a_failed_check_says_what_to_change_in_the_words_of_mysql() {
        let tls = Tls::new(&settings(TlsMode::VerifyFull), false).unwrap().unwrap();
        let explain =
            |error: rustls::Error| tls.explain(&io::Error::new(io::ErrorKind::InvalidData, error), "db.example.com");
        let unknown = explain(rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer));
        assert!(unknown.contains("ssl-mode=REQUIRED"), "{unknown}");
        let name = explain(rustls::Error::InvalidCertificate(CertificateError::NotValidForName));
        assert!(name.contains("not valid for db.example.com"), "{name}");
        assert!(tls.not_offered().contains("ssl-mode=PREFERRED"));
    }

    #[test]
    fn a_ca_certificate_used_by_the_server_itself_is_refused_with_its_own_advice() {
        let cert = CertificateDer::from_pem_slice(SELF_SIGNED_CA.as_bytes()).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let provider = Arc::new(aws_lc_rs::default_provider());
        let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .unwrap();
        let name = ServerName::try_from("localhost").unwrap();
        let within_its_validity = UnixTime::since_unix_epoch(Duration::from_secs(1_900_000_000));
        let error = AnyHostName(verifier)
            .verify_server_cert(&cert, &[], &name, &[], within_its_validity)
            .unwrap_err();
        let mut trusting = settings(TlsMode::Prefer);
        trusting.ca_cert = Some(PathBuf::from("server.pem"));
        let text = describe(&error, &trusting, "localhost");
        assert!(text.contains("uses a CA certificate as its own"), "{text}");
        assert!(text.contains("the server is not verified"), "{text}");
    }

    #[test]
    fn only_a_wrong_name_is_forgiven_by_verify_ca() {
        assert!(is_wrong_name(&CertificateError::NotValidForName));
        assert!(!is_wrong_name(&CertificateError::UnknownIssuer));
        assert!(!is_wrong_name(&CertificateError::Expired));
        assert!(!is_wrong_name(&CertificateError::BadSignature));
    }
}
