use super::config::{ConnectionConfig, ConnectionGroup, Environment};
use super::id::{ConnectionId, GroupId};
use super::store::ConnectionStore;
use crate::driver::DriverKind;

impl Environment {
    pub const ALL: [Environment; 4] = [Self::Local, Self::Development, Self::Staging, Self::Production];

    /// The tag the connection list shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Development => "Development",
            Self::Staging => "Staging",
            Self::Production => "Production",
        }
    }
}

impl DriverKind {
    /// The database's name as the interface shows it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::MySql => "MySQL",
            Self::MariaDb => "MariaDB",
            Self::Sqlite => "SQLite",
            Self::DuckDb => "DuckDB",
            Self::Demo => "Demo",
        }
    }
}

/// One section of the connection list: the ungrouped connections, or one group's.
#[derive(Debug, Clone, PartialEq)]
pub struct ListSection<'a> {
    pub group: Option<&'a ConnectionGroup>,
    pub connections: Vec<&'a ConnectionConfig>,
}

impl ListSection<'_> {
    pub fn group_id(&self) -> Option<&GroupId> {
        self.group.map(|group| &group.id)
    }
}

/// What a search matches a connection on: whitespace-separated words, each of which must appear,
/// ignoring case, in its name, host, database, user, driver, environment or group.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectionFilter {
    words: Vec<String>,
}

impl ConnectionFilter {
    pub fn new(query: &str) -> Self {
        Self {
            words: query.split_whitespace().map(str::to_lowercase).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn matches(&self, config: &ConnectionConfig, group: Option<&ConnectionGroup>) -> bool {
        if self.words.is_empty() {
            return true;
        }
        let fields = [
            Some(config.name.as_str()),
            Some(config.host.as_str()),
            config.database.as_deref(),
            config.user.as_deref(),
            Some(config.driver.label()),
            Some(config.environment.label()),
            group.map(|group| group.name.as_str()),
        ];
        let haystack: Vec<String> = fields.into_iter().flatten().map(str::to_lowercase).collect();
        self.words
            .iter()
            .all(|word| haystack.iter().any(|field| field.contains(word.as_str())))
    }
}

/// The list the welcome window shows: the ungrouped connections, then each group in the store's
/// order, each in the store's order. A search hides the connections it does not match and the
/// sections left empty; without one, an empty group still shows so connections can be moved
/// into it.
pub fn sections<'a>(store: &'a ConnectionStore, filter: &ConnectionFilter) -> Vec<ListSection<'a>> {
    let groups = std::iter::once(None).chain(store.groups().iter().map(Some));
    groups
        .map(|group| ListSection {
            group,
            connections: store
                .connections_in(group.map(|g| &g.id))
                .filter(|config| filter.matches(config, group))
                .collect(),
        })
        .filter(|section| !section.connections.is_empty() || (filter.is_empty() && section.group.is_some()))
        .collect()
}

/// The ids of the connections a keyboard can reach, top to bottom: those of every section that
/// is not collapsed.
pub fn reachable(sections: &[ListSection<'_>], collapsed: impl Fn(Option<&GroupId>) -> bool) -> Vec<ConnectionId> {
    sections
        .iter()
        .filter(|section| !collapsed(section.group_id()))
        .flat_map(|section| section.connections.iter().map(|config| config.id.clone()))
        .collect()
}

/// A move of the selection through the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
    First,
    Last,
}

/// Where the selection lands after `step` from `current` among `ids`. Up from nothing picks the
/// last, Down the first; the ends hold.
pub fn step(ids: &[ConnectionId], current: Option<&ConnectionId>, step: Step) -> Option<ConnectionId> {
    let at = current.and_then(|id| ids.iter().position(|other| other == id));
    let last = ids.len().checked_sub(1)?;
    let to = match (step, at) {
        (Step::First, _) | (Step::Down, None) => 0,
        (Step::Last, _) | (Step::Up, None) => last,
        (Step::Up, Some(at)) => at.saturating_sub(1),
        (Step::Down, Some(at)) => (at + 1).min(last),
    };
    ids.get(to).cloned()
}

/// The selection once the list changed: `current` while it is still in `ids`, else the first.
pub fn keep(ids: &[ConnectionId], current: Option<&ConnectionId>) -> Option<ConnectionId> {
    match current {
        Some(id) if ids.contains(id) => Some(id.clone()),
        _ => ids.first().cloned(),
    }
}

/// The selection once `removed` is gone from `ids`: the connection after it, else the one
/// before it, else none.
pub fn after_removing(ids: &[ConnectionId], removed: &ConnectionId) -> Option<ConnectionId> {
    let at = ids.iter().position(|id| id == removed)?;
    ids.get(at + 1)
        .or_else(|| at.checked_sub(1).and_then(|before| ids.get(before)))
        .cloned()
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
