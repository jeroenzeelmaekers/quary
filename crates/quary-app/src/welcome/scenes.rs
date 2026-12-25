//! The welcome window's headless scenes: generated connections on `localhost` and
//! `example.com`, nothing real.

use std::sync::Arc;

use quary_core::connection::{ConnectionConfig, ConnectionStore, DriverKind, Environment, GroupId, Step};
use quary_core::secrets::MemorySecrets;
use rune::TextEdit;

use crate::state::AppState;
use crate::windows::{MAIN, Role};

use super::{Saved, Welcome};

struct Sample {
    name: &'static str,
    host: &'static str,
    database: Option<&'static str>,
    environment: Environment,
    colour: Option<&'static str>,
    driver: DriverKind,
}

const fn sample(
    name: &'static str,
    host: &'static str,
    database: Option<&'static str>,
    environment: Environment,
) -> Sample {
    Sample {
        name,
        host,
        database,
        environment,
        colour: None,
        driver: DriverKind::Postgres,
    }
}

fn add(store: &mut ConnectionStore, group: Option<&GroupId>, sample: Sample) {
    let mut config = ConnectionConfig::new(sample.name, sample.driver);
    config.host = sample.host.to_owned();
    config.database = sample.database.map(str::to_owned);
    config.environment = sample.environment;
    config.colour = sample.colour.map(str::to_owned);
    config.group_id = group.cloned();
    let _ = store.create(config);
}

/// Two groups and a few ungrouped connections, one of each environment.
pub fn populated() -> ConnectionStore {
    let mut store = ConnectionStore::new();
    let shop = store.create_group("Example Shop");
    let analytics = store.create_group("Analytics");
    add(
        &mut store,
        None,
        Sample {
            colour: Some("#30b0c7"),
            ..sample("Local shop", "localhost", Some("shop"), Environment::Local)
        },
    );
    add(
        &mut store,
        None,
        Sample {
            driver: DriverKind::Sqlite,
            ..sample("Notes file", "", Some("notes.db"), Environment::Local)
        },
    );
    add(
        &mut store,
        Some(&shop),
        sample(
            "Shop development",
            "dev.example.com",
            Some("shop"),
            Environment::Development,
        ),
    );
    add(
        &mut store,
        Some(&shop),
        sample(
            "Shop staging",
            "staging.example.com",
            Some("shop"),
            Environment::Staging,
        ),
    );
    add(
        &mut store,
        Some(&shop),
        Sample {
            colour: Some("#ff3b30"),
            ..sample(
                "Shop production",
                "db.example.com",
                Some("shop"),
                Environment::Production,
            )
        },
    );
    add(
        &mut store,
        Some(&analytics),
        sample(
            "Events warehouse",
            "warehouse.example.com",
            Some("events"),
            Environment::Production,
        ),
    );
    store
}

/// Shows the welcome window on `store`, with secrets kept in memory so a scene never reaches
/// the Keychain.
pub fn show(s: &mut AppState, store: ConnectionStore) {
    if let Some(Role::Workspace(id)) = s.windows.role(MAIN) {
        s.close_workspace(id);
    }
    s.windows.opened(MAIN, Role::Welcome);
    s.welcome = Welcome::with_secrets(Arc::new(MemorySecrets::new()));
    s.welcome.loaded(Saved::Loaded(store));
}

pub fn welcome(s: &mut AppState) {
    show(s, populated());
    for _ in 0..3 {
        s.welcome.step(Step::Down);
    }
}

pub fn empty(s: &mut AppState) {
    show(s, ConnectionStore::new());
}

/// The first run, before anything was saved.
pub fn first_run(s: &mut AppState) {
    empty(s);
    s.welcome.first_run = true;
}

pub fn searching(s: &mut AppState) {
    show(s, populated());
    s.welcome.search = TextEdit::new("shop");
    s.welcome.search.focused = true;
    s.welcome.reselect();
}
