use super::*;
use crate::connection::Timestamp;
use crate::history::Entry;

const FLAVORS: [Flavor; 4] = [Flavor::Generic, Flavor::Postgres, Flavor::MySql, Flavor::Sqlite];

/// The SQL that ran and what is kept of it, with `~` for [`LEFT_OUT`].
type Cases = [(&'static str, &'static str)];

fn assert_kept(flavors: &[Flavor], cases: &Cases) {
    for flavor in flavors {
        for (sql, kept) in cases {
            let clean = hide_passwords(sql, *flavor).sql;
            assert_eq!(clean, kept.replace('~', LEFT_OUT), "{flavor:?}: {sql}");
            assert!(!clean.contains("hunter2"), "{flavor:?}: {sql}");
        }
    }
}

fn assert_unchanged(flavors: &[Flavor], statements: &[&str]) {
    for flavor in flavors {
        for sql in statements {
            assert_eq!(hide_passwords(sql, *flavor).sql, *sql, "{flavor:?}");
        }
    }
}

#[test]
fn a_password_of_a_role_is_hidden_in_every_flavor() {
    assert_kept(
        &FLAVORS,
        &[
            ("CREATE ROLE app PASSWORD 'hunter2'", "CREATE ROLE app PASSWORD '~'"),
            (
                "create user app with login encrypted password 'hunter2' valid until '2030-01-01'",
                "create user app with login encrypted password '~' valid until '2030-01-01'",
            ),
            (
                "ALTER USER app\n  PASSWORD\n'hunter2' ;",
                "ALTER USER app\n  PASSWORD\n'~' ;",
            ),
            ("ALTER GROUP app PASSWORD 'hunter2'", "ALTER GROUP app PASSWORD '~'"),
            (
                "CREATE ROLE app /* a */ PASSWORD /* b; ' */ 'hunter2'",
                "CREATE ROLE app /* a */ PASSWORD /* b; ' */ '~'",
            ),
            (
                "CREATE ROLE app PASSWORD -- it's here\n 'hunter2' LOGIN",
                "CREATE ROLE app PASSWORD -- it's here\n '~' LOGIN",
            ),
            ("ALTER ROLE app PASSWORD 'a''hunter2'", "ALTER ROLE app PASSWORD '~'"),
            ("ALTER ROLE app PASSWORD 'hunter2", "ALTER ROLE app PASSWORD '~'"),
            ("ALTER ROLE app PASSWORD ''", "ALTER ROLE app PASSWORD '~'"),
            ("ALTER ROLE app PASWORD 'hunter2'", "ALTER ROLE app PASWORD '~'"),
            (
                "ALTER ROLE app PASSWORD hunter2!x LOGIN",
                "ALTER ROLE app PASSWORD '~' LOGIN",
            ),
            ("ALTER ROLE app PASSWORD \"hunter2\"", "ALTER ROLE app PASSWORD '~'"),
            ("ALTER ROLE app PASSWORD 'it's hunter2'", "ALTER ROLE app PASSWORD '~'"),
            ("ALTER ROLE app PASSWORD 'a' hunter2'", "ALTER ROLE app PASSWORD '~'"),
        ],
    );
}

#[test]
fn every_kind_of_postgres_literal_is_hidden() {
    assert_kept(
        &[Flavor::Postgres],
        &[
            ("ALTER ROLE app PASSWORD E'a\\'hunter2'", "ALTER ROLE app PASSWORD '~'"),
            (
                "ALTER ROLE app PASSWORD 'hunter2\\' LOGIN",
                "ALTER ROLE app PASSWORD '~' LOGIN",
            ),
            (
                "ALTER ROLE app PASSWORD U&'hunter2!0041' UESCAPE '!' LOGIN",
                "ALTER ROLE app PASSWORD '~' LOGIN",
            ),
            ("ALTER ROLE app PASSWORD $$hunter2$$", "ALTER ROLE app PASSWORD '~'"),
            (
                "ALTER ROLE app PASSWORD $a$hunter2 $$ '$a$ LOGIN",
                "ALTER ROLE app PASSWORD '~' LOGIN",
            ),
            ("ALTER ROLE app PASSWORD $a$hunter2", "ALTER ROLE app PASSWORD '~'"),
            (
                "ALTER ROLE app PASSWORD 'hunt'\n'hunter2' LOGIN",
                "ALTER ROLE app PASSWORD '~' LOGIN",
            ),
            (
                "ALTER ROLE app PASSWORD /* a /* nested */ b */ 'hunter2'",
                "ALTER ROLE app PASSWORD /* a /* nested */ b */ '~'",
            ),
            (
                "ALTER ROLE app SET my.api_key = 'hunter2'",
                "ALTER ROLE app SET my.api_key = '~'",
            ),
        ],
    );
}

#[test]
fn every_way_to_set_a_mysql_password_is_hidden() {
    assert_kept(
        &[Flavor::MySql],
        &[
            (
                "CREATE USER 'app'@'%' IDENTIFIED BY 'hunter2', 'web'@'h' IDENTIFIED BY \"hunter2\" COMMENT 'x'",
                "CREATE USER 'app'@'%' IDENTIFIED BY '~', 'web'@'h' IDENTIFIED BY '~' COMMENT 'x'",
            ),
            (
                "ALTER USER app IDENTIFIED WITH 'caching_sha2_password' BY 'hunter2' REPLACE 'hunter2 old' RETAIN CURRENT PASSWORD",
                "ALTER USER app IDENTIFIED WITH 'caching_sha2_password' BY '~' REPLACE '~' RETAIN CURRENT PASSWORD",
            ),
            (
                "CREATE OR REPLACE USER app IDENTIFIED WITH mysql_native_password AS '*hunter2'",
                "CREATE OR REPLACE USER app IDENTIFIED WITH mysql_native_password AS '~'",
            ),
            (
                "ALTER USER app IDENTIFIED VIA ed25519 USING PASSWORD('hunter2') OR unix_socket",
                "ALTER USER app IDENTIFIED VIA ed25519 USING PASSWORD('~') OR unix_socket",
            ),
            (
                "GRANT ALL ON *.* TO 'app'@'h' IDENTIFIED BY PASSWORD 'hunter2' WITH GRANT OPTION",
                "GRANT ALL ON *.* TO 'app'@'h' IDENTIFIED BY PASSWORD '~' WITH GRANT OPTION",
            ),
            ("SET PASSWORD = 'hunter2'", "SET PASSWORD = '~'"),
            (
                "SET PASSWORD FOR 'app'@'h' = PASSWORD(\"hunter2\")",
                "SET PASSWORD FOR 'app'@'h' = PASSWORD('~')",
            ),
            (
                "SET PASSWORD FOR app = 'hunter2' REPLACE 'hunter2 old'",
                "SET PASSWORD FOR app = '~' REPLACE '~'",
            ),
            (
                "ALTER USER app IDENTIFIED BY 'a\\'hunter2'",
                "ALTER USER app IDENTIFIED BY '~'",
            ),
            (
                "ALTER USER app IDENTIFIED BY \"a\"\"hunter2\"",
                "ALTER USER app IDENTIFIED BY '~'",
            ),
            (
                "ALTER USER app IDENTIFIED BY _utf8'hunter2'",
                "ALTER USER app IDENTIFIED BY '~'",
            ),
            (
                "ALTER USER app IDENTIFIED BY # it's\n 'hunter2",
                "ALTER USER app IDENTIFIED BY # it's\n '~'",
            ),
            (
                "CREATE USER app /*!50700 IDENTIFIED BY 'hunter2' */",
                "CREATE USER app /*!50700 IDENTIFIED BY '~' */",
            ),
            (
                "CREATE PROCEDURE p() BEGIN SET PASSWORD = 'hunter2'; SELECT 'kept'; END",
                "CREATE PROCEDURE p() BEGIN SET PASSWORD = '~'; SELECT 'kept'; END",
            ),
            (
                "CHANGE REPLICATION SOURCE TO SOURCE_USER='app', SOURCE_PASSWORD='hunter2'",
                "CHANGE REPLICATION SOURCE TO SOURCE_USER='app', SOURCE_PASSWORD='~'",
            ),
        ],
    );
}

#[test]
fn secret_options_of_servers_and_mappings_are_hidden() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "CREATE USER MAPPING FOR app SERVER s OPTIONS (user 'app', password 'hunter2')",
                "CREATE USER MAPPING FOR app SERVER s OPTIONS (user 'app', password '~')",
            ),
            (
                "ALTER USER MAPPING FOR app SERVER s OPTIONS (SET password 'hunter2', ADD pasword 'hunter2')",
                "ALTER USER MAPPING FOR app SERVER s OPTIONS (SET password '~', ADD pasword '~')",
            ),
            (
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (host 'db', \"api_key\" 'hunter2')",
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (host 'db', \"api_key\" '~')",
            ),
            (
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (password hunter2, host 'db')",
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (password '~', host 'db')",
            ),
            (
                "ALTER SUBSCRIPTION s CONNECTION 'host=db password=hunter2 dbname=shop'",
                "ALTER SUBSCRIPTION s CONNECTION 'host=db password=~ dbname=shop'",
            ),
            (
                "CREATE SUBSCRIPTION s CONNECTION 'host=db password=hunter2 dbname=shop",
                "CREATE SUBSCRIPTION s CONNECTION 'host=db password=~",
            ),
        ],
    );
    assert_kept(
        &[Flavor::Sqlite, Flavor::Generic],
        &[
            ("PRAGMA key = 'hunter2'", "PRAGMA key = '~'"),
            ("ATTACH 'a.db' AS a KEY 'hunter2'", "ATTACH 'a.db' AS a KEY '~'"),
        ],
    );
}

#[test]
fn connection_strings_in_any_literal_lose_their_password() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "SELECT * FROM dblink('host=db password = hunter2 user=app', 'SELECT 1')",
                "SELECT * FROM dblink('host=db password = ~ user=app', 'SELECT 1')",
            ),
            (
                "SELECT dblink_connect('password=''hunter2 x'' user=app')",
                "SELECT dblink_connect('password=~ user=app')",
            ),
            (
                "SELECT 'postgres://app:hunter2@db:5432/shop?sslpassword=hunter2&sslmode=require'",
                "SELECT 'postgres://app:~@db:5432/shop?sslpassword=~&sslmode=require'",
            ),
            (
                "SELECT 'mysql://app:hunter2/a@b@db/shop'",
                "SELECT 'mysql://app:~@db/shop'",
            ),
            ("SELECT 'mysql://app:hunter2'", "SELECT 'mysql://app:~'"),
            ("SELECT 1 -- password=hunter2\n, 2", "SELECT 1 -- password=~\n, 2"),
        ],
    );
    assert_kept(
        &[Flavor::Postgres],
        &[
            (
                "SELECT dblink_connect(E'password=\\'hunter2 x\\' user=app')",
                "SELECT dblink_connect(E'password=~ user=app')",
            ),
            (
                "SELECT dblink_connect(E'p\\x61ssword=hunter2 user=app')",
                "SELECT dblink_connect(E'p\\x61ssword=~ user=app')",
            ),
            (
                "SELECT dblink_connect($$password='hunter2 x' user=app$$)",
                "SELECT dblink_connect($$password=~ user=app$$)",
            ),
        ],
    );
}

#[test]
fn sql_in_literals_and_comments_is_read_too() {
    assert_kept(
        &[Flavor::Postgres],
        &[
            (
                "DO $$ BEGIN IF true THEN CREATE ROLE app PASSWORD 'hunter2'; END IF; END $$",
                "DO $$ BEGIN IF true THEN CREATE ROLE app PASSWORD '~'; END IF; END $$",
            ),
            (
                "DO $$ BEGIN EXECUTE 'ALTER ROLE app PASSWORD ''hunter2'' LOGIN'; END $$",
                "DO $$ BEGIN EXECUTE 'ALTER ROLE app PASSWORD ''~'' LOGIN'; END $$",
            ),
            (
                "CREATE ROLE app -- PASSWORD 'hunter2'\nLOGIN",
                "CREATE ROLE app -- PASSWORD '~'\nLOGIN",
            ),
        ],
    );
    assert_kept(
        &[Flavor::MySql],
        &[(
            "PREPARE s FROM \"ALTER USER app IDENTIFIED BY 'hunter2'\"",
            "PREPARE s FROM \"ALTER USER app IDENTIFIED BY '~'\"",
        )],
    );
}

#[test]
fn everything_else_stays_as_typed() {
    assert_unchanged(
        &FLAVORS,
        &[
            "ALTER ROLE app PASSWORD NULL",
            "ALTER ROLE app /* none */ PASSWORD  null VALID UNTIL 'infinity'",
            "SELECT * FROM users WHERE password = 'data'",
            "INSERT INTO users (name, password) VALUES ('app', 'data')",
            "UPDATE users SET password = 'data' WHERE name = 'app'",
            "CREATE TABLE users (name text, password text DEFAULT 'data')",
            "SELECT 'it''s', 'http://localhost:8080/a', 'a=b', 'é'",
            "SELECT 'https://example.com/@app', 'postgres://app@db/shop', 'h://[::1]:5432/'",
            "SELECT * FROM logs WHERE line LIKE '%password=%'",
            "",
            "SELECT 'unfinished",
        ],
    );
    assert_unchanged(
        &[Flavor::Postgres],
        &[
            "ALTER ROLE app SET search_path = 'a', 'b'",
            "ALTER ROLE app SET password_encryption = 'scram-sha-256'",
            "CREATE FOREIGN TABLE users (password text) SERVER s OPTIONS (table_name 'users')",
            "DO $$ BEGIN UPDATE users SET password = 'data'; END $$",
        ],
    );
    assert_unchanged(
        &[Flavor::MySql],
        &[
            "ALTER USER 'app'@'h' PASSWORD EXPIRE INTERVAL 90 DAY PASSWORD HISTORY 5",
            "ALTER USER app IDENTIFIED BY RANDOM PASSWORD",
            "ALTER USER app DISCARD OLD PASSWORD, 'web'@'h' ACCOUNT LOCK",
            "CREATE USER 'app'@'h' DEFAULT ROLE 'r', 's' REQUIRE SUBJECT 'a' AND ISSUER 'b'",
        ],
    );
}

#[test]
fn no_mark_says_how_long_the_password_was_and_hiding_twice_changes_nothing() {
    let kept = |password: &str| hide_passwords(&format!("ALTER ROLE a PASSWORD '{password}'"), Flavor::Postgres).sql;
    assert_eq!(kept("a"), kept(&"long".repeat(50)));
    assert_eq!(hide_passwords(&kept("a"), Flavor::Postgres).sql, kept("a"));
}

#[test]
fn a_message_loses_the_password_or_is_left_out() {
    let left_out = MESSAGE_LEFT_OUT;
    let cases = [
        (
            "'hunter2'",
            "role \"app\" does not exist",
            "role \"app\" does not exist".to_owned(),
        ),
        ("'hunter2'", "near \"hunter2\"", format!("near \"{LEFT_OUT}\"")),
        ("'hunter2'", "near 'PASSWORD 'hunt", left_out.to_owned()),
        ("Hunter2", "near \"hunter2\"", left_out.to_owned()),
        ("'x1'", "near \"x1\"", left_out.to_owned()),
        ("E'hunt\\'er2'", "refused hunt'er2", format!("refused {LEFT_OUT}")),
    ];
    for (typed, message, kept) in cases {
        let clean = hide_passwords(&format!("ALTER ROLE app PASSWORD {typed}"), Flavor::Postgres);
        assert_eq!(clean.message(message), kept, "{typed}: {message}");
    }
    let plain = hide_passwords("SELECT 1", Flavor::Postgres);
    assert_eq!(plain.message("boom"), "boom");
}

#[test]
fn a_long_message_is_cut_after_its_password_is_gone() {
    let entry = |sql: String| Entry {
        error: Some(format!("{}hunter2", "é".repeat(1_997))),
        ..Entry::new(Timestamp::from_unix_millis(1), sql)
    };
    let kept = entry("ALTER ROLE app PASSWORD 'hunter2'".to_owned()).without_passwords(Flavor::Postgres);
    let error = kept.and_then(|entry| entry.error).expect("the error is kept");
    assert_eq!(error.chars().count(), 2_000);
    assert!(!error.contains("hun"), "{error}");
    assert!(
        entry("x".repeat(256 * 1024 + 1))
            .without_passwords(Flavor::Postgres)
            .is_none()
    );
}
