//! What each TLS mode asks of a connection, after libpq's `sslmode`.

use super::config::{TlsMode, TlsSettings};

/// How much of the server's certificate a connection checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateCheck {
    /// Encrypts, but accepts any certificate the server proves it holds the key for.
    None,
    /// The certificate chains to a trusted root; the host name is not compared.
    Chain,
    /// The certificate chains to a trusted root and names the host connected to.
    ChainAndHost,
}

impl TlsMode {
    /// Reads libpq's `sslmode` words and MySQL's `ssl-mode` ones, ignoring case. `allow` reads as
    /// `prefer`, the nearest mode there is.
    pub fn parse(word: &str) -> Option<TlsMode> {
        match word.to_ascii_lowercase().replace('_', "-").as_str() {
            "disable" | "disabled" => Some(Self::Disable),
            "allow" | "prefer" | "preferred" => Some(Self::Prefer),
            "require" | "required" => Some(Self::Require),
            "verify-ca" => Some(Self::VerifyCa),
            "verify-full" | "verify-identity" => Some(Self::VerifyFull),
            _ => None,
        }
    }

    /// Whether the connection asks the server for TLS.
    pub fn asks_for_tls(self) -> bool {
        self != Self::Disable
    }

    /// Whether the connection goes on unencrypted when the server answers that it does not do
    /// TLS. A failed handshake is an error in every mode.
    pub fn accepts_plain(self) -> bool {
        matches!(self, Self::Disable | Self::Prefer)
    }

    /// Whether the mode is refused without a CA file. `verify-ca` accepts a certificate for any
    /// host, so with the system's public authorities it would accept anyone's.
    pub fn needs_ca_file(self) -> bool {
        self == Self::VerifyCa
    }
}

impl TlsSettings {
    /// What is checked of the server's certificate. As in libpq, `prefer` and `require`
    /// with a CA file check the chain like `verify-ca`.
    pub fn certificate_check(&self) -> CertificateCheck {
        match self.mode {
            TlsMode::Disable => CertificateCheck::None,
            TlsMode::Prefer | TlsMode::Require if self.ca_cert.is_none() => CertificateCheck::None,
            TlsMode::Prefer | TlsMode::Require | TlsMode::VerifyCa => CertificateCheck::Chain,
            TlsMode::VerifyFull => CertificateCheck::ChainAndHost,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn mode_words_parse_in_either_spelling() {
        let cases = [
            ("disable", Some(TlsMode::Disable)),
            ("DISABLED", Some(TlsMode::Disable)),
            ("allow", Some(TlsMode::Prefer)),
            ("prefer", Some(TlsMode::Prefer)),
            ("PREFERRED", Some(TlsMode::Prefer)),
            ("require", Some(TlsMode::Require)),
            ("REQUIRED", Some(TlsMode::Require)),
            ("verify-ca", Some(TlsMode::VerifyCa)),
            ("VERIFY_CA", Some(TlsMode::VerifyCa)),
            ("verify-full", Some(TlsMode::VerifyFull)),
            ("VERIFY_IDENTITY", Some(TlsMode::VerifyFull)),
            ("", None),
            ("on", None),
            ("verify", None),
        ];
        for (word, mode) in cases {
            assert_eq!(TlsMode::parse(word), mode, "{word}");
        }
        for mode in TlsMode::ALL {
            assert_eq!(TlsMode::parse(mode.as_str()), Some(mode));
        }
    }

    #[test]
    fn each_mode_asks_for_tls_accepts_plain_and_checks_as_libpq_does() {
        use CertificateCheck::{Chain, ChainAndHost};
        let none = CertificateCheck::None;
        let cases = [
            (TlsMode::Disable, false, true, none, none),
            (TlsMode::Prefer, true, true, none, Chain),
            (TlsMode::Require, true, false, none, Chain),
            (TlsMode::VerifyCa, true, false, Chain, Chain),
            (TlsMode::VerifyFull, true, false, ChainAndHost, ChainAndHost),
        ];
        for (mode, asks, plain, without_ca, with_ca) in cases {
            assert_eq!(mode.asks_for_tls(), asks, "{mode:?}");
            assert_eq!(mode.accepts_plain(), plain, "{mode:?}");
            let mut settings = TlsSettings {
                mode,
                ..TlsSettings::default()
            };
            assert_eq!(settings.certificate_check(), without_ca, "{mode:?} without a CA file");
            settings.ca_cert = Some(PathBuf::from("ca.pem"));
            assert_eq!(settings.certificate_check(), with_ca, "{mode:?} with a CA file");
        }
    }

    #[test]
    fn only_verify_ca_needs_a_ca_file() {
        for mode in TlsMode::ALL {
            assert_eq!(mode.needs_ca_file(), mode == TlsMode::VerifyCa, "{mode:?}");
        }
    }
}
