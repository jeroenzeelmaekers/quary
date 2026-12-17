//! Passwords and passphrases, kept out of the saved connection config and stored by connection id.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::connection::{ConnectionId, Password};

/// Which of a connection's secrets is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SecretKind {
    DatabasePassword,
    SshPassword,
    KeyPassphrase,
}

impl SecretKind {
    pub const ALL: [Self; 3] = [Self::DatabasePassword, Self::SshPassword, Self::KeyPassphrase];

    /// The stable name used in storage keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DatabasePassword => "database-password",
            Self::SshPassword => "ssh-password",
            Self::KeyPassphrase => "key-passphrase",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::DatabasePassword => "database password",
            Self::SshPassword => "SSH password",
            Self::KeyPassphrase => "key passphrase",
        }
    }
}

/// The account a secret is stored under: `<connection id>/<kind>`.
pub fn account(connection: &ConnectionId, kind: SecretKind) -> String {
    format!("{connection}/{}", kind.as_str())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretOp {
    Read,
    Save,
    Delete,
}

impl SecretOp {
    fn verb(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Save => "save",
            Self::Delete => "delete",
        }
    }
}

/// A secret store failed. It names the secret but never holds its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretsError {
    pub op: SecretOp,
    pub connection: ConnectionId,
    pub kind: SecretKind,
    /// What the store reported; stores never put the secret in it.
    pub reason: String,
}

impl SecretsError {
    pub fn new(op: SecretOp, connection: &ConnectionId, kind: SecretKind, reason: impl Into<String>) -> Self {
        Self {
            op,
            connection: connection.clone(),
            kind,
            reason: reason.into(),
        }
    }
}

impl fmt::Display for SecretsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "could not {} the {} of connection {}: {}",
            self.op.verb(),
            self.kind.label(),
            self.connection,
            self.reason
        )
    }
}

impl std::error::Error for SecretsError {}

/// Where passwords and passphrases are kept, keyed by connection id and kind.
pub trait Secrets: Send + Sync {
    fn get(&self, connection: &ConnectionId, kind: SecretKind) -> Result<Option<Password>, SecretsError>;

    /// Stores the secret, replacing any earlier one.
    fn set(&self, connection: &ConnectionId, kind: SecretKind, secret: &Password) -> Result<(), SecretsError>;

    /// Removes the secret; removing one that is not stored succeeds.
    fn delete(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError>;
}

impl<S: Secrets + ?Sized> Secrets for std::sync::Arc<S> {
    fn get(&self, connection: &ConnectionId, kind: SecretKind) -> Result<Option<Password>, SecretsError> {
        (**self).get(connection, kind)
    }

    fn set(&self, connection: &ConnectionId, kind: SecretKind, secret: &Password) -> Result<(), SecretsError> {
        (**self).set(connection, kind, secret)
    }

    fn delete(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError> {
        (**self).delete(connection, kind)
    }
}

/// Removes every secret of a deleted connection. Tries each kind and returns the first failure.
pub fn delete_connection_secrets(
    secrets: &(impl Secrets + ?Sized),
    connection: &ConnectionId,
) -> Result<(), SecretsError> {
    let results = SecretKind::ALL.map(|kind| secrets.delete(connection, kind));
    results.into_iter().collect()
}

fn wiped(text: String) -> Vec<u8> {
    let mut bytes = text.into_bytes();
    bytes.fill(0);
    bytes
}

struct Wiped(String);

impl Drop for Wiped {
    fn drop(&mut self) {
        std::hint::black_box(wiped(std::mem::take(&mut self.0)));
    }
}

/// Secrets held in memory only: for tests, headless scenes and "never save" passwords.
/// Stored values are zeroed when replaced, deleted or dropped.
#[derive(Default)]
pub struct MemorySecrets {
    entries: Mutex<HashMap<(ConnectionId, SecretKind), Wiped>>,
}

impl MemorySecrets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<(ConnectionId, SecretKind), Wiped>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for MemorySecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemorySecrets").field("stored", &self.len()).finish()
    }
}

impl Secrets for MemorySecrets {
    fn get(&self, connection: &ConnectionId, kind: SecretKind) -> Result<Option<Password>, SecretsError> {
        Ok(self
            .entries()
            .get(&(connection.clone(), kind))
            .map(|stored| Password::new(stored.0.as_str())))
    }

    fn set(&self, connection: &ConnectionId, kind: SecretKind, secret: &Password) -> Result<(), SecretsError> {
        self.entries()
            .insert((connection.clone(), kind), Wiped(secret.expose().to_owned()));
        Ok(())
    }

    fn delete(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError> {
        self.entries().remove(&(connection.clone(), kind));
        Ok(())
    }
}

/// Whether a secret outlives the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Persistence {
    /// Kept in the persistent store, such as the Keychain.
    #[default]
    Save,
    /// Kept in memory until the app quits; anything saved earlier is removed.
    NeverSave,
}

/// The app's secrets: saved ones in a persistent store and "never save" ones in memory for the session.
#[derive(Debug)]
pub struct SecretVault<S> {
    saved: S,
    session: MemorySecrets,
}

impl<S: Secrets> SecretVault<S> {
    pub fn new(saved: S) -> Self {
        Self {
            saved,
            session: MemorySecrets::new(),
        }
    }

    /// The session's secret if there is one, else the saved one.
    pub fn get(&self, connection: &ConnectionId, kind: SecretKind) -> Result<Option<Password>, SecretsError> {
        match self.session.get(connection, kind)? {
            Some(secret) => Ok(Some(secret)),
            None => self.saved.get(connection, kind),
        }
    }

    /// Keeps the secret as the choice says, dropping any copy the other choice left behind.
    pub fn remember(
        &self,
        connection: &ConnectionId,
        kind: SecretKind,
        secret: &Password,
        persistence: Persistence,
    ) -> Result<(), SecretsError> {
        match persistence {
            Persistence::Save => {
                self.saved.set(connection, kind, secret)?;
                self.session.delete(connection, kind)
            }
            Persistence::NeverSave => {
                let before = self.session.get(connection, kind)?;
                self.session.set(connection, kind, secret)?;
                if let Err(err) = self.saved.delete(connection, kind) {
                    let _ = match before {
                        Some(before) => self.session.set(connection, kind, &before),
                        None => self.session.delete(connection, kind),
                    };
                    return Err(err);
                }
                Ok(())
            }
        }
    }

    /// Where the secret is kept now: `NeverSave` while the session holds it, else `Save`.
    /// Reads only memory, so it never waits on the persistent store.
    pub fn persistence(&self, connection: &ConnectionId, kind: SecretKind) -> Persistence {
        match self.session.get(connection, kind) {
            Ok(Some(_)) => Persistence::NeverSave,
            Ok(None) | Err(_) => Persistence::Save,
        }
    }

    /// Whether the session holds the secret, so it can move to the persistent store.
    pub fn in_session(&self, connection: &ConnectionId, kind: SecretKind) -> bool {
        self.persistence(connection, kind) == Persistence::NeverSave
    }

    /// Moves a secret to the other store. Either it moves whole or nothing changes: a copy that
    /// cannot leave its old store is taken back out of the new one. Moving a secret that is not
    /// there succeeds and changes nothing.
    pub fn move_to(&self, connection: &ConnectionId, kind: SecretKind, to: Persistence) -> Result<(), SecretsError> {
        let (from, into): (&dyn Secrets, &dyn Secrets) = match to {
            Persistence::Save => (&self.session, &self.saved),
            Persistence::NeverSave => (&self.saved, &self.session),
        };
        let Some(secret) = from.get(connection, kind)? else {
            return Ok(());
        };
        into.set(connection, kind, &secret)?;
        if let Err(err) = from.delete(connection, kind) {
            let _ = into.delete(connection, kind);
            return Err(err);
        }
        Ok(())
    }

    /// Removes one secret, saved or not; one that was never stored counts as removed.
    pub fn forget(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError> {
        let session = self.session.delete(connection, kind);
        self.saved.delete(connection, kind).and(session)
    }

    /// Removes every secret of a deleted connection, saved or not.
    pub fn forget_connection(&self, connection: &ConnectionId) -> Result<(), SecretsError> {
        let session = delete_connection_secrets(&self.session, connection);
        delete_connection_secrets(&self.saved, connection).and(session)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::connection::{ConnectionConfig, DriverKind};

    const SECRET: &str = "hunter2-very-secret";

    fn id(text: &str) -> ConnectionId {
        ConnectionId::parse(text).unwrap()
    }

    fn first() -> ConnectionId {
        id("7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f")
    }

    fn second() -> ConnectionId {
        id("0e1d2c3b-4a59-4687-9a6b-5c4d3e2f1a0b")
    }

    #[test]
    fn accounts_join_the_connection_id_and_kind() {
        assert_eq!(
            account(&first(), SecretKind::DatabasePassword),
            "7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f/database-password"
        );
        assert_eq!(
            account(&first(), SecretKind::SshPassword),
            "7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f/ssh-password"
        );
        assert_eq!(
            account(&first(), SecretKind::KeyPassphrase),
            "7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f/key-passphrase"
        );
    }

    #[test]
    fn memory_round_trips_and_replaces() {
        let secrets = MemorySecrets::new();
        assert_eq!(secrets.get(&first(), SecretKind::DatabasePassword).unwrap(), None);

        secrets
            .set(&first(), SecretKind::DatabasePassword, &Password::new("old"))
            .unwrap();
        secrets
            .set(&first(), SecretKind::DatabasePassword, &Password::new(SECRET))
            .unwrap();
        assert_eq!(
            secrets.get(&first(), SecretKind::DatabasePassword).unwrap(),
            Some(Password::new(SECRET))
        );
        assert_eq!(secrets.len(), 1);

        secrets.delete(&first(), SecretKind::DatabasePassword).unwrap();
        assert_eq!(secrets.get(&first(), SecretKind::DatabasePassword).unwrap(), None);
        assert!(secrets.is_empty());
    }

    #[test]
    fn kinds_and_connections_are_kept_apart() {
        let secrets = MemorySecrets::new();
        for (index, kind) in SecretKind::ALL.into_iter().enumerate() {
            secrets
                .set(&first(), kind, &Password::new(format!("first-{index}")))
                .unwrap();
        }
        secrets
            .set(&second(), SecretKind::DatabasePassword, &Password::new("second"))
            .unwrap();

        for (index, kind) in SecretKind::ALL.into_iter().enumerate() {
            assert_eq!(
                secrets.get(&first(), kind).unwrap(),
                Some(Password::new(format!("first-{index}")))
            );
        }
        assert_eq!(
            secrets.get(&second(), SecretKind::DatabasePassword).unwrap(),
            Some(Password::new("second"))
        );
        assert_eq!(secrets.get(&second(), SecretKind::SshPassword).unwrap(), None);
    }

    #[test]
    fn deleting_a_missing_secret_succeeds() {
        let secrets = MemorySecrets::new();
        assert_eq!(secrets.delete(&first(), SecretKind::KeyPassphrase), Ok(()));
    }

    #[test]
    fn deleting_a_connection_removes_only_its_secrets() {
        let secrets = MemorySecrets::new();
        for kind in SecretKind::ALL {
            secrets.set(&first(), kind, &Password::new(SECRET)).unwrap();
            secrets.set(&second(), kind, &Password::new(SECRET)).unwrap();
        }

        delete_connection_secrets(&secrets, &first()).unwrap();

        for kind in SecretKind::ALL {
            assert_eq!(secrets.get(&first(), kind).unwrap(), None);
            assert_eq!(secrets.get(&second(), kind).unwrap(), Some(Password::new(SECRET)));
        }
    }

    struct FailingDeletes {
        attempts: AtomicUsize,
    }

    impl Secrets for FailingDeletes {
        fn get(&self, _: &ConnectionId, _: SecretKind) -> Result<Option<Password>, SecretsError> {
            Ok(None)
        }

        fn set(&self, _: &ConnectionId, _: SecretKind, _: &Password) -> Result<(), SecretsError> {
            Ok(())
        }

        fn delete(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError> {
            self.attempts.fetch_add(1, Ordering::Relaxed);
            match kind {
                SecretKind::SshPassword => Ok(()),
                _ => Err(SecretsError::new(SecretOp::Delete, connection, kind, "locked")),
            }
        }
    }

    #[derive(Default)]
    struct Refusing {
        held: MemorySecrets,
        refuse_set: bool,
        refuse_delete: bool,
    }

    impl Secrets for Refusing {
        fn get(&self, connection: &ConnectionId, kind: SecretKind) -> Result<Option<Password>, SecretsError> {
            self.held.get(connection, kind)
        }

        fn set(&self, connection: &ConnectionId, kind: SecretKind, secret: &Password) -> Result<(), SecretsError> {
            match self.refuse_set {
                true => Err(SecretsError::new(SecretOp::Save, connection, kind, "denied")),
                false => self.held.set(connection, kind, secret),
            }
        }

        fn delete(&self, connection: &ConnectionId, kind: SecretKind) -> Result<(), SecretsError> {
            match self.refuse_delete {
                true => Err(SecretsError::new(SecretOp::Delete, connection, kind, "denied")),
                false => self.held.delete(connection, kind),
            }
        }
    }

    #[test]
    fn a_secret_moves_between_the_stores_whole_and_reports_where_it_is() {
        let vault = SecretVault::new(MemorySecrets::new());
        let kind = SecretKind::DatabasePassword;
        assert_eq!(vault.persistence(&first(), kind), Persistence::Save);
        vault.move_to(&first(), kind, Persistence::NeverSave).unwrap();
        assert!(vault.session.is_empty(), "nothing to move is no change");
        vault
            .remember(&first(), kind, &Password::new(SECRET), Persistence::Save)
            .unwrap();
        vault.move_to(&first(), kind, Persistence::NeverSave).unwrap();
        assert!(vault.saved.is_empty());
        assert!(vault.in_session(&first(), kind));
        assert_eq!(vault.get(&first(), kind).unwrap(), Some(Password::new(SECRET)));
        vault.move_to(&first(), kind, Persistence::Save).unwrap();
        assert!(vault.session.is_empty());
        assert_eq!(vault.persistence(&first(), kind), Persistence::Save);
        assert_eq!(vault.saved.get(&first(), kind).unwrap(), Some(Password::new(SECRET)));
    }

    #[test]
    fn a_move_the_store_refuses_changes_nothing() {
        let kind = SecretKind::DatabasePassword;
        let vault = SecretVault::new(Refusing {
            refuse_delete: true,
            ..Refusing::default()
        });
        vault.saved.held.set(&first(), kind, &Password::new(SECRET)).unwrap();
        assert!(vault.move_to(&first(), kind, Persistence::NeverSave).is_err());
        assert!(vault.session.is_empty(), "the session copy is taken back");
        assert_eq!(vault.persistence(&first(), kind), Persistence::Save);

        let vault = SecretVault::new(Refusing {
            refuse_set: true,
            ..Refusing::default()
        });
        vault
            .remember(&first(), kind, &Password::new(SECRET), Persistence::NeverSave)
            .unwrap();
        assert!(vault.move_to(&first(), kind, Persistence::Save).is_err());
        assert!(vault.in_session(&first(), kind));
    }

    #[test]
    fn keeping_a_secret_for_the_session_is_undone_when_the_saved_copy_stays() {
        let kind = SecretKind::DatabasePassword;
        let vault = SecretVault::new(Refusing {
            refuse_delete: true,
            ..Refusing::default()
        });
        vault.saved.held.set(&first(), kind, &Password::new(SECRET)).unwrap();
        let refused = vault.remember(&first(), kind, &Password::new("other"), Persistence::NeverSave);
        assert!(refused.is_err());
        assert!(vault.session.is_empty());
        assert_eq!(vault.get(&first(), kind).unwrap(), Some(Password::new(SECRET)));
    }

    #[test]
    fn deleting_a_connection_tries_every_kind_and_reports_the_first_failure() {
        let secrets = FailingDeletes {
            attempts: AtomicUsize::new(0),
        };
        let error = delete_connection_secrets(&secrets, &first()).unwrap_err();
        assert_eq!(secrets.attempts.load(Ordering::Relaxed), 3);
        assert_eq!(error.kind, SecretKind::DatabasePassword);
        assert_eq!(
            error.to_string(),
            "could not delete the database password of connection 7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f: locked"
        );
    }

    #[test]
    fn memory_secrets_are_shareable_across_threads() {
        let secrets: Arc<dyn Secrets> = Arc::new(MemorySecrets::new());
        let writer = Arc::clone(&secrets);
        std::thread::spawn(move || writer.set(&first(), SecretKind::SshPassword, &Password::new(SECRET)))
            .join()
            .unwrap()
            .unwrap();
        assert_eq!(
            secrets.get(&first(), SecretKind::SshPassword).unwrap(),
            Some(Password::new(SECRET))
        );
    }

    #[test]
    fn never_save_keeps_the_secret_in_memory_only() {
        let vault = SecretVault::new(MemorySecrets::new());
        vault
            .remember(
                &first(),
                SecretKind::DatabasePassword,
                &Password::new(SECRET),
                Persistence::NeverSave,
            )
            .unwrap();

        assert_eq!(
            vault.get(&first(), SecretKind::DatabasePassword).unwrap(),
            Some(Password::new(SECRET))
        );
        assert!(vault.saved.is_empty());
    }

    #[test]
    fn choosing_never_save_removes_a_saved_secret_and_saving_drops_the_session_copy() {
        let vault = SecretVault::new(MemorySecrets::new());
        let kind = SecretKind::KeyPassphrase;
        vault
            .remember(&first(), kind, &Password::new("saved"), Persistence::Save)
            .unwrap();
        assert_eq!(vault.saved.get(&first(), kind).unwrap(), Some(Password::new("saved")));
        assert!(vault.session.is_empty());

        vault
            .remember(&first(), kind, &Password::new("session"), Persistence::NeverSave)
            .unwrap();
        assert_eq!(vault.saved.get(&first(), kind).unwrap(), None);
        assert_eq!(vault.get(&first(), kind).unwrap(), Some(Password::new("session")));

        vault
            .remember(&first(), kind, &Password::new("saved again"), Persistence::Save)
            .unwrap();
        assert!(vault.session.is_empty());
        assert_eq!(vault.get(&first(), kind).unwrap(), Some(Password::new("saved again")));
    }

    #[test]
    fn forgetting_one_kind_removes_it_from_both_stores_and_keeps_the_others() {
        let vault = SecretVault::new(MemorySecrets::new());
        let password = SecretKind::DatabasePassword;
        let passphrase = SecretKind::KeyPassphrase;
        vault
            .remember(&first(), password, &Password::new("saved"), Persistence::Save)
            .unwrap();
        vault
            .remember(&first(), passphrase, &Password::new("kept"), Persistence::NeverSave)
            .unwrap();
        vault.forget(&first(), password).unwrap();
        assert_eq!(vault.get(&first(), password).unwrap(), None);
        assert_eq!(vault.get(&first(), passphrase).unwrap(), Some(Password::new("kept")));
        vault.forget(&first(), password).unwrap();
        vault.forget(&first(), passphrase).unwrap();
        assert!(vault.saved.is_empty() && vault.session.is_empty());
    }

    #[test]
    fn the_session_secret_wins_over_a_saved_one() {
        let saved = MemorySecrets::new();
        saved
            .set(&first(), SecretKind::DatabasePassword, &Password::new("saved"))
            .unwrap();
        let vault = SecretVault::new(saved);
        vault
            .session
            .set(&first(), SecretKind::DatabasePassword, &Password::new("session"))
            .unwrap();
        assert_eq!(
            vault.get(&first(), SecretKind::DatabasePassword).unwrap(),
            Some(Password::new("session"))
        );
    }

    #[test]
    fn forgetting_a_connection_clears_saved_and_session_secrets() {
        let vault = SecretVault::new(MemorySecrets::new());
        vault
            .remember(
                &first(),
                SecretKind::DatabasePassword,
                &Password::new(SECRET),
                Persistence::Save,
            )
            .unwrap();
        vault
            .remember(
                &first(),
                SecretKind::SshPassword,
                &Password::new(SECRET),
                Persistence::NeverSave,
            )
            .unwrap();
        vault
            .remember(
                &second(),
                SecretKind::SshPassword,
                &Password::new(SECRET),
                Persistence::NeverSave,
            )
            .unwrap();

        vault.forget_connection(&first()).unwrap();

        for kind in SecretKind::ALL {
            assert_eq!(vault.get(&first(), kind).unwrap(), None);
        }
        assert_eq!(
            vault.get(&second(), SecretKind::SshPassword).unwrap(),
            Some(Password::new(SECRET))
        );
    }

    #[test]
    fn no_secret_reaches_debug_display_or_errors() {
        let vault = SecretVault::new(MemorySecrets::new());
        vault
            .remember(
                &first(),
                SecretKind::DatabasePassword,
                &Password::new(SECRET),
                Persistence::Save,
            )
            .unwrap();
        vault
            .remember(
                &first(),
                SecretKind::SshPassword,
                &Password::new(SECRET),
                Persistence::NeverSave,
            )
            .unwrap();
        let read = vault.get(&first(), SecretKind::DatabasePassword).unwrap();
        let error = SecretsError::new(SecretOp::Read, &first(), SecretKind::KeyPassphrase, "denied");

        let printed = [
            format!("{vault:?}"),
            format!("{vault:#?}"),
            format!("{read:?}"),
            format!("{error:?}"),
            error.to_string(),
        ];
        for text in &printed {
            assert!(!text.contains(SECRET), "{text}");
        }
        assert_eq!(printed[2], "Some(Password(<redacted>))");
    }

    #[test]
    fn storing_a_secret_leaves_the_saved_config_secret_free() {
        let config = ConnectionConfig::new("local", DriverKind::Postgres);
        let vault = SecretVault::new(MemorySecrets::new());
        vault
            .remember(
                &config.id,
                SecretKind::DatabasePassword,
                &Password::new(SECRET),
                Persistence::Save,
            )
            .unwrap();
        let json = serde_json::to_string(&config).unwrap();
        assert!(!json.contains(SECRET), "{json}");
        assert_eq!(config.secret_field(), None);
    }

    #[test]
    fn wiping_zeroes_every_byte() {
        let bytes = wiped(SECRET.to_owned());
        assert_eq!(bytes.len(), SECRET.len());
        assert!(bytes.iter().all(|&byte| byte == 0));
    }
}
