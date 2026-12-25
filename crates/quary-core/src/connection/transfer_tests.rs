use std::path::PathBuf;

use super::*;
use crate::connection::config::{OVERESCAPED, OVERRIDING_OPTIONS};
use crate::connection::{ConnectPlan, Environment, SafeMode, SshSettings, Timestamp, TlsMode};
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

fn texts(conflict: &Conflict) -> Vec<&str> {
    conflict.notes.iter().map(|note| note.text.as_str()).collect()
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
    assert!(conflicts[0].moves() && !conflicts[0].weakens());
    assert_eq!(texts(&conflicts[0]), ["Environment changes: Local → Production"]);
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
            "Saved with an SSH tunnel through bastion. The file would remove it.",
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

/// The conflict between `saved` and what `edit` makes of it.
fn after(saved: &ConnectionConfig, edit: impl Fn(&mut ConnectionConfig)) -> Conflict {
    let mut store = ConnectionStore::new();
    store.create(saved.clone()).unwrap();
    let mut edited = saved.clone();
    edit(&mut edited);
    let mut file = ConnectionStore::new();
    file.create(edited).unwrap();
    conflicts(&exported(&file), &store).remove(0)
}

#[test]
fn a_conflict_names_options_and_shows_only_values_known_to_be_harmless() {
    let mut saved = connection("Orders");
    for (name, value) in [
        ("connect_timeout", "5"),
        ("application_name", "private-before"),
        ("keepalives", "1"),
    ] {
        saved.options.insert(name.into(), value.into());
    }
    let conflict = after(&saved, |c| {
        c.options.insert("connect_timeout".into(), "10".into());
        c.options.insert("application_name".into(), "private-after".into());
        c.options.remove("keepalives");
        c.options
            .insert("options".into(), "-c search_path=private-schema".into());
        c.options.insert("target_session_attrs".into(), "read-only".into());
        c.options.insert("tcp_user_timeout".into(), "private-value".into());
    });
    assert!(!conflict.weakens());
    assert_eq!(
        texts(&conflict),
        [
            "Options: adds options, target_session_attrs=read-only, tcp_user_timeout; changes application_name, \
          connect_timeout (5 → 10); removes keepalives"
        ]
    );
    let crowded = after(&saved, |c| {
        c.options.insert(format!("odd\nname {}", "x".repeat(500)), "1".into());
        for n in 0..500 {
            c.options.insert(format!("option_{n}"), "1".into());
        }
    });
    let text = texts(&crowded)[0];
    assert!(
        text.contains("odd?name?xx") && text.contains("495 more") && text.len() < 300,
        "{text}"
    );
}

#[test]
fn a_conflict_says_when_channel_binding_or_safe_mode_gets_weaker() {
    let bind = |config: &mut ConnectionConfig, value: Option<&str>| {
        config.options.remove("channel_binding");
        if let Some(value) = value {
            config.options.insert("channel_binding".into(), value.into());
        }
    };
    for (now, then, text, weaker) in [
        (Some("require"), None, "Weaker channel binding: require → not set", true),
        (
            Some("require"),
            Some("prefer"),
            "Weaker channel binding: require → prefer",
            true,
        ),
        (
            Some("require"),
            Some("odd"),
            "Weaker channel binding: require → another value",
            true,
        ),
        (None, Some("disable"), "Weaker channel binding: not set → disable", true),
        (None, Some("prefer"), "Channel binding changes: not set → prefer", false),
        (
            Some("disable"),
            Some("require"),
            "Channel binding changes: disable → require",
            false,
        ),
        (Some("odd"), Some("other"), "Options: changes channel_binding", false),
    ] {
        let mut saved = connection("Orders");
        bind(&mut saved, now);
        let conflict = after(&saved, |c| bind(c, then));
        assert_eq!((texts(&conflict), conflict.weakens()), (vec![text], weaker));
    }
    let mut saved = connection("Orders");
    saved.safe_mode = SafeMode::ConfirmWrites;
    let conflict = after(&saved, |c| c.safe_mode = SafeMode::Off);
    assert_eq!(texts(&conflict), ["Weaker safe mode: Confirm writes → Off"]);
    assert!(conflict.weakens());
    let conflict = after(&saved, |c| c.safe_mode = SafeMode::ReadOnly);
    assert_eq!(texts(&conflict), ["Safe mode changes: Confirm writes → Read only"]);
    assert!(!conflict.weakens());
}

#[test]
fn whatever_replace_changes_shows_in_the_question() {
    type Edit = fn(&mut ConnectionConfig);
    let edits: [Edit; 15] = [
        |c| c.port = None,
        |c| c.name = "Renamed".into(),
        |c| c.driver = DriverKind::MySql,
        |c| c.host = "elsewhere.example.com".into(),
        |c| c.port = Some(6543),
        |c| c.user = Some("app".into()),
        |c| c.database = Some("shop".into()),
        |c| drop(c.options.insert("application_name".into(), "quary".into())),
        |c| c.tls.client_key = Some(PathBuf::from("client.key")),
        |c| c.ssh = Some(SshSettings::default()),
        |c| c.colour = Some("red".into()),
        |c| c.environment = Environment::Staging,
        |c| c.safe_mode = SafeMode::ReadOnly,
        |c| drop(c.options.insert("channel_binding".into(), "require".into())),
        |c| c.tls.mode = TlsMode::Require,
    ];
    for (n, edit) in edits.into_iter().enumerate() {
        let conflict = after(&connection("Orders"), edit);
        assert!(
            conflict.moves() || conflict.renamed() || !conflict.notes.is_empty(),
            "edit {n} does not show"
        );
    }
}

#[test]
fn a_conflict_names_the_groups_and_ignores_when_the_connection_was_made() {
    let saved = store();
    let id = id_of(&saved, "Orders");
    let mut file = saved.clone();
    let mut config = file.connection(&id).unwrap().clone();
    config.group_id = None;
    file.update(config.clone()).unwrap();
    let found = conflicts(&exported(&file), &saved);
    assert_eq!(texts(&found[0]), ["Group changes: Orders team → none"]);
    let found = conflicts(&exported(&saved), &file);
    assert_eq!(texts(&found[0]), ["Group changes: none → Orders team"]);

    config.created_at = Timestamp::from_unix_millis(5);
    let mut older = file.clone();
    older.update(config).unwrap();
    assert!(conflicts(&exported(&older), &file).is_empty());
}

#[test]
fn the_connections_replace_protects_less_are_counted_and_come_first() {
    let mut saved = store();
    let last = id_of(&saved, "Scratch");
    let mut config = saved.connection(&last).unwrap().clone();
    config.tls.mode = TlsMode::VerifyFull;
    saved.update(config).unwrap();
    let mut file = saved.clone();
    for mut config in saved.connections().to_vec() {
        config.host = "elsewhere.example.com".into();
        config.tls.mode = TlsMode::Prefer;
        file.update(config).unwrap();
    }
    let review = exported(&file).review(saved.clone());
    assert_eq!(review.weakened(), 1);
    let shown: Vec<_> = review.riskiest_first().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(shown, ["Scratch", "Orders", "Billing"]);
    let (merged, outcome) = review.merge(OnConflict::Replace).unwrap();
    assert_eq!(names(&merged), names(&saved));
    assert_eq!(outcome.replaced, 3);
}

#[test]
fn an_export_that_is_refused_names_the_connection_and_no_value() {
    let store = ConnectionStore::from_bytes(&with_option("hostaddr", false)).unwrap();
    let err = export_connections(&store, &all(&store)).unwrap_err();
    assert_eq!(err.connection.as_deref(), Some("Orders"));
    let text = err.to_string();
    assert!(text.contains("“Orders”") && text.contains("hostaddr"), "{text}");
    assert!(!text.contains("elsewhere.example"), "{text}");
}

#[test]
fn a_file_with_a_name_escaped_too_often_is_refused() {
    let name = format!("%{}6Fption", "25".repeat(100_000));
    assert_eq!(
        Import::read(&with_option(&name, false)),
        Err(ImportError::OverridingOption(OVERESCAPED))
    );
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

/// Text that would break out of its line, hide something or turn what follows around.
const ODD: &str = "Shop\r\n\n  one\u{202e}gnp\u{2066}\u{200b}\u{7}\u{2028}end";
const ODD_SHOWN: &str = "Shop one?gnp??? end";

#[test]
fn what_a_file_says_shows_on_one_line_of_a_bounded_length() {
    assert_eq!(one_line(ODD, NAME_LENGTH), ODD_SHOWN);
    assert_eq!(one_line("Café 東京 (staging)", NAME_LENGTH), "Café 東京 (staging)");
    assert_eq!(one_line("abcdefghij", 10), "abcdefghij");
    assert_eq!(one_line("abcdefghijk", 10), "abcde…hijk");

    let mut saved = connection("Orders");
    saved.tls.ca_cert = Some(PathBuf::from("ca.pem"));
    let long = "x".repeat(5_000);
    let conflict = after(&saved, |c| {
        c.name = ODD.into();
        c.user = Some(ODD.into());
        c.database = Some(long.clone());
        c.tls.ca_cert = Some(PathBuf::from(ODD));
        c.tls.client_key = Some(PathBuf::from(&long));
        c.ssh = Some(SshSettings {
            host: ODD.into(),
            user: Some(long.clone()),
            jump_host: Some(ODD.into()),
            identity_file: Some(PathBuf::from(ODD)),
            ..SshSettings::default()
        });
    });
    assert!(conflict.renamed() && conflict.moves());
    assert_eq!(conflict.name_in_file, ODD_SHOWN);
    let shown = [conflict.name_in_file.as_str(), conflict.address_in_file.as_str()];
    for text in shown.into_iter().chain(texts(&conflict)) {
        assert_eq!(one_line(text, 1_000), text, "it is one clean line under the limit");
    }
    assert!(texts(&conflict).iter().any(|text| text.contains(ODD_SHOWN)));
}

#[test]
fn both_hosts_show_in_full_however_long_what_stands_around_them_is() {
    let mut saved = connection("Orders");
    saved.host = "db.example.com".into();
    saved.user = Some("u".repeat(150));
    saved.database = Some("d".repeat(150));
    let conflict = after(&saved, |c| {
        c.host = "other.example.com".into();
        c.port = Some(6543);
        c.ssh = Some(SshSettings {
            user: Some("s".repeat(150)),
            host: "bastion.example.com".into(),
            jump_host: Some(format!("{}@jump.example.com:2222,last.example.com", "j".repeat(150))),
            ..SshSettings::default()
        });
    });
    assert!(conflict.address.contains("…") && conflict.address.contains("@db.example.com/"));
    assert!(conflict.address_in_file.contains("@other.example.com:6543/"));
    assert!(conflict.address_in_file.chars().count() < 120);
    let ssh = texts(&conflict)[0];
    assert!(ssh.contains("@bastion.example.com via "), "{ssh}");
    assert!(ssh.ends_with("@jump.example.com:2222, last.example.com"), "{ssh}");
}

#[test]
fn a_part_of_an_address_is_shortened_only_over_its_limit() {
    let shown = |user: usize, host: usize| {
        let mut saved = connection("Orders");
        saved.user = Some("u".repeat(user));
        saved.host = "h".repeat(host);
        after(&saved, |c| c.name = "Renamed".into()).address
    };
    let (user, host) = ("u".repeat(40), "h".repeat(253));
    assert_eq!(shown(40, 253), format!("postgres://{user}@{host}"));
    let (head, tail, end) = ("u".repeat(20), "u".repeat(19), "h".repeat(252));
    assert_eq!(shown(41, 254), format!("postgres://{head}…{tail}@…{end}"));
}

#[test]
fn the_group_a_file_names_shows_on_one_line() {
    let mut saved = ConnectionStore::new();
    saved.create(connection("Orders")).unwrap();
    let mut file = saved.clone();
    let mut config = file.connections()[0].clone();
    config.group_id = Some(file.create_group("Team\u{202e} \u{1b}one"));
    file.update(config).unwrap();
    let found = conflicts(&exported(&file), &saved);
    assert_eq!(texts(&found[0]), ["Group changes: none → Team? ?one"]);
}

#[test]
fn an_imported_name_is_saved_as_it_is_but_for_line_breaks() {
    let odd = "Café \u{202e}東京  two spaces";
    let mut store = ConnectionStore::new();
    for name in [odd, "Orders\r\n team\u{2028}one"] {
        let mut config = connection(name);
        config.group_id = Some(store.create_group(name));
        store.create(config).unwrap();
    }
    let import = Import::read(&store.to_bytes().unwrap()).unwrap();
    let (merged, _) = merge(&import, &ConnectionStore::new(), OnConflict::KeepSaved);
    let expected = [odd, "Orders team one"];
    assert_eq!(names(&merged), expected);
    let groups: Vec<&str> = merged.groups().iter().map(|group| group.name.as_str()).collect();
    assert_eq!(groups, expected);
    assert!(
        conflicts(&import, &merged).is_empty(),
        "reading it again changes nothing"
    );
    assert!(
        conflicts(&import, &store).is_empty(),
        "line breaks alone are no difference"
    );
}

#[test]
fn settings_that_read_the_same_and_differ_still_get_a_note() {
    let mut saved = connection("Orders");
    saved.tls.mode = TlsMode::Require;
    saved.tls.ca_cert = Some(PathBuf::from("ca.pem, client certificate client.pem"));
    saved.ssh = Some(SshSettings {
        user: Some("deploy".into()),
        host: "bastion".into(),
        ..SshSettings::default()
    });
    let conflict = after(&saved, |c| {
        c.tls.ca_cert = Some(PathBuf::from("ca.pem"));
        c.tls.client_cert = Some(PathBuf::from("client.pem"));
        c.ssh = Some(SshSettings {
            host: "deploy@bastion".into(),
            ..SshSettings::default()
        });
    });
    assert_eq!(
        texts(&conflict),
        [
            "TLS changes in a way that does not show here: require, CA ca.pem, client certificate client.pem",
            "SSH tunnel changes in a way that does not show here: deploy@bastion",
        ]
    );
    assert!(texts(&after(&saved, |c| c.name = "Renamed".into())).is_empty());

    saved.database = Some("x".repeat(1_000));
    let conflict = after(&saved, |c| {
        c.database = Some(format!("{}y{}", "x".repeat(499), "x".repeat(500)));
    });
    assert!(conflict.moves());
    assert_eq!(texts(&conflict), ["The address changes in a part that is not shown"]);
}

#[test]
fn a_review_is_current_until_what_is_saved_changes() {
    let store = store();
    let review = exported(&store).review(store.clone());
    assert!(review.is_current(&store));
    assert!(!review.is_current(&moved(&store, "Orders")));
}

#[test]
fn replacing_keeps_whether_the_history_is_recorded() {
    let store = store();
    let id = id_of(&store, "Orders");
    let mut saved = store.clone();
    let mut config = saved.connection(&id).unwrap().clone();
    config.no_history = true;
    saved.update(config).unwrap();
    assert!(conflicts(&exported(&store), &saved).is_empty());
    let (merged, _) = merge(&exported(&moved(&store, "Orders")), &saved, OnConflict::Replace);
    assert!(merged.connection(&id).unwrap().no_history);
}
