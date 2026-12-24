use std::collections::BTreeSet;
use std::fmt;

use super::config::{ConnectionConfig, ConnectionGroup, UnknownFields, is_secret_option};
use super::id::ConnectionId;
use super::store::{ConnectionStore, StoreError};

/// What of a connection may leave this Mac: what this build understands, without anything whose
/// name says it holds a secret, and without when it was last used here.
fn portable(config: &ConnectionConfig) -> ConnectionConfig {
    let mut config = config.clone();
    config.options.retain(|name, _| !is_secret_option(name));
    config.unknown = UnknownFields::new();
    config.tls.unknown = UnknownFields::new();
    if let Some(ssh) = &mut config.ssh {
        ssh.unknown = UnknownFields::new();
    }
    config.last_used_at = None;
    config
}

fn portable_group(group: &ConnectionGroup) -> ConnectionGroup {
    ConnectionGroup {
        unknown: UnknownFields::new(),
        ..group.clone()
    }
}

/// The connections of `store` that `keep` picks, as portable, with the groups they are in.
fn portable_store(
    store: &ConnectionStore,
    keep: impl Fn(&ConnectionConfig) -> bool,
) -> Result<ConnectionStore, StoreError> {
    let picked: Vec<ConnectionConfig> = store
        .connections()
        .iter()
        .filter(|config| keep(config))
        .map(portable)
        .collect();
    let mut out = ConnectionStore::new();
    for group in store.groups() {
        if picked.iter().any(|config| config.group_id.as_ref() == Some(&group.id)) {
            out.insert_group(portable_group(group))?;
        }
    }
    for config in picked {
        out.create(config)?;
    }
    Ok(out)
}

/// The connections `ids` of `store` as a file to share, with their groups and never a password
/// or a passphrase.
pub fn export_connections(store: &ConnectionStore, ids: &BTreeSet<ConnectionId>) -> Result<Vec<u8>, StoreError> {
    portable_store(store, |config| ids.contains(&config.id))?.to_bytes()
}

/// Why a file could not be imported. It says nothing of what the file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    NotAnExport,
    NewerVersion,
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAnExport => "the file does not hold connections exported from Quary",
            Self::NewerVersion => "the file was exported by a newer version of Quary",
        })
    }
}

impl std::error::Error for ImportError {}

/// What to do with a connection in the file whose id is saved with other settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConflict {
    /// The saved one stays as it is.
    KeepSaved,
    /// The file's settings take the place of the saved ones.
    Replace,
    /// The file's is added under a new id and name.
    KeepBoth,
}

/// What a merge did, in numbers of connections.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Merged {
    pub added: usize,
    pub replaced: usize,
    /// Saved with other settings, and left alone.
    pub kept: usize,
    /// Saved with the same settings already.
    pub unchanged: usize,
}

/// The connections read from an exported file, without any secret someone put in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Import {
    contents: ConnectionStore,
}

impl Import {
    pub fn read(bytes: &[u8]) -> Result<Import, ImportError> {
        let file = ConnectionStore::from_bytes(bytes).map_err(|err| match err {
            StoreError::UnsupportedVersion { .. } => ImportError::NewerVersion,
            _ => ImportError::NotAnExport,
        })?;
        let contents = portable_store(&file, |_| true).map_err(|_| ImportError::NotAnExport)?;
        Ok(Import { contents })
    }

    pub fn connections(&self) -> &[ConnectionConfig] {
        self.contents.connections()
    }

    /// The connections in the file that `store` has with other settings.
    pub fn conflicts<'a>(&'a self, store: &'a ConnectionStore) -> impl Iterator<Item = &'a ConnectionConfig> + 'a {
        self.connections().iter().filter(move |config| {
            store
                .connection(&config.id)
                .is_some_and(|saved| portable(saved) != **config)
        })
    }

    /// `store` with the file's connections merged in by id: a new one is added, one saved with
    /// the same settings changes nothing, and `on_conflict` settles the rest. A group is matched
    /// by id too, and a saved one keeps its name.
    pub fn merge(
        &self,
        store: &ConnectionStore,
        on_conflict: OnConflict,
    ) -> Result<(ConnectionStore, Merged), StoreError> {
        let mut out = store.clone();
        let mut merged = Merged::default();
        for config in self.connections() {
            let Some(saved) = store.connection(&config.id) else {
                self.add(&mut out, config.clone())?;
                merged.added += 1;
                continue;
            };
            if portable(saved) == *config {
                merged.unchanged += 1;
                continue;
            }
            match on_conflict {
                OnConflict::KeepSaved => merged.kept += 1,
                OnConflict::Replace => {
                    let mut replacing = config.clone();
                    replacing.last_used_at = saved.last_used_at;
                    replacing.unknown = saved.unknown.clone();
                    self.bring_group(&mut out, &replacing)?;
                    out.update(replacing)?;
                    merged.replaced += 1;
                }
                OnConflict::KeepBoth => {
                    let mut copy = config.clone();
                    copy.id = ConnectionId::generate();
                    copy.name.push_str(" (imported)");
                    self.add(&mut out, copy)?;
                    merged.added += 1;
                }
            }
        }
        Ok((out, merged))
    }

    fn add(&self, out: &mut ConnectionStore, config: ConnectionConfig) -> Result<(), StoreError> {
        self.bring_group(out, &config)?;
        out.create(config)
    }

    fn bring_group(&self, out: &mut ConnectionStore, config: &ConnectionConfig) -> Result<(), StoreError> {
        match config.group_id.as_ref().and_then(|id| self.contents.group(id)) {
            Some(group) if out.group(&group.id).is_none() => out.insert_group(group.clone()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
