use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::changes::{
    BESIDE_HOST_LENGTH, Groups, NAME_LENGTH, Note, PATH_LENGTH, cleaned, notes, one_line, shortened, whole_host,
};
use super::config::{ConnectionConfig, ConnectionGroup, TlsSettings, UnknownFields, is_secret_option};
use super::id::ConnectionId;
use super::store::{ConnectionStore, StoreError};
use super::url::format_connection_url;
use crate::driver::DriverKind;

/// A name as a file may give it, with a space for each line break and nothing else changed.
fn without_line_breaks(name: &str) -> String {
    let is_break = |c: char| matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}');
    if !name.contains(is_break) {
        return name.to_owned();
    }
    let lines: Vec<&str> = name
        .split(is_break)
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines.join(" ")
}

/// What of a connection may leave this Mac: what this build understands, without anything whose
/// name says it holds a secret, and without when it was last used here.
fn portable(config: &ConnectionConfig) -> ConnectionConfig {
    let mut config = config.clone();
    config.name = without_line_breaks(&config.name);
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
        name: without_line_breaks(&group.name),
        unknown: UnknownFields::new(),
        ..group.clone()
    }
}

/// The connections of `store` that `keep` picks, as portable, with the groups they are in.
fn portable_store(
    store: &ConnectionStore,
    keep: impl Fn(&ConnectionConfig) -> bool,
) -> Result<ConnectionStore, ExportError> {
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
        let name = config.name.clone();
        out.create(config).map_err(|reason| ExportError {
            connection: Some(name),
            reason,
        })?;
    }
    Ok(out)
}

/// Why connections could not be exported, and which one is the cause if it is one of them. It
/// repeats no option's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportError {
    pub connection: Option<String>,
    pub reason: StoreError,
}

impl From<StoreError> for ExportError {
    fn from(reason: StoreError) -> Self {
        Self {
            connection: None,
            reason,
        }
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(name) = &self.connection {
            write!(f, "in “{}”, ", one_line(name, NAME_LENGTH))?;
        }
        write!(f, "{}", self.reason)
    }
}

impl std::error::Error for ExportError {}

/// The connections `ids` of `store` as a file to share, with their groups and never a password
/// or a passphrase.
pub fn export_connections(store: &ConnectionStore, ids: &BTreeSet<ConnectionId>) -> Result<Vec<u8>, ExportError> {
    Ok(portable_store(store, |config| ids.contains(&config.id))?.to_bytes()?)
}

/// Why a file could not be imported. It says nothing of what the file holds, but for the name of
/// an option Quary knows and refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    NotAnExport,
    NewerVersion,
    TooLarge,
    /// An extra option names something the connection has a field for.
    OverridingOption(&'static str),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnExport => f.write_str("the file does not hold connections exported from Quary"),
            Self::NewerVersion => f.write_str("the file was exported by a newer version of Quary"),
            Self::TooLarge => write!(f, "the file is larger than {} MB", Import::MAX_BYTES / 1_000_000),
            Self::OverridingOption(option) => write!(
                f,
                "a connection in the file sets {option} as an extra option, which could send it elsewhere than \
                 it shows"
            ),
        }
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
    /// The largest file read: thousands of connections, and little enough to compare in a moment.
    pub const MAX_BYTES: usize = 1_000_000;

    pub fn read(bytes: &[u8]) -> Result<Import, ImportError> {
        if bytes.len() > Import::MAX_BYTES {
            return Err(ImportError::TooLarge);
        }
        let file = ConnectionStore::from_bytes(bytes).map_err(|err| match err {
            StoreError::UnsupportedVersion { .. } => ImportError::NewerVersion,
            _ => ImportError::NotAnExport,
        })?;
        let contents = portable_store(&file, |_| true).map_err(|err| match err.reason {
            StoreError::OverridingOption(option) => ImportError::OverridingOption(option),
            _ => ImportError::NotAnExport,
        })?;
        Ok(Import { contents })
    }

    /// Compares the file's connections with those in `store`, by id.
    pub fn review(self, store: ConnectionStore) -> Review {
        let saved: BTreeMap<_, _> = store.connections().iter().map(|saved| (&saved.id, saved)).collect();
        let mut standings = Vec::new();
        let mut conflicts = Vec::new();
        for file in self.contents.connections() {
            standings.push(match saved.get(&file.id) {
                None => Standing::New,
                Some(saved) if portable(&replacing(saved, file)) == portable(saved) => Standing::Same,
                Some(saved) => {
                    let groups = Groups {
                        saved: group_name(&store, saved),
                        file: group_name(&store, file).or_else(|| group_name(&self.contents, file)),
                    };
                    conflicts.push(Conflict::new(saved, file, &groups));
                    Standing::Differs
                }
            });
        }
        Review {
            file: self,
            store,
            standings,
            conflicts,
        }
    }
}

fn group_name<'a>(store: &'a ConnectionStore, config: &ConnectionConfig) -> Option<&'a str> {
    let group = store.group(config.group_id.as_ref()?)?;
    Some(&group.name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    New,
    Same,
    Differs,
}

/// A connection saved with other settings than the file has, as a person compares the two.
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    saved: ConnectionConfig,
    renamed: bool,
    moves: bool,
    pub name: String,
    pub name_in_file: String,
    /// Where it goes now, as a URL without options.
    pub address: String,
    pub address_in_file: String,
    /// Everything else Replace would change.
    pub notes: Vec<Note>,
}

impl Conflict {
    fn new(saved: &ConnectionConfig, file: &ConnectionConfig, groups: &Groups) -> Conflict {
        let (now, then) = (address(saved), address(file));
        let mut conflict = Conflict {
            saved: saved.clone(),
            renamed: without_line_breaks(&saved.name) != file.name,
            moves: now != then,
            name: one_line(&saved.name, NAME_LENGTH),
            name_in_file: one_line(&file.name, NAME_LENGTH),
            address: shown_address(saved),
            address_in_file: shown_address(file),
            notes: notes(saved, file, groups),
        };
        let unseen = match conflict.moves {
            true if conflict.address == conflict.address_in_file => "The address changes in a part that is not shown",
            false if !conflict.renamed && conflict.notes.is_empty() => "The same connection, written in another way",
            _ => return conflict,
        };
        conflict.notes.push(Note {
            text: unseen.to_owned(),
            weaker: false,
        });
        conflict
    }

    /// Whether the file has another name for it.
    pub fn renamed(&self) -> bool {
        self.renamed
    }

    /// Whether the file has another address for it.
    pub fn moves(&self) -> bool {
        self.moves
    }

    /// Whether Replace would take some of its protection away.
    pub fn weakens(&self) -> bool {
        self.notes.iter().any(|note| note.weaker)
    }
}

fn address(config: &ConnectionConfig) -> String {
    let mut plain = config.clone();
    plain.options.clear();
    plain.tls = TlsSettings::default();
    format_connection_url(&plain, None)
}

/// The address with its host and port in full, however long what stands around them is.
fn shown_address(config: &ConnectionConfig) -> String {
    let database = match config.driver {
        DriverKind::Sqlite | DriverKind::DuckDb => PATH_LENGTH,
        DriverKind::Postgres | DriverKind::MySql | DriverKind::MariaDb | DriverKind::Demo => BESIDE_HOST_LENGTH,
    };
    let mut shown = config.clone();
    shown.host = whole_host(&config.host);
    shown.user = config.user.as_deref().map(|user| shortened(user, BESIDE_HOST_LENGTH));
    shown.database = config.database.as_deref().map(|name| shortened(name, database));
    cleaned(&address(&shown)).replace("%E2%80%A6", "…")
}

/// A file's connections compared once with the saved ones, ready to merge into them.
#[derive(Debug, Clone, PartialEq)]
pub struct Review {
    file: Import,
    store: ConnectionStore,
    /// How each connection of the file stands, in its order.
    standings: Vec<Standing>,
    conflicts: Vec<Conflict>,
}

impl Review {
    /// The connections saved with other settings, in the file's order.
    pub fn conflicts(&self) -> &[Conflict] {
        &self.conflicts
    }

    /// The conflicts in the order to ask about them: first those Replace would protect less.
    pub fn riskiest_first(&self) -> Vec<&Conflict> {
        let mut conflicts: Vec<&Conflict> = self.conflicts.iter().collect();
        conflicts.sort_by_key(|conflict| !conflict.weakens());
        conflicts
    }

    /// How many connections Replace would protect less.
    pub fn weakened(&self) -> usize {
        self.conflicts.iter().filter(|conflict| conflict.weakens()).count()
    }

    /// Whether `store` still is what the file was compared with.
    pub fn is_current(&self, store: &ConnectionStore) -> bool {
        self.store == *store
    }

    /// The file again, to compare with what is saved now.
    pub fn into_import(self) -> Import {
        self.file
    }

    /// The saved connections with the file's merged in by id: a new one is added, one saved with
    /// the same settings changes nothing, and `on_conflict` settles the rest. A group is matched
    /// by id too, and a saved one keeps its name.
    pub fn merge(&self, on_conflict: OnConflict) -> Result<(ConnectionStore, Merged), StoreError> {
        let mut out = self.store.clone();
        let mut merged = Merged::default();
        let mut conflicts = self.conflicts.iter();
        for (config, standing) in self.file.contents.connections().iter().zip(&self.standings) {
            let conflict = match standing {
                Standing::New => {
                    self.add(&mut out, config.clone())?;
                    merged.added += 1;
                    continue;
                }
                Standing::Same => {
                    merged.unchanged += 1;
                    continue;
                }
                Standing::Differs => conflicts.next(),
            };
            match (on_conflict, conflict) {
                (OnConflict::KeepSaved, _) | (_, None) => merged.kept += 1,
                (OnConflict::Replace, Some(conflict)) => {
                    let replacing = replacing(&conflict.saved, config);
                    self.bring_group(&mut out, &replacing)?;
                    out.update(replacing)?;
                    merged.replaced += 1;
                }
                (OnConflict::KeepBoth, Some(_)) => {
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
        match config.group_id.as_ref().and_then(|id| self.file.contents.group(id)) {
            Some(group) if out.group(&group.id).is_none() => out.insert_group(group.clone()),
            _ => Ok(()),
        }
    }
}

/// The file's settings in place of the saved ones, keeping what is not a setting of the connection:
/// when it was made and last used, whether its history is recorded, and the fields a newer version
/// saved.
fn replacing(saved: &ConnectionConfig, file: &ConnectionConfig) -> ConnectionConfig {
    let mut config = file.clone();
    config.created_at = saved.created_at;
    config.last_used_at = saved.last_used_at;
    config.no_history = saved.no_history;
    config.unknown = saved.unknown.clone();
    config.tls.unknown = saved.tls.unknown.clone();
    if let (Some(ssh), Some(saved)) = (&mut config.ssh, &saved.ssh) {
        ssh.unknown = saved.unknown.clone();
    }
    config
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
