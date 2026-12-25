use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::config::{ConnectionConfig, ConnectionGroup, UnknownFields};
use super::id::{ConnectionId, GroupId, Timestamp};
use crate::driver::DriverKind;
use crate::storage::{Storage, StorageError, without_byte_order_mark};

/// Rewrites a document from one schema version to the next.
pub type Migration = fn(&mut Map<String, Value>) -> Result<(), String>;

/// The versions of `connections.json` this build reads: version 1 plus one per migration.
#[derive(Debug, Clone, Copy)]
pub struct Schema {
    migrations: &'static [Migration],
}

impl Schema {
    /// The schema this build writes.
    pub const CURRENT: Schema = Schema::new(&[]);

    /// `migrations[n]` takes a document from version `n + 1` to version `n + 2`.
    pub const fn new(migrations: &'static [Migration]) -> Self {
        Self { migrations }
    }

    pub fn version(&self) -> u32 {
        u32::try_from(self.migrations.len()).map_or(u32::MAX, |count| count.saturating_add(1))
    }

    fn upgrade(&self, document: &mut Map<String, Value>, from: u32) -> Result<(), StoreError> {
        let first = usize::try_from(from.saturating_sub(1)).unwrap_or(usize::MAX);
        for (migration, version) in self.migrations.iter().skip(first).zip(from..) {
            migration(document).map_err(|reason| {
                unrecognised(format!(
                    "migrating from version {version} to {} failed: {reason}",
                    version + 1
                ))
            })?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    Storage(StorageError),
    /// The stored bytes are not a JSON object with a version. `kept_as` says where they were
    /// moved to.
    Corrupt {
        reason: String,
        kept_as: Option<String>,
    },
    /// The stored document is well formed and of a supported version, but holds something this
    /// build does not understand; it is left untouched.
    Unrecognised {
        reason: String,
    },
    /// The stored document was written by a newer build; it is left untouched.
    UnsupportedVersion {
        found: u64,
        supported: u32,
    },
    Encode(String),
    UnknownConnection(ConnectionId),
    DuplicateConnection(ConnectionId),
    UnknownGroup(GroupId),
    DuplicateGroup(GroupId),
    /// The demo kind is generated data, not a connection that can be saved.
    DemoConnection(ConnectionId),
    SecretField {
        connection: ConnectionId,
        field: String,
    },
    /// An extra option names something the connection has a field for.
    OverridingOption(&'static str),
}

fn unrecognised(reason: String) -> StoreError {
    StoreError::Unrecognised { reason }
}

fn corrupt(reason: String) -> StoreError {
    StoreError::Corrupt { reason, kept_as: None }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(error) => error.fmt(f),
            Self::Corrupt { reason, kept_as } => {
                write!(f, "the connections file is not valid: {reason}")?;
                match kept_as {
                    Some(path) => write!(f, "; it was kept as {path}"),
                    None => Ok(()),
                }
            }
            Self::Unrecognised { reason } => write!(
                f,
                "the connections file holds something this build does not understand: {reason}; it was left \
                 untouched"
            ),
            Self::UnsupportedVersion { found, supported } => write!(
                f,
                "the connections file has version {found}, but this build reads up to version \
                 {supported}; it was left untouched"
            ),
            Self::Encode(reason) => write!(f, "could not encode the connections: {reason}"),
            Self::UnknownConnection(id) => write!(f, "there is no connection with id {id}"),
            Self::DuplicateConnection(id) => {
                write!(f, "a connection with id {id} already exists")
            }
            Self::UnknownGroup(id) => write!(f, "there is no group with id {id}"),
            Self::DuplicateGroup(id) => write!(f, "a group with id {id} already exists"),
            Self::DemoConnection(id) => {
                write!(f, "connection {id} is a demo, which cannot be saved")
            }
            Self::SecretField { connection, field } => write!(
                f,
                "'{field}' of connection {connection} holds a secret; secrets belong in the keychain"
            ),
            Self::OverridingOption(option) => write!(
                f,
                "the option {option} could send the connection elsewhere than its fields say; remove it from \
                 the URL"
            ),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<StorageError> for StoreError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

#[derive(Serialize, Deserialize)]
struct Document {
    version: u32,
    #[serde(default)]
    groups: Vec<ConnectionGroup>,
    #[serde(default)]
    connections: Vec<ConnectionConfig>,
    #[serde(flatten)]
    unknown: UnknownFields,
}

/// The saved connections and their groups, in display order.
///
/// Groups are ordered as listed. Connections live in one list; a group's connections, and the
/// ungrouped ones, are shown in the order they appear in it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ConnectionStore {
    groups: Vec<ConnectionGroup>,
    connections: Vec<ConnectionConfig>,
    unknown: UnknownFields,
}

impl ConnectionStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, StoreError> {
        Self::from_bytes_with(bytes, &Schema::CURRENT)
    }

    pub fn from_bytes_with(bytes: &[u8], schema: &Schema) -> Result<Self, StoreError> {
        let value: Value =
            serde_json::from_slice(without_byte_order_mark(bytes)).map_err(|error| corrupt(error.to_string()))?;
        let Value::Object(mut document) = value else {
            return Err(corrupt("the top level is not a JSON object".to_string()));
        };
        let found = match document.get("version") {
            Some(version) => version
                .as_u64()
                .filter(|found| *found >= 1)
                .ok_or_else(|| corrupt(format!("\"version\" is {version}, not a positive whole number")))?,
            None => return Err(corrupt("there is no \"version\" field".to_string())),
        };
        let supported = schema.version();
        let from = u32::try_from(found)
            .ok()
            .filter(|found| *found <= supported)
            .ok_or(StoreError::UnsupportedVersion { found, supported })?;
        schema.upgrade(&mut document, from)?;
        document.insert("version".to_string(), Value::from(supported));
        let document: Document =
            serde_json::from_value(Value::Object(document)).map_err(|error| unrecognised(error.to_string()))?;
        let mut store = Self {
            groups: document.groups,
            connections: document.connections,
            unknown: document.unknown,
        };
        store.check_consistency()?;
        store.ungroup_strays();
        Ok(store)
    }

    fn check_consistency(&self) -> Result<(), StoreError> {
        for (index, group) in self.groups.iter().enumerate() {
            if self.groups[..index].iter().any(|seen| seen.id == group.id) {
                return Err(unrecognised(format!("group id {} appears twice", group.id)));
            }
        }
        for (index, connection) in self.connections.iter().enumerate() {
            if self.connections[..index].iter().any(|seen| seen.id == connection.id) {
                return Err(unrecognised(format!("connection id {} appears twice", connection.id)));
            }
        }
        Ok(())
    }

    fn ungroup_strays(&mut self) {
        let groups = &self.groups;
        for connection in &mut self.connections {
            if let Some(id) = &connection.group_id
                && !groups.iter().any(|group| &group.id == id)
            {
                connection.group_id = None;
            }
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, StoreError> {
        self.to_bytes_with(&Schema::CURRENT)
    }

    pub fn to_bytes_with(&self, schema: &Schema) -> Result<Vec<u8>, StoreError> {
        let document = Document {
            version: schema.version(),
            groups: self.groups.clone(),
            connections: self.connections.clone(),
            unknown: self.unknown.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&document).map_err(|error| StoreError::Encode(error.to_string()))?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// Reads the store. Nothing stored yet is an empty store. Bytes that are not a versioned JSON
    /// object are set aside and reported; a document this build cannot fully understand is
    /// reported and left where it is. Neither is ever overwritten.
    pub fn load(storage: &dyn Storage) -> Result<Self, StoreError> {
        Self::load_with(storage, &Schema::CURRENT)
    }

    pub fn load_with(storage: &dyn Storage, schema: &Schema) -> Result<Self, StoreError> {
        let Some(bytes) = storage.read()? else {
            return Ok(Self::new());
        };
        match Self::from_bytes_with(&bytes, schema) {
            Err(StoreError::Corrupt { reason, .. }) => {
                let kept_as = Some(storage.set_aside()?);
                Err(StoreError::Corrupt { reason, kept_as })
            }
            loaded => loaded,
        }
    }

    pub fn save(&self, storage: &dyn Storage) -> Result<(), StoreError> {
        self.save_with(storage, &Schema::CURRENT)
    }

    pub fn save_with(&self, storage: &dyn Storage, schema: &Schema) -> Result<(), StoreError> {
        Ok(storage.write(&self.to_bytes_with(schema)?)?)
    }

    pub fn connections(&self) -> &[ConnectionConfig] {
        &self.connections
    }

    pub fn groups(&self) -> &[ConnectionGroup] {
        &self.groups
    }

    pub fn connection(&self, id: &ConnectionId) -> Option<&ConnectionConfig> {
        self.connections.iter().find(|config| &config.id == id)
    }

    pub fn group(&self, id: &GroupId) -> Option<&ConnectionGroup> {
        self.groups.iter().find(|group| &group.id == id)
    }

    /// The connections of one group, or the ungrouped ones for `None`, in display order.
    pub fn connections_in<'a>(&'a self, group: Option<&'a GroupId>) -> impl Iterator<Item = &'a ConnectionConfig> + 'a {
        self.connections
            .iter()
            .filter(move |config| config.group_id.as_ref() == group)
    }

    fn position(&self, id: &ConnectionId) -> Result<usize, StoreError> {
        self.connections
            .iter()
            .position(|config| &config.id == id)
            .ok_or_else(|| StoreError::UnknownConnection(id.clone()))
    }

    fn group_position(&self, id: &GroupId) -> Result<usize, StoreError> {
        self.groups
            .iter()
            .position(|group| &group.id == id)
            .ok_or_else(|| StoreError::UnknownGroup(id.clone()))
    }

    fn check_storable(&self, config: &ConnectionConfig) -> Result<(), StoreError> {
        if let Some(group) = &config.group_id {
            self.group_position(group)?;
        }
        if config.driver == DriverKind::Demo {
            return Err(StoreError::DemoConnection(config.id.clone()));
        }
        match config.secret_field() {
            Some(field) => Err(StoreError::SecretField {
                connection: config.id.clone(),
                field: field.to_string(),
            }),
            None => match config.overriding_option() {
                Some(option) => Err(StoreError::OverridingOption(option)),
                None => Ok(()),
            },
        }
    }

    /// Adds a connection at the end of its group.
    pub fn create(&mut self, config: ConnectionConfig) -> Result<(), StoreError> {
        if self.connection(&config.id).is_some() {
            return Err(StoreError::DuplicateConnection(config.id));
        }
        self.check_storable(&config)?;
        self.connections.push(config);
        Ok(())
    }

    /// Replaces the connection with the same id, keeping its place in the list.
    pub fn update(&mut self, config: ConnectionConfig) -> Result<(), StoreError> {
        let position = self.position(&config.id)?;
        self.check_storable(&config)?;
        self.connections[position] = config;
        Ok(())
    }

    /// Copies a connection under a new id and name, right after the original, as never used.
    pub fn duplicate(&mut self, id: &ConnectionId, now: Timestamp) -> Result<ConnectionId, StoreError> {
        let position = self.position(id)?;
        let mut copy = self.connections[position].clone();
        copy.id = ConnectionId::generate();
        while self.connection(&copy.id).is_some() {
            copy.id = ConnectionId::generate();
        }
        copy.name = format!("{} copy", copy.name);
        copy.created_at = now;
        copy.last_used_at = None;
        let new_id = copy.id.clone();
        self.connections.insert(position + 1, copy);
        Ok(new_id)
    }

    pub fn delete(&mut self, id: &ConnectionId) -> Result<ConnectionConfig, StoreError> {
        let position = self.position(id)?;
        Ok(self.connections.remove(position))
    }

    /// Records that a connection was opened.
    pub fn mark_used(&mut self, id: &ConnectionId, now: Timestamp) -> Result<(), StoreError> {
        let position = self.position(id)?;
        self.connections[position].last_used_at = Some(now);
        Ok(())
    }

    /// Puts a connection at `index` among the connections of `group` (the ungrouped ones for
    /// `None`), moving it between groups when needed. An index past the end means last.
    pub fn move_connection(
        &mut self,
        id: &ConnectionId,
        group: Option<&GroupId>,
        index: usize,
    ) -> Result<(), StoreError> {
        if let Some(group) = group {
            self.group_position(group)?;
        }
        let position = self.position(id)?;
        let mut config = self.connections.remove(position);
        config.group_id = group.cloned();
        let mut members = self
            .connections
            .iter()
            .enumerate()
            .filter(|(_, other)| other.group_id.as_ref() == group)
            .map(|(position, _)| position);
        let target = match members.by_ref().nth(index) {
            Some(position) => position,
            None => self
                .connections
                .iter()
                .rposition(|other| other.group_id.as_ref() == group)
                .map_or(self.connections.len(), |last| last + 1),
        };
        self.connections.insert(target, config);
        Ok(())
    }

    /// Adds an empty group after the existing ones.
    pub fn create_group(&mut self, name: impl Into<String>) -> GroupId {
        let id = GroupId::generate();
        self.groups.push(ConnectionGroup {
            id: id.clone(),
            name: name.into(),
            unknown: UnknownFields::new(),
        });
        id
    }

    /// Adds a group that already has an id, after the existing ones.
    pub fn insert_group(&mut self, group: ConnectionGroup) -> Result<(), StoreError> {
        if self.group(&group.id).is_some() {
            return Err(StoreError::DuplicateGroup(group.id));
        }
        self.groups.push(group);
        Ok(())
    }

    pub fn rename_group(&mut self, id: &GroupId, name: impl Into<String>) -> Result<(), StoreError> {
        let position = self.group_position(id)?;
        self.groups[position].name = name.into();
        Ok(())
    }

    /// Removes a group. Its connections stay, ungrouped.
    pub fn delete_group(&mut self, id: &GroupId) -> Result<ConnectionGroup, StoreError> {
        let position = self.group_position(id)?;
        for config in &mut self.connections {
            if config.group_id.as_ref() == Some(id) {
                config.group_id = None;
            }
        }
        Ok(self.groups.remove(position))
    }

    /// Puts a group at `index` among the groups. An index past the end means last.
    pub fn move_group(&mut self, id: &GroupId, index: usize) -> Result<(), StoreError> {
        let position = self.group_position(id)?;
        let group = self.groups.remove(position);
        self.groups.insert(index.min(self.groups.len()), group);
        Ok(())
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
