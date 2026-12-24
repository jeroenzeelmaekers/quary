use super::*;
use crate::connection::{Environment, SshSettings, Timestamp};
use crate::driver::DriverKind;

const SECRET: &str = "hunter2";

fn connection(name: &str) -> ConnectionConfig {
    let mut config = ConnectionConfig::new(name, DriverKind::Postgres);
    config.host = "db.example.com".into();
    config
}

/// Two connections in a group of their own each, and one in none.
fn store() -> ConnectionStore {
    let mut store = ConnectionStore::new();
    for name in ["Orders", "Billing"] {
        let mut config = connection(name);
        config.group_id = Some(store.create_group(format!("{name} team")));
        store.create(config).unwrap();
    }
    store.create(connection("Scratch")).unwrap();
    store
}

fn id_of(store: &ConnectionStore, name: &str) -> ConnectionId {
    store
        .connections()
        .iter()
        .find(|config| config.name == name)
        .unwrap()
        .id
        .clone()
}

fn all(store: &ConnectionStore) -> BTreeSet<ConnectionId> {
    store.connections().iter().map(|config| config.id.clone()).collect()
}

fn exported(store: &ConnectionStore) -> Import {
    Import::read(&export_connections(store, &all(store)).unwrap()).unwrap()
}

fn names(store: &ConnectionStore) -> Vec<&str> {
    store.connections().iter().map(|config| config.name.as_str()).collect()
}

/// `store` with the connection `name` moved to another host.
fn moved(store: &ConnectionStore, name: &str) -> ConnectionStore {
    let mut changed = store.clone();
    let mut config = store.connection(&id_of(store, name)).unwrap().clone();
    config.host = "elsewhere.example.com".into();
    config.environment = Environment::Production;
    changed.update(config).unwrap();
    changed
}

/// A stored document whose one connection has a secret everywhere a hand can put one.
fn tampered() -> Vec<u8> {
    format!(
        r#"{{"version":1,"password":"{SECRET}",
        "groups":[{{"id":"7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e50","name":"Team","token":"{SECRET}"}}],
        "connections":[{{"id":"7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e5f","name":"Orders","driver":"postgres",
        "host":"localhost","created_at":5,"group_id":"7f3c1a52-9b1e-4c7a-8d2f-0a1b2c3d4e50",
        "password":"{SECRET}","auth":{{"password":"{SECRET}"}},
        "options":{{"sslpassword":"{SECRET}","application_name":"quary"}},
        "tls":{{"key_passphrase":"{SECRET}"}},
        "ssh":{{"host":"bastion","passphrase":"{SECRET}"}}}}]}}"#
    )
    .into_bytes()
}

#[test]
fn an_export_holds_the_chosen_connections_and_only_their_groups() {
    let store = store();
    let chosen = BTreeSet::from([id_of(&store, "Orders")]);
    let import = Import::read(&export_connections(&store, &chosen).unwrap()).unwrap();
    assert_eq!(names(&import.contents), ["Orders"]);
    let groups: Vec<_> = import.contents.groups().iter().map(|g| g.name.as_str()).collect();
    assert_eq!(groups, ["Orders team"]);
}

#[test]
fn an_export_never_holds_a_password_or_a_passphrase() {
    let store = ConnectionStore::from_bytes(&tampered()).unwrap();
    assert!(String::from_utf8(store.to_bytes().unwrap()).unwrap().contains(SECRET));
    let text = String::from_utf8(export_connections(&store, &all(&store)).unwrap()).unwrap();
    assert!(!text.contains(SECRET), "{text}");
    assert!(text.contains("application_name") && text.contains("bastion"), "{text}");
}

#[test]
fn an_import_leaves_out_secrets_a_file_holds() {
    let import = Import::read(&tampered()).unwrap();
    assert!(!format!("{import:?}").contains(SECRET));
    let (merged, _) = import.merge(&ConnectionStore::new(), OnConflict::KeepSaved).unwrap();
    let text = String::from_utf8(merged.to_bytes().unwrap()).unwrap();
    assert!(!text.contains(SECRET), "{text}");
}

#[test]
fn an_export_leaves_out_when_a_connection_was_last_used() {
    let mut store = store();
    let id = id_of(&store, "Orders");
    store.mark_used(&id, Timestamp::now()).unwrap();
    assert!(exported(&store).connections().iter().all(|c| c.last_used_at.is_none()));
}

#[test]
fn an_import_into_an_empty_store_adds_everything_with_its_group() {
    let store = store();
    let (merged, outcome) = exported(&store)
        .merge(&ConnectionStore::new(), OnConflict::KeepSaved)
        .unwrap();
    assert_eq!(names(&merged), ["Orders", "Billing", "Scratch"]);
    assert_eq!(merged.groups(), store.groups());
    assert_eq!(
        outcome,
        Merged {
            added: 3,
            ..Merged::default()
        }
    );
}

#[test]
fn importing_what_is_already_saved_changes_nothing() {
    let mut store = store();
    let import = exported(&store);
    let id = id_of(&store, "Orders");
    store.mark_used(&id, Timestamp::now()).unwrap();
    assert_eq!(import.conflicts(&store).count(), 0);
    for on_conflict in [OnConflict::KeepSaved, OnConflict::Replace, OnConflict::KeepBoth] {
        let (merged, outcome) = import.merge(&store, on_conflict).unwrap();
        assert_eq!(merged, store);
        assert_eq!(outcome.unchanged, 3);
    }
}

#[test]
fn a_saved_connection_with_other_settings_is_a_conflict_that_stays_unless_replaced() {
    let store = store();
    let import = exported(&moved(&store, "Orders"));
    let conflicts: Vec<_> = import.conflicts(&store).map(|c| c.name.as_str()).collect();
    assert_eq!(conflicts, ["Orders"]);
    let (merged, outcome) = import.merge(&store, OnConflict::KeepSaved).unwrap();
    assert_eq!(merged, store);
    assert_eq!((outcome.kept, outcome.unchanged), (1, 2));
}

#[test]
fn replacing_takes_the_file_s_settings_under_the_same_id_and_in_place() {
    let mut store = store();
    let import = exported(&moved(&store, "Orders"));
    let id = id_of(&store, "Orders");
    store.mark_used(&id, Timestamp::now()).unwrap();
    let (merged, outcome) = import.merge(&store, OnConflict::Replace).unwrap();
    let replaced = merged.connection(&id).unwrap();
    assert_eq!(replaced.host, "elsewhere.example.com");
    assert_eq!(replaced.environment, Environment::Production);
    assert_eq!(replaced.last_used_at, store.connection(&id).unwrap().last_used_at);
    assert_eq!(names(&merged), names(&store));
    assert_eq!((outcome.replaced, outcome.unchanged), (1, 2));
}

#[test]
fn keeping_both_adds_the_file_s_under_a_new_id_and_name() {
    let store = store();
    let (merged, outcome) = exported(&moved(&store, "Orders"))
        .merge(&store, OnConflict::KeepBoth)
        .unwrap();
    let id = id_of(&store, "Orders");
    assert_eq!(merged.connection(&id), store.connection(&id));
    assert_eq!(names(&merged), ["Orders", "Billing", "Scratch", "Orders (imported)"]);
    assert_eq!(merged.groups(), store.groups());
    assert_eq!((outcome.added, outcome.unchanged), (1, 2));
}

#[test]
fn a_saved_group_keeps_its_name() {
    let mut store = store();
    let import = exported(&store);
    let group = store.groups()[0].id.clone();
    store.rename_group(&group, "Renamed").unwrap();
    let id = id_of(&store, "Orders");
    store.delete(&id).unwrap();
    let (merged, _) = import.merge(&store, OnConflict::KeepSaved).unwrap();
    assert_eq!(merged.group(&group).map(|g| g.name.as_str()), Some("Renamed"));
    assert_eq!(merged.connection(&id).and_then(|c| c.group_id.clone()), Some(group));
}

#[test]
fn the_ssh_tunnel_travels_with_its_connection() {
    let mut store = ConnectionStore::new();
    let mut config = connection("Tunnelled");
    config.ssh = Some(SshSettings {
        host: "bastion".into(),
        ..SshSettings::default()
    });
    store.create(config.clone()).unwrap();
    assert_eq!(exported(&store).connections(), [config]);
}

#[test]
fn a_file_that_is_not_an_export_is_refused_without_repeating_it() {
    let typo = format!(r#"{{"version":1,"connections":[{{"id":"{SECRET}"}}]}}"#);
    for text in ["", "[]", "{}", "not json", typo.as_str()] {
        assert_eq!(Import::read(text.as_bytes()), Err(ImportError::NotAnExport), "{text}");
    }
    assert_eq!(Import::read(br#"{"version":99}"#), Err(ImportError::NewerVersion));
}
