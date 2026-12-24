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
                "ALTER ROLE app PASSWORD hunter2!x is mine",
                "ALTER ROLE app PASSWORD '~'",
            ),
            ("ALTER ROLE app PASSWORD \"hunter2\"", "ALTER ROLE app PASSWORD '~'"),
            ("ALTER ROLE app PASSWORD 'it's hunter2'", "ALTER ROLE app PASSWORD '~'"),
            ("ALTER ROLE app PASSWORD 'a' hunter2'", "ALTER ROLE app PASSWORD '~'"),
        ],
    );
}

#[test]
fn a_password_in_broken_sql_is_hidden() {
    assert_kept(
        &FLAVORS,
        &[
            ("ALTR USER app PASSWORD 'hunter2'", "ALTR USER app PASSWORD '~'"),
            ("ALTR USER app PASSWORD hunter2", "ALTR USER app PASSWORD '~'"),
            ("ALTER app PASSWORD 'hunter2'", "ALTER app PASSWORD '~'"),
            ("ALTER app PASSWORD hunter2", "ALTER app PASSWORD '~'"),
            ("PASSWORD 'hunter2'", "PASSWORD '~'"),
            ("app PASSWORD 'hunter2'", "app PASSWORD '~'"),
            (
                "ALTER\u{a0}ROLE app PASSWORD 'hunter2'",
                "ALTER\u{a0}ROLE app PASSWORD '~'",
            ),
            (
                "\u{feff}ALTER ROLE app PASSWORD\u{a0}'hunter2'",
                "\u{feff}ALTER ROLE app PASSWORD\u{a0}'~'",
            ),
            (
                "ALTER USER app SET ENCRYPTED PASSWORD 'hunter2'",
                "ALTER USER app SET ENCRYPTED PASSWORD '~'",
            ),
            ("ALTER USER app SET PASSWORD hunter2", "ALTER USER app SET PASSWORD '~'"),
            ("ALTER ROLE app PASSWORD TO 'hunter2'", "ALTER ROLE app PASSWORD TO '~'"),
            (
                "GRANT ALL ON *.* TO app IDENTIFIED BY 'hunter2'",
                "GRANT ALL ON *.* TO app IDENTIFIED BY '~'",
            ),
            (
                "GRANT ALL ON *.* TO app IDENTIFED BY 'hunter2'",
                "GRANT ALL ON *.* TO app IDENTIFED BY '~'",
            ),
            ("CREATE USER app IDENTIFIED 'hunter2'", "CREATE USER app IDENTIFIED '~'"),
        ],
    );
}

#[test]
fn a_quote_or_comment_left_open_before_the_password_hides_the_rest() {
    assert_kept(
        &FLAVORS,
        &[
            ("ALTER ROLE \"app PASSWORD 'hunter2'", "ALTER ROLE '~'"),
            (
                "CREATE USER 'app IDENTIFIED BY 'hunter2'",
                "CREATE USER 'app IDENTIFIED '~'",
            ),
            (
                "CREATE USER 'app IDENTIFIED BY 'hunter2",
                "CREATE USER 'app IDENTIFIED '~'",
            ),
            (
                "CREATE USER 'app'@'% IDENTIFIED BY 'hunter2'",
                "CREATE USER 'app'@'% IDENTIFIED '~'",
            ),
            (
                "ALTER ROLE app VALID UNTIL '2030 PASSWORD 'hunter2'",
                "ALTER ROLE app VALID UNTIL '2030 PASSWORD '~'",
            ),
            (
                "ALTER ROLE app /* x PASSWORD 'hunter2'",
                "ALTER ROLE app /* x PASSWORD '~'",
            ),
        ],
    );
}

#[test]
fn set_password_is_found_inside_other_statements() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "CREATE PROCEDURE p() SET PASSWORD = 'hunter2'",
                "CREATE PROCEDURE p() SET PASSWORD = '~'",
            ),
            (
                "CREATE PROCEDURE p() CHANGE MASTER TO MASTER_PASSWORD='hunter2'",
                "CREATE PROCEDURE p() CHANGE MASTER TO MASTER_PASSWORD='~'",
            ),
            ("SET autocommit=1, PASSWORD='hunter2'", "SET autocommit=1, PASSWORD='~'"),
            (
                "SET STATEMENT max_statement_time=1 FOR SET PASSWORD='hunter2'",
                "SET STATEMENT max_statement_time=1 FOR SET PASSWORD='~'",
            ),
            (
                "CREATE PROCEDURE p() BEGIN l: LOOP SET PASSWORD='hunter2'; END LOOP; END",
                "CREATE PROCEDURE p() BEGIN l: LOOP SET PASSWORD='~'; END LOOP; END",
            ),
        ],
    );
}

#[test]
fn the_keys_of_encrypted_files_are_hidden() {
    assert_kept(
        &FLAVORS,
        &[
            ("PRAGMA key = 'hunter2'", "PRAGMA key = '~'"),
            ("PRAGMA rekey = 'hunter2'", "PRAGMA rekey = '~'"),
            ("PRAGMA hexkey = 'hunter2'", "PRAGMA hexkey = '~'"),
            ("PRAGMA hexrekey = 'hunter2'", "PRAGMA hexrekey = '~'"),
            ("PRAGMA textkey = 'hunter2'", "PRAGMA textkey = '~'"),
            ("PRAGMA textrekey = 'hunter2'", "PRAGMA textrekey = '~'"),
            ("PRAGMA rekey('hunter2')", "PRAGMA rekey('~')"),
            ("PRAGMA main.key = \"hunter2\"", "PRAGMA main.key = '~'"),
            ("ATTACH 'a.db' AS a KEY 'hunter2'", "ATTACH 'a.db' AS a KEY '~'"),
            (
                "ATTACH \"file:a.db?key=hunter2\" AS b",
                "ATTACH \"file:a.db?key=~\" AS b",
            ),
            (
                "ATTACH DATABASE 'file:a.db?key=hunter2&cache=shared' AS b",
                "ATTACH DATABASE 'file:a.db?key=~&cache=shared' AS b",
            ),
            (
                "SELECT * FROM dblink(\"host=db password=hunter2\", 'SELECT 1')",
                "SELECT * FROM dblink(\"host=db password=~\", 'SELECT 1')",
            ),
            (
                "SELECT * FROM dblink(\"password=hunter2\", 'SELECT 1')",
                "SELECT * FROM dblink(\"password=~\", 'SELECT 1')",
            ),
        ],
    );
}

#[test]
fn settings_with_the_name_of_a_secret_are_hidden() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (host 'db' /* , password 'hunter2' */)",
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (host 'db' /* , password '~' */)",
            ),
            (
                "ALTER ROLE app SET app.jwt_secret = 'hunter2'",
                "ALTER ROLE app SET app.jwt_secret = '~'",
            ),
            (
                "ALTER DATABASE shop SET app.jwt_secret = 'hunter2'",
                "ALTER DATABASE shop SET app.jwt_secret = '~'",
            ),
            (
                "ALTER SYSTEM SET app.api_key TO 'hunter2'",
                "ALTER SYSTEM SET app.api_key TO '~'",
            ),
            ("SET LOCAL app.api_key = 'hunter2'", "SET LOCAL app.api_key = '~'"),
            ("SET app.\"api_key\" = 'hunter2'", "SET app.\"api_key\" = '~'"),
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
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (password '~'",
            ),
            (
                "ALTER SUBSCRIPTION s CONNECTION 'host=db password=hunter2 dbname=shop'",
                "ALTER SUBSCRIPTION s CONNECTION 'host=db password=~ dbname=shop'",
            ),
            (
                "ALTER SUBSCRIPTION s CONNECTION 'password=hunter2'",
                "ALTER SUBSCRIPTION s CONNECTION 'password=~'",
            ),
            (
                "CREATE SUBSCRIPTION s CONNECTION 'host=db password=hunter2 dbname=shop",
                "CREATE SUBSCRIPTION s CONNECTION '~'",
            ),
            (
                "CREATE SUBSCRIPTION s CONNECTION 'postgres://app:hunter2 x",
                "CREATE SUBSCRIPTION s CONNECTION '~'",
            ),
        ],
    );
}

#[test]
fn connection_strings_lose_their_password() {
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
            (
                "SELECT 'https://app:hunter2@example.com/a@b'",
                "SELECT 'https://app:~@example.com/a@b'",
            ),
            (
                "SELECT 'Server=db;Pwd=hunter2;Database=shop'",
                "SELECT 'Server=db;Pwd=~;Database=shop'",
            ),
            (
                "SELECT 1 -- host=db password=hunter2\n, 2",
                "SELECT 1 -- host=db password=~\n, 2",
            ),
            (
                "SELECT 'options=password=hunter2 host=db'",
                "SELECT 'options=password=~ host=db'",
            ),
            (
                "SELECT 1 /* password=hunter2 user=app */",
                "SELECT 1 /* password=~ user=app */",
            ),
        ],
    );
}

#[test]
fn every_kind_of_postgres_literal_and_the_sql_in_it_is_read() {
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
            ("SET app.api_key = hunter2", "SET app.api_key = '~'"),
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
                "ALTER USER app IDENTIFIED '~'",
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
            (
                "PREPARE s FROM \"ALTER USER app IDENTIFIED BY 'hunter2'\"",
                "PREPARE s FROM \"ALTER USER app IDENTIFIED BY '~'\"",
            ),
        ],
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
            "INSERT INTO users SET password = 'data', token = 'data'",
            "INSERT INTO users (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET password = 'data'",
            "CREATE TABLE users (name text, password text DEFAULT 'data')",
            "SELECT 'it''s', 'http://localhost:8080/a', 'a=b', 'é'",
            "SELECT 'https://example.com/@app', 'postgres://app@db/shop', 'h://[::1]:5432/'",
            "SELECT * FROM logs WHERE line LIKE '%password=%'",
            "",
            "SELECT 'unfinished",
            "SELECT * FROM sessions WHERE active\n-- AND token_id = 5\nORDER BY id",
            "UPDATE users SET name = 'a' -- , reset_token = NULL\nWHERE id = 1",
            "PREPARE s FROM 'SELECT * FROM users WHERE password = ?'",
            "SELECT dblink_connect(format('host=%s password=%s', h, p))",
            "SELECT regexp_replace(line, 'token=\\w+', '')",
            "SELECT 1 -- WHERE password = 'data' AND user = 'app'",
            "INSERT INTO events (body) VALUES ('{\"url\":\"https://example.com\",\"email\":\"a@b.com\"}')",
            "SELECT 'https://example.com:8443/reset?email=a@b.com', 'https://example.com/reset?token=abc'",
            "CREATE FOREIGN TABLE users (id integer OPTIONS (key 'true') NOT NULL, password text) SERVER ora OPTIONS (table 'USERS')",
            "SELECT identified AS done FROM patients WHERE ward = 'a'",
            "SELECT count(*) FROM patients GROUP BY identified WITH ROLLUP HAVING max(ward) = 'a'",
            "SELECT identified, password FROM t WHERE a = 'b'",
            "SET search_path = 'a', 'b'",
            "SET max_tokens = 5",
            "ALTER TABLE users ALTER password SET DEFAULT 'x'",
            "ALTER TABLE users ADD password text",
            "CREATE TRIGGER t BEFORE DELETE ON users FOR EACH ROW SET NEW.password = 'data'",
            "SELECT set_config('app.token', 'data', false)",
        ],
    );
    assert_unchanged(
        &[Flavor::Postgres],
        &[
            "ALTER ROLE app SET search_path = 'a', 'b'",
            "ALTER ROLE app SET password_encryption = 'scram-sha-256'",
            "DO $$ BEGIN UPDATE users SET password = 'data'; END $$",
            "DO $$ BEGIN EXECUTE format('SELECT * FROM t WHERE token_id = %L', x); END $$",
            "SELECT DATE'2020-01-01', password FROM users",
        ],
    );
    assert_unchanged(
        &[Flavor::MySql],
        &[
            "ALTER USER 'app'@'h' PASSWORD EXPIRE INTERVAL 90 DAY PASSWORD HISTORY 5",
            "ALTER USER app IDENTIFIED BY RANDOM PASSWORD",
            "ALTER USER app DISCARD OLD PASSWORD, 'web'@'h' ACCOUNT LOCK",
            "CREATE USER 'app'@'h' DEFAULT ROLE 'r', 's' REQUIRE SUBJECT 'a' AND ISSUER 'b'",
            "SET @a = 'x', b = NEW.password",
            "SET PASSWORD TO RANDOM",
            "ALTER TABLE users CHANGE password password varchar(20) DEFAULT 'x'",
        ],
    );
}

/// A `key=` that read the rest of the literal again would hold thousands of times its length.
#[test]
fn the_work_grows_with_the_length_of_the_sql_and_no_faster() {
    let parts = 20_000;
    for (part, hidden) in [
        ("key=", 0),
        ("?key=x&password=", 0),
        ("password=x user=a ", parts),
        ("a=\\'", 0),
        ("x://", 0),
    ] {
        let sql = format!("SELECT '{}'", part.repeat(parts));
        let clean = hide_passwords(&sql, Flavor::Generic);
        assert_eq!(clean.sql.matches(LEFT_OUT).count(), hidden, "{part}");
        let held: usize = clean.passwords.iter().map(String::len).sum();
        assert!(held <= 8 * sql.len(), "{part}: {held}");
    }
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
fn a_message_about_sql_whose_quoting_is_off_is_left_out() {
    for sql in [
        "ALTER ROLE \"app PASSWORD 'hunter2'",
        "CREATE USER 'app IDENTIFIED BY 'x'",
    ] {
        let clean = hide_passwords(sql, Flavor::Postgres);
        assert_eq!(clean.message("syntax error"), MESSAGE_LEFT_OUT, "{sql}");
    }
    let harmless = hide_passwords("SELECT 'unfinished", Flavor::Postgres);
    assert_eq!(harmless.message("syntax error"), "syntax error");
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
