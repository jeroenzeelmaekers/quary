use std::path::PathBuf;

use super::*;
use crate::connection::ConnectionId;

fn postgres() -> ConnectionDraft {
    let mut draft = ConnectionDraft::new(DriverKind::Postgres);
    draft.name = "Local shop".into();
    draft
}

fn problems(draft: &ConnectionDraft) -> Vec<(TextField, &'static str)> {
    draft.problems().into_iter().map(|p| (p.field, p.message)).collect()
}

fn fields_of(url: &str) -> (ConnectionDraft, Option<String>) {
    let mut draft = ConnectionDraft::new(DriverKind::Postgres);
    let password = draft
        .apply_url(url)
        .unwrap_or_else(|error| panic!("{url}: {error}"))
        .map(|password| password.expose().to_owned());
    (draft, password)
}

#[test]
fn a_new_draft_reaches_this_machine_on_the_default_port() {
    let draft = ConnectionDraft::new(DriverKind::Postgres);
    assert_eq!(draft.host, "localhost");
    assert_eq!(draft.port, "5432");
    assert_eq!(draft.tls_mode, TlsMode::Prefer);
    assert!(!draft.use_ssh);
    assert_eq!(draft.url(), "postgres://localhost");
    let file = ConnectionDraft::new(DriverKind::Sqlite);
    assert_eq!((file.host.as_str(), file.port.as_str()), ("", ""));
}

#[test]
fn a_blank_name_a_bad_port_and_a_spaced_host_are_reported_by_field() {
    let mut draft = ConnectionDraft::new(DriverKind::Postgres);
    draft.port = "70000".into();
    draft.host = "db example".into();
    assert_eq!(
        problems(&draft),
        [
            (TextField::Name, "Give the connection a name."),
            (TextField::Host, "A host has no spaces."),
            (TextField::Port, "Use a port from 1 to 65535."),
        ]
    );
    for port in ["0", "-1", "54x", "65536"] {
        draft.port = port.into();
        assert!(problems(&draft).iter().any(|(f, _)| *f == TextField::Port), "{port}");
    }
    for port in ["", " 6543 ", "1", "65535"] {
        draft.port = port.into();
        assert!(!problems(&draft).iter().any(|(f, _)| *f == TextField::Port), "{port}");
    }
    assert!(draft.to_config().is_err());
}

#[test]
fn a_file_database_needs_its_path_and_has_no_server_fields() {
    let mut draft = ConnectionDraft::new(DriverKind::Sqlite);
    draft.name = "Notes".into();
    draft.port = "not checked".into();
    assert_eq!(problems(&draft), [(TextField::Database, "Choose the database file.")]);
    draft.database = "~/notes.db".into();
    let config = draft.to_config().unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!(config.database.as_deref(), Some("~/notes.db"));
    assert_eq!((config.host.as_str(), config.port, config.ssh), ("", None, None));
}

#[test]
fn a_client_certificate_and_its_key_come_together() {
    let mut draft = postgres();
    draft.client_cert = "client.crt".into();
    assert_eq!(
        problems(&draft),
        [(TextField::ClientKey, "A client certificate needs its key.")]
    );
    draft.client_cert.clear();
    draft.client_key = "client.key".into();
    assert_eq!(
        problems(&draft),
        [(TextField::ClientCert, "A client key needs its certificate.")]
    );
    draft.client_cert = "client.crt".into();
    draft.ca_cert = "ca.pem".into();
    draft.tls_mode = TlsMode::VerifyFull;
    let config = draft.to_config().unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!(config.tls.mode, TlsMode::VerifyFull);
    assert_eq!(config.tls.ca_cert, Some(PathBuf::from("ca.pem")));
    assert_eq!(config.tls.client_key, Some(PathBuf::from("client.key")));
}

#[test]
fn verify_ca_needs_the_ca_certificate() {
    let mut draft = postgres();
    draft.tls_mode = TlsMode::VerifyCa;
    draft.ca_cert = " ".into();
    assert_eq!(
        problems(&draft),
        [(
            TextField::CaCert,
            "Verify CA needs the CA certificate to check against."
        )]
    );
    draft.ca_cert = "ca.pem".into();
    assert!(problems(&draft).is_empty());
    draft.ca_cert.clear();
    draft.tls_mode = TlsMode::VerifyFull;
    assert!(problems(&draft).is_empty(), "verify-full can use the system's roots");
}

#[test]
fn a_tunnel_needs_its_server_and_cannot_reach_a_socket() {
    let mut draft = postgres();
    draft.use_ssh = true;
    draft.ssh_port = "twenty-two".into();
    draft.host = "/var/run/postgresql".into();
    assert_eq!(
        problems(&draft),
        [
            (TextField::SshHost, "Give the SSH server to tunnel through."),
            (TextField::SshPort, "Use a port from 1 to 65535."),
            (
                TextField::Host,
                "A tunnel reaches a host and port, not a socket directory."
            ),
        ]
    );
    draft.use_ssh = false;
    assert!(
        problems(&draft).is_empty(),
        "the tunnel's fields count only while it is on"
    );
}

#[test]
fn a_tunnel_is_saved_with_only_the_fields_given() {
    let mut draft = postgres();
    draft.use_ssh = true;
    draft.ssh_host = " bastion.example.com ".into();
    draft.ssh_user = "deploy".into();
    draft.ssh_identity = "~/.ssh/id_ed25519".into();
    let config = draft.to_config().unwrap_or_else(|p| panic!("{p:?}"));
    let ssh = config.ssh.unwrap_or_else(|| panic!("the tunnel is saved"));
    assert_eq!(ssh.host, "bastion.example.com");
    assert_eq!(ssh.port, None);
    assert_eq!(ssh.user.as_deref(), Some("deploy"));
    assert_eq!(ssh.identity_file, Some(PathBuf::from("~/.ssh/id_ed25519")));
    assert_eq!(ssh.jump_host, None);
}

#[test]
fn editing_keeps_the_id_the_dates_and_unknown_fields() {
    let mut config = ConnectionConfig::new("Shop", DriverKind::Postgres);
    config.host = "db.example.com".into();
    config.unknown.insert("future".into(), serde_json::Value::from(1));
    config.last_used_at = Some(crate::connection::Timestamp::now());
    config.no_history = true;
    let mut draft = ConnectionDraft::from_config(&config);
    assert_eq!(draft.id(), &config.id);
    assert_eq!(
        draft.to_config(),
        Ok(config.clone()),
        "an untouched draft saves what it read"
    );
    draft.name = "Shop staging".into();
    let saved = draft.to_config().unwrap_or_else(|p| panic!("{p:?}"));
    assert_eq!((saved.id, saved.created_at), (config.id, config.created_at));
    assert_eq!(saved.unknown, config.unknown);
    assert!(saved.no_history);
    assert_eq!(saved.name, "Shop staging");
}

#[test]
fn a_pasted_url_fills_the_fields_and_hands_back_its_password() {
    let (draft, password) = fields_of("postgresql://app:generated-secret@db.example.com:6543/shop?sslmode=require");
    assert_eq!(password.as_deref(), Some("generated-secret"));
    assert_eq!(draft.host, "db.example.com");
    assert_eq!(draft.port, "6543");
    assert_eq!(draft.user, "app");
    assert_eq!(draft.database, "shop");
    assert_eq!(draft.tls_mode, TlsMode::Require);
    assert_eq!(draft.name, "shop@db.example.com");
    assert!(!draft.url().contains("generated-secret"));
    assert_eq!(draft.url(), "postgres://app@db.example.com:6543/shop?sslmode=require");
}

#[test]
fn a_pasted_url_keeps_what_a_url_does_not_say() {
    let mut draft = postgres();
    draft.colour = Some("#ff3b30".into());
    draft.set_environment(Environment::Production);
    draft.use_ssh = true;
    draft.ssh_host = "bastion.example.com".into();
    let id = draft.id().clone();
    let before = draft.clone();
    assert!(draft.apply_url("mysql://root@localhost/app").is_ok());
    assert_eq!(draft.driver, DriverKind::MySql);
    assert_eq!(draft.port, "3306");
    assert_eq!(draft.name, before.name);
    assert_eq!(draft.colour, before.colour);
    assert_eq!(draft.environment, Environment::Production);
    assert_eq!(draft.safe_mode, SafeMode::ConfirmWrites);
    assert_eq!((draft.use_ssh, draft.ssh_host.as_str()), (true, "bastion.example.com"));
    assert_eq!(draft.id(), &id);
}

#[test]
fn a_client_key_passphrase_is_refused_and_never_shown() {
    let mut draft = postgres();
    let before = draft.clone();
    let url = "postgres://app@db.example.com/shop?sslkey=client.key&sslpassword=generated-passphrase";
    let error = draft.apply_url(url).expect_err("a key passphrase cannot be used");
    assert_eq!(error.part, UrlPart::Options);
    assert!(
        error.message.contains("sslpassword") && error.message.contains("decrypt"),
        "{error}"
    );
    assert!(!error.to_string().contains("generated-passphrase"));
    assert_eq!(draft, before);
    assert!(
        draft
            .apply_url("postgres://app@db.example.com/shop?sslpassword=")
            .is_ok()
    );
}

#[test]
fn a_url_that_does_not_parse_changes_nothing() {
    let mut draft = postgres();
    let before = draft.clone();
    let error = draft.apply_url("postgres://app:x@db.example.com:99999/shop");
    assert!(error.is_err());
    assert!(!format!("{error:?}").contains(":x@"));
    assert_eq!(draft, before);
}

#[test]
fn fields_and_url_round_trip() {
    let urls = [
        "postgres://localhost",
        "postgres://app@db.example.com:6543/shop",
        "postgres://app@[::1]:6543/shop",
        "postgres://app@[fe80::1%25en0]/shop",
        "postgres://%2Fvar%2Frun%2Fpostgresql/shop",
        "postgres://user%40example.com@db.example.com/my%20shop",
        "postgres://app@localhost/shop?sslmode=verify-full&sslrootcert=/etc/ca.pem&application_name=quary",
        "mysql://root@localhost:3307/app?ssl-mode=REQUIRED",
        "mariadb://localhost/app",
        "sqlite:///tmp/notes.db",
        "sqlite:notes%20file.db",
    ];
    for url in urls {
        let (draft, password) = fields_of(url);
        assert_eq!(password, None, "{url}");
        assert_eq!(draft.url(), url, "url → fields → url");
        let (again, _) = fields_of(&draft.url());
        assert_eq!(again.text(TextField::Host), draft.host, "{url}");
        assert_eq!(again.port, draft.port, "{url}");
        assert_eq!(again.user, draft.user, "{url}");
        assert_eq!(again.database, draft.database, "{url}");
        assert_eq!(again.options, draft.options, "{url}");
    }
}

#[test]
fn ipv6_socket_and_encoded_parts_come_back_as_typed() {
    let (v6, _) = fields_of("postgres://[2001:db8::5]:6543/shop");
    assert_eq!((v6.host.as_str(), v6.port.as_str()), ("2001:db8::5", "6543"));
    let (socket, _) = fields_of("postgres://%2Ftmp/shop");
    assert_eq!(socket.host, "/tmp");
    assert!(is_socket_host(&socket.host));
    let (encoded, password) = fields_of("postgres://a%3Ab:p%40ss%2Fword@localhost/d%2Fb");
    assert_eq!(encoded.user, "a:b");
    assert_eq!(encoded.database, "d/b");
    assert_eq!(password.as_deref(), Some("p@ss/word"));

    let mut typed = postgres();
    typed.host = "::1".into();
    typed.user = "a@b:c".into();
    typed.database = "my shop".into();
    assert_eq!(typed.url(), "postgres://a%40b%3Ac@[::1]/my%20shop");
    let (back, _) = fields_of(&typed.url());
    assert_eq!(
        (back.host, back.user, back.database),
        (typed.host, typed.user, typed.database)
    );
}

#[test]
fn changing_the_driver_moves_a_default_port_and_host_only() {
    let mut draft = postgres();
    draft.set_driver(DriverKind::MySql);
    assert_eq!((draft.host.as_str(), draft.port.as_str()), ("localhost", "3306"));
    draft.port = "3307".into();
    draft.host = "db.example.com".into();
    draft.set_driver(DriverKind::Postgres);
    assert_eq!((draft.host.as_str(), draft.port.as_str()), ("db.example.com", "3307"));
    draft.set_driver(DriverKind::Sqlite);
    assert_eq!(draft.host, "db.example.com");
    let mut local = postgres();
    local.set_driver(DriverKind::Sqlite);
    assert_eq!((local.host.as_str(), local.port.as_str()), ("", ""));
}

#[test]
fn the_safe_mode_follows_the_environment_until_chosen() {
    let mut draft = postgres();
    draft.set_environment(Environment::Production);
    assert_eq!(draft.safe_mode, SafeMode::ConfirmWrites);
    draft.set_environment(Environment::Staging);
    assert_eq!(draft.safe_mode, SafeMode::Off);
    draft.safe_mode = SafeMode::ReadOnly;
    draft.set_environment(Environment::Production);
    assert_eq!(draft.safe_mode, SafeMode::ReadOnly);
}

#[test]
fn every_text_field_reads_back_what_was_set() {
    let mut draft = postgres();
    for (index, field) in TextField::ALL.into_iter().enumerate() {
        draft.set_text(field, format!("value {index}"));
    }
    for (index, field) in TextField::ALL.into_iter().enumerate() {
        assert_eq!(draft.text(field), format!("value {index}"));
    }
}

#[test]
fn a_draft_never_holds_a_password() {
    let (draft, password) = fields_of("postgres://app:generated-secret@localhost/shop");
    assert!(password.is_some());
    assert!(!format!("{draft:?}").contains("generated-secret"));
    let config = draft.to_config().unwrap_or_else(|p| panic!("{p:?}"));
    let json = serde_json::to_string(&config).unwrap_or_default();
    assert!(!json.contains("generated-secret"));
    assert_ne!(draft.id(), &ConnectionId::generate());
}

#[test]
fn drivers_declare_their_fields() {
    let postgres = DriverKind::Postgres.form();
    assert!(postgres.server.is_some() && DriverKind::MySql.form().ssh);
    assert!(!postgres.database.is_file());
    let file = DriverKind::Sqlite.form();
    assert!(file.server.is_none() && !file.tls && !file.ssh);
    assert!(file.database.is_file());
    assert_eq!(TlsMode::VerifyCa.label(), "Verify CA");
    assert_eq!(SafeMode::ReadOnly.label(), "Read only");
}

#[test]
fn a_url_option_that_names_a_field_is_refused_and_changes_nothing() {
    let mut draft = postgres();
    let before = draft.clone();
    let error = draft
        .apply_url("postgres://app@db.example.com/shop?hostaddr=192.0.2.1")
        .unwrap_err();
    assert!(error.message.contains("hostaddr"), "{}", error.message);
    assert_eq!(draft, before);
}

#[test]
fn a_draft_goes_where_another_does_whatever_it_is_called() {
    let draft = postgres();
    let mut named = draft.clone();
    named.set_text(TextField::Name, "Another name");
    named.set_environment(Environment::Production);
    named.renew_id();
    assert_ne!(named.id(), draft.id());
    assert!(draft.goes_where(&named));
    for field in [TextField::Host, TextField::Port, TextField::User, TextField::Database] {
        let mut moved = draft.clone();
        moved.set_text(field, "1234");
        assert!(!draft.goes_where(&moved), "{field:?}");
    }
    let mut tunnelled = draft.clone();
    tunnelled.use_ssh = true;
    assert!(!draft.goes_where(&tunnelled));
}
