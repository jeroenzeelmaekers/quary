use super::*;
use crate::connection::Timestamp;
use crate::history::Entry;

/// The flavors that read `"…"` as a name.
const ANSI: [Flavor; 4] = [Flavor::Generic, Flavor::Postgres, Flavor::Sqlite, Flavor::DuckDb];
const FLAVORS: [Flavor; 5] = [
    Flavor::Generic,
    Flavor::Postgres,
    Flavor::MySql,
    Flavor::Sqlite,
    Flavor::DuckDb,
];

fn clean(sql: &str, flavor: Flavor) -> Cleaned {
    super::hide_passwords(sql, flavor).expect("it is not too long")
}

/// The SQL that ran and what is kept of it, with `~` for [`LEFT_OUT`].
type Cases = [(&'static str, &'static str)];

fn assert_kept(flavors: &[Flavor], cases: &Cases) {
    for flavor in flavors {
        for (sql, kept) in cases {
            let left = clean(sql, *flavor).sql;
            assert_eq!(left, kept.replace('~', LEFT_OUT), "{flavor:?}: {sql}");
            assert!(!left.contains("hunter2"), "{flavor:?}: {sql}");
        }
    }
}

fn assert_unchanged(flavors: &[Flavor], statements: &[&str]) {
    for flavor in flavors {
        for sql in statements {
            assert_eq!(clean(sql, *flavor).sql, *sql, "{flavor:?}");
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
                "create user app with login encrypted password '~' valid until '~'",
            ),
            (
                "ALTER USER app\n  PASSWORD\n'hunter2' ;",
                "ALTER USER app\n  PASSWORD\n'~' ;",
            ),
            ("ALTER GROUP app PASSWORD 'hunter2'", "ALTER GROUP app PASSWORD '~'"),
            (
                "CREATE ROLE app /* a */ PASSWORD /* b; ' */ 'hunter2'",
                "CREATE ROLE app /* a */ PASSWORD /* b; '~'*/ '~'",
            ),
            (
                "CREATE ROLE app PASSWORD -- it's here\n 'hunter2' LOGIN",
                "CREATE ROLE app PASSWORD -- it'~'\n '~' LOGIN",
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
            ("CREATE USER 'app IDENTIFIED BY 'hunter2'", "CREATE USER '~'"),
            ("CREATE USER 'app IDENTIFIED BY 'hunter2", "CREATE USER '~'"),
            ("CREATE USER 'app'@'% IDENTIFIED BY 'hunter2'", "CREATE USER '~'"),
            (
                "ALTER ROLE app VALID UNTIL '2030 PASSWORD 'hunter2'",
                "ALTER ROLE app VALID UNTIL '~'",
            ),
            ("ALTER ROLE app /* x PASSWORD 'hunter2'", "ALTER ROLE app '~'"),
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
            (
                "SET autocommit=1, PASSWORD='hunter2'",
                "SET autocommit='~', PASSWORD='~'",
            ),
            (
                "SET STATEMENT max_statement_time=1 FOR SET PASSWORD='hunter2'",
                "SET STATEMENT max_statement_time='~' FOR SET PASSWORD='~'",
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
            ("ATTACH 'a.db' AS a KEY 'hunter2'", "ATTACH '~' AS a KEY '~'"),
            ("ATTACH \"file:a.db?key=hunter2\" AS b", "ATTACH '~' AS b"),
            (
                "ATTACH DATABASE 'file:a.db?key=hunter2&cache=shared' AS b",
                "ATTACH DATABASE '~' AS b",
            ),
        ],
    );
    assert_kept(
        &ANSI,
        &[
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
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (host '~' /* , password '~' */)",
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
            ("SET app.api_key = 7777777", "SET app.api_key = '~'"),
        ],
    );
    assert_kept(
        &ANSI,
        &[("SET app.\"api_key\" = 'hunter2'", "SET app.\"api_key\" = '~'")],
    );
}

#[test]
fn secret_options_of_servers_and_mappings_are_hidden() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "CREATE USER MAPPING FOR app SERVER s OPTIONS (user 'app', password 'hunter2')",
                "CREATE USER MAPPING FOR app SERVER s OPTIONS (user '~', password '~')",
            ),
            (
                "ALTER USER MAPPING FOR app SERVER s OPTIONS (SET password 'hunter2', ADD pasword 'hunter2')",
                "ALTER USER MAPPING FOR app SERVER s OPTIONS (SET password '~', ADD pasword '~')",
            ),
            (
                "CREATE USER MAPPING FOR app SERVER s OPTIONS (user 'app', auth 'hunter2')",
                "CREATE USER MAPPING FOR app SERVER s OPTIONS (user '~', auth '~')",
            ),
            (
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (password hunter2, host 'db')",
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (password '~'",
            ),
            (
                "ALTER SUBSCRIPTION s CONNECTION 'host=db password=hunter2 dbname=shop'",
                "ALTER SUBSCRIPTION s CONNECTION '~'",
            ),
            (
                "ALTER SUBSCRIPTION s CONNECTION 'password=hunter2'",
                "ALTER SUBSCRIPTION s CONNECTION '~'",
            ),
            (
                "CREATE SUBSCRIPTION s CONNECTION 'host=db password=hunter2 dbname=shop",
                "CREATE SUBSCRIPTION s CONNECTION '~'",
            ),
            (
                "CREATE SUBSCRIPTION s CONNECTION 'postgres://app:hunter2 x",
                "CREATE SUBSCRIPTION s CONNECTION '~'",
            ),
            (
                "CREATE SUBSCRIPTION s CONNECTION 'postgres://app:hunter2@db/shop' PUBLICATION p",
                "CREATE SUBSCRIPTION s CONNECTION '~' PUBLICATION p",
            ),
        ],
    );
    assert_kept(
        &ANSI,
        &[(
            "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (host 'db', \"api_key\" 'hunter2')",
            "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (host '~', \"api_key\" '~')",
        )],
    );
}

#[test]
fn connection_strings_lose_their_password() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "SELECT * FROM dblink('host=db password = hunter2 user=app', 'SELECT 1')",
                "SELECT * FROM dblink('~', '~')",
            ),
            (
                "SELECT dblink_connect('password=''hunter2 x'' user=app')",
                "SELECT dblink_connect('~')",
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
                "ALTER ROLE app PASSWORD '~' UESCAPE '~' LOGIN",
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
                "ALTER ROLE app PASSWORD /* a '~'*/ '~'",
            ),
            (
                "SELECT dblink_connect(E'password=\\'hunter2 x\\' user=app')",
                "SELECT dblink_connect('~')",
            ),
            (
                "SELECT dblink_connect(E'p\\x61ssword=hunter2 user=app')",
                "SELECT dblink_connect('~')",
            ),
            (
                "SELECT dblink_connect($$password='hunter2 x' user=app$$)",
                "SELECT dblink_connect('~')",
            ),
            (
                "DO $$ BEGIN IF true THEN CREATE ROLE app PASSWORD 'hunter2'; END IF; END $$",
                "DO $$ BEGIN IF true THEN CREATE ROLE app PASSWORD '~'; END IF; END $$",
            ),
            (
                "DO $$ BEGIN EXECUTE 'ALTER ROLE app PASSWORD ''hunter2'' LOGIN'; END $$",
                "DO $$ BEGIN EXECUTE '~'; END $$",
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
                "CREATE USER '~'@'~' IDENTIFIED BY '~', '~'@'~' IDENTIFIED BY '~' COMMENT '~'",
            ),
            (
                "ALTER USER app IDENTIFIED WITH 'caching_sha2_password' BY 'hunter2' REPLACE 'hunter2 old' RETAIN CURRENT PASSWORD",
                "ALTER USER app IDENTIFIED WITH '~' BY '~' REPLACE '~' RETAIN CURRENT PASSWORD",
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
                "GRANT ALL ON *.* TO '~'@'~' IDENTIFIED BY PASSWORD '~' WITH GRANT OPTION",
            ),
            ("SET PASSWORD = 'hunter2'", "SET PASSWORD = '~'"),
            (
                "SET PASSWORD FOR 'app'@'h' = PASSWORD(\"hunter2\")",
                "SET PASSWORD FOR '~'@'~' = PASSWORD('~')",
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
                "CHANGE REPLICATION SOURCE TO SOURCE_USER='~', SOURCE_PASSWORD='~'",
            ),
            (
                "PREPARE s FROM \"ALTER USER app IDENTIFIED BY 'hunter2'\"",
                "PREPARE s FROM '~'",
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
            "SELECT 'it''s', 'http://localhost:8080/a', 'a=b', 'é'",
            "SELECT 'https://example.com/@app', 'postgres://app@db/shop', 'h://[::1]:5432/'",
            "SELECT * FROM logs WHERE line LIKE '%password=%'",
            "",
            "SELECT 'unfinished",
            "SELECT * FROM sessions WHERE active\n-- AND token_id = 5\nORDER BY id",
            "UPDATE users SET name = 'a' -- , reset_token = NULL\nWHERE id = 1",
            "SELECT regexp_replace(line, 'token=\\w+', '')",
            "INSERT INTO events (body) VALUES ('{\"url\":\"https://example.com\",\"email\":\"a@b.com\"}')",
            "SELECT 'https://example.com:8443/reset?email=a@b.com', 'https://example.com/reset?token=abc'",
            "SELECT identified AS done FROM patients WHERE ward = 'a'",
            "SELECT count(*) FROM patients GROUP BY identified WITH ROLLUP HAVING max(ward) = 'a'",
            "SELECT identified, password FROM t WHERE a = 'b'",
            "SET search_path = 'a', 'b'",
            "SET max_tokens = 5",
            "ALTER TABLE users ADD password text",
            "SELECT set_config('app.mode', 'data', false)",
            "SELECT 'https://example.com/reset?user=5&token=abc'",
            "SELECT data->>'password'AS x, 'b' FROM t",
            "SELECT crypt('data', gen_salt('bf'))",
            "GRANT SELECT (password, name) ON users TO app",
            "CREATE INDEX users_token ON users (token) WHERE active",
        ],
    );
    assert_unchanged(
        &[Flavor::Postgres],
        &[
            "ALTER ROLE app SET search_path = 'a', 'b'",
            "DO $$ BEGIN EXECUTE format('SELECT * FROM t WHERE token_id = %L', x); END $$",
            "SELECT DATE'2020-01-01', password FROM users",
            "DO $$ var identifier = 'x'; $$ LANGUAGE plv8",
        ],
    );
    assert_unchanged(
        &[Flavor::MySql],
        &[
            "ALTER USER app IDENTIFIED BY RANDOM PASSWORD",
            "ALTER USER app DISCARD OLD PASSWORD, 'web'@'h' ACCOUNT LOCK",
            "CREATE USER 'app'@'h' DEFAULT ROLE 'r', 's' REQUIRE SUBJECT 'a' AND ISSUER 'b'",
            "SET PASSWORD TO RANDOM",
        ],
    );
}

#[test]
fn a_statement_that_names_a_secret_and_is_not_about_rows_keeps_only_its_words() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "ALTER ROLE app PASSWORD NULL VALID UNTIL 'infinity'",
                "ALTER ROLE app PASSWORD NULL VALID UNTIL '~'",
            ),
            (
                "CREATE TABLE users (name varchar(20), password text DEFAULT 'data')",
                "CREATE TABLE users (name varchar(20), password text DEFAULT '~')",
            ),
            (
                "ALTER TABLE users ALTER password SET DEFAULT 'x'",
                "ALTER TABLE users ALTER password SET DEFAULT '~'",
            ),
            (
                "PREPARE s FROM 'SELECT * FROM users WHERE password = ?'",
                "PREPARE s FROM '~'",
            ),
            (
                "SET password_encryption = 'scram-sha-256'",
                "SET password_encryption = '~'",
            ),
            ("SET app.api_key = 1.5, b = NEW.password", "SET app.api_key = '~'"),
            (
                "ALTER USER app PASSWORD EXPIRE INTERVAL 90 DAY PASSWORD HISTORY 5",
                "ALTER USER app PASSWORD EXPIRE INTERVAL '~' DAY PASSWORD HISTORY '~'",
            ),
            (
                "CREATE TRIGGER t BEFORE DELETE ON users FOR EACH ROW SET NEW.password = 'data'",
                "CREATE TRIGGER t BEFORE DELETE ON users FOR EACH ROW SET NEW.password = '~'",
            ),
            (
                "ALTER ROLE app PASSWORD 'a' hunter2 'b'",
                "ALTER ROLE app PASSWORD '~' '~'",
            ),
            (
                "ALTER ROLE app PASSWORD 'x' -- was 'hunter2', 5 times\nLOGIN",
                "ALTER ROLE app PASSWORD '~' -- was '~', '~' times\nLOGIN",
            ),
        ],
    );
}

#[test]
fn the_sizes_of_column_types_stay_and_nothing_else_in_parentheses_does() {
    assert_unchanged(
        &FLAVORS,
        &[
            "CREATE TABLE users (id int, password varchar(255) NOT NULL, balance numeric(10, 2))",
            "CREATE TEMPORARY TABLE IF NOT EXISTS app.users (token character varying (64), at timestamp(3) with time zone)",
            "ALTER TABLE users ADD password varchar(255)",
            "ALTER TABLE ONLY app.users ADD COLUMN IF NOT EXISTS token char(64), ALTER COLUMN b SET DATA TYPE decimal(9,2)",
            "ALTER TABLE users ALTER password TYPE varchar(255)",
        ],
    );
    assert_kept(
        &FLAVORS,
        &[
            ("CREATE USER app PASSWORD varchar(255)", "CREATE USER app PASSWORD '~'"),
            ("CREATE ROLE app PASSWORD varchar(255)", "CREATE ROLE app PASSWORD '~'"),
            ("SET PASSWORD = varchar(255)", "SET PASSWORD = varchar('~')"),
            (
                "SET PASSWORD FOR app = varchar(255)",
                "SET PASSWORD FOR app = varchar('~')",
            ),
            (
                "CREATE TABLE a (password varchar(255) DEFAULT char(5), b text DEFAULT 'varchar(255)')",
                "CREATE TABLE a (password varchar(255) DEFAULT char('~'), b text DEFAULT '~')",
            ),
            (
                "CREATE TABLE a (password text) -- varchar(255)",
                "CREATE TABLE a (password text) -- varchar('~')",
            ),
            (
                "CREATE TABLE a (password varchar /* char */ (255), b varchar(/* 5 */ 255))",
                "CREATE TABLE a (password varchar /* char */ ('~'), b varchar(/* '~' */ '~'))",
            ),
            (
                "CREATE TABLE a (password secret_type(255), b varchar(255 char), c varchar('5'))",
                "CREATE TABLE a (password secret_type('~'), b varchar('~' char), c varchar('~'))",
            ),
            (
                "CREATE TABLE a (password text, CHECK (b > 5)) PASSWORD = varchar(255)",
                "CREATE TABLE a (password text, CHECK (b > '~')) PASSWORD = varchar('~')",
            ),
            (
                "ALTER TABLE a ALTER password SET DEFAULT varchar(255), PASSWORD = varchar(255)",
                "ALTER TABLE a ALTER password SET DEFAULT varchar('~'), PASSWORD = varchar('~')",
            ),
        ],
    );
}

#[test]
fn a_statement_about_rows_loses_the_secrets_that_are_no_data() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "SELECT set_config('app.token', 'hunter2', false)",
                "SELECT set_config('app.token', '~', false)",
            ),
            (
                "SELECT pg_catalog.set_config(setting_name => 'app.api_key', new_value => concat('hunter2', 5)), 'data'",
                "SELECT pg_catalog.set_config(setting_name => 'app.api_key', new_value => concat('~', '~')), 'data'",
            ),
            (
                "SELECT dblink_connect(conname => 'c', connstr => 'password=hunter2')",
                "SELECT dblink_connect(conname => '~', connstr => '~')",
            ),
            (
                "SELECT dblink_connect('c', 'host=' || h || ' password=hunter2')",
                "SELECT dblink_connect('~', '~' || h || '~')",
            ),
            (
                "SELECT dblink_exec('c', 'ALTER ROLE app PASSWORD ''hunter2'' LOGIN'), 'password=data'",
                "SELECT dblink_exec('~', '~'), 'password=data'",
            ),
            (
                "SELECT 1 ALTER ROLE app PASSWORD 'hunter2'",
                "SELECT 1 ALTER ROLE app PASSWORD '~'",
            ),
        ],
    );
}

#[test]
fn what_a_column_with_a_secrets_name_is_given_or_compared_with_is_hidden() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "SELECT * FROM users WHERE password = 'hunter2' AND name = 'app' LIMIT 5",
                "SELECT * FROM users WHERE password = '~' AND name = 'app' LIMIT 5",
            ),
            (
                "SELECT * FROM users u WHERE ('hunter2' <> u.password OR id = 5) AND age > 6",
                "SELECT * FROM users u WHERE ('~' <> u.password OR id = 5) AND age > 6",
            ),
            (
                "SELECT * FROM users WHERE token IN ('hunter2', 'b') ORDER BY 1",
                "SELECT * FROM users WHERE token IN ('~', '~') ORDER BY 1",
            ),
            (
                "SELECT * FROM users WHERE token NOT LIKE 'hunter2%' OR id = 5",
                "SELECT * FROM users WHERE token NOT LIKE '~' OR id = 5",
            ),
            (
                "SELECT * FROM users WHERE token BETWEEN 'a' AND 'hunter2' AND id = 5",
                "SELECT * FROM users WHERE token BETWEEN '~' AND '~' AND id = 5",
            ),
            (
                "UPDATE users SET name = 'app', password = crypt('hunter2', gen_salt('bf', 8)), age = 5 WHERE id = 6",
                "UPDATE users SET name = 'app', password = crypt('~', gen_salt('~', '~')), age = 5 WHERE id = 6",
            ),
            (
                "UPDATE users SET (name, password) = ('app', 'hunter2') WHERE id = 5",
                "UPDATE users SET (name, password) = ('~', '~') WHERE id = 5",
            ),
            (
                "UPDATE users SET api_key = CASE WHEN id = 5 THEN 'hunter2' ELSE NULL END, age = 6",
                "UPDATE users SET api_key = CASE WHEN id = '~' THEN '~' ELSE NULL END, age = 6",
            ),
            (
                "SELECT CASE password WHEN 'hunter2' THEN 1 END, 'app' FROM users",
                "SELECT CASE password WHEN '~' THEN '~' END, 'app' FROM users",
            ),
            (
                "SELECT name FROM users WHERE id IN (SELECT id FROM sessions WHERE token = 'hunter2' AND age > 5)",
                "SELECT name FROM users WHERE id IN (SELECT id FROM sessions WHERE token = '~' AND age > 5)",
            ),
            (
                "SELECT * FROM users WHERE data->>'password' = 'hunter2' AND data->>'name' = 'app'",
                "SELECT * FROM users WHERE data->>'password' = '~' AND data->>'name' = 'app'",
            ),
            (
                "UPDATE users SET password_hash = 'hunter2', pin = 1.5",
                "UPDATE users SET password_hash = '~', pin = 1.5",
            ),
            (
                "DELETE FROM sessions WHERE token = 72.5",
                "DELETE FROM sessions WHERE token = '~'",
            ),
            (
                "SELECT 1 -- WHERE password = 'hunter2' AND name = 'app'",
                "SELECT 1 -- WHERE password = '~' AND name = 'app'",
            ),
            (
                "EXPLAIN (ANALYZE, FORMAT JSON) SELECT * FROM users WHERE password = 'hunter2'",
                "EXPLAIN (ANALYZE, FORMAT JSON) SELECT * FROM users WHERE password = '~'",
            ),
            (
                "WITH a AS (SELECT 1) UPDATE users SET password = 'hunter2' WHERE id = 5",
                "WITH a AS (SELECT 1) UPDATE users SET password = '~' WHERE id = 5",
            ),
            (
                "SELECT 'hunter2' AS password, 'app' AS name",
                "SELECT '~' AS password, 'app' AS name",
            ),
            (
                "SELECT set_password('app', 'hunter2'), length('app'), PASSWORD('hunter2')",
                "SELECT set_password('~', '~'), length('app'), PASSWORD('~')",
            ),
            (
                "UPDATE mysql.user SET authentication_string = PASSWORD('hunter2') WHERE user = 'app'",
                "UPDATE mysql.user SET authentication_string = PASSWORD('~') WHERE user = 'app'",
            ),
        ],
    );
    assert_kept(
        &[Flavor::Postgres],
        &[
            (
                "DO $$ BEGIN UPDATE users SET password = 'hunter2' WHERE id = 5; END $$",
                "DO $$ BEGIN UPDATE users SET password = '~' WHERE id = 5; END $$",
            ),
            (
                "SELECT * FROM users WHERE token = ANY(ARRAY['a', 'hunter2']) AND id = 5",
                "SELECT * FROM users WHERE token = ANY(ARRAY['~', '~']) AND id = 5",
            ),
            (
                "SELECT * FROM users WHERE password IS DISTINCT FROM 'hunter2' AND id = 5",
                "SELECT * FROM users WHERE password IS DISTINCT FROM '~' AND id = 5",
            ),
        ],
    );
}

#[test]
fn an_insert_loses_the_values_at_the_place_of_a_secret() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "INSERT INTO users (name, password, age) VALUES ('app', 'hunter2', 5), ('web', lower('hunter2'), 6)",
                "INSERT INTO users (name, password, age) VALUES ('app', '~', 5), ('web', lower('~'), 6)",
            ),
            (
                "INSERT INTO users (id, password) VALUES (1, 'hunter2') ON CONFLICT (id) DO UPDATE SET password = 'hunter2', age = 5",
                "INSERT INTO users (id, password) VALUES (1, '~') ON CONFLICT (id) DO UPDATE SET password = '~', age = 5",
            ),
            (
                "INSERT INTO app.users AS u (id, password) OVERRIDING SYSTEM VALUE VALUES (1, 'hunter2')",
                "INSERT INTO app.users AS u (id, password) OVERRIDING SYSTEM VALUE VALUES (1, '~')",
            ),
            (
                "REPLACE INTO users (id, password) VALUES (1, 'hunter2')",
                "REPLACE INTO users (id, password) VALUES (1, '~')",
            ),
            (
                "INSERT INTO users SET name = 'app', password = 'hunter2'",
                "INSERT INTO users SET name = 'app', password = '~'",
            ),
            (
                "MERGE INTO users u USING s ON u.id = s.id WHEN NOT MATCHED THEN INSERT (id, password) VALUES (1, 'hunter2')",
                "MERGE INTO users u USING s ON u.id = s.id WHEN NOT MATCHED THEN INSERT (id, password) VALUES (1, '~')",
            ),
            (
                "INSERT INTO users (id, password) SELECT 1, 'hunter2' FROM t WHERE a = 'b'",
                "INSERT INTO users (id, password) SELECT '~', '~' FROM t WHERE a = '~'",
            ),
            (
                "INSERT INTO users (password) VALUES (1, 'hunter2')",
                "INSERT INTO users (password) VALUES ('~', '~')",
            ),
            (
                "UPDATE users SET password = v.p FROM (VALUES (1, 'hunter2')) AS v (id, password) WHERE id = 5",
                "UPDATE users SET password = v.p FROM (VALUES (1, '~')) AS v (id, password) WHERE id = 5",
            ),
        ],
    );
}

#[test]
fn a_short_name_of_a_secret_counts_as_the_last_part_of_a_name() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "UPDATE users SET user_pass = md5('hunter2'), age = 5 WHERE id = 6",
                "UPDATE users SET user_pass = md5('~'), age = 5 WHERE id = 6",
            ),
            (
                "INSERT INTO users (name, user_pass) VALUES ('app', 'hunter2')",
                "INSERT INTO users (name, user_pass) VALUES ('app', '~')",
            ),
            ("SET app.db_pass = 'hunter2'", "SET app.db_pass = '~'"),
            (
                "SELECT set_config('app.db_pass', 'hunter2', false)",
                "SELECT set_config('app.db_pass', '~', false)",
            ),
        ],
    );
    for name in [
        "pass",
        "PASS",
        "user_pass",
        "db-pass",
        "pass_hash",
        "hashed_pass",
        "user_pass2",
        "dbPass",
        "DBPass",
        "Pass",
        "secret_key_base",
        "pw",
        "pw_hash",
        "db_pw",
    ] {
        assert!(is_secret(name), "{name}");
    }
    for name in [
        "bypass",
        "BYPASS",
        "compass",
        "passenger",
        "pass_count",
        "passed",
        "hash",
        "value",
        "key",
        "id",
        "",
    ] {
        assert!(!is_secret(name), "{name}");
    }
}

#[test]
fn what_is_stored_under_the_name_of_a_secret_is_hidden() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "INSERT INTO settings (key, value) VALUES ('theme', 'dark'), ('smtp_password', 'hunter2')",
                "INSERT INTO settings (key, value) VALUES ('theme', 'dark'), ('smtp_password', '~')",
            ),
            (
                "INSERT INTO settings VALUES (5, 'app.api_key', lower('hunter2'))",
                "INSERT INTO settings VALUES ('~', 'app.api_key', lower('~'))",
            ),
            (
                "INSERT INTO settings VALUES ('token', 'hunter2') ON CONFLICT (key) DO UPDATE SET value = 'hunter2'",
                "INSERT INTO settings VALUES ('token', '~') ON CONFLICT (key) DO UPDATE SET value = '~'",
            ),
            (
                "INSERT INTO settings VALUES ('token', 'hunter2') ON DUPLICATE KEY UPDATE value = 'hunter2'",
                "INSERT INTO settings VALUES ('token', '~') ON DUPLICATE KEY UPDATE value = '~'",
            ),
            (
                "INSERT INTO settings SET name = 'smtp_password', value = 'hunter2'",
                "INSERT INTO settings SET name = 'smtp_password', value = '~'",
            ),
            (
                "UPDATE settings SET value = 'hunter2', age = 5 WHERE key = 'smtp_password' AND app = 'web'",
                "UPDATE settings SET value = '~', age = '~' WHERE key = 'smtp_password' AND app = 'web'",
            ),
            (
                "UPDATE settings SET value = CASE WHEN a THEN 'hunter2' END WHERE key IN ('a', 'token')",
                "UPDATE settings SET value = CASE WHEN a THEN '~' END WHERE key IN ('a', 'token')",
            ),
            (
                "MERGE INTO s USING t ON s.k = 'token' WHEN MATCHED THEN UPDATE SET v = 'hunter2' WHEN NOT MATCHED THEN INSERT VALUES ('token', 'hunter2')",
                "MERGE INTO s USING t ON s.k = 'token' WHEN MATCHED THEN UPDATE SET v = '~' WHEN NOT MATCHED THEN INSERT VALUES ('token', '~')",
            ),
            (
                "INSERT INTO settings VALUES ('password', 'secret')",
                "INSERT INTO settings VALUES ('~', '~')",
            ),
            (
                "INSERT INTO users (name, password) VALUES ('app', 'token') ON CONFLICT (id) DO UPDATE SET name = 'app'",
                "INSERT INTO users (name, password) VALUES ('app', '~') ON CONFLICT (id) DO UPDATE SET name = 'app'",
            ),
        ],
    );
    assert_kept(
        &[Flavor::Postgres],
        &[(
            "INSERT INTO settings VALUES ('smtp_password'::text, 'hunter2')",
            "INSERT INTO settings VALUES ('smtp_password'::text, '~')",
        )],
    );
    assert_unchanged(
        &FLAVORS,
        &[
            "SELECT table_name, 'x' FROM information_schema.columns WHERE column_name = 'password' AND table_schema = 'app'",
            "SELECT * FROM settings WHERE key IN ('smtp_password', 'theme') AND id = 5",
            "DELETE FROM settings WHERE key = 'smtp_password' AND id = 5",
            "UPDATE sessions SET kind = 'token', name = 'app' WHERE id = 5",
            "UPDATE users SET name = 'app' WHERE data->>'password' IS NULL AND id = 5",
            "INSERT INTO posts (title, body) VALUES ('How to reset a password', 'data')",
            "INSERT INTO settings VALUES ('smtp_password', :value)",
            "INSERT INTO results (test, outcome) VALUES ('login', 'pass'), ('logout', 'fail')",
        ],
    );
}

#[test]
fn a_list_of_columns_is_read_however_a_column_is_written() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "INSERT INTO users ('id', 'password') VALUES (1, 'hunter2')",
                "INSERT INTO users ('id', 'password') VALUES (1, '~')",
            ),
            (
                "INSERT INTO 'users' (id, password) VALUES (1, 'hunter2')",
                "INSERT INTO 'users' (id, password) VALUES (1, '~')",
            ),
            (
                "UPDATE users SET 'name' = 'app', 'password' = 'hunter2' WHERE id = 5",
                "UPDATE users SET 'name' = 'app', 'password' = '~' WHERE id = 5",
            ),
            (
                "UPDATE users SET ('id', 'password') = (1, 'hunter2')",
                "UPDATE users SET ('id', 'password') = ('~', '~')",
            ),
            (
                "INSERT INTO users (id, password VALUES (1, 'hunter2')",
                "INSERT INTO users (id, password VALUES ('~', '~')",
            ),
        ],
    );
    assert_kept(
        &[Flavor::Postgres],
        &[
            (
                "INSERT INTO users (id, password, tags[1]) VALUES (1, 'hunter2', 'a')",
                "INSERT INTO users (id, password, tags[1]) VALUES (1, '~', 'a')",
            ),
            (
                "INSERT INTO users (tags[1:2], password[1]) VALUES ('{a}', 'hunter2')",
                "INSERT INTO users (tags[1:2], password[1]) VALUES ('{a}', '~')",
            ),
            (
                "SELECT * FROM f('hunter2') AS v(id numeric(10, 2), password text), t WHERE a = 'b'",
                "SELECT * FROM f('~') AS v(id numeric(10, 2), password text), t WHERE a = 'b'",
            ),
        ],
    );
    assert_unchanged(
        &FLAVORS,
        &[
            "INSERT INTO users (SELECT id, password, 'x' FROM old WHERE id = 5)",
            "SELECT insert('token', 1, 2, 'x')",
            "INSERT INTO users (id, name) VALUE (1, 'app')",
            "SELECT CASE WHEN a THEN replace(name, 'token', 'x') END FROM t WHERE id = 5",
            "SELECT CASE WHEN a THEN insert(name, 1, 2, 'token') END FROM t WHERE id = 5",
        ],
    );
}

#[test]
fn a_secret_that_a_subquery_or_a_case_gives_is_compared_from_outside() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "SELECT 'hunter2' = (SELECT password FROM users WHERE id = 1), 'app'",
                "SELECT '~' = (SELECT password FROM users WHERE id = '~'), 'app'",
            ),
            (
                "SELECT * FROM a WHERE 'hunter2' IN (SELECT DISTINCT token FROM b WHERE id > 1) AND c = 'd'",
                "SELECT * FROM a WHERE '~' IN (SELECT DISTINCT token FROM b WHERE id > '~') AND c = 'd'",
            ),
            (
                "SELECT * FROM a WHERE CASE WHEN b = 1 THEN password END = 'hunter2' AND c = 'd'",
                "SELECT * FROM a WHERE CASE WHEN b = '~' THEN password END = '~' AND c = 'd'",
            ),
            (
                "SELECT 'hunter2' password, 'app' name",
                "SELECT '~' password, 'app' name",
            ),
        ],
    );
    assert_kept(
        &[Flavor::Postgres],
        &[
            (
                "SELECT * FROM a WHERE password OPERATOR(pg_catalog.=) 'hunter2' AND c = 'd'",
                "SELECT * FROM a WHERE password OPERATOR(pg_catalog.=) '~' AND c = 'd'",
            ),
            (
                "SELECT * FROM a WHERE password ^@ 'hunter2' OR password % 'hunter2' OR c = 'd'",
                "SELECT * FROM a WHERE password ^@ '~' OR password % '~' OR c = 'd'",
            ),
        ],
    );
    assert_unchanged(
        &FLAVORS,
        &[
            "SELECT * FROM a WHERE b = (SELECT max(id) FROM c WHERE token IS NOT NULL) AND d = 5",
            "SELECT 'x', (SELECT password FROM users WHERE id = 5) FROM a WHERE b = 'c'",
            "SELECT * FROM a WHERE 5 < (SELECT count(token) FROM b WHERE id = 6)",
        ],
    );
}

#[test]
fn rows_that_go_on_in_another_way_lose_every_value() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "INSERT INTO users (id, password) VALUES (1, 'x') (2, 'hunter2')",
                "INSERT INTO users (id, password) VALUES ('~', '~') ('~', '~')",
            ),
            (
                "INSERT INTO users (id, password) VALUES (1, 'x'), 2, 'hunter2')",
                "INSERT INTO users (id, password) VALUES ('~', '~'), '~', '~')",
            ),
            (
                "INSERT INTO users (id, password) VALUES (1, 'x'),, (2, 'hunter2')",
                "INSERT INTO users (id, password) VALUES ('~', '~'),, ('~', '~')",
            ),
            (
                "INSERT INTO users id, password) VALUES (1, 'hunter2')",
                "INSERT INTO users id, password) VALUES ('~', '~')",
            ),
            (
                "INSERT INTO users (id, password) VALUES (1, 'x') UNION VALUES (2, 'hunter2')",
                "INSERT INTO users (id, password) VALUES ('~', '~') UNION VALUES ('~', '~')",
            ),
            (
                "INSERT INTO users (id, password) VALUES (1, 'x') EXCEPT SELECT 2, 'hunter2'",
                "INSERT INTO users (id, password) VALUES ('~', '~') EXCEPT SELECT '~', '~'",
            ),
            (
                "SELECT * FROM (VALUES (1, 'x') UNION VALUES (2, 'hunter2')) v (id, password) WHERE id = 5",
                "SELECT * FROM (VALUES ('~', '~') UNION VALUES ('~', '~')) v (id, password) WHERE id = 5",
            ),
        ],
    );
}

#[test]
fn an_ordinary_query_stays_whole() {
    assert_unchanged(
        &FLAVORS,
        &[
            "SELECT * FROM orders WHERE customer_key = 5 AND id = 6",
            "SELECT key, value FROM settings WHERE key = 'theme'",
            "INSERT INTO settings (key, value) VALUES ('theme', 'dark'), ('size', 12)",
            "UPDATE settings SET value = 'dark' WHERE key = 'theme' AND id = 5",
            "SELECT * FROM users WHERE name = 'app' AND password IS NOT NULL LIMIT 5",
            "SELECT id, password, 'x' AS y FROM users WHERE id = 5 ORDER BY 2",
            "SELECT * FROM users WHERE (password IS NULL OR name = 'app') AND age > 5",
            "SELECT count(*) FROM users WHERE length(password) < 8",
            "SELECT name FROM users GROUP BY name HAVING count(token) > 5",
            "SELECT * FROM users WHERE password_changed_at < '2024-01-01' AND token_count > 5",
            "SELECT * FROM sessions WHERE token_id = 5 AND token_type = 'bearer'",
            "SELECT * FROM token WHERE id = 5",
            "SELECT * FROM a JOIN secret ON secret.id = a.id AND secret.name = 'app'",
            "UPDATE users SET password = :p, name = 'app' WHERE id = 5",
            "INSERT INTO users (name, password) VALUES ('app', :p)",
            "INSERT INTO sessions (id, name) VALUES (1, 'a') ON CONFLICT (token) DO NOTHING",
            "SELECT * FROM (SELECT 1 AS id) a JOIN b USING (token) WHERE id = 5",
            "SELECT replace(token, a, b), 'x' FROM t WHERE id = 5",
            "SELECT * FROM users WHERE id IN (SELECT id FROM sessions WHERE token = :t) AND age = 5",
            "DELETE FROM users WHERE id = 5",
            "SELECT row_number() OVER (ORDER BY token), 'x' FROM t",
            "SELECT set_config('app.max_tokens', '5', false)",
        ],
    );
    assert_unchanged(
        &[Flavor::Postgres],
        &["SELECT * FROM users WHERE token = $1 AND id = 5"],
    );
}

#[test]
fn the_name_of_a_secret_is_found_however_it_is_spelled() {
    assert_kept(
        &FLAVORS,
        &[
            (
                "SELECT set_config('app.token', 'hunter2token', false)",
                "SELECT set_config('app.token', '~', false)",
            ),
            (
                "SELECT set_config(new_value => 'hunter2-secret', setting_name => 'app.secret_value', is_local => false)",
                "SELECT set_config(new_value => '~', setting_name => 'app.secret_value', is_local => false)",
            ),
            ("SET app.token = hunter2_token", "SET app.token = '~'"),
            (
                "ALTER ROLE app SET app.api_key TO hunter2_key",
                "ALTER ROLE app SET app.api_key TO '~'",
            ),
            ("SET app.token_value = 'hunter2'", "SET app.token_value = '~'"),
            ("SET app.api_key_live = 'hunter2'", "SET app.api_key_live = '~'"),
            ("SET app.db_pw = 'hunter2'", "SET app.db_pw = '~'"),
            ("SET app.jwt = 'hunter2'", "SET app.jwt = '~'"),
            ("SET request.jwt.claims = 'hunter2'", "SET request.jwt.claims = '~'"),
            (
                "SELECT set_config('request.jwt.claims', 'hunter2', true)",
                "SELECT set_config('request.jwt.claims', '~', true)",
            ),
            (
                "CREATE SUBSCRIPTION s CONNECTION 'postgres://u:'\n'hunter2@h/d' PUBLICATION p",
                "CREATE SUBSCRIPTION s CONNECTION '~' PUBLICATION p",
            ),
            (
                "SELECT 'host=h pass'\n'word=hunter2 user=u', 'a'",
                "SELECT 'host=h pass'\n'word=~ user=u', 'a'",
            ),
            (
                "SELECT 'postgres://h/d?user=u&p%61ssword=hunter2&a=b'",
                "SELECT 'postgres://h/d?user=u&p%61ssword=~&a=b'",
            ),
            ("SELECT 'postgres://u:hun hunter2@h/d'", "SELECT 'postgres://u:~@h/d'"),
            (
                "SELECT dblink_exec('c', format('ALTER ROLE app PASSWORD %L', 'hunter2')), 'a'",
                "SELECT dblink_exec('~', format('~', '~')), 'a'",
            ),
        ],
    );
    assert_unchanged(
        &FLAVORS,
        &["ALTER ROLE app BYPASSRLS VALID UNTIL '2030-01-01' CONNECTION LIMIT 5"],
    );
    assert_kept(
        &[Flavor::Postgres],
        &[
            (
                "SELECT set_config(E'app.p\\x61ssword', 'hunter2', false)",
                "SELECT set_config(E'app.p\\x61ssword', '~', false)",
            ),
            (
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (U&\"p\\0061ssword\" 'hunter2')",
                "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (U&\"p\\0061ssword\" '~')",
            ),
            (
                "SET \"app\".U&\"t\\006Fken\" = 'hunter2'",
                "SET \"app\".U&\"t\\006Fken\" = '~'",
            ),
            (
                "SET \"app\".U&\"t!006Fken\" UESCAPE '!' = 'hunter2'",
                "SET \"app\".U&\"t!006Fken\" UESCAPE '~' = '~'",
            ),
            (
                "CREATE SUBSCRIPTION s CONNECTION U&'host=h p!0061ssword=hunter2' UESCAPE '!'",
                "CREATE SUBSCRIPTION s CONNECTION '~' UESCAPE '~'",
            ),
            (
                "DO LANGUAGE plpython3u $$ login(password=\"hunter2\", name=\"app\") $$",
                "DO LANGUAGE plpython3u $$ login(password='~', name=\"app\") $$",
            ),
            (
                "DO LANGUAGE plv8 $$ login({password: \"hunter2\"}) $$",
                "DO LANGUAGE plv8 $$ login({password: '~'}) $$",
            ),
            (
                "SELECT -- it's\rset_config('app.token', 'hunter2', false)",
                "SELECT -- it's\rset_config('app.token', '~', false)",
            ),
            (
                "SELECT set_config('app.token', E'a'\n'\\'hunter2\\'', false)",
                "SELECT set_config('app.token', '~', false)",
            ),
        ],
    );
}

#[test]
fn a_message_about_a_function_loses_the_passwords_of_the_query_it_ran() {
    let ran = clean("SELECT f()", Flavor::Postgres);
    let message = "syntax error at or near \"hunter2\"";
    assert_eq!(ran.message(message, None), message);
    for (internal, left) in [
        (
            "ALTER ROLE app PASSWORD hunter2",
            format!("syntax error at or near \"{LEFT_OUT}\""),
        ),
        ("ALTER ROLE app PASSWORD 'hunter2 x'", MESSAGE_LEFT_OUT.to_owned()),
        ("ALTER ROLE app PASSWORD $1", MESSAGE_LEFT_OUT.to_owned()),
        ("SELECT 1", message.to_owned()),
    ] {
        assert_eq!(ran.message(message, Some(internal)), left, "{internal}");
    }
    let escaped = "ALTER ROLE app PASSWORD U&'!0068!0075!006E!0074!0065!0072!0032' UESCAPE '!'";
    let left = clean(escaped, Flavor::Postgres).message(message, None);
    assert_eq!(left, format!("syntax error at or near \"{LEFT_OUT}\""));

    let entry = Entry {
        error: Some(message.to_owned()),
        internal: Some("ALTER ROLE app PASSWORD hunter2".to_owned()),
        ..Entry::new(Timestamp::from_unix_millis(1), "SELECT f()")
    };
    let kept = entry.without_passwords(Flavor::Postgres).expect("it is short");
    assert!(kept.error.is_some_and(|error| !error.contains("hunter2")));
    assert_eq!(kept.internal, None);
}

/// Statements that once kept their password, as the servers take them and as they are mistyped.
#[test]
fn no_password_that_once_was_kept_is_kept_again() {
    let statements = [
        "SET autocommit=1, PASSWORD = PASSWORD('hunter2')",
        "SET autocommit=1, PASSWORD FOR a@b = 'hunter2'",
        "SET autocommit=1, PASSWORD FOR a@b = PASSWORD('hunter2')",
        "SET autocommit=1, PASSWORD FOR a@b = OLD_PASSWORD('hunter2')",
        "CREATE TABLE t (a int) ENGINE=CONNECT OPTION_LIST='user=u,password=hunter2'",
        "CREATE TABLE t (a int) ENGINE=SPIDER REMOTE_PASSWORD='hunter2'",
        "CREATE TABLE t (a int) PASSWORD='hunter2'",
        "ATTACH 'file:x?hexkey=hunter2' AS y",
        "ATTACH 'file:x?textkey=hunter2' AS y",
        "PRAGMA \"key\" = 'hunter2'",
        "PRAGMA [key] = 'hunter2'",
        "PRAGMA `key` = 'hunter2'",
        "ATTACH 'x' AS y KEY hunter2",
        "SELECT dblink_connect(conname => 'c', connstr => 'password=hunter2')",
        "SELECT dblink_connect('c', 'host=' || h || ' password=hunter2')",
        "COPY t FROM PROGRAM 'mysql -u root --password=hunter2 -h db'",
        "COPY t FROM PROGRAM 'AWS_SECRET_ACCESS_KEY=hunter2 aws s3 cp x'",
        "ALTER SYSTEM SET primary_conninfo = 'password=hunter2'",
        "CREATE SERVER s FOREIGN DATA WRAPPER w OPTIONS (dsn 'Driver={PG};Password=hunter2')",
        "ALTER ROLE update SET app.api_key TO 'hunter2'",
        "ALTER ROLE insert SET app.api_key TO 'hunter2'",
        "ALTER ROLE merge SET app.api_key TO 'hunter2'",
        "COPY t FROM 's3://a' CREDENTIALS 'aws_access_key_id=A;aws_secret_access_key=hunter2'",
        "SET PASSWORD FOR app TO 'hunter2'",
        "SET PASSWORD FOR app = hunter2",
        "GRANT ALL ON *.* TO app IDENTFIED BY 'hunter2'",
        "GRANT ALL ON *.* TO app IDETIFIED BY 'hunter2'",
        "GRANT ALL ON *.* TO app INDENTIFIED BY 'hunter2'",
        "GRANT ALL ON *.* TO app IDENTIFIED BY hunter2",
        "ALTER ROLE app PASWORD hunter2",
        "SET PASSWORx = 'hunter2'",
        "START SLAVE USER='a' PAASSWORD='hunter2'",
        "CHANGE MASTER TO MASTER_USER='a', MASTER_PAxSWORD='hunter2'",
        "CREATE TRIGGER t BEFORE INSERT ON u FOR EACH ROW SET PASSWORD='hunter2'",
        "/* -- PASSWORD 'hunter2' */ ALTER ROLE app LOGIN",
        "CREATE PROCEDURE p() EXECUTE IMMEDIATE 'ALTER USER a IDENTIFIED BY ''hunter2'''",
        "SELECT dblink_connect('host=db password=it's hunter2')",
    ];
    for flavor in FLAVORS {
        for sql in statements {
            let left = clean(sql, flavor).sql;
            assert!(!left.contains("hunter2"), "{flavor:?}: {left}");
        }
    }
}

/// Every kind of statement with `$secret` as its secret and `$value` where a value can stand.
const KINDS: [&str; 64] = [
    "CREATE TABLE a (b char(255) DEFAULT $value, $secret varchar(255) DEFAULT $value)",
    "CREATE TABLE a ($secret varchar($value), b numeric(5, $value))",
    "ALTER TABLE a ADD COLUMN $secret varchar(255) DEFAULT $value, ALTER b TYPE char(255) USING $value",
    "CREATE USER a $secret varchar($value)",
    "CREATE ROLE a $secret varchar(255) $value",
    "SET $secret = varchar($value)",
    "SET PASSWORD FOR a = varchar($value) /* $secret */",
    "CREATE ROLE a $secret $value VALID UNTIL $value",
    "CREATE USER a IDENTIFIED BY $value COMMENT $value /* $secret */",
    "ALTER ROLE a $secret $value LOGIN CONNECTION LIMIT $value",
    "ALTER ROLE a SET app.$secret = $value",
    "ALTER DATABASE a SET app.$secret TO $value",
    "ALTER SYSTEM SET app.$secret = $value",
    "SET app.$secret = $value",
    "SET a = $value, $secret = $value",
    "SET STATEMENT a = $value FOR SET $secret = $value",
    "GRANT ALL ON a TO $value IDENTIFIED BY $secret $value",
    "CHANGE MASTER TO MASTER_USER = $value, $secret = $value",
    "START SLAVE USER = $value $secret = $value",
    "CREATE SERVER a FOREIGN DATA WRAPPER b OPTIONS (host $value, $secret $value)",
    "CREATE USER MAPPING FOR a SERVER b OPTIONS (user $value, $secret $value)",
    "CREATE SUBSCRIPTION a CONNECTION $value PUBLICATION b /* $secret */",
    "COPY a FROM PROGRAM $value WITH (NULL $value, $secret $value)",
    "COPY a FROM $value CREDENTIALS '$secret' DELIMITER $value",
    "ATTACH $value AS $secret KEY $value",
    "PRAGMA $secret = $value",
    "PRAGMA $secret($value)",
    "CREATE TABLE a (b int DEFAULT $value, $secret text DEFAULT $value) COMMENT $value",
    "CREATE TABLE a (b int) ENGINE = c $secret = $value CONNECTION = $value",
    "ALTER TABLE a ALTER $secret SET DEFAULT $value",
    "CREATE VIEW a AS SELECT $value, $secret FROM b WHERE c = $value",
    "CREATE FUNCTION a($secret text DEFAULT $value) RETURNS text",
    "CREATE TRIGGER a BEFORE INSERT ON b FOR EACH ROW SET NEW.$secret = $value",
    "COMMENT ON COLUMN a.$secret IS $value",
    "CALL a($value, $secret, $value)",
    "EXECUTE a($value, $value) -- $secret",
    "NOTIFY $secret, $value",
    "BEGIN ALTER ROLE a $secret $value",
    "ALTR ROLE a $secret $value VALID UNTIL $value",
    "$secret $value",
    "SET a = '$secret', b = $value",
    "UPDATE a SET $secret = $value WHERE b = 5",
    "UPDATE a SET b = 'c', x.$secret = crypt($value, gen_salt($value)), d = 5",
    "SELECT * FROM a WHERE b.$secret = $value AND c = 'd'",
    "SELECT * FROM a WHERE $value = $secret OR c = 'd'",
    "SELECT * FROM a WHERE $secret NOT IN ($value, $value)",
    "SELECT * FROM a WHERE $secret <> $value OR $secret LIKE $value",
    "SELECT * FROM a WHERE $secret BETWEEN $value AND $value",
    "DELETE FROM a WHERE lower($secret) = lower($value)",
    "EXPLAIN SELECT * FROM a WHERE $secret IS DISTINCT FROM $value",
    "INSERT INTO a (b, $secret) VALUES ('c', $value), ('d', concat($value, $value))",
    "INSERT INTO a (id, $secret) VALUES (1, $value) ON CONFLICT (id) DO UPDATE SET $secret = $value",
    "INSERT INTO a ($secret, b) SELECT $value, c FROM d WHERE e = $value",
    "INSERT INTO a ($secret) VALUES (1, $value)",
    "MERGE INTO a USING b ON a.c = b.c WHEN MATCHED THEN UPDATE SET $secret = $value WHEN NOT MATCHED THEN INSERT (c, $secret) VALUES (1, $value)",
    "INSERT INTO a VALUES ('$secret', $value), (1, 2)",
    "INSERT INTO a (b, c) VALUES ('$secret', $value) ON CONFLICT (b) DO UPDATE SET c = $value",
    "UPDATE a SET b = $value, c = lower($value) WHERE d = '$secret'",
    "SELECT * FROM a WHERE $value = (SELECT $secret FROM b WHERE c = 1)",
    "SELECT * FROM (VALUES (1, $value)) AS v (id, $secret)",
    "WITH v (id, $secret) AS (VALUES (1, $value)) SELECT * FROM v",
    "SELECT set_config('app.$secret', $value, false)",
    "SELECT $secret($value)",
    "SELECT dblink_exec($value, format('ALTER ROLE a $secret %L', $value))",
];

const SECRETS: [&str; 19] = [
    "password",
    "PASSWORD",
    "passwd",
    "pwd",
    "db_password",
    "user_pass",
    "pass_hash",
    "db_pw",
    "Password2",
    "passphrase",
    "secret",
    "jwt_secret",
    "token",
    "reset_token",
    "api_key",
    "aws_secret_access_key",
    "encryption_key",
    "credential",
    "credentials",
];

#[test]
fn no_value_of_any_statement_that_names_a_secret_is_kept_wherever_it_stands() {
    let spelled = |flavor: Flavor| match flavor {
        Flavor::Postgres => vec![
            "'hunter2'",
            "E'a\\'hunter2'",
            "$b$hunter2$b$",
            "'a' 'hunter2'",
            "72hunter2",
        ],
        Flavor::MySql => vec![
            "'hunter2'",
            "\"hunter2\"",
            "_utf8'hunter2'",
            "'a\\'hunter2'",
            "72hunter2",
        ],
        _ => vec!["'hunter2'", "'a''hunter2'", "72hunter2"],
    };
    for flavor in FLAVORS {
        for (kind, secret) in KINDS.iter().flat_map(|kind| SECRETS.map(|secret| (kind, secret))) {
            let statement = kind.replace("$secret", secret);
            let places = statement.matches("$value").count();
            for (place, value) in (0..places).flat_map(|place| spelled(flavor).into_iter().map(move |v| (place, v))) {
                let parts: Vec<&str> = statement.split("$value").collect();
                let mut sql = parts[0].to_owned();
                for (at, part) in parts[1..].iter().enumerate() {
                    sql.push_str(if at == place { value } else { "'x'" });
                    sql.push_str(part);
                }
                let left = clean(&sql, flavor).sql;
                assert!(!left.contains("hunter2"), "{flavor:?}: {sql} left {left}");
                if kind.contains("TABLE") {
                    let sizes = |sql: &str| sql.matches("char(255)").count();
                    assert_eq!(sizes(&left), sizes(&sql), "{flavor:?}: {sql} left {left}");
                }
            }
        }
    }
}

#[test]
fn a_placeholder_for_a_password_stays_with_all_that_follows() {
    assert_unchanged(
        &FLAVORS,
        &[
            "ALTER ROLE app PASSWORD :password",
            "ALTER ROLE app PASSWORD :password VALID UNTIL '2030-01-01'",
            "CREATE USER MAPPING FOR app SERVER s OPTIONS (user 'app', password :password)",
            "SET app.api_key = :key",
            "SET PASSWORD FOR 'app'@'h' = :new_password",
            "CREATE USER 'app'@'h' IDENTIFIED WITH caching_sha2_password BY :p RETAIN CURRENT PASSWORD",
            "GRANT ALL ON a TO 'app'@'h' IDENTIFIED BY PASSWORD :p",
            "ALTER ROLE app PASSWORD $1 CONNECTION LIMIT 5",
        ],
    );
    assert_kept(
        &FLAVORS,
        &[
            ("ALTER ROLE app PASSWORD :hunter2!x", "ALTER ROLE app PASSWORD '~'"),
            ("ALTER ROLE app PASSWORD :p 'hunter2'", "ALTER ROLE app PASSWORD :p '~'"),
            (
                "CREATE USER a IDENTIFIED BY :p, b IDENTIFIED BY 'hunter2'",
                "CREATE USER a IDENTIFIED BY :p, b IDENTIFIED BY '~'",
            ),
        ],
    );
}

#[test]
fn a_message_about_a_statement_with_placeholders_is_left_out() {
    let message = "invalid input syntax for type integer: \"hunter2\"";
    for sql in ["SELECT :a::int", "ALTER ROLE app PASSWORD :p", "SELECT $1"] {
        assert_eq!(
            clean(sql, Flavor::Postgres).message(message, None),
            MESSAGE_LEFT_OUT,
            "{sql}"
        );
    }
    for sql in ["SELECT a[1:n], b::int", "SELECT ':a'", "SELECT a ? b"] {
        assert_eq!(clean(sql, Flavor::Postgres).message("boom", None), "boom", "{sql}");
    }
}

#[test]
fn sql_that_is_too_long_to_search_is_left_out_whole() {
    let sql = |length: usize| "x".repeat(length);
    assert!(hide_passwords(&sql(LONGEST), Flavor::Generic).is_some());
    assert!(hide_passwords(&sql(LONGEST + 1), Flavor::Generic).is_none());
}

/// Twice the SQL may take twice the steps, and not four times.
#[test]
fn the_steps_grow_with_the_length_of_the_sql_and_no_faster() {
    let steps = |start: &str, part: &str, times: usize| {
        steps::take();
        clean(&format!("{start}{}", part.repeat(times)), Flavor::Postgres);
        steps::take()
    };
    for (start, part) in [
        ("ALTER ROLE a PASSWORD ", "="),
        ("ALTER ROLE a PASSWORD ", "= "),
        ("ALTER ROLE a PASSWORD ", "("),
        ("ALTER ROLE a PASSWORD ", "'x' "),
        ("ALTER ROLE a ", "PASSWORD "),
        ("ALTER ROLE a ", "PASSWORD = "),
        ("ALTER ROLE a ", "PASSWORD FOR "),
        ("ALTER ROLE a ", "PASSWORD 'x' "),
        ("ALTER ROLE a ", "PASSWORD :p, "),
        ("ALTER ROLE a ", "IDENTIFIED WITH "),
        ("ALTER ROLE a PASSWORD 'x' ", "/* 'y' */"),
        ("", "ALTER ROLE a PASSWORD 'x'; "),
        ("", "'a'b;"),
        ("", "("),
        ("CREATE TABLE a (password text, ", "b varchar(5), "),
        ("CREATE TABLE a (password varchar(", "5,"),
        ("ALTER TABLE a ADD password char ", "varying "),
        ("ALTER TABLE a ", "ALTER b TYPE char(5), "),
        ("SELECT ", "(1, "),
        ("SELECT * FROM a WHERE ", "password = 'x' AND "),
        ("SELECT * FROM a WHERE ", "password = ("),
        ("SELECT ", "CASE password WHEN 'x' THEN "),
        ("SELECT ", "PASSWORD('x', "),
        ("SELECT ", "] ) [ "),
        ("INSERT INTO a (id, password) VALUES ", "(1, 'x'), "),
        ("INSERT INTO a ", "(id, password, "),
        ("INSERT INTO a ", "(password) "),
        ("SELECT ", "(VALUES (1)) AS v (password) "),
        ("INSERT INTO a VALUES ", "('token', 'x'), "),
        ("SELECT ", "(VALUES ('token', "),
        ("SELECT ", "VALUES ('token'), ("),
        ("INSERT INTO a ", "b, password) "),
        ("INSERT INTO a SET ", "DUPLICATE KEY UPDATE "),
        ("SELECT ", "INSERT INTO a (b "),
        ("SELECT ", "(SET a = 'token', "),
        ("UPDATE a SET ", "'token' = 'x', "),
        ("UPDATE a ", "SET b = 'token' "),
        ("SELECT ", "(SELECT password WHERE a = "),
        ("SELECT ", "set_config("),
        ("SELECT ", "set_config('token', "),
        ("SELECT ", "dblink('password=x', "),
        ("SELECT ", "/* "),
        ("SELECT '", "key="),
        ("SELECT '", "password="),
        ("SELECT '", "password=x user=a "),
        ("SELECT '", "x://a:b@c?password=d "),
    ] {
        let (once, twice) = (steps(start, part, 1_000), steps(start, part, 2_000));
        assert!(once > 0 && twice < 3 * once, "{start}{part}: {once} and {twice}");
    }
}

/// A `key=` that read the rest of the literal again would hold thousands of times its length.
#[test]
fn what_is_held_grows_with_the_length_of_the_sql_and_no_faster() {
    let parts = 10_000;
    for (part, hidden) in [
        ("key=", 0),
        ("?key=x&password=", 0),
        ("password=x user=a ", parts),
        ("a=\\'", 0),
        ("x://", 0),
    ] {
        let sql = format!("SELECT '{}'", part.repeat(parts));
        let clean = clean(&sql, Flavor::Generic);
        assert_eq!(clean.sql.matches(LEFT_OUT).count(), hidden, "{part}");
        let held: usize = clean.passwords.iter().map(String::len).sum();
        assert!(held <= 8 * sql.len(), "{part}: {held}");
    }
}

#[test]
fn no_mark_says_how_long_the_password_was_and_hiding_twice_changes_nothing() {
    let kept = |password: &str| clean(&format!("ALTER ROLE a PASSWORD '{password}'"), Flavor::Postgres).sql;
    assert_eq!(kept("a"), kept(&"long".repeat(50)));
    assert_eq!(clean(&kept("a"), Flavor::Postgres).sql, kept("a"));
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
        let left = clean(&format!("ALTER ROLE app PASSWORD {typed}"), Flavor::Postgres);
        assert_eq!(left.message(message, None), kept, "{typed}: {message}");
    }
    let plain = clean("SELECT 1", Flavor::Postgres);
    assert_eq!(plain.message("boom", None), "boom");
}

#[test]
fn a_message_about_sql_whose_quoting_is_off_is_left_out() {
    for sql in [
        "ALTER ROLE \"app PASSWORD 'hunter2'",
        "CREATE USER 'app IDENTIFIED BY 'x'",
    ] {
        let left = clean(sql, Flavor::Postgres);
        assert_eq!(left.message("syntax error", None), MESSAGE_LEFT_OUT, "{sql}");
    }
    let harmless = clean("SELECT 'unfinished", Flavor::Postgres);
    assert_eq!(harmless.message("syntax error", None), "syntax error");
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
