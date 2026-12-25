use super::super::config::SshSettings;
use super::*;

const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

fn database(url: &str) -> DatabaseLink {
    match Link::read(url) {
        Ok(Link::Database(link)) => *link,
        other => panic!("not a database link: {other:?}"),
    }
}

fn value(details: &[Detail], label: &str) -> String {
    let found = details.iter().find(|detail| detail.label == label);
    found.map(|detail| detail.value.clone()).unwrap_or_default()
}

fn store(url: &str) -> ConnectionStore {
    let mut store = ConnectionStore::new();
    let mut config = parse_connection_url(url).unwrap().config;
    config.name = "Shop".into();
    store.create(config).unwrap();
    store
}

#[test]
fn a_quary_link_names_one_saved_connection() {
    let id = ConnectionId::parse(ID).unwrap();
    for link in [
        format!("quary://connect?id={ID}"),
        format!("QUARY://Connect/?id={}", ID.to_uppercase()),
        format!(" quary://connect?id={ID} "),
    ] {
        assert_eq!(Link::read(&link), Ok(Link::Saved(id.clone())), "{link}");
        assert!(is_quary_link(&link));
    }
}

#[test]
fn any_other_quary_link_is_refused() {
    for link in [
        "quary://",
        "quary://connect",
        "quary://connect?id=",
        "quary://connect?id=hunter2",
        "quary://connect?name=hunter2",
        &format!("quary://run?id={ID}"),
        &format!("quary://connect?id={ID}&run=hunter2"),
        &format!("quary://connect?sql=hunter2&id={ID}"),
        &format!("quary://hunter2@connect?id={ID}"),
        &format!("quary://connect?id={ID}#hunter2"),
    ] {
        let error = Link::read(link).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("hunter2"), "{error}");
    }
    assert!(!is_quary_link("quary"));
    assert!(!is_quary_link("quärÿ://x"));
}

#[test]
fn a_database_link_shows_where_it_goes_and_not_its_password() {
    let link = database("postgres://app:hunter2@db.example.com:6543/shop");
    let details = link.details();
    let shown: Vec<_> = details.iter().map(|d| (d.label, d.value.as_str())).collect();
    assert_eq!(
        shown,
        [
            ("Type", DriverKind::Postgres.label()),
            ("Host", "db.example.com"),
            ("Port", "6543"),
            ("User", "app"),
            ("Database", "shop"),
            ("Password", "In the link"),
            ("TLS", "When the server offers it, without checking its certificate"),
        ]
    );
    assert!(link.warnings().is_empty());
    assert!(!format!("{link:?} {details:?}").contains("hunter2"));
    assert_eq!(link.url().expose(), "postgres://app:hunter2@db.example.com:6543/shop");
}

#[test]
fn what_a_link_leaves_out_is_said() {
    let details = database("postgres://localhost").details();
    assert_eq!(value(&details, "Port"), "5432");
    let user = value(&details, "User");
    assert!(user.contains("Not given") && user.contains("Mac account"), "{user}");
    assert!(value(&details, "Database").contains("named after the user"));
    assert_eq!(value(&details, "Password"), "None in the link");
}

#[test]
fn the_host_shows_apart_from_a_user_that_reads_like_one() {
    let details = database("postgres://db.example.com@evil.example/shop").details();
    assert_eq!(value(&details, "Host"), "evil.example");
    assert_eq!(value(&details, "User"), "db.example.com");
}

#[test]
fn a_long_host_shows_its_end_and_a_hidden_character_shows_as_a_question_mark() {
    let long = format!("db.example.com.{}evil.example", "a.".repeat(200));
    let details = database(&format!("postgres://{long}/shop")).details();
    assert!(value(&details, "Host").ends_with("evil.example"));
    let link = database("postgres://db%E2%80%AEmoc.example/sh%E2%80%8Bop");
    assert_eq!(value(&link.details(), "Host"), "db?moc.example");
    assert_eq!(value(&link.details(), "Database"), "sh?op");
    assert!(link.warnings()[0].contains("look like"));
}

#[test]
fn a_socket_shows_its_folder_and_no_tls() {
    let link = database("postgres://%2Ftmp/shop?sslmode=disable");
    assert_eq!(value(&link.details(), "Socket in"), "/tmp");
    assert_eq!(value(&link.details(), "Password"), "None in the link");
    assert!(!link.details().iter().any(|detail| detail.label == "TLS"));
    assert!(link.warnings().is_empty());
}

#[test]
fn what_is_weaker_than_usual_is_a_warning() {
    let link = |query: &str| database(&format!("postgres://localhost/shop?{query}"));
    let warned = |query: &str| link(query).warnings().join(" ");
    assert!(warned("sslmode=disable").contains("unencrypted"));
    assert!(warned("channel_binding=disable").contains("Channel binding"));
    assert_eq!(warned("sslmode=verify-full"), "");
    let files = "sslrootcert=/tmp/ca.pem&sslcert=/tmp/me.crt&sslkey=/tmp/me.pem";
    assert!(warned(files).contains("certificate files"));
    let details = link(files).details();
    let shown = ["Trusts", "Certificate", "Key"].map(|label| value(&details, label));
    assert_eq!(shown, ["/tmp/ca.pem", "/tmp/me.crt", "/tmp/me.pem"]);
}

#[test]
fn the_options_a_link_sets_are_shown_without_a_value_that_can_be_private() {
    let link = database(
        "postgres://localhost/shop?application_name=hunter2&connect_timeout=5&options=-c%20role%3Dadmin%E2%80%8B",
    );
    let details = link.details();
    assert_eq!(value(&details, "Options"), "application_name, connect_timeout=5");
    assert_eq!(value(&details, "Settings"), "-c role=admin?");
    assert!(!format!("{details:?}").contains("hunter2"));
    assert_eq!(link.warnings(), ["It sets server settings, options: see below."]);
}

#[test]
fn every_option_is_named_or_the_link_is_refused() {
    let url = |count: usize| {
        let query: Vec<String> = (0..count).map(|n| format!("a{n}=1")).collect();
        format!("postgres://localhost/shop?{}&channel_binding=disable", query.join("&"))
    };
    let named = value(&database(&url(12)).details(), "Options");
    assert!(
        (0..12).all(|n| named.split(", ").any(|name| name == format!("a{n}"))),
        "{named}"
    );
    let refused = Link::read(&url(13)).map_err(|err| err.to_string());
    assert!(refused.is_err_and(|why| why.contains("more than the 12 options")));
}

#[test]
fn a_setting_cannot_hide_between_long_ones() {
    let url = |length: usize| {
        let long = "x".repeat(length);
        format!("postgres://localhost/shop?options=-c%20a.b%3D{long}%20-c%20role%3Dpostgres%20-c%20a.c%3D{long}")
    };
    let shown = value(&database(&url(120)).details(), "Settings");
    assert!(shown.contains(" -c role=postgres ") && !shown.contains('…'), "{shown}");
    let refused = Link::read(&url(500)).map_err(|err| err.to_string());
    assert!(refused.is_err_and(|why| why.contains("options are longer than")));
}

#[test]
fn a_link_cannot_make_a_warning_longer() {
    let long = "x".repeat(150);
    let query = format!(
        "sslmode=disable&channel_binding=disable&sslrootcert=/{long}&sslcert=/{long}&sslkey=/{long}&options={long}\
         &application_name={long}&{long}=1"
    );
    let warnings = database(&format!("postgres://dö.{long}/{long}?{query}")).warnings();
    assert_eq!(warnings.len(), 4, "{warnings:?}");
    assert!(warnings.iter().all(|warning| warning.len() <= 64), "{warnings:?}");
}

#[test]
fn a_link_that_could_go_elsewhere_or_is_no_url_is_refused_without_its_password() {
    for link in [
        "postgres://app:hunter2@localhost/shop?hostaddr=192.0.2.1",
        "postgres://app:hunter2@localhost/shop?service=hunter2",
        "postgres://app:hunter2@localhost:port/shop",
        "postgres://app:hunter2@localhost/shop?token=hunter2",
        "host=localhost password=hunter2",
        "",
    ] {
        let error = Link::read(link).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("hunter2"), "{error}");
    }
}

#[test]
fn a_link_to_a_saved_server_user_and_database_is_that_connection() {
    let saved = store("postgres://app@DB.example.com/shop?sslmode=verify-full");
    let found = |url: &str| database(url).saved_in(&saved).map(|config| config.name.clone());
    assert_eq!(
        found("postgres://app:hunter2@db.example.com:5432/shop?sslmode=disable"),
        Some("Shop".to_owned())
    );
    for other in [
        "postgres://root@db.example.com/shop",
        "postgres://db.example.com/shop",
        "postgres://app@db.example.com/other",
        "postgres://app@db.example.com:6543/shop",
        "mysql://app@db.example.com:5432/shop",
        "postgres://app@db.example.com.evil.example/shop",
    ] {
        assert_eq!(found(other), None, "{other}");
    }
    assert!(database("postgres://root@db.example.com/other").is_server_saved(&saved));
    assert!(!database("postgres://app@evil.example/shop").is_server_saved(&saved));
}

#[test]
fn a_connection_behind_a_tunnel_is_not_what_a_link_names() {
    let mut tunnelled = store("postgres://app@localhost/shop");
    let mut config = tunnelled.connections()[0].clone();
    config.ssh = Some(SshSettings {
        host: "bastion.example.com".into(),
        ..SshSettings::default()
    });
    let details = connection_details(&config);
    tunnelled.update(config).unwrap();
    assert_eq!(value(&details, "SSH tunnel"), "bastion.example.com");
    let link = database("postgres://app@localhost/shop");
    assert!(link.saved_in(&tunnelled).is_none() && !link.is_server_saved(&tunnelled));
}

#[test]
fn a_file_is_saved_only_when_that_file_is() {
    let saved = store("sqlite:///tmp/shop.db");
    let is_saved = |url: &str| {
        let link = database(url);
        (link.saved_in(&saved).is_some(), link.is_server_saved(&saved))
    };
    assert_eq!(is_saved("sqlite:///tmp/shop.db"), (true, true));
    assert_eq!(is_saved("sqlite:///tmp/other.db"), (false, false));
    assert_eq!(is_saved("duckdb:///tmp/shop.db"), (false, false));
    let duckdb = store("duckdb:///tmp/shop.duckdb");
    assert!(database("duckdb:///tmp/shop.duckdb").is_server_saved(&duckdb));
    assert!(!database("duckdb:///tmp/other.duckdb").is_server_saved(&duckdb));
}

#[test]
fn a_file_has_no_host_or_user_to_show() {
    for url in ["sqlite:///tmp/shop.db", "duckdb:///tmp/shop.duckdb"] {
        let details = connection_details(database(url).config());
        let labels: Vec<&str> = details.iter().map(|detail| detail.label).collect();
        assert_eq!(labels, ["Type", "File"], "{url}");
    }
}

#[test]
fn a_file_name_shows_on_one_line() {
    assert_eq!(shown_file_name(Path::new("/tmp/orders.sql")), "orders.sql");
    assert_eq!(shown_file_name(Path::new("/tmp/a\nb\u{202e}lqs.sql")), "a b?lqs.sql");
    assert!(shown_file_name(Path::new(&"x".repeat(300))).chars().count() <= 80);
}
