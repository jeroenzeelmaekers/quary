//! The welcome window: the saved connections, each a click from a window of its own, and the
//! demo database. The form that adds and edits connections comes later.

mod view;

use quary_core::connection::{ConnectionConfig, ConnectionStore, FileStorage, Storage};

use crate::prefs;
use crate::state::AppState;

pub use view::view;

/// The connection store's file, in the app's folder beside the preferences.
pub const CONNECTIONS_FILE: &str = "connections.json";

/// The saved connections as the welcome window lists them.
#[derive(Debug, Default, PartialEq)]
pub enum Saved {
    #[default]
    Loading,
    Loaded(Vec<ConnectionConfig>),
    Failed(String),
}

#[derive(Default)]
pub struct Welcome {
    pub saved: Saved,
}

/// Reads the connection store off the UI thread, then lists what it holds.
pub fn load(s: &mut AppState) {
    let Some(host) = &s.host else { return };
    let Some(folder) = prefs::folder() else {
        s.welcome.saved = Saved::Loaded(Vec::new());
        return;
    };
    let app = host.app.clone();
    let storage = FileStorage::new(folder.join(CONNECTIONS_FILE));
    let spawned = rune::task::spawn("quary.welcome.load", move || {
        let saved = read(&storage);
        app.update(move |s, _| s.welcome.saved = saved);
    });
    if let Err(err) = spawned {
        s.welcome.saved = Saved::Failed(err.to_string());
    }
}

fn read(storage: &dyn Storage) -> Saved {
    match ConnectionStore::load(storage) {
        Ok(store) => Saved::Loaded(store.connections().to_vec()),
        Err(err) => Saved::Failed(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use quary_core::connection::{DriverKind, StorageError};

    use super::*;

    struct Held(Option<Vec<u8>>);

    impl Storage for Held {
        fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
            Ok(self.0.clone())
        }

        fn write(&self, _: &[u8]) -> Result<(), StorageError> {
            Ok(())
        }

        fn set_aside(&self) -> Result<String, StorageError> {
            Ok("aside".into())
        }
    }

    #[test]
    fn no_store_yet_lists_no_connections() {
        assert_eq!(read(&Held(None)), Saved::Loaded(Vec::new()));
    }

    #[test]
    fn the_store_s_connections_are_listed_in_its_order() {
        let mut store = ConnectionStore::new();
        for name in ["Local", "Staging"] {
            store
                .create(ConnectionConfig::new(name, DriverKind::Postgres))
                .expect("a fresh id");
        }
        let bytes = store.to_bytes().expect("the store serialises");
        let Saved::Loaded(listed) = read(&Held(Some(bytes))) else {
            panic!("the store loads");
        };
        let names: Vec<_> = listed.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Local", "Staging"]);
    }

    #[test]
    fn a_store_that_does_not_read_says_why() {
        assert!(matches!(read(&Held(Some(b"not json".to_vec()))), Saved::Failed(_)));
    }
}
