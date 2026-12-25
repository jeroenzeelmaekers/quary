use std::collections::BTreeMap;
use std::path::PathBuf;

use super::*;
use crate::connection::{ConnectionId, Timestamp, TlsSettings};

fn parse(input: &str) -> ParsedUrl {
    parse_connection_url(input).unwrap_or_else(|error| panic!("{input}: {error}"))
}

fn error(input: &str) -> String {
    match parse_connection_url(input) {
        Ok(parsed) => panic!("{input} parsed as {parsed:?}"),
        Err(error) => error.to_string(),
    }
}

fn options(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

struct Expected {
    driver: DriverKind,
    host: &'static str,
    port: Option<u16>,
    user: Option<&'static str>,
    password: Option<&'static str>,
    database: Option<&'static str>,
    name: &'static str,
}

const fn server(
    driver: DriverKind,
    host: &'static str,
    port: u16,
    user: Option<&'static str>,
    password: Option<&'static str>,
    database: Option<&'static str>,
    name: &'static str,
) -> Expected {
    Expected {
        driver,
        host,
        port: Some(port),
        user,
        password,
        database,
        name,
    }
}

const fn duckdb(path: &'static str, name: &'static str) -> Expected {
    Expected {
        driver: DriverKind::DuckDb,
        ..file(path, name)
    }
}

const fn file(path: &'static str, name: &'static str) -> Expected {
    Expected {
        driver: DriverKind::Sqlite,
        host: "",
        port: None,
        user: None,
        password: None,
        database: Some(path),
        name,
    }
}

#[test]
fn parses_each_driver_scheme_and_its_parts() {
    use DriverKind::{MariaDb, MySql, Postgres};
    let cases = [
        (
            "postgres://alice:s3cret@db.example.com:6543/shop",
            server(
                Postgres,
                "db.example.com",
                6543,
                Some("alice"),
                Some("s3cret"),
                Some("shop"),
                "shop@db.example.com",
            ),
        ),
        (
            "postgresql://alice@db.example.com/shop",
            server(
                Postgres,
                "db.example.com",
                5432,
                Some("alice"),
                None,
                Some("shop"),
                "shop@db.example.com",
            ),
        ),
        (
            "POSTGRES://localhost",
            server(Postgres, "localhost", 5432, None, None, None, "localhost"),
        ),
        (
            "  postgres://localhost/  ",
            server(Postgres, "localhost", 5432, None, None, None, "localhost"),
        ),
        (
            "postgres:///shop",
            server(Postgres, "localhost", 5432, None, None, Some("shop"), "shop@localhost"),
        ),
        (
            "postgres://localhost:/shop",
            server(Postgres, "localhost", 5432, None, None, Some("shop"), "shop@localhost"),
        ),
        (
            "postgres://:pw@localhost",
            server(Postgres, "localhost", 5432, None, Some("pw"), None, "localhost"),
        ),
        (
            "postgres://alice:@localhost",
            server(Postgres, "localhost", 5432, Some("alice"), None, None, "localhost"),
        ),
        (
            "postgres://al%40ice:p%40ss%3Aw%2Frd%3F%23%25@localhost/my%20db%2Fx",
            server(
                Postgres,
                "localhost",
                5432,
                Some("al@ice"),
                Some("p@ss:w/rd?#%"),
                Some("my db/x"),
                "my db/x@localhost",
            ),
        ),
        (
            "postgres://alice:p@ss:word@localhost/shop",
            server(
                Postgres,
                "localhost",
                5432,
                Some("alice"),
                Some("p@ss:word"),
                Some("shop"),
                "shop@localhost",
            ),
        ),
        (
            "postgres://j%C3%BCrgen:%E5%AF%86%E7%A0%81@localhost/caf%C3%A9",
            server(
                Postgres,
                "localhost",
                5432,
                Some("jürgen"),
                Some("密码"),
                Some("café"),
                "café@localhost",
            ),
        ),
        (
            "postgres://alice@[::1]/shop",
            server(Postgres, "::1", 5432, Some("alice"), None, Some("shop"), "shop@::1"),
        ),
        (
            "postgres://alice:pw@[2001:db8::7]:6543/shop",
            server(
                Postgres,
                "2001:db8::7",
                6543,
                Some("alice"),
                Some("pw"),
                Some("shop"),
                "shop@2001:db8::7",
            ),
        ),
        (
            "postgres://[::ffff:192.0.2.1]",
            server(Postgres, "::ffff:192.0.2.1", 5432, None, None, None, "::ffff:192.0.2.1"),
        ),
        (
            "postgres://%2Fvar%2Frun%2Fpostgresql/shop",
            server(
                Postgres,
                "/var/run/postgresql",
                5432,
                None,
                None,
                Some("shop"),
                "shop@/var/run/postgresql",
            ),
        ),
        (
            "mysql://root:pw@127.0.0.1/app",
            server(
                MySql,
                "127.0.0.1",
                3306,
                Some("root"),
                Some("pw"),
                Some("app"),
                "app@127.0.0.1",
            ),
        ),
        (
            "mysql://root@db:3307",
            server(MySql, "db", 3307, Some("root"), None, None, "db"),
        ),
        (
            "mariadb://root:pw@db/app",
            server(MariaDb, "db", 3306, Some("root"), Some("pw"), Some("app"), "app@db"),
        ),
        (
            "MariaDB://[::1]:3307/app",
            server(MariaDb, "::1", 3307, None, None, Some("app"), "app@::1"),
        ),
        ("sqlite:///var/data/app.db", file("/var/data/app.db", "app.db")),
        ("sqlite:/var/data/app.db", file("/var/data/app.db", "app.db")),
        ("sqlite://relative/app.db", file("relative/app.db", "app.db")),
        ("sqlite:app.db", file("app.db", "app.db")),
        ("SQLite:app.db", file("app.db", "app.db")),
        ("sqlite::memory:", file(":memory:", ":memory:")),
        (
            "sqlite:///var/my%20data/a%3Fb.db",
            file("/var/my data/a?b.db", "a?b.db"),
        ),
        ("/var/data/app.db", file("/var/data/app.db", "app.db")),
        (
            "/var/my data/50%25 done?.sqlite",
            file("/var/my data/50%25 done?.sqlite", "50%25 done?.sqlite"),
        ),
        ("./app.sqlite3", file("./app.sqlite3", "app.sqlite3")),
        ("../data/app", file("../data/app", "app")),
        ("~/data/app.db", file("~/data/app.db", "app.db")),
        ("app.DB3", file("app.DB3", "app.DB3")),
        (":memory:", file(":memory:", ":memory:")),
        (
            "duckdb:///var/data/shop.duckdb",
            duckdb("/var/data/shop.duckdb", "shop.duckdb"),
        ),
        ("DuckDB:shop.db", duckdb("shop.db", "shop.db")),
        ("duckdb::memory:", duckdb(":memory:", ":memory:")),
        ("duckdb:///:memory:", duckdb(":memory:", ":memory:")),
        (
            "duckdb:///var/my%20data/a%3Fb.csv",
            duckdb("/var/my data/a?b.csv", "a?b.csv"),
        ),
        ("sqlite:shop.duckdb", file("shop.duckdb", "shop.duckdb")),
        ("/var/data/shop.duckdb", duckdb("/var/data/shop.duckdb", "shop.duckdb")),
        ("shop.DDB", duckdb("shop.DDB", "shop.DDB")),
        ("~/data/sales.parquet", duckdb("~/data/sales.parquet", "sales.parquet")),
        ("sales.csv", duckdb("sales.csv", "sales.csv")),
        ("./sales.tsv", duckdb("./sales.tsv", "sales.tsv")),
        (
            "/odd/postgres://not-a-url.db",
            file("/odd/postgres://not-a-url.db", "not-a-url.db"),
        ),
    ];
    for (input, expected) in cases {
        let parsed = parse(input);
        assert_eq!(parsed.config.driver, expected.driver, "{input}");
        assert_eq!(parsed.config.host, expected.host, "{input}");
        assert_eq!(parsed.config.port, expected.port, "{input}");
        assert_eq!(parsed.config.user.as_deref(), expected.user, "{input}");
        assert_eq!(parsed.config.database.as_deref(), expected.database, "{input}");
        assert_eq!(parsed.config.name, expected.name, "{input}");
        assert_eq!(
            parsed.password.as_ref().map(Password::expose),
            expected.password,
            "{input}"
        );
        assert_eq!(parsed.client_key_passphrase, None, "{input}");
        assert_eq!(parsed.config.tls, TlsSettings::default(), "{input}");
        assert!(parsed.config.options.is_empty(), "{input}");
    }
}

#[test]
fn every_parse_gets_its_own_id() {
    let first = parse("postgres://localhost/shop");
    let second = parse("postgres://localhost/shop");
    assert_ne!(first.config.id, second.config.id);
}

#[test]
fn tls_options_map_onto_the_tls_settings() {
    let cases = [
        ("postgres://h/d?sslmode=disable", TlsMode::Disable),
        ("postgres://h/d?sslmode=allow", TlsMode::Prefer),
        ("postgres://h/d?sslmode=prefer", TlsMode::Prefer),
        ("postgres://h/d?sslmode=require", TlsMode::Require),
        ("postgres://h/d?sslmode=verify-ca", TlsMode::VerifyCa),
        ("postgres://h/d?sslmode=verify-full", TlsMode::VerifyFull),
        ("postgres://h/d?sslmode=VERIFY-FULL", TlsMode::VerifyFull),
        ("mysql://h/d?ssl-mode=DISABLED", TlsMode::Disable),
        ("mysql://h/d?ssl-mode=PREFERRED", TlsMode::Prefer),
        ("mysql://h/d?ssl-mode=REQUIRED", TlsMode::Require),
        ("mysql://h/d?ssl-mode=VERIFY_CA", TlsMode::VerifyCa),
        ("mysql://h/d?ssl-mode=VERIFY_IDENTITY", TlsMode::VerifyFull),
        ("mariadb://h/d?ssl_mode=required", TlsMode::Require),
        ("mariadb://h/d?sslmode=verify-full", TlsMode::VerifyFull),
        ("mysql://h/d", TlsMode::Prefer),
    ];
    for (input, mode) in cases {
        let parsed = parse(input);
        assert_eq!(parsed.config.tls.mode, mode, "{input}");
        assert!(parsed.config.options.is_empty(), "{input}");
    }

    let certificates = [
        "postgres://h/d?sslrootcert=/etc/ssl/ca.pem&sslcert=~%2Fclient%20cert.pem&sslkey=~/client.key",
        "mysql://h/d?ssl-ca=/etc/ssl/ca.pem&ssl-cert=~/client%20cert.pem&ssl-key=~/client.key",
        "mariadb://h/d?ssl_ca=/etc/ssl/ca.pem&SSL_CERT=~/client%20cert.pem&sslkey=~/client.key",
    ];
    for input in certificates {
        let tls = parse(input).config.tls;
        assert_eq!(tls.ca_cert, Some(PathBuf::from("/etc/ssl/ca.pem")), "{input}");
        assert_eq!(tls.client_cert, Some(PathBuf::from("~/client cert.pem")), "{input}");
        assert_eq!(tls.client_key, Some(PathBuf::from("~/client.key")), "{input}");
        assert_eq!(tls.mode, TlsMode::Prefer, "{input}");
    }
}

#[test]
fn other_options_are_kept_decoded() {
    let cases = [
        (
            "postgres://h/d?application_name=my%20app&connect_timeout=10&&options=-c%20search_path%3Da",
            options(&[
                ("application_name", "my app"),
                ("connect_timeout", "10"),
                ("options", "-c search_path=a"),
            ]),
        ),
        (
            "postgres://h?a=b=c&empty=&plus=1+1",
            options(&[("a", "b=c"), ("empty", ""), ("plus", "1+1")]),
        ),
        ("postgres://h/d?", options(&[])),
        ("mysql://h/d?charset=utf8mb4", options(&[("charset", "utf8mb4")])),
        (
            "sqlite:app.db?mode=ro&cache=shared",
            options(&[("mode", "ro"), ("cache", "shared")]),
        ),
        (
            "sqlite:app.db?sslmode=require&user=x",
            options(&[("sslmode", "require"), ("user", "x")]),
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(parse(input).config.options, expected, "{input}");
    }
}

#[test]
fn credentials_in_options_come_out_beside_the_config() {
    let parsed = parse("postgres://h/d?user=alice&password=p%40ss&sslpassword=key%20phrase&sslkey=k.pem");
    assert_eq!(parsed.config.user.as_deref(), Some("alice"));
    assert_eq!(parsed.password, Some(Password::new("p@ss")));
    assert_eq!(parsed.client_key_passphrase, Some(Password::new("key phrase")));
    assert!(parsed.config.options.is_empty());
    let json = serde_json::to_string(&parsed.config).unwrap();
    assert!(!json.contains("p@ss") && !json.contains("key phrase"), "{json}");
}

fn target(config: &ConnectionConfig) -> impl PartialEq + std::fmt::Debug + use<> {
    (
        config.driver,
        config.host.clone(),
        config.port,
        config.user.clone(),
        config.database.clone(),
        config.options.clone(),
        config.tls.clone(),
    )
}

fn round_trip_configs() -> Vec<(ConnectionConfig, &'static str)> {
    let mut cases = Vec::new();
    for driver in [DriverKind::Postgres, DriverKind::MySql, DriverKind::MariaDb] {
        let scheme = driver.scheme();
        let default_port = driver.default_port();
        let mut plain = ConnectionConfig::new("plain", driver);
        plain.host = "db.example.com".into();
        plain.user = Some("alice".into());
        plain.database = Some("shop".into());
        cases.push((plain, "alice@db.example.com/shop"));

        let mut bare = ConnectionConfig::new("bare", driver);
        bare.host = "localhost".into();
        cases.push((bare, "localhost"));

        let mut awkward = ConnectionConfig::new("awkward", driver);
        awkward.host = "2001:db8::7".into();
        awkward.port = Some(15000);
        awkward.user = Some("al@ice:b/c".into());
        awkward.database = Some("my db/ö?#&=%".into());
        awkward.options = options(&[("a b", "c&d=e"), ("opt", "ü/~"), ("empty", "")]);
        awkward.tls.mode = TlsMode::VerifyFull;
        awkward.tls.ca_cert = Some(PathBuf::from("/etc/ssl/my ca.pem"));
        awkward.tls.client_cert = Some(PathBuf::from("~/cert.pem"));
        awkward.tls.client_key = Some(PathBuf::from("~/key&1.pem"));
        cases.push((awkward, ""));

        for mode in TlsMode::ALL {
            let mut config = ConnectionConfig::new("tls", driver);
            config.host = "h".into();
            config.port = default_port;
            config.tls.mode = mode;
            cases.push((config, ""));
        }
        let _ = scheme;
    }
    for path in [
        "/var/data/app.db",
        "relative/app.db",
        "app.db",
        "./app.db",
        "~/my data/a?b#c%d.sqlite",
        ":memory:",
        "//server/share/app.db",
        "/:memory:",
        "/données/été.db",
    ] {
        for driver in [DriverKind::Sqlite, DriverKind::DuckDb] {
            let mut config = ConnectionConfig::new("file", driver);
            config.database = Some(path.into());
            cases.push((config.clone(), ""));
            config.options = options(&[("mode", "ro"), ("vfs", "unix-none")]);
            cases.push((config, ""));
        }
    }
    cases
}

#[test]
fn format_and_parse_round_trip_for_every_driver() {
    let passwords = [
        None,
        Some(Password::new("p@ss:w/rd?#%& =+ö密")),
        Some(Password::new("x")),
    ];
    for (config, _) in round_trip_configs() {
        for password in &passwords {
            if config.driver.form().server.is_none() && password.is_some() {
                continue;
            }
            let url = format_connection_url(&config, password.as_ref());
            let parsed = parse(&url);
            assert_eq!(target(&parsed.config), target(&config), "{url}");
            assert_eq!(&parsed.password, password, "{url}");
            assert_eq!(format_connection_url(&parsed.config, password.as_ref()), url);
            assert!(url.is_ascii(), "{url}");
        }
    }
}

#[test]
fn formats_exactly() {
    let mut pg = ConnectionConfig::new("pg", DriverKind::Postgres);
    pg.host = "db.example.com".into();
    pg.user = Some("al ice".into());
    pg.database = Some("shop".into());
    assert_eq!(
        format_connection_url(&pg, None),
        "postgres://al%20ice@db.example.com/shop"
    );
    assert_eq!(
        format_connection_url(&pg, Some(&Password::new("p@ss"))),
        "postgres://al%20ice:p%40ss@db.example.com/shop"
    );
    pg.port = Some(6543);
    pg.tls.mode = TlsMode::VerifyCa;
    pg.tls.ca_cert = Some(PathBuf::from("/etc/ssl/ca.pem"));
    pg.options = options(&[("application_name", "quary app")]);
    assert_eq!(
        format_connection_url(&pg, None),
        "postgres://al%20ice@db.example.com:6543/shop?sslmode=verify-ca&sslrootcert=/etc/ssl/ca.pem&application_name=quary%20app"
    );

    let mut my = ConnectionConfig::new("my", DriverKind::MySql);
    my.host = "::1".into();
    my.port = Some(3307);
    my.tls.mode = TlsMode::VerifyFull;
    my.tls.client_key = Some(PathBuf::from("k.pem"));
    assert_eq!(
        format_connection_url(&my, Some(&Password::new("pw"))),
        "mysql://:pw@[::1]:3307?ssl-mode=VERIFY_IDENTITY&ssl-key=k.pem"
    );

    let mut maria = ConnectionConfig::new("maria", DriverKind::MariaDb);
    maria.host = "db".into();
    assert_eq!(format_connection_url(&maria, None), "mariadb://db");

    let mut lite = ConnectionConfig::new("lite", DriverKind::Sqlite);
    lite.database = Some("/var/my data/app.db".into());
    assert_eq!(format_connection_url(&lite, None), "sqlite:///var/my%20data/app.db");
    lite.database = Some("app.db".into());
    lite.options = options(&[("mode", "ro")]);
    assert_eq!(format_connection_url(&lite, None), "sqlite:app.db?mode=ro");
    lite.database = Some(":memory:".into());
    lite.options.clear();
    assert_eq!(format_connection_url(&lite, None), "sqlite::memory:");

    let mut duck = ConnectionConfig::new("duck", DriverKind::DuckDb);
    duck.database = Some("/var/my data/shop.duckdb".into());
    duck.options = options(&[("mode", "ro")]);
    assert_eq!(
        format_connection_url(&duck, None),
        "duckdb:///var/my%20data/shop.duckdb?mode=ro"
    );
}

#[test]
fn malformed_urls_say_what_is_wrong_and_where() {
    let long = format!("postgres://localhost/{}", "a".repeat(9000));
    let cases: Vec<(&str, &str)> = vec![
        ("", "invalid connection URL: the URL is empty"),
        ("   \t ", "invalid connection URL: the URL is empty"),
        (&long, "invalid connection URL: the URL is longer than 8192 bytes"),
        (
            "postgres://local\nhost/db",
            "invalid connection URL: control character U+000A is not allowed (at byte 16)",
        ),
        (
            "postgres://localhost/db\u{0}",
            "invalid connection URL: control character U+0000 is not allowed (at byte 23)",
        ),
        (
            "localhost:5432/shop",
            "invalid connection URL: there is no scheme; start with postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb:, or give the path of a SQLite or DuckDB file (in the scheme, at byte 0)",
        ),
        (
            "shop",
            "invalid connection URL: there is no scheme; start with postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb:, or give the path of a SQLite or DuckDB file (in the scheme, at byte 0)",
        ),
        (
            "postgres:localhost/shop",
            "invalid connection URL: expected '://' after 'postgres' (in the scheme, at byte 8)",
        ),
        (
            "postgresql:/localhost/shop",
            "invalid connection URL: expected '://' after 'postgresql' (in the scheme, at byte 10)",
        ),
        (
            "mongodb://localhost/shop",
            "invalid connection URL: the scheme 'mongodb' is not supported; use postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb: (in the scheme, at byte 0)",
        ),
        (
            "  http://localhost",
            "invalid connection URL: the scheme 'http' is not supported; use postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb: (in the scheme, at byte 2)",
        ),
        (
            "://localhost",
            "invalid connection URL: the text before '://' is not a scheme; use postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb: (in the scheme, at byte 0)",
        ),
        (
            "post gres://localhost",
            "invalid connection URL: the text before '://' is not a scheme; use postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb: (in the scheme, at byte 0)",
        ),
        (
            "postgres://a.example,b.example/shop",
            "invalid connection URL: multiple hosts are not supported: found 2 hosts, give exactly one (in the host, at byte 20)",
        ),
        (
            "postgres://u:p@a:5432,b:5433,c/shop",
            "invalid connection URL: multiple hosts are not supported: found 3 hosts, give exactly one (in the host, at byte 21)",
        ),
        (
            "mysql://[::1],[::2]/shop",
            "invalid connection URL: multiple hosts are not supported: found 2 hosts, give exactly one (in the host, at byte 13)",
        ),
        (
            "postgres://localhost:port/shop",
            "invalid connection URL: the port is not a number (in the port, at byte 21)",
        ),
        (
            "postgres://localhost:-1/shop",
            "invalid connection URL: the port is not a number (in the port, at byte 21)",
        ),
        (
            "postgres://localhost:0/shop",
            "invalid connection URL: the port is out of range; use 1 to 65535 (in the port, at byte 21)",
        ),
        (
            "postgres://localhost:65536/shop",
            "invalid connection URL: the port is out of range; use 1 to 65535 (in the port, at byte 21)",
        ),
        (
            "postgres://localhost:99999999999999999999/shop",
            "invalid connection URL: the port is out of range; use 1 to 65535 (in the port, at byte 21)",
        ),
        (
            "postgres://[::1]:x/shop",
            "invalid connection URL: the port is not a number (in the port, at byte 17)",
        ),
        (
            "postgres://::1/shop",
            "invalid connection URL: an IPv6 address must be wrapped in square brackets, like [::1]:5432 (in the host, at byte 11)",
        ),
        (
            "postgres://u@2001:db8::7:5432/shop",
            "invalid connection URL: an IPv6 address must be wrapped in square brackets, like [::1]:5432 (in the host, at byte 13)",
        ),
        (
            "postgres://[::1/shop",
            "invalid connection URL: '[' is never closed; write an IPv6 address as [::1] (in the host, at byte 11)",
        ),
        (
            "postgres://[not-ipv6]/shop",
            "invalid connection URL: the text in square brackets is not an IPv6 address (in the host, at byte 12)",
        ),
        (
            "postgres://[127.0.0.1]/shop",
            "invalid connection URL: the text in square brackets is not an IPv6 address (in the host, at byte 12)",
        ),
        (
            "postgres://[::1]5432/shop",
            "invalid connection URL: expected ':' and a port, or nothing, after ']' (in the host, at byte 16)",
        ),
        (
            "postgres://host]/shop",
            "invalid connection URL: square brackets may only wrap a whole IPv6 address (in the host, at byte 15)",
        ),
        (
            "postgres://my host/shop",
            "invalid connection URL: the host contains a space (in the host, at byte 11)",
        ),
        (
            "postgres://my%20host/shop",
            "invalid connection URL: the host contains a space (in the host, at byte 11)",
        ),
        (
            "postgres://al%ice@localhost/shop",
            "invalid connection URL: '%' must be followed by two hexadecimal digits; write a literal '%' as %25 (in the user, at byte 13)",
        ),
        (
            "postgres://alice:100%@localhost/shop",
            "invalid connection URL: '%' must be followed by two hexadecimal digits; write a literal '%' as %25 (in the password, at byte 20)",
        ),
        (
            "postgres://alice:pw%00@localhost/shop",
            "invalid connection URL: an escape decodes to a control character (in the password, at byte 19)",
        ),
        (
            "postgres://alice@localhost/sh%FFop",
            "invalid connection URL: the escapes do not decode to valid UTF-8 (in the database, at byte 29)",
        ),
        (
            "postgres://alice@local%0Ahost/shop",
            "invalid connection URL: an escape decodes to a control character (in the host, at byte 22)",
        ),
        (
            "postgres://localhost/shop?sslmode=strict",
            "invalid connection URL: option 'sslmode' has an unknown value; use disable, prefer, require, verify-ca or verify-full (in the options, at byte 34)",
        ),
        (
            "mysql://localhost/shop?ssl-mode=",
            "invalid connection URL: option 'ssl-mode' has an unknown value; use disable, prefer, require, verify-ca or verify-full (in the options, at byte 32)",
        ),
        (
            "postgres://localhost/shop?connect_timeout",
            "invalid connection URL: an option has no '='; write it as name=value (in the options, at byte 26)",
        ),
        (
            "postgres://localhost/shop?a=1&=2",
            "invalid connection URL: an option has no name before '=' (in the options, at byte 30)",
        ),
        (
            "postgres://localhost/shop?a=%4",
            "invalid connection URL: '%' must be followed by two hexadecimal digits; write a literal '%' as %25 (in the options, at byte 28)",
        ),
        (
            "postgres://localhost/shop?ssh_passphrase=hunter2",
            "invalid connection URL: option 'ssh_passphrase' holds a secret, which a connection cannot store; remove it from the URL (in the options, at byte 26)",
        ),
        (
            "sqlite:app.db?password=hunter2",
            "invalid connection URL: option 'password' holds a secret, which a connection cannot store; remove it from the URL (in the options, at byte 14)",
        ),
        (
            "sqlite:",
            "invalid connection URL: the SQLite path is empty; write sqlite:///path/to/file.db or sqlite::memory: (in the path, at byte 7)",
        ),
        (
            "sqlite://?mode=ro",
            "invalid connection URL: the SQLite path is empty; write sqlite:///path/to/file.db or sqlite::memory: (in the path, at byte 9)",
        ),
        (
            "sqlite:app%zz.db",
            "invalid connection URL: '%' must be followed by two hexadecimal digits; write a literal '%' as %25 (in the path, at byte 10)",
        ),
        (
            "postgres://alice:pa/ss@localhost/shop",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 22)",
        ),
        (
            "postgres://alice:pa?ss@localhost/shop",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 22)",
        ),
        (
            "postgres://alice:p:a/ss@localhost/shop",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 23)",
        ),
        (
            "postgres://alice:12/34@localhost/shop",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 22)",
        ),
        (
            "postgres://alice:12?hunter2@localhost/shop",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 27)",
        ),
    ];
    let mut cases = cases;
    cases.extend([
        (
            "postgres://admin:99999/x@db.example.com/app",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 24)",
        ),
        (
            "postgres://admin:99999?x@db.example.com/app",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 24)",
        ),
        (
            "postgres://localhost/a@b",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 22)",
        ),
        (
            "postgres://localhost/shop?application_name=a@b",
            "invalid connection URL: '@' after the host must be written as %40; if the user or password contains '/' or '?', percent-encode those too (at byte 44)",
        ),
        (
            "postgresql://host1:123,host2:456/somedb?target_session_attrs=any&application_name=myapp",
            "invalid connection URL: multiple hosts are not supported: found 2 hosts, give exactly one (in the host, at byte 22)",
        ),
        (
            "postgres:///shop?host=a.example,b.example",
            "invalid connection URL: multiple hosts are not supported: found 2 hosts, give exactly one (in the options, at byte 31)",
        ),
        (
            "postgres:///shop?host=my%20host",
            "invalid connection URL: the host contains a space (in the options, at byte 22)",
        ),
        (
            "postgres:///shop?port=abc",
            "invalid connection URL: the port is not a number (in the port, at byte 22)",
        ),
        (
            "postgres:///shop?port=65536",
            "invalid connection URL: the port is out of range; use 1 to 65535 (in the port, at byte 22)",
        ),
        (
            "postgres://h/d?sslrootcert=system&sslmode=require",
            "invalid connection URL: sslrootcert=system verifies the server against the system's certificates, so sslmode must be verify-full or left out (in the options, at byte 15)",
        ),
        (
            "u:hunter2@localhost/app.db",
            "invalid connection URL: there is no scheme; start with postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb:, or give the path of a SQLite or DuckDB file (in the scheme, at byte 0)",
        ),
        (
            "hunter2@app.db",
            "invalid connection URL: there is no scheme; start with postgres://, postgresql://, mysql://, mariadb://, sqlite: or duckdb:, or give the path of a SQLite or DuckDB file (in the scheme, at byte 0)",
        ),
        (
            "sqlite:app.db?key=hunter2",
            "invalid connection URL: option 'key' holds a secret, which a connection cannot store; remove it from the URL (in the options, at byte 14)",
        ),
        (
            "postgres://[fe80::1%]/shop",
            "invalid connection URL: the text in square brackets is not an IPv6 address (in the host, at byte 12)",
        ),
        (
            "postgres://[fe80::1%25]:x/shop",
            "invalid connection URL: the port is not a number (in the port, at byte 24)",
        ),
        (
            "postgres://[fe80::1%eth 0]/shop",
            "invalid connection URL: the text in square brackets is not an IPv6 address (in the host, at byte 12)",
        ),
    ]);
    let wrong: Vec<String> = cases
        .iter()
        .filter(|(input, expected)| error(input) != *expected)
        .map(|(input, expected)| format!("{input:?}\n   got: {}\n  want: {expected}", error(input)))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn hostile_input_never_panics() {
    let fragments = [
        "postgres://",
        "mysql://",
        "mariadb://",
        "sqlite:",
        "sqlite://",
        "://",
        ":",
        "/",
        "//",
        "@",
        "@@",
        "[",
        "]",
        "[::1]",
        "%",
        "%2",
        "%2F",
        "%FF",
        "?",
        "&",
        "=",
        "#",
        ",",
        "..",
        "~",
        " ",
        "é",
        "密",
        "\u{202e}",
        "65536",
        "a",
        "host",
        ":memory:",
        ".db",
    ];
    let mut tried = 0;
    for first in fragments {
        for second in fragments {
            for third in fragments {
                for input in [
                    format!("{first}{second}{third}"),
                    format!("postgres://{first}{second}{third}"),
                    format!("mysql://u:p@h/d?{first}{second}{third}"),
                ] {
                    if let Ok(parsed) = parse_connection_url(&input) {
                        let url = format_connection_url(&parsed.config, parsed.password.as_ref());
                        let again = parse(&url);
                        assert_eq!(target(&again.config), target(&parsed.config), "{input:?} -> {url}");
                        assert_eq!(again.password, parsed.password, "{input:?} -> {url}");
                    }
                    tried += 1;
                }
            }
        }
    }
    assert!(tried > 100_000);
}

type LibpqCase = (
    &'static str,
    &'static str,
    u16,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
    &'static [(&'static str, &'static str)],
);

#[test]
fn libpq_uri_examples_parse_as_libpq_reads_them() {
    let cases: [LibpqCase; 14] = [
        ("postgresql://", "localhost", 5432, None, None, None, &[]),
        ("postgresql://localhost", "localhost", 5432, None, None, None, &[]),
        ("postgresql://localhost:5433", "localhost", 5433, None, None, None, &[]),
        (
            "postgresql://localhost/mydb",
            "localhost",
            5432,
            None,
            None,
            Some("mydb"),
            &[],
        ),
        (
            "postgresql://user@localhost",
            "localhost",
            5432,
            Some("user"),
            None,
            None,
            &[],
        ),
        (
            "postgresql://user:secret@localhost",
            "localhost",
            5432,
            Some("user"),
            Some("secret"),
            None,
            &[],
        ),
        (
            "postgresql://other@localhost/otherdb?connect_timeout=10&application_name=myapp",
            "localhost",
            5432,
            Some("other"),
            None,
            Some("otherdb"),
            &[("application_name", "myapp"), ("connect_timeout", "10")],
        ),
        (
            "postgresql:///mydb?host=localhost&port=5433",
            "localhost",
            5433,
            None,
            None,
            Some("mydb"),
            &[],
        ),
        (
            "postgresql://[2001:db8::1234]/database",
            "2001:db8::1234",
            5432,
            None,
            None,
            Some("database"),
            &[],
        ),
        (
            "postgresql:///dbname?host=/var/lib/postgresql",
            "/var/lib/postgresql",
            5432,
            None,
            None,
            Some("dbname"),
            &[],
        ),
        (
            "postgresql://%2Fvar%2Flib%2Fpostgresql/dbname",
            "/var/lib/postgresql",
            5432,
            None,
            None,
            Some("dbname"),
            &[],
        ),
        (
            "postgresql://user@localhost:5433/mydb?options=-c%20synchronous_commit%3Doff",
            "localhost",
            5433,
            Some("user"),
            None,
            Some("mydb"),
            &[("options", "-c synchronous_commit=off")],
        ),
        (
            "postgresql://?dbname=mydb&user=bob",
            "localhost",
            5432,
            Some("bob"),
            None,
            Some("mydb"),
            &[],
        ),
        (
            "postgresql:///?host=::1&port=6543&dbname=my%20db&password=p%40ss",
            "::1",
            6543,
            None,
            Some("p@ss"),
            Some("my db"),
            &[],
        ),
    ];
    for (input, host, port, user, password, database, kept) in cases {
        let parsed = parse(input);
        assert_eq!(parsed.config.driver, DriverKind::Postgres, "{input}");
        assert_eq!(parsed.config.host, host, "{input}");
        assert_eq!(parsed.config.port, Some(port), "{input}");
        assert_eq!(parsed.config.user.as_deref(), user, "{input}");
        assert_eq!(parsed.password.as_ref().map(Password::expose), password, "{input}");
        assert_eq!(parsed.config.database.as_deref(), database, "{input}");
        assert_eq!(parsed.config.options, options(kept), "{input}");
        let again = parse(&format_connection_url(&parsed.config, parsed.password.as_ref()));
        assert_eq!(target(&again.config), target(&parsed.config), "{input}");
    }
    assert_eq!(
        parse("postgresql:///mydb?host=localhost&port=5433").config.name,
        "mydb@localhost"
    );
}

#[test]
fn options_override_the_authority_and_the_last_one_wins() {
    let parsed =
        parse("postgres://alice:one@a.example:1111/first?host=b.example&port=2222&dbname=second&user=bob&password=two");
    assert_eq!(parsed.config.host, "b.example");
    assert_eq!(parsed.config.port, Some(2222));
    assert_eq!(parsed.config.database.as_deref(), Some("second"));
    assert_eq!(parsed.config.user.as_deref(), Some("bob"));
    assert_eq!(parsed.password, Some(Password::new("two")));
    assert!(parsed.config.options.is_empty());

    let kept = parse("postgres://alice:one@a.example:1111/first?host=&port=&dbname=&user=&password=");
    assert_eq!(kept.config.host, "a.example");
    assert_eq!(kept.config.port, Some(1111));
    assert_eq!(kept.config.database.as_deref(), Some("first"));
    assert_eq!(kept.config.user.as_deref(), Some("alice"));
    assert_eq!(kept.password, Some(Password::new("one")));
    assert!(kept.config.options.is_empty());

    let repeated =
        parse("postgres://h/d?a=1&b=2&a=3&sslmode=require&ssl-mode=disable&port=1&port=2&password=x&password=y");
    assert_eq!(repeated.config.options, options(&[("a", "3"), ("b", "2")]));
    assert_eq!(repeated.config.tls.mode, TlsMode::Disable);
    assert_eq!(repeated.config.port, Some(2));
    assert_eq!(repeated.password, Some(Password::new("y")));
}

#[test]
fn mysql_has_no_host_port_or_dbname_options_so_they_stay_options() {
    for scheme in ["mysql", "mariadb"] {
        let parsed = parse(&format!(
            "{scheme}://root@db/app?host=other&port=1&dbname=x&socket=/tmp/mysql.sock&allowCleartextPasswords=true&user=bob&password=pw"
        ));
        assert_eq!(parsed.config.host, "db");
        assert_eq!(parsed.config.port, Some(3306));
        assert_eq!(parsed.config.database.as_deref(), Some("app"));
        assert_eq!(parsed.config.user.as_deref(), Some("bob"));
        assert_eq!(parsed.password, Some(Password::new("pw")));
        assert_eq!(
            parsed.config.options,
            options(&[
                ("allowCleartextPasswords", "true"),
                ("dbname", "x"),
                ("host", "other"),
                ("port", "1"),
                ("socket", "/tmp/mysql.sock")
            ])
        );
    }
}

#[test]
fn the_system_trust_store_is_not_a_certificate_path() {
    for input in [
        "postgres://h/d?sslrootcert=system",
        "postgres://h/d?sslrootcert=system&sslmode=verify-full",
        "postgres://h/d?sslmode=verify-full&sslrootcert=system",
        "postgres://h/d?sslrootcert=/etc/ca.pem&sslrootcert=system",
    ] {
        let tls = parse(input).config.tls;
        assert_eq!(tls.ca_cert, None, "{input}");
        assert_eq!(tls.mode, TlsMode::VerifyFull, "{input}");
    }
    let replaced = parse("postgres://h/d?sslrootcert=system&sslrootcert=/etc/ca.pem")
        .config
        .tls;
    assert_eq!(replaced.ca_cert, Some(PathBuf::from("/etc/ca.pem")));
    assert_eq!(replaced.mode, TlsMode::Prefer);
}

#[test]
fn sqlite_memory_urls_are_in_memory() {
    for input in [
        "sqlite::memory:",
        "sqlite://:memory:",
        "sqlite:///:memory:",
        ":memory:",
        "sqlite:///:memory:?cache=shared",
    ] {
        assert_eq!(parse(input).config.database.as_deref(), Some(":memory:"), "{input}");
    }
}

#[test]
fn ipv6_zone_ids_are_read_and_written() {
    let cases = [
        (
            "postgres://[fe80::1%25eth0]/shop",
            "fe80::1%eth0",
            5432,
            "postgres://[fe80::1%25eth0]/shop",
        ),
        (
            "postgres://[fe80::1%eth0]:6543/shop",
            "fe80::1%eth0",
            6543,
            "postgres://[fe80::1%25eth0]:6543/shop",
        ),
        (
            "mysql://[FE80::1%2511]/shop",
            "FE80::1%11",
            3306,
            "mysql://[FE80::1%2511]/shop",
        ),
        (
            "postgres://[fe80::1%2525]/shop",
            "fe80::1%25",
            5432,
            "postgres://[fe80::1%2525]/shop",
        ),
    ];
    for (input, host, port, formatted) in cases {
        let parsed = parse(input);
        assert_eq!(parsed.config.host, host, "{input}");
        assert_eq!(parsed.config.port, Some(port), "{input}");
        assert_eq!(format_connection_url(&parsed.config, None), formatted, "{input}");
        assert_eq!(parse(formatted).config.host, host, "{input}");
    }
}

#[test]
fn a_host_that_is_not_an_address_is_escaped_so_the_url_reads_back() {
    for host in [
        "a:b",
        "not::an::address",
        "/var/run/postgresql",
        "db.example.com",
        "a%b",
        "x@y",
    ] {
        let mut config = ConnectionConfig::new("odd", DriverKind::Postgres);
        config.host = host.into();
        let url = format_connection_url(&config, None);
        assert_eq!(parse(&url).config.host, host, "{url}");
    }
}

#[test]
fn only_real_paths_are_taken_as_sqlite_files_without_a_scheme() {
    for input in [
        "./user@host/app.db",
        "/srv/user@host/app.db",
        "~/a@b.sqlite",
        "../x@y.db",
    ] {
        let parsed = parse(input);
        assert_eq!(parsed.config.driver, DriverKind::Sqlite, "{input}");
        assert_eq!(parsed.config.database.as_deref(), Some(input), "{input}");
    }
    for input in [
        "u:hunter2@localhost/app.db",
        "hunter2@app.db",
        "u:hunter2@localhost:5432/app.sqlite3",
    ] {
        let message = error(input);
        assert!(message.contains("there is no scheme"), "{input}: {message}");
        assert!(!message.contains("hunter2"), "{input}: {message}");
    }
}

const FIXED_LEAK_PASSWORDS: [&str; 35] = [
    "99999/x",
    "99999?x",
    "12345",
    "Zq9!Xk7W",
    "Zq9/Xk7W",
    "Zq9?Xk7W",
    "Zq9@Xk7W",
    "Zq9:Xk7W",
    "Zq9#Xk7W",
    "Zq9%Xk7W",
    "Zq9%zzXk7W",
    "Zq9,Xk7W",
    "Zq9[Xk7W",
    "Zq9]Xk7W",
    "[Zq9Xk7W]",
    "Zq9&Xk7W",
    "Zq9=Xk7W",
    "Zq9 Xk7W",
    "Zq9://Xk7W",
    "/Zq9Xk7W",
    "Zq9Xk7W/",
    "?Zq9Xk7W",
    "Zq9Xk7W?",
    "@Zq9Xk7W",
    "Zq9Xk7W@",
    ":Zq9Xk7W",
    "Zq9Xk7W:",
    "Zq9.db",
    "Zq9/7654/Xk7W?Jv4G@Pm2T",
    "70000/Zq9Xk7W",
    "70000?Zq9Xk7W",
    "Zq9Xk7W/70000",
    "密码Zq9Xk7W",
    "Zq9;Xk7W",
    "Zq9\\Xk7W",
];

const LEAK_TEMPLATES: [&str; 20] = [
    "postgres://admin:{p}@db.example.com/app",
    "postgres://admin:{p}@db.example.com:5432/app?sslmode=require",
    "postgresql://admin:{p}@[::1]:5432/app",
    "postgres://:{p}@db.example.com",
    "postgres://admin:{p}@db.example.com/app?sslmode=nope",
    "postgres://admin:{p}@db.example.com:port/app",
    "postgres://admin:{p}@a.example,b.example/app",
    "postgres://admin:{p}@[db.example.com/app",
    "mysql://root:{p}@db.example.com/app",
    "mariadb://root:{p}@db.example.com:3306/app?charset=utf8mb4",
    "postgres://db.example.com/app?password={p}",
    "postgres://db.example.com/app?sslkey=client.key&sslpassword={p}",
    "mysql://db.example.com/app?password={p}",
    "mongodb://admin:{p}@db.example.com/app",
    "admin:{p}@db.example.com/app",
    "admin:{p}@db.example.com/app.db",
    "admin:{p}@db.example.com:5432/app.sqlite",
    "postgres:admin:{p}@db.example.com/app",
    "sqlite:app.db?key={p}",
    "sqlite:app.db?password={p}",
];

fn leaked_fragment(text: &str, secret: &str) -> Option<String> {
    let characters: Vec<char> = secret.chars().collect();
    characters
        .windows(4)
        .map(|window| window.iter().collect::<String>())
        .find(|fragment| text.contains(fragment.as_str()))
}

/// The id and creation time are generated, not read from the URL, so a random UUID or clock
/// reading can contain four characters of a digit-heavy password by chance: seed-free runs once
/// flagged `mysql://db.example.com/app?password=70000/Zq9Xk7W` because its fresh id was
/// `47044352-6e99-44bf-ae80-6470000c23cb`. They are masked before looking for a leak.
fn without_generated_parts(shown: &str, config: &ConnectionConfig) -> String {
    shown
        .replace(config.id.as_str(), "<generated id>")
        .replace(&config.created_at.unix_millis().to_string(), "<created at>")
}

fn assert_hidden(seed: Option<u64>, input: &str, password: &str, shown: &str) {
    if let Some(fragment) = leaked_fragment(shown, password) {
        panic!("seed {seed:?}: {fragment:?} of the password {password:?} leaked from {input}\n{shown}");
    }
}

struct LeakRun {
    parsed: usize,
    refused: usize,
}

fn assert_no_password_leaks(seed: Option<u64>, password: &str) -> LeakRun {
    let mut run = LeakRun { parsed: 0, refused: 0 };
    for template in LEAK_TEMPLATES {
        let input = template.replace("{p}", password);
        match parse_connection_url(&input) {
            Err(error) => {
                run.refused += 1;
                for shown in [error.to_string(), format!("{error:?}")] {
                    assert_hidden(seed, &input, password, &shown);
                }
            }
            Ok(parsed) => {
                run.parsed += 1;
                let secrets = [&parsed.password, &parsed.client_key_passphrase];
                assert!(
                    secrets
                        .iter()
                        .any(|secret| secret.as_ref().map(Password::expose) == Some(password)),
                    "seed {seed:?}: {input} lost its password"
                );
                for shown in [
                    format!("{parsed:?}"),
                    serde_json::to_string(&parsed.config).unwrap(),
                    format_connection_url(&parsed.config, None),
                ] {
                    assert_hidden(seed, &input, password, &without_generated_parts(&shown, &parsed.config));
                }
            }
        }
    }
    run
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut mixed = *state;
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    mixed ^ (mixed >> 31)
}

fn pick<'a>(state: &mut u64, choices: &[&'a str]) -> &'a str {
    let index = usize::try_from(splitmix64(state) % choices.len() as u64).unwrap();
    choices[index]
}

/// Every other piece is a capital that no URL template, error message or `Debug` output
/// contains, and no other piece is longer than three characters, so every four-character
/// fragment holds one: finding a fragment in the output can only mean the password leaked.
/// There is no `&`: in a query it rightly splits the value into another option, so the
/// password would not be lost or leaked but read differently; the fixed passwords cover it.
fn seeded_password(seed: u64) -> String {
    const MARKERS: [&str; 6] = ["Z", "Q", "K", "W", "J", "V"];
    const PIECES: [&str; 31] = [
        "/", "?", "@", ":", "#", "%zz", "[", "]", "=", " ", "://", ".", ",", ";", "\\", "密", "0", "1", "4", "7", "9",
        "00", "99", "a", "e", "x", "db", "q", "-", "_", "~",
    ];
    let mut state = seed;
    let pairs = 2 + splitmix64(&mut state) % 6;
    let mut password = String::new();
    for _ in 0..pairs {
        password.push_str(pick(&mut state, &MARKERS));
        password.push_str(pick(&mut state, &PIECES));
    }
    password.push_str(pick(&mut state, &MARKERS));
    password
}

fn leak_seeds() -> std::ops::Range<u64> {
    let read = |name: &str, default: u64| {
        std::env::var(name).ok().map_or(default, |value| {
            value.parse().unwrap_or_else(|_| panic!("{name}={value}"))
        })
    };
    let first = read("QUARY_URL_LEAK_FIRST_SEED", 0);
    first..first + read("QUARY_URL_LEAK_SEEDS", 500)
}

#[test]
fn no_part_of_a_password_leaks_however_the_url_is_mangled() {
    let mut parsed = 0;
    let mut refused = 0;
    for password in FIXED_LEAK_PASSWORDS {
        let run = assert_no_password_leaks(None, password);
        parsed += run.parsed;
        refused += run.refused;
    }
    assert!(parsed > 100, "{parsed}");
    assert!(refused > 100, "{refused}");
}

#[test]
fn no_part_of_a_seeded_random_password_leaks_however_the_url_is_mangled() {
    let mut parsed = 0;
    let mut refused = 0;
    for seed in leak_seeds() {
        let run = assert_no_password_leaks(Some(seed), &seeded_password(seed));
        parsed += run.parsed;
        refused += run.refused;
    }
    assert!(parsed > 0, "{parsed}");
    assert!(refused > 0, "{refused}");
}

#[test]
fn seeded_passwords_repeat_for_a_seed_and_differ_between_seeds() {
    assert_eq!(seeded_password(7), seeded_password(7));
    assert_ne!(seeded_password(7), seeded_password(8));
}

#[test]
fn a_generated_id_that_happens_to_hold_a_password_fragment_is_not_a_leak() {
    let password = "70000/Zq9Xk7W";
    let mut parsed = parse(&format!("mysql://db.example.com/app?password={password}"));
    parsed.config.id = ConnectionId::parse("47044352-6e99-44bf-ae80-6470000c23cb").unwrap();
    parsed.config.created_at = Timestamp::from_unix_millis(1_797_524_473_655);
    let shown = format!("{parsed:?}");
    assert_eq!(leaked_fragment(&shown, password).as_deref(), Some("7000"));
    assert_eq!(
        leaked_fragment(&without_generated_parts(&shown, &parsed.config), password),
        None
    );
}

#[test]
fn a_password_never_leaks_through_errors_debug_or_formatting() {
    let secret = "hunter2-Zq9";
    let failing = [
        format!("postgres://alice:{secret}@localhost:port/shop"),
        format!("postgres://alice:{secret}@a,b/shop"),
        format!("postgres://alice:{secret}@localhost/shop?sslmode=nope"),
        format!("postgres://alice:{secret}%zz@localhost/shop"),
        format!("postgres://alice:{secret}/more@localhost/shop"),
        "postgres://admin:99999/x@db.example.com/app".to_string(),
        "postgres://admin:99999?x@db.example.com/app".to_string(),
        "postgres://admin:hunter2@db.example.com:99999/app".to_string(),
        format!("postgres://alice:{secret}?more@localhost/shop"),
        format!("postgres://alice:1/{secret}@localhost/shop"),
        format!("postgres://alice:1?{secret}@localhost/shop"),
        format!("postgres://alice:1?{secret}"),
        format!("postgres://localhost/shop?sslmode={secret}"),
        format!("postgres://localhost/shop?sslpassword={secret}&a"),
        format!("mongodb://alice:{secret}@localhost/shop"),
        format!("alice:{secret}@localhost://shop"),
        format!("alice:{secret}@localhost/shop"),
    ];
    for input in &failing {
        let message = error(input);
        assert!(!message.contains(secret), "{input}: {message}");
        assert!(!message.contains("hunter"), "{input}: {message}");
        assert!(!message.contains("9999"), "{input}: {message}");
    }

    let parsed = parse(&format!(
        "postgres://alice:{secret}@localhost/shop?sslpassword={secret}&application_name=quary"
    ));
    assert_eq!(parsed.password.as_ref().map(Password::expose), Some(secret));
    assert!(!format!("{parsed:?}").contains(secret));
    assert!(!format!("{:?}", parsed.password).contains(secret));
    assert!(!serde_json::to_string(&parsed.config).unwrap().contains(secret));
    let without = format_connection_url(&parsed.config, None);
    assert_eq!(without, "postgres://alice@localhost/shop?application_name=quary");
    let with = format_connection_url(&parsed.config, parsed.password.as_ref());
    assert_eq!(
        with,
        format!("postgres://alice:{secret}@localhost/shop?application_name=quary")
    );
}

#[test]
fn text_looks_like_a_url_once_something_follows_a_known_scheme() {
    for text in [
        "postgres://h",
        " PostgreSQL://a:b@h/d ",
        "mysql://[",
        "sqlite:///tmp/a.db",
    ] {
        assert!(looks_like_connection_url(text), "{text}");
    }
    for text in [
        "",
        "shop",
        "postgres",
        "postgres://",
        "https://example.com",
        "orders://x",
    ] {
        assert!(!looks_like_connection_url(text), "{text}");
    }
}
