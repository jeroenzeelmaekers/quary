use std::path::PathBuf;

use super::*;
use crate::connection::config::OVERRIDING_OPTIONS;
use crate::connection::{ConnectPlan, Environment, Timestamp};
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

fn merge(import: &Import, store: &ConnectionStore, on_conflict: OnConflict) -> (ConnectionStore, Merged) {
    import.clone().review(store.clone()).merge(on_conflict).unwrap()
}

fn conflicts(import: &Import, store: &ConnectionStore) -> Vec<Conflict> {
    import.clone().review(store.clone()).conflicts().to_vec()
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
    let (merged, _) = merge(&import, &ConnectionStore::new(), OnConflict::KeepSaved);
    let text = String::from_utf8(merged.to_bytes().unwrap()).unwrap();
    assert!(!text.contains(SECRET), "{text}");
}

#[test]
fn an_export_leaves_out_when_a_connection_was_last_used() {
    let mut store = store();
    let id = id_of(&store, "Orders");
    store.mark_used(&id, Timestamp::now()).unwrap();
    assert!(
        exported(&store)
            .contents
            .connections()
            .iter()
            .all(|c| c.last_used_at.is_none())
    );
}

#[test]
fn an_import_into_an_empty_store_adds_everything_with_its_group() {
    let store = store();
    let (merged, outcome) = merge(&exported(&store), &ConnectionStore::new(), OnConflict::KeepSaved);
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
    assert_eq!(conflicts(&import, &store).len(), 0);
    for on_conflict in [OnConflict::KeepSaved, OnConflict::Replace, OnConflict::KeepBoth] {
        let (merged, outcome) = merge(&import, &store, on_conflict);
        assert_eq!(merged, store);
        assert_eq!(outcome.unchanged, 3);
    }
}

#[test]
fn a_saved_connection_with_other_settings_is_a_conflict_that_stays_unless_replaced() {
    let store = store();
    let import = exported(&moved(&store, "Orders"));
    let conflicts = conflicts(&import, &store);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].name, "Orders");
    assert_eq!(conflicts[0].address, "postgres://db.example.com");
    assert_eq!(conflicts[0].address_in_file, "postgres://elsewhere.example.com");
    assert!(conflicts[0].moves() && conflicts[0].notes.is_empty());
    let (merged, outcome) = merge(&import, &store, OnConflict::KeepSaved);
    assert_eq!(merged, store);
    assert_eq!((outcome.kept, outcome.unchanged), (1, 2));
}

#[test]
fn replacing_takes_the_file_s_settings_under_the_same_id_and_in_place() {
    let mut store = store();
    let import = exported(&moved(&store, "Orders"));
    let id = id_of(&store, "Orders");
    store.mark_used(&id, Timestamp::now()).unwrap();
    let (merged, outcome) = merge(&import, &store, OnConflict::Replace);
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
    let (merged, outcome) = merge(&exported(&moved(&store, "Orders")), &store, OnConflict::KeepBoth);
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
    let (merged, _) = merge(&import, &store, OnConflict::KeepSaved);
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
    assert_eq!(exported(&store).contents.connections(), [config]);
}

#[test]
fn a_file_that_is_not_an_export_is_refused_without_repeating_it() {
    let typo = format!(r#"{{"version":1,"connections":[{{"id":"{SECRET}"}}]}}"#);
    for text in ["", "[]", "{}", "not json", typo.as_str()] {
        assert_eq!(Import::read(text.as_bytes()), Err(ImportError::NotAnExport), "{text}");
    }
    assert_eq!(Import::read(br#"{"version":99}"#), Err(ImportError::NewerVersion));
}

/// An export whose one connection has `option` as an extra option, with TLS checked in full and
/// through SSH when `ssh` is set.
fn with_option(option: &str, ssh: bool) -> Vec<u8> {
    let mut config = connection("Orders");
    config.tls.mode = TlsMode::VerifyFull;
    if ssh {
        config.ssh = Some(SshSettings {
            host: "bastion".into(),
            ..SshSettings::default()
        });
    }
    let mut store = ConnectionStore::new();
    store.create(config).unwrap();
    let mut file: serde_json::Value = serde_json::from_slice(&store.to_bytes().unwrap()).unwrap();
    file["connections"][0]["options"] = serde_json::json!({ option: "elsewhere.example.com" });
    serde_json::to_vec(&file).unwrap()
}

#[test]
fn a_file_cannot_send_a_connection_elsewhere_than_its_fields_say() {
    for option in OVERRIDING_OPTIONS {
        let spellings = [
            option.to_owned(),
            option.to_uppercase(),
            format!("%{:02X}{}", option.as_bytes()[0], &option[1..]),
        ];
        for (spelled, ssh) in spellings.iter().flat_map(|s| [(s, false), (s, true)]) {
            let file = with_option(spelled, ssh);
            match Import::read(&file) {
                Err(err) => {
                    assert_eq!(err, ImportError::OverridingOption(option), "{spelled}");
                    assert!(err.to_string().contains(option) && !err.to_string().contains("elsewhere.example"));
                }
                Ok(import) => {
                    assert!(is_secret_option(spelled), "{spelled} was imported");
                    assert!(import.contents.connections()[0].options.is_empty(), "{spelled}");
                }
            }
            let by_hand = ConnectionStore::from_bytes(&file).unwrap();
            let plan = ConnectPlan::of(&by_hand.connections()[0]);
            assert_eq!(plan, ConnectPlan::Refused { option }, "{spelled}, ssh {ssh}");
        }
    }
    assert!(Import::read(&with_option("application_name", true)).is_ok());
}

#[test]
fn an_export_leaves_out_options_that_could_hold_a_secret() {
    let mut store = ConnectionStore::from_bytes(&with_option("oauth_client_secret", false)).unwrap();
    let id = id_of(&store, "Orders");
    store.mark_used(&id, Timestamp::now()).unwrap();
    let text = String::from_utf8(export_connections(&store, &all(&store)).unwrap()).unwrap();
    assert!(!text.contains("oauth") && !text.contains("elsewhere"), "{text}");
}

#[test]
fn a_file_over_the_limit_is_refused_before_it_is_parsed() {
    let bytes = vec![b' '; Import::MAX_BYTES + 1];
    assert_eq!(Import::read(&bytes), Err(ImportError::TooLarge));
}

#[test]
fn a_conflict_says_when_tls_or_the_tunnel_gets_weaker_or_changes() {
    type Edit = fn(&mut ConnectionConfig);
    let cases: [(Edit, &str, bool); 7] = [
        (
            |c| c.tls.mode = TlsMode::Prefer,
            "Weaker TLS: verify-full, CA ca.pem → prefer, CA ca.pem",
            true,
        ),
        (
            |c| c.tls.ca_cert = None,
            "Weaker TLS: verify-full, CA ca.pem → verify-full",
            true,
        ),
        (
            |c| c.tls.ca_cert = Some(PathBuf::from("other.pem")),
            "TLS changes: verify-full, CA ca.pem → verify-full, CA other.pem",
            false,
        ),
        (
            |c| c.ssh = None,
            "No SSH tunnel any more: it goes through bastion now",
            true,
        ),
        (
            |c| c.ssh.as_mut().unwrap().host = "gateway".into(),
            "SSH tunnel changes: bastion → gateway",
            false,
        ),
        (
            |c| c.ssh.as_mut().unwrap().user = Some("deploy".into()),
            "SSH tunnel changes: bastion → deploy@bastion",
            false,
        ),
        (
            |c| c.ssh.as_mut().unwrap().jump_host = Some("gateway".into()),
            "SSH tunnel changes: bastion → bastion via gateway",
            false,
        ),
    ];
    let mut config = connection("Orders");
    config.tls.mode = TlsMode::VerifyFull;
    config.tls.ca_cert = Some(PathBuf::from("ca.pem"));
    config.ssh = Some(SshSettings {
        host: "bastion".into(),
        ..SshSettings::default()
    });
    let mut store = ConnectionStore::new();
    store.create(config.clone()).unwrap();
    for (edit, text, weaker) in cases {
        let mut edited = config.clone();
        edit(&mut edited);
        let mut file = ConnectionStore::new();
        file.create(edited).unwrap();
        let conflicts = conflicts(&exported(&file), &store);
        let note = Note {
            text: text.to_owned(),
            weaker,
        };
        assert_eq!(conflicts[0].notes, [note]);
        assert!(!conflicts[0].moves(), "{text}");
    }
}

#[test]
fn replacing_brings_a_group_that_is_not_saved_and_keeps_newer_fields() {
    let store = store();
    let import = exported(&moved(&store, "Orders"));
    let mut ungrouped = ConnectionStore::new();
    let mut saved = store.connection(&id_of(&store, "Orders")).unwrap().clone();
    let group = saved.group_id.take();
    saved.unknown.insert("newer".into(), "a".into());
    saved.tls.unknown.insert("newer".into(), "b".into());
    ungrouped.create(saved.clone()).unwrap();
    let (merged, outcome) = merge(&import, &ungrouped, OnConflict::Replace);
    let replaced = merged.connection(&saved.id).unwrap();
    assert_eq!(replaced.group_id, group);
    assert_eq!(replaced.host, "elsewhere.example.com");
    assert_eq!(
        (&replaced.unknown, &replaced.tls.unknown),
        (&saved.unknown, &saved.tls.unknown)
    );
    assert_eq!((outcome.replaced, outcome.added), (1, 2));
}

#[test]
fn a_review_is_current_until_what_is_saved_changes() {
    let store = store();
    let review = exported(&store).review(store.clone());
    assert!(review.is_current(&store));
    assert!(!review.is_current(&moved(&store, "Orders")));
}
