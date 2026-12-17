//! The macOS Keychain as the store for saved secrets: generic password items under one service,
//! with the account `<connection id>/<kind>`.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the connection form starts saving secrets here in a later change"
    )
)]

use quary_core::connection::{ConnectionId, Password};
use quary_core::secrets::{SecretKind, SecretOp, Secrets, SecretsError, account};
use security_framework::passwords::{PasswordOptions, delete_generic_password, generic_password, set_generic_password};

const SERVICE: &str = "dev.quary.app";
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

/// Secrets saved in the login Keychain.
#[derive(Debug, Clone)]
pub struct Keychain {
    service: &'static str,
}

impl Default for Keychain {
    fn default() -> Self {
        Self { service: SERVICE }
    }
}

fn found(
    connection: &ConnectionId,
    kind: SecretKind,
    result: Result<Vec<u8>, security_framework::base::Error>,
) -> Result<Option<Password>, SecretsError> {
    match result {
        Ok(bytes) => String::from_utf8(bytes)
            .map(|text| Some(Password::new(text)))
            .map_err(|error| {
                error.into_bytes().fill(0);
                SecretsError::new(SecretOp::Read, connection, kind, "the stored item is not UTF-8 text")
            }),
        Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        Err(error) => Err(SecretsError::new(SecretOp::Read, connection, kind, error.to_string())),
    }
}

fn deleted(
    connection: &ConnectionId,
    kind: SecretKind,
    result: Result<(), security_framework::base::Error>,
) -> Result<(), SecretsError> {
    match result {
        Err(error) if error.code() != ERR_SEC_ITEM_NOT_FOUND => {
            Err(SecretsError::new(SecretOp::Delete, connection, kind, error.to_string()))
        }
        _ => Ok(()),
    }
}

impl Secrets for Keychain {
    fn get(&self, connection: &ConnectionId, kind: SecretKind) -> Result<Option<Password>, SecretsError> {
        let options = PasswordOptions::new_generic_password(self.service, &account(connection, kind));
        found(connection, kind, generic_password(options))
    }

    fn set(&self, connection: &ConnectionId, kind: SecretKind, secret: &Password) -> Result<(), SecretsError> {
        set_generic_password(self.service, &account(connection, kind), secret.expose().as_bytes())
            .map_err(|error| SecretsError::new(SecretOp::Save, connection, kind, error.to_string()))
    }

    fn delete(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError> {
        deleted(
            connection,
            kind,
            delete_generic_password(self.service, &account(connection, kind)),
        )
    }
}

#[cfg(test)]
mod tests {
    use quary_core::secrets::delete_connection_secrets;
    use security_framework::base::Error;

    use super::*;

    const SECRET: &str = "keychain-test-secret";

    fn connection() -> ConnectionId {
        ConnectionId::parse("7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f").unwrap()
    }

    #[test]
    fn items_are_filed_under_the_app_service() {
        assert_eq!(Keychain::default().service, "dev.quary.app");
        assert_eq!(
            format!("{:?}", Keychain::default()),
            "Keychain { service: \"dev.quary.app\" }"
        );
    }

    #[test]
    fn a_missing_item_reads_as_none_and_deletes_cleanly() {
        let kind = SecretKind::DatabasePassword;
        assert_eq!(
            found(&connection(), kind, Err(Error::from_code(ERR_SEC_ITEM_NOT_FOUND))),
            Ok(None)
        );
        assert_eq!(
            deleted(&connection(), kind, Err(Error::from_code(ERR_SEC_ITEM_NOT_FOUND))),
            Ok(())
        );
    }

    #[test]
    fn a_stored_item_reads_as_a_redacted_password() {
        let read = found(&connection(), SecretKind::SshPassword, Ok(SECRET.as_bytes().to_vec())).unwrap();
        assert_eq!(read, Some(Password::new(SECRET)));
        assert_eq!(format!("{read:?}"), "Some(Password(<redacted>))");
    }

    #[test]
    fn keychain_failures_name_the_secret_but_never_hold_it() {
        let read = found(&connection(), SecretKind::KeyPassphrase, Err(Error::from_code(-25293))).unwrap_err();
        assert_eq!(read.op, SecretOp::Read);
        assert!(
            read.to_string()
                .starts_with("could not read the key passphrase of connection 7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f: "),
            "{read}"
        );

        let delete = deleted(&connection(), SecretKind::SshPassword, Err(Error::from_code(-25293))).unwrap_err();
        assert_eq!(delete.op, SecretOp::Delete);

        let mut not_text = SECRET.as_bytes().to_vec();
        not_text.push(0xff);
        let garbled = found(&connection(), SecretKind::DatabasePassword, Ok(not_text)).unwrap_err();
        for text in [
            garbled.to_string(),
            format!("{garbled:?}"),
            read.to_string(),
            format!("{read:?}"),
        ] {
            assert!(!text.contains(SECRET), "{text}");
        }
    }

    struct Cleanup<'a>(&'a Keychain, ConnectionId);

    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = delete_connection_secrets(self.0, &self.1);
        }
    }

    #[test]
    #[ignore = "uses the real login Keychain, which may prompt; run with --ignored"]
    fn round_trips_through_the_real_keychain() {
        let keychain = Keychain {
            service: "dev.quary.app.test",
        };
        let id = ConnectionId::generate();
        let _cleanup = Cleanup(&keychain, id.clone());

        for kind in SecretKind::ALL {
            assert_eq!(keychain.get(&id, kind).unwrap(), None);
        }
        keychain
            .set(&id, SecretKind::DatabasePassword, &Password::new("first"))
            .unwrap();
        keychain
            .set(&id, SecretKind::DatabasePassword, &Password::new(SECRET))
            .unwrap();
        keychain
            .set(&id, SecretKind::KeyPassphrase, &Password::new("passphrase"))
            .unwrap();
        assert_eq!(
            keychain.get(&id, SecretKind::DatabasePassword).unwrap(),
            Some(Password::new(SECRET))
        );
        assert_eq!(
            keychain.get(&id, SecretKind::KeyPassphrase).unwrap(),
            Some(Password::new("passphrase"))
        );
        assert_eq!(keychain.get(&id, SecretKind::SshPassword).unwrap(), None);

        keychain.delete(&id, SecretKind::KeyPassphrase).unwrap();
        assert_eq!(keychain.get(&id, SecretKind::KeyPassphrase).unwrap(), None);

        delete_connection_secrets(&keychain, &id).unwrap();
        for kind in SecretKind::ALL {
            assert_eq!(keychain.get(&id, kind).unwrap(), None);
        }
    }
}
