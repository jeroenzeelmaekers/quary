use std::cell::RefCell;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::*;
use crate::connection::{
    DriverKind, Environment, SafeMode, SshSettings, TlsMode, format_connection_url, parse_connection_url,
};
use crate::storage::FileStorage;
use crate::storage::test_support::TempDir;

#[derive(Default)]
struct MemoryStorage {
    current: RefCell<Option<Vec<u8>>>,
    aside: RefCell<Vec<Vec<u8>>>,
    writes: RefCell<usize>,
    fail_writes: bool,
}

impl MemoryStorage {
    fn holding(bytes: &[u8]) -> Self {
        Self {
            current: RefCell::new(Some(bytes.to_vec())),
            ..Self::default()
        }
    }

    fn text(&self) -> String {
        String::from_utf8(self.current.borrow().clone().unwrap_or_default()).unwrap()
    }
}

impl Storage for MemoryStorage {
    fn read(&self) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.current.borrow().clone())
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StorageError> {
        if self.fail_writes {
            return Err(StorageError::new("write", "memory", "disk full"));
        }
        *self.writes.borrow_mut() += 1;
        *self.current.borrow_mut() = Some(bytes.to_vec());
        Ok(())
    }

    fn set_aside(&self) -> Result<String, StorageError> {
        let bytes = self
            .current
            .borrow_mut()
            .take()
            .ok_or_else(|| StorageError::new("set aside", "memory", "nothing stored"))?;
        self.aside.borrow_mut().push(bytes);
        Ok(format!("aside-{}", self.aside.borrow().len()))
    }
}

fn connection(name: &str) -> ConnectionConfig {
    let mut config = ConnectionConfig::new(name, DriverKind::Postgres);
    config.host = "localhost".into();
    config
}

fn add(store: &mut ConnectionStore, name: &str, group: Option<&GroupId>) -> ConnectionId {
    let mut config = connection(name);
    config.group_id = group.cloned();
    let id = config.id.clone();
    store.create(config).unwrap();
    id
}

fn names(store: &ConnectionStore, group: Option<&GroupId>) -> Vec<String> {
    store.connections_in(group).map(|config| config.name.clone()).collect()
}

fn group_names(store: &ConnectionStore) -> Vec<&str> {
    store.groups().iter().map(|group| group.name.as_str()).collect()
}

fn fully_populated() -> (ConnectionStore, ConnectionConfig) {
    let mut store = ConnectionStore::new();
    let group = store.create_group("Work");
    let mut config = ConnectionConfig::new("Everything", DriverKind::MySql);
    config.host = "db.example.com".into();
    config.port = Some(3307);
    config.user = Some("alice".into());
    config.database = Some("shop".into());
    config.options.insert("charset".into(), "utf8mb4".into());
    config.tls.mode = TlsMode::VerifyFull;
    config.tls.ca_cert = Some(PathBuf::from("~/certs/ca.pem"));
    config.tls.client_cert = Some(PathBuf::from("~/certs/client.pem"));
    config.tls.client_key = Some(PathBuf::from("~/certs/client.key"));
    config.ssh = Some(SshSettings {
        host: "bastion.example.com".into(),
        port: Some(2222),
        user: Some("deploy".into()),
        identity_file: Some(PathBuf::from("~/.ssh/id_ed25519")),
        jump_host: Some("jump.example.com".into()),
        ..SshSettings::default()
    });
    config.group_id = Some(group);
    config.colour = Some("red".into());
    config.environment = Environment::Production;
    config.safe_mode = SafeMode::ReadOnly;
    config.created_at = Timestamp::from_unix_millis(1_700_000_000_000);
    config.last_used_at = Some(Timestamp::from_unix_millis(1_700_000_500_000));
    store.create(config.clone()).unwrap();
    (store, config)
}

#[test]
fn nothing_stored_loads_as_an_empty_store() {
    let storage = MemoryStorage::default();
    let store = ConnectionStore::load(&storage).unwrap();
    assert_eq!(store, ConnectionStore::new());
    assert!(store.connections().is_empty() && store.groups().is_empty());
    assert_eq!(*storage.writes.borrow(), 0);
}

#[test]
fn every_field_survives_save_and_load() {
    let (store, config) = fully_populated();
    let storage = MemoryStorage::default();
    store.save(&storage).unwrap();
    let loaded = ConnectionStore::load(&storage).unwrap();
    assert_eq!(loaded, store);
    assert_eq!(loaded.connection(&config.id), Some(&config));
    assert_eq!(loaded.to_bytes().unwrap(), store.to_bytes().unwrap());
}

#[test]
fn the_saved_document_has_the_documented_shape() {
    let (store, config) = fully_populated();
    let saved: Value = serde_json::from_slice(&store.to_bytes().unwrap()).unwrap();
    let group = store.groups()[0].id.to_string();
    assert_eq!(
        saved,
        json!({
            "version": 1,
            "groups": [{"id": group, "name": "Work"}],
            "connections": [{
                "id": config.id.to_string(),
                "name": "Everything",
                "driver": "mysql",
                "host": "db.example.com",
                "port": 3307,
                "user": "alice",
                "database": "shop",
                "options": {"charset": "utf8mb4"},
                "tls": {
                    "mode": "verify-full",
                    "ca_cert": "~/certs/ca.pem",
                    "client_cert": "~/certs/client.pem",
                    "client_key": "~/certs/client.key"
                },
                "ssh": {
                    "host": "bastion.example.com",
                    "port": 2222,
                    "user": "deploy",
                    "identity_file": "~/.ssh/id_ed25519",
                    "jump_host": "jump.example.com"
                },
                "group_id": group,
                "colour": "red",
                "environment": "production",
                "safe_mode": "read-only",
                "created_at": 1_700_000_000_000u64,
                "last_used_at": 1_700_000_500_000u64
            }]
        })
    );
    assert!(store.to_bytes().unwrap().ends_with(b"}\n"));
}

#[test]
fn create_appends_and_rejects_duplicates_unknown_groups_and_secrets() {
    let mut store = ConnectionStore::new();
    let first = add(&mut store, "first", None);
    add(&mut store, "second", None);
    assert_eq!(names(&store, None), ["first", "second"]);

    let mut same_id = connection("same id");
    same_id.id = first.clone();
    assert_eq!(
        store.create(same_id),
        Err(StoreError::DuplicateConnection(first.clone()))
    );

    let missing = GroupId::generate();
    let mut homeless = connection("homeless");
    homeless.group_id = Some(missing.clone());
    assert_eq!(store.create(homeless), Err(StoreError::UnknownGroup(missing)));

    let mut leaky = connection("leaky");
    leaky.options.insert("Password".into(), "hunter2".into());
    let error = store.create(leaky.clone()).unwrap_err();
    assert_eq!(
        error,
        StoreError::SecretField {
            connection: leaky.id.clone(),
            field: "Password".into(),
        }
    );
    assert!(!error.to_string().contains("hunter2"));
    assert_eq!(names(&store, None), ["first", "second"]);
}

#[test]
fn a_demo_connection_can_never_be_saved() {
    let mut store = ConnectionStore::new();
    let id = add(&mut store, "real", None);
    let demo = ConnectionConfig::new("demo", DriverKind::Demo);
    assert_eq!(
        store.create(demo.clone()),
        Err(StoreError::DemoConnection(demo.id.clone()))
    );
    let mut turned = store.connection(&id).unwrap().clone();
    turned.driver = DriverKind::Demo;
    assert_eq!(store.update(turned), Err(StoreError::DemoConnection(id)));
    assert_eq!(names(&store, None), ["real"]);
    assert!(!String::from_utf8(store.to_bytes().unwrap()).unwrap().contains("demo"));

    let on_disk = r#"{"version": 1, "connections": [{"id": "22222222-2222-4222-8222-222222222222", "name": "n", "driver": "demo", "created_at": 1}]}"#;
    assert!(matches!(
        ConnectionStore::from_bytes(on_disk.as_bytes()),
        Err(StoreError::Unrecognised { .. })
    ));
}

#[test]
fn update_replaces_in_place_and_validates() {
    let mut store = ConnectionStore::new();
    let first = add(&mut store, "first", None);
    add(&mut store, "second", None);

    let mut edited = store.connection(&first).unwrap().clone();
    edited.name = "renamed".into();
    edited.port = Some(6543);
    edited.environment = Environment::Staging;
    store.update(edited.clone()).unwrap();
    assert_eq!(names(&store, None), ["renamed", "second"]);
    assert_eq!(store.connection(&first), Some(&edited));

    let stranger = connection("stranger");
    assert_eq!(
        store.update(stranger.clone()),
        Err(StoreError::UnknownConnection(stranger.id))
    );

    let mut leaky = edited.clone();
    leaky.options.insert("sslpassword".into(), "hunter2".into());
    assert!(matches!(store.update(leaky), Err(StoreError::SecretField { .. })));
    assert_eq!(store.connection(&first), Some(&edited));
}

#[test]
fn duplicate_copies_everything_but_identity_and_history() {
    let (mut store, original) = fully_populated();
    add(&mut store, "after", original.group_id.as_ref());
    let now = Timestamp::from_unix_millis(1_800_000_000_000);

    let copy_id = store.duplicate(&original.id, now).unwrap();

    assert_ne!(copy_id, original.id);
    assert_eq!(
        names(&store, original.group_id.as_ref()),
        ["Everything", "Everything copy", "after"]
    );
    let copy = store.connection(&copy_id).unwrap();
    let mut expected = original.clone();
    expected.id = copy_id.clone();
    expected.name = "Everything copy".into();
    expected.created_at = now;
    expected.last_used_at = None;
    assert_eq!(copy, &expected);
    assert_eq!(store.connection(&original.id), Some(&original));

    let missing = ConnectionId::generate();
    assert_eq!(
        store.duplicate(&missing, now),
        Err(StoreError::UnknownConnection(missing))
    );
}

#[test]
fn delete_removes_one_connection_and_returns_it() {
    let mut store = ConnectionStore::new();
    add(&mut store, "first", None);
    let second = add(&mut store, "second", None);
    add(&mut store, "third", None);

    assert_eq!(store.delete(&second).unwrap().name, "second");
    assert_eq!(names(&store, None), ["first", "third"]);
    assert_eq!(store.delete(&second), Err(StoreError::UnknownConnection(second)));
}

#[test]
fn mark_used_records_the_time() {
    let mut store = ConnectionStore::new();
    let id = add(&mut store, "first", None);
    assert_eq!(store.connection(&id).unwrap().last_used_at, None);
    let now = Timestamp::from_unix_millis(42);
    store.mark_used(&id, now).unwrap();
    assert_eq!(store.connection(&id).unwrap().last_used_at, Some(now));
    let missing = ConnectionId::generate();
    assert_eq!(
        store.mark_used(&missing, now),
        Err(StoreError::UnknownConnection(missing))
    );
}

#[test]
fn reordering_within_a_group_leaves_other_groups_alone() {
    let cases: [(&str, usize, [&str; 4]); 7] = [
        ("a", 0, ["a", "b", "c", "d"]),
        ("a", 1, ["b", "a", "c", "d"]),
        ("a", 3, ["b", "c", "d", "a"]),
        ("a", 99, ["b", "c", "d", "a"]),
        ("d", 0, ["d", "a", "b", "c"]),
        ("c", 1, ["a", "c", "b", "d"]),
        ("b", 2, ["a", "c", "b", "d"]),
    ];
    for (moved, index, expected) in cases {
        let mut store = ConnectionStore::new();
        let work = store.create_group("Work");
        let mut ids = Vec::new();
        for name in ["a", "x", "b", "c", "y", "d"] {
            let group = matches!(name, "x" | "y").then_some(&work);
            ids.push((name, add(&mut store, name, group)));
        }
        let id = &ids.iter().find(|(name, _)| *name == moved).unwrap().1;

        store.move_connection(id, None, index).unwrap();

        assert_eq!(names(&store, None), expected, "{moved} to {index}");
        assert_eq!(names(&store, Some(&work)), ["x", "y"], "{moved} to {index}");
        assert_eq!(store.connections().len(), 6);
    }
}

#[test]
fn moving_between_groups_places_the_connection_at_the_index() {
    let mut store = ConnectionStore::new();
    let work = store.create_group("Work");
    let home = store.create_group("Home");
    let a = add(&mut store, "a", None);
    let b = add(&mut store, "b", None);
    add(&mut store, "w1", Some(&work));
    add(&mut store, "w2", Some(&work));

    store.move_connection(&a, Some(&work), 1).unwrap();
    assert_eq!(names(&store, Some(&work)), ["w1", "a", "w2"]);
    assert_eq!(names(&store, None), ["b"]);
    assert_eq!(store.connection(&a).unwrap().group_id, Some(work.clone()));

    store.move_connection(&b, Some(&home), 0).unwrap();
    assert_eq!(names(&store, Some(&home)), ["b"]);
    assert!(names(&store, None).is_empty());

    store.move_connection(&a, Some(&home), 5).unwrap();
    assert_eq!(names(&store, Some(&home)), ["b", "a"]);
    assert_eq!(names(&store, Some(&work)), ["w1", "w2"]);

    store.move_connection(&a, None, 0).unwrap();
    assert_eq!(names(&store, None), ["a"]);
    assert_eq!(store.connection(&a).unwrap().group_id, None);

    let missing_group = GroupId::generate();
    assert_eq!(
        store.move_connection(&a, Some(&missing_group), 0),
        Err(StoreError::UnknownGroup(missing_group))
    );
    let missing = ConnectionId::generate();
    assert_eq!(
        store.move_connection(&missing, None, 0),
        Err(StoreError::UnknownConnection(missing))
    );
    assert_eq!(names(&store, None), ["a"]);
}

#[test]
fn groups_are_created_renamed_reordered_and_deleted() {
    let mut store = ConnectionStore::new();
    let work = store.create_group("Work");
    let home = store.create_group("Home");
    let lab = store.create_group("Lab");
    assert_eq!(group_names(&store), ["Work", "Home", "Lab"]);

    store.rename_group(&home, "Personal").unwrap();
    assert_eq!(store.group(&home).unwrap().name, "Personal");

    let moves = [
        (&lab, 0, ["Lab", "Work", "Personal"]),
        (&lab, 1, ["Work", "Lab", "Personal"]),
        (&work, 99, ["Lab", "Personal", "Work"]),
        (&work, 2, ["Lab", "Personal", "Work"]),
    ];
    for (group, index, expected) in moves {
        store.move_group(group, index).unwrap();
        assert_eq!(group_names(&store), expected);
    }

    add(&mut store, "loose", None);
    add(&mut store, "w1", Some(&work));
    add(&mut store, "p1", Some(&home));
    add(&mut store, "w2", Some(&work));
    assert_eq!(store.delete_group(&work).unwrap().name, "Work");
    assert_eq!(group_names(&store), ["Lab", "Personal"]);
    assert_eq!(names(&store, None), ["loose", "w1", "w2"]);
    assert_eq!(names(&store, Some(&home)), ["p1"]);

    for result in [
        store.rename_group(&work, "gone"),
        store.move_group(&work, 0),
        store.delete_group(&work).map(|_| ()),
    ] {
        assert_eq!(result, Err(StoreError::UnknownGroup(work.clone())));
    }
    let again = store.group(&lab).unwrap().clone();
    assert_eq!(store.insert_group(again), Err(StoreError::DuplicateGroup(lab)));
}

#[test]
fn order_survives_save_and_load() {
    let mut store = ConnectionStore::new();
    let work = store.create_group("Work");
    let home = store.create_group("Home");
    let a = add(&mut store, "a", None);
    add(&mut store, "b", Some(&work));
    add(&mut store, "c", Some(&home));
    add(&mut store, "d", Some(&work));
    store.move_group(&home, 0).unwrap();
    store.move_connection(&a, Some(&work), 1).unwrap();

    let loaded = ConnectionStore::from_bytes(&store.to_bytes().unwrap()).unwrap();

    assert_eq!(group_names(&loaded), ["Home", "Work"]);
    assert_eq!(names(&loaded, Some(&work)), ["b", "a", "d"]);
    assert_eq!(names(&loaded, Some(&home)), ["c"]);
}

const FROM_A_NEWER_BUILD: &str = r#"{
  "version": 1,
  "theme": {"accent": "teal", "sizes": [1, 2, 3]},
  "groups": [
    {"id": "11111111-1111-4111-8111-111111111111", "name": "Work", "collapsed": true}
  ],
  "connections": [
    {
      "id": "22222222-2222-4222-8222-222222222222",
      "name": "Main",
      "driver": "postgres",
      "host": "localhost",
      "port": 5432,
      "tls": {"mode": "require", "min_version": "1.3"},
      "ssh": {"host": "bastion", "keepalive_seconds": 30},
      "group_id": "11111111-1111-4111-8111-111111111111",
      "created_at": 1700000000000,
      "pinned": true,
      "tags": ["blue", {"nested": null}]
    }
  ]
}"#;

#[test]
fn unknown_fields_survive_a_load_edit_save_round_trip() {
    let original: Value = serde_json::from_str(FROM_A_NEWER_BUILD).unwrap();
    let mut store = ConnectionStore::from_bytes(FROM_A_NEWER_BUILD.as_bytes()).unwrap();

    let untouched: Value = serde_json::from_slice(&store.to_bytes().unwrap()).unwrap();
    assert_eq!(untouched["theme"], original["theme"]);
    assert_eq!(untouched["groups"][0]["collapsed"], json!(true));
    let saved = &untouched["connections"][0];
    assert_eq!(saved["pinned"], json!(true));
    assert_eq!(saved["tags"], original["connections"][0]["tags"]);
    assert_eq!(saved["tls"]["min_version"], json!("1.3"));
    assert_eq!(saved["ssh"]["keepalive_seconds"], json!(30));

    let id = store.connections()[0].id.clone();
    let group = store.groups()[0].id.clone();
    let mut edited = store.connection(&id).unwrap().clone();
    edited.name = "Renamed".into();
    store.update(edited).unwrap();
    store.rename_group(&group, "Office").unwrap();
    let copy = store.duplicate(&id, Timestamp::from_unix_millis(7)).unwrap();
    store.move_connection(&copy, None, 0).unwrap();

    let after: Value = serde_json::from_slice(&store.to_bytes().unwrap()).unwrap();
    assert_eq!(after["theme"], original["theme"]);
    assert_eq!(
        after["groups"][0],
        json!({"id": group.to_string(), "name": "Office", "collapsed": true})
    );
    for saved in after["connections"].as_array().unwrap() {
        assert_eq!(saved["pinned"], json!(true));
        assert_eq!(saved["tags"], original["connections"][0]["tags"]);
        assert_eq!(saved["tls"], json!({"mode": "require", "min_version": "1.3"}));
        assert_eq!(saved["ssh"], json!({"host": "bastion", "keepalive_seconds": 30}));
    }
    assert_eq!(after["connections"][0]["name"], json!("Renamed"));
    assert_eq!(after["connections"][1]["name"], json!("Renamed copy"));
}

fn rename_title_to_name(document: &mut serde_json::Map<String, Value>) -> Result<(), String> {
    let connections = match document.get_mut("connections") {
        Some(Value::Array(connections)) => connections,
        Some(_) => return Err("\"connections\" is not a list".to_string()),
        None => return Ok(()),
    };
    for (index, connection) in connections.iter_mut().enumerate() {
        let fields = connection
            .as_object_mut()
            .ok_or_else(|| format!("connection {index} is not an object"))?;
        let title = fields
            .remove("title")
            .ok_or_else(|| format!("connection {index} has no \"title\""))?;
        fields.insert("name".to_string(), title);
    }
    Ok(())
}

fn add_default_colour(document: &mut serde_json::Map<String, Value>) -> Result<(), String> {
    if let Some(Value::Array(connections)) = document.get_mut("connections") {
        for fields in connections.iter_mut().filter_map(Value::as_object_mut) {
            fields.entry("colour").or_insert(json!("grey"));
        }
    }
    Ok(())
}

const DUMMY_V2: Schema = Schema::new(&[rename_title_to_name]);
const DUMMY_V3: Schema = Schema::new(&[rename_title_to_name, add_default_colour]);

const DUMMY_V1_FILE: &str = r#"{
  "version": 1,
  "future": "kept",
  "connections": [
    {"id": "22222222-2222-4222-8222-222222222222", "title": "Old name", "driver": "sqlite",
     "database": "app.db", "created_at": 5, "extra": 1},
    {"id": "33333333-3333-4333-8333-333333333333", "title": "Other", "driver": "postgres",
     "host": "localhost", "colour": "red", "created_at": 6}
  ]
}"#;

#[test]
fn schema_versions_count_from_one() {
    assert_eq!(Schema::CURRENT.version(), 1);
    assert_eq!(DUMMY_V2.version(), 2);
    assert_eq!(DUMMY_V3.version(), 3);
}

#[test]
fn a_version_1_file_migrates_to_version_2_on_load_and_is_saved_as_version_2() {
    let storage = MemoryStorage::holding(DUMMY_V1_FILE.as_bytes());
    assert!(matches!(
        ConnectionStore::from_bytes(DUMMY_V1_FILE.as_bytes()),
        Err(StoreError::Unrecognised { .. })
    ));

    let store = ConnectionStore::load_with(&storage, &DUMMY_V2).unwrap();

    assert_eq!(names(&store, None), ["Old name", "Other"]);
    assert_eq!(storage.text(), DUMMY_V1_FILE);
    assert!(storage.aside.borrow().is_empty());

    store.save_with(&storage, &DUMMY_V2).unwrap();
    let saved: Value = serde_json::from_str(&storage.text()).unwrap();
    assert_eq!(saved["version"], json!(2));
    assert_eq!(saved["future"], json!("kept"));
    assert_eq!(saved["connections"][0]["name"], json!("Old name"));
    assert_eq!(saved["connections"][0]["extra"], json!(1));
    assert_eq!(saved["connections"][0].get("title"), None);

    let reloaded = ConnectionStore::load_with(&storage, &DUMMY_V2).unwrap();
    assert_eq!(reloaded, store);
}

#[test]
fn migrations_run_in_order_from_the_file_version() {
    let from_v1 = ConnectionStore::from_bytes_with(DUMMY_V1_FILE.as_bytes(), &DUMMY_V3).unwrap();
    let colours: Vec<_> = from_v1
        .connections()
        .iter()
        .map(|config| config.colour.as_deref())
        .collect();
    assert_eq!(colours, [Some("grey"), Some("red")]);
    assert_eq!(names(&from_v1, None), ["Old name", "Other"]);

    let v2_bytes = ConnectionStore::from_bytes_with(DUMMY_V1_FILE.as_bytes(), &DUMMY_V2)
        .unwrap()
        .to_bytes_with(&DUMMY_V2)
        .unwrap();
    let from_v2 = ConnectionStore::from_bytes_with(&v2_bytes, &DUMMY_V3).unwrap();
    assert_eq!(from_v2, from_v1);

    let v3_bytes = from_v1.to_bytes_with(&DUMMY_V3).unwrap();
    assert_eq!(ConnectionStore::from_bytes_with(&v3_bytes, &DUMMY_V3).unwrap(), from_v1);
}

#[test]
fn a_failing_migration_reports_the_step_and_leaves_the_file() {
    let broken = r#"{"version": 1, "connections": [{"id": "x"}]}"#;
    let storage = MemoryStorage::holding(broken.as_bytes());
    let error = ConnectionStore::load_with(&storage, &DUMMY_V2).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the connections file holds something this build does not understand: migrating from version 1 to 2 \
         failed: connection 0 has no \"title\"; it was left untouched"
    );
    assert_eq!(storage.text(), broken);
    assert!(storage.aside.borrow().is_empty());
}

#[test]
fn a_file_from_a_newer_build_is_refused_and_left_untouched() {
    let newer = r#"{"version": 2, "connections": [], "shiny": true}"#;
    let storage = MemoryStorage::holding(newer.as_bytes());
    let error = ConnectionStore::load(&storage).unwrap_err();
    assert_eq!(error, StoreError::UnsupportedVersion { found: 2, supported: 1 });
    assert_eq!(
        error.to_string(),
        "the connections file has version 2, but this build reads up to version 1; it was left \
         untouched"
    );
    assert_eq!(storage.text(), newer);
    assert!(storage.aside.borrow().is_empty());

    let huge = r#"{"version": 99999999999}"#;
    assert_eq!(
        ConnectionStore::from_bytes(huge.as_bytes()),
        Err(StoreError::UnsupportedVersion {
            found: 99_999_999_999,
            supported: 1
        })
    );
}

#[test]
fn bytes_that_are_not_a_versioned_json_object_are_set_aside_and_never_overwritten() {
    let cases = [
        ("", "EOF while parsing a value at line 1 column 0"),
        (
            "{\"version\": 1, \"connections\": [",
            "EOF while parsing a list at line 1 column 31",
        ),
        ("not json", "expected ident at line 1 column 2"),
        ("[]", "the top level is not a JSON object"),
        ("\"version 1\"", "the top level is not a JSON object"),
        ("{}", "there is no \"version\" field"),
        (
            "{\"version\": \"1\"}",
            "\"version\" is \"1\", not a positive whole number",
        ),
        ("{\"version\": 0}", "\"version\" is 0, not a positive whole number"),
        ("{\"version\": -3}", "\"version\" is -3, not a positive whole number"),
        ("{\"version\": 1.5}", "\"version\" is 1.5, not a positive whole number"),
        (
            "{\"version\": null}",
            "\"version\" is null, not a positive whole number",
        ),
    ];
    for (contents, reason) in cases {
        let storage = MemoryStorage::holding(contents.as_bytes());
        match ConnectionStore::load(&storage) {
            Err(StoreError::Corrupt { reason: found, kept_as }) => {
                assert!(found.starts_with(reason), "{contents}: {found}");
                assert_eq!(kept_as.as_deref(), Some("aside-1"), "{contents}");
            }
            other => panic!("{contents}: {other:?}"),
        }
        assert_eq!(*storage.aside.borrow(), [contents.as_bytes().to_vec()], "{contents}");
        assert_eq!(*storage.current.borrow(), None, "{contents}");
        assert_eq!(*storage.writes.borrow(), 0, "{contents}");
        assert_eq!(ConnectionStore::load(&storage), Ok(ConnectionStore::new()));
    }
}

fn one_connection(fields: &str) -> String {
    format!(
        r#"{{"version": 1, "connections": [{{"id": "22222222-2222-4222-8222-222222222222", "name": "n", "created_at": 1, {fields}}}]}}"#
    )
}

#[test]
fn a_well_formed_file_this_build_does_not_understand_is_refused_and_left_in_place() {
    let twice = r#"{"id": "22222222-2222-4222-8222-222222222222", "name": "n", "driver": "sqlite", "created_at": 1}"#;
    let group = r#"{"id": "11111111-1111-4111-8111-111111111111", "name": "g"}"#;
    let cases = [
        (
            one_connection(r#""driver": "oracle""#),
            "unknown variant `oracle`, expected one of `postgres`, `mysql`, `mariadb`, `sqlite`, `duckdb`",
        ),
        (
            one_connection(r#""driver": "sqlite", "environment": "qa""#),
            "unknown variant `qa`",
        ),
        (
            one_connection(r#""driver": "sqlite", "safe_mode": "paranoid""#),
            "unknown variant `paranoid`",
        ),
        (
            one_connection(r#""driver": "postgres", "tls": {"mode": "pinned"}"#),
            "unknown variant `pinned`",
        ),
        (
            one_connection(r#""driver": "postgres", "port": 70000"#),
            "invalid value: integer `70000`",
        ),
        (
            r#"{"version": 1, "connections": [{"id": "nope", "name": "n", "driver": "sqlite", "created_at": 1}]}"#
                .to_string(),
            "'nope' is not a UUID",
        ),
        (
            r#"{"version": 1, "connections": {}}"#.to_string(),
            "invalid type: map, expected a sequence",
        ),
        (
            format!(r#"{{"version": 1, "connections": [{twice}, {twice}]}}"#),
            "connection id 22222222-2222-4222-8222-222222222222 appears twice",
        ),
        (
            format!(r#"{{"version": 1, "groups": [{group}, {group}]}}"#),
            "group id 11111111-1111-4111-8111-111111111111 appears twice",
        ),
    ];
    for (contents, reason) in &cases {
        let storage = MemoryStorage::holding(contents.as_bytes());
        match ConnectionStore::load(&storage) {
            Err(StoreError::Unrecognised { reason: found }) => {
                assert!(found.starts_with(reason), "{contents}: {found}")
            }
            other => panic!("{contents}: {other:?}"),
        }
        assert_eq!(&storage.text(), contents);
        assert!(storage.aside.borrow().is_empty(), "{contents}");
        assert_eq!(*storage.writes.borrow(), 0, "{contents}");
    }

    let dir = TempDir::new("unrecognised");
    let storage = FileStorage::new(dir.0.join("connections.json"));
    std::fs::write(storage.path(), &cases[0].0).unwrap();
    let error = ConnectionStore::load(&storage).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the connections file holds something this build does not understand: unknown variant `oracle`, expected \
         one of `postgres`, `mysql`, `mariadb`, `sqlite`, `duckdb`; it was left untouched"
    );
    assert_eq!(std::fs::read_to_string(storage.path()).unwrap(), cases[0].0);
    assert_eq!(dir.names(), ["connections.json"]);
}

#[test]
fn every_safe_mode_level_loads() {
    for (word, level) in [
        ("off", SafeMode::Off),
        ("confirm-commits", SafeMode::ConfirmCommits),
        ("confirm-writes", SafeMode::ConfirmWrites),
        ("read-only", SafeMode::ReadOnly),
    ] {
        let contents = one_connection(&format!(r#""driver": "sqlite", "safe_mode": "{word}""#));
        let store = ConnectionStore::from_bytes(contents.as_bytes()).unwrap();
        assert_eq!(store.connections()[0].safe_mode, level);
        assert!(
            String::from_utf8(store.to_bytes().unwrap())
                .unwrap()
                .contains(&format!("\"safe_mode\": \"{word}\""))
        );
    }
}

#[test]
fn a_connection_in_a_missing_group_loads_as_ungrouped() {
    let contents = r#"{"version": 1,
            "groups": [{"id": "11111111-1111-4111-8111-111111111111", "name": "Work"}],
            "connections": [
              {"id": "22222222-2222-4222-8222-222222222222", "name": "stray", "driver": "sqlite", "created_at": 1,
                "group_id": "99999999-9999-4999-8999-999999999999", "extra": true},
              {"id": "33333333-3333-4333-8333-333333333333", "name": "kept", "driver": "sqlite", "created_at": 2,
                "group_id": "11111111-1111-4111-8111-111111111111"}
            ]}"#;
    let storage = MemoryStorage::holding(contents.as_bytes());

    let store = ConnectionStore::load(&storage).unwrap();

    let work = store.groups()[0].id.clone();
    assert_eq!(names(&store, None), ["stray"]);
    assert_eq!(names(&store, Some(&work)), ["kept"]);
    assert_eq!(store.connections()[0].unknown["extra"], json!(true));
    assert_eq!(storage.text(), contents);
    assert!(storage.aside.borrow().is_empty());
}

#[test]
fn duplicating_many_times_never_repeats_an_id() {
    let mut store = ConnectionStore::new();
    let id = add(&mut store, "seed", None);
    for _ in 0..500 {
        store.duplicate(&id, Timestamp::from_unix_millis(1)).unwrap();
    }
    let mut ids: Vec<_> = store.connections().iter().map(|config| config.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 501);
}

#[test]
fn secret_names_are_refused_in_unknown_fields_and_sqlite_options() {
    let mut store = ConnectionStore::new();
    let id = add(&mut store, "real", None);
    let base = store.connection(&id).unwrap().clone();

    let mut unknown = base.clone();
    unknown.unknown.insert("password".into(), json!("hunter2"));
    let mut tls = base.clone();
    tls.tls.unknown.insert("key_passphrase".into(), json!("hunter2"));
    let mut ssh = base.clone();
    ssh.ssh = Some(SshSettings::default());
    ssh.ssh
        .as_mut()
        .unwrap()
        .unknown
        .insert("passphrase".into(), json!("hunter2"));
    let mut cipher = ConnectionConfig::new("cipher", DriverKind::Sqlite);
    cipher.database = Some("app.db".into());
    cipher.options.insert("key".into(), "hunter2".into());

    for (config, field) in [(unknown, "password"), (tls, "key_passphrase"), (ssh, "passphrase")] {
        let error = store.update(config).unwrap_err();
        assert_eq!(
            error,
            StoreError::SecretField {
                connection: id.clone(),
                field: field.into()
            }
        );
        assert!(!error.to_string().contains("hunter2"));
    }
    assert!(matches!(store.create(cipher), Err(StoreError::SecretField { .. })));
    assert_eq!(store.connections(), [base]);
    assert!(
        !String::from_utf8(store.to_bytes().unwrap())
            .unwrap()
            .contains("hunter2")
    );

    let mut harmless = store.connection(&id).unwrap().clone();
    harmless.options.insert("allowCleartextPasswords".into(), "true".into());
    assert_eq!(store.update(harmless), Ok(()));
}

#[test]
fn a_corrupt_file_on_disk_is_renamed_aside_and_a_fresh_store_can_be_saved() {
    let dir = TempDir::new("corrupt");
    let storage = FileStorage::new(dir.0.join("connections.json"));
    let garbage = b"{\"version\": 1, \"connections\": [{\"id\"";
    std::fs::write(storage.path(), garbage).unwrap();

    let error = ConnectionStore::load(&storage).unwrap_err();

    let StoreError::Corrupt {
        kept_as: Some(kept_as), ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(std::fs::read(kept_as).unwrap(), garbage);
    assert!(error.to_string().ends_with(&format!("; it was kept as {kept_as}")));
    assert!(!storage.path().exists());
    assert_eq!(dir.names().len(), 1);
    assert!(dir.names()[0].starts_with("connections.json.corrupt-"));

    let mut store = ConnectionStore::load(&storage).unwrap();
    add(&mut store, "fresh", None);
    store.save(&storage).unwrap();
    assert_eq!(ConnectionStore::load(&storage).unwrap(), store);
    assert_eq!(std::fs::read(kept_as).unwrap(), garbage);
    assert_eq!(dir.names().len(), 2);
}

#[test]
fn a_failed_save_reports_the_storage_error_and_keeps_what_was_stored() {
    let (store, _) = fully_populated();
    let storage = MemoryStorage {
        fail_writes: true,
        ..MemoryStorage::holding(b"previous")
    };
    let error = store.save(&storage).unwrap_err();
    assert_eq!(error.to_string(), "could not write memory: disk full");
    assert_eq!(storage.text(), "previous");

    let dir = TempDir::new("failed-save");
    let target = dir.0.join("connections.json");
    std::fs::create_dir_all(target.join("occupied")).unwrap();
    assert!(matches!(
        store.save(&FileStorage::new(&target)),
        Err(StoreError::Storage(_))
    ));
    assert_eq!(dir.names(), ["connections.json"]);
}

#[test]
fn a_password_given_to_the_parser_never_reaches_the_serialised_store() {
    let secret = "hunter2-Zq9";
    let passphrase = "open-sesame-Xk4";
    let urls = [
        format!("postgres://alice:{secret}@db.example.com/shop?sslmode=require"),
        format!("postgresql://alice@db.example.com/shop?password={secret}&sslpassword={passphrase}&sslkey=client.key"),
        format!("mysql://root:{secret}@[::1]:3307/app?charset=utf8mb4"),
        format!("mariadb://root:{secret}@db/app"),
    ];
    let mut store = ConnectionStore::new();
    let storage = MemoryStorage::default();
    for url in &urls {
        let parsed = parse_connection_url(url).unwrap();
        assert_eq!(parsed.password.as_ref().map(|p| p.expose()), Some(secret));
        assert_eq!(parsed.config.secret_field(), None);
        let id = parsed.config.id.clone();
        store.create(parsed.config).unwrap();
        store.duplicate(&id, Timestamp::now()).unwrap();
        store.mark_used(&id, Timestamp::now()).unwrap();
    }
    store.save(&storage).unwrap();

    let saved = storage.text();
    assert_eq!(store.connections().len(), 8);
    assert!(saved.contains("db.example.com") && saved.contains("alice"));
    for needle in [secret, passphrase, "hunter2", "open-sesame", "password", "passphrase"] {
        assert!(!saved.to_lowercase().contains(needle), "{needle} in {saved}");
    }
    assert!(!format!("{store:?}").contains(secret));
    for config in ConnectionStore::load(&storage).unwrap().connections() {
        assert!(!format_connection_url(config, None).contains(secret));
    }
}

#[test]
fn an_option_that_names_a_field_loads_but_is_not_saved_again() {
    let on_disk = r#"{"version": 1, "connections": [{"id": "22222222-2222-4222-8222-222222222222", "name": "n", "driver": "postgres", "host": "localhost", "created_at": 1, "options": {"HostAddr": "192.0.2.1"}}]}"#;
    let mut store = ConnectionStore::from_bytes(on_disk.as_bytes()).unwrap();
    let mut edited = store.connections()[0].clone();
    edited.name = "renamed".into();
    let refused = StoreError::OverridingOption("hostaddr");
    assert!(refused.to_string().contains("hostaddr"));
    assert_eq!(store.update(edited.clone()), Err(refused));
    edited.options.clear();
    assert_eq!(store.update(edited), Ok(()));
}

#[test]
fn a_file_that_starts_with_a_byte_order_mark_is_read_and_not_set_aside() {
    let mut store = ConnectionStore::new();
    store.create_group("Team");
    let bytes = [b"\xef\xbb\xbf".as_slice(), &store.to_bytes().unwrap()].concat();
    let storage = MemoryStorage::holding(&bytes);
    assert_eq!(ConnectionStore::load(&storage), Ok(store));
    assert!(storage.aside.borrow().is_empty());
}

#[cfg(unix)]
#[test]
fn connections_linked_from_a_missing_disk_fail_to_load_and_are_there_once_it_is_back() {
    let dir = TempDir::new("connections-unmounted");
    let disk = dir.0.join("disk");
    let path = dir.0.join("connections.json");
    std::os::unix::fs::symlink("disk/connections.json", &path).unwrap();
    let storage = FileStorage::new(&path);
    let mut saved = ConnectionStore::new();
    saved.create_group("Team");

    assert!(matches!(ConnectionStore::load(&storage), Err(StoreError::Storage(_))));
    assert!(ConnectionStore::new().save(&storage).is_err());
    assert!(!disk.exists());

    std::fs::create_dir(&disk).unwrap();
    std::fs::write(disk.join("connections.json"), saved.to_bytes().unwrap()).unwrap();
    assert_eq!(ConnectionStore::load(&storage), Ok(saved));
}
