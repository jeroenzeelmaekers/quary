use super::{FLAVORS, only};
use crate::split::Flavor;

type Verdicts = [(&'static str, bool)];

fn assert_rows(flavor: Flavor, cases: &Verdicts) {
    for (sql, expected) in cases {
        let statement = only(sql, flavor);
        assert_eq!(statement.returns_rows, *expected, "{flavor:?}: {sql:?}");
    }
}

const EVERY_FLAVOR: &Verdicts = &[
    ("select 1", true),
    ("SELECT * FROM t WHERE a = 1", true),
    ("  -- why\n /* how */ select 1", true),
    ("(select 1) union (select 2)", true),
    ("((select 1))", true),
    ("values (1), (2)", true),
    ("with t as (select 1) select * from t", true),
    (
        "WITH RECURSIVE t(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM t) SELECT n FROM t",
        true,
    ),
    ("with t as (select 1) values (1)", true),
    ("with t as (select 1)", true),
    ("with merge as (select 1) select * from merge", true),
    ("explain select 1", true),
    ("explain delete from t", true),
    ("select 'into' from t", true),
    ("select (select 1 into_like) from t", true),
    ("insert into t values (1) returning id", true),
    ("INSERT INTO t (a) SELECT a FROM u RETURNING *", true),
    ("delete from t where a = 1 returning *", true),
    ("with gone as (select 1) delete from t returning *", true),
    ("with moved as (delete from t returning *) select * from moved", true),
    (
        "with moved as (delete from t returning *) insert into archive select * from moved",
        false,
    ),
    ("with t as (select 1) insert into u select * from t", false),
    ("with t as (select 1) update u set a = 1", false),
    ("with t as (select 1) delete from u", false),
    ("insert into t values (1)", false),
    ("insert into t select * from u", false),
    ("insert into t (a) values ('returning')", false),
    ("insert into t select a from (select 1 as returning) x", false),
    ("insert into t values (1) -- returning id", false),
    ("update t set a = 1", false),
    ("delete from t", false),
    ("create table t (a int)", false),
    ("create table returning_log as select 1", false),
    ("create view v as select 1", false),
    ("drop table t", false),
    ("set x = 1", false),
    ("begin", false),
    ("commit", false),
    ("selection", false),
    ("select_all", false),
    ("'select'", false),
    ("\"select\" 1", false),
    ("1", false),
];

#[test]
fn queries_and_returning_dml_return_rows_in_every_flavor() {
    for flavor in FLAVORS {
        assert_rows(flavor, EVERY_FLAVOR);
    }
}

#[test]
fn postgres_adds_table_show_fetch_and_returning_on_all_dml() {
    assert_rows(
        Flavor::Postgres,
        &[
            ("table orders", true),
            ("with x as (select 1) table x", true),
            ("show search_path", true),
            ("fetch all from c", true),
            ("explain analyze delete from t", true),
            ("update t set a = 1 returning *", true),
            (
                "merge into t using s on t.id = s.id when matched then delete returning *",
                true,
            ),
            (
                "with s as (select 1) merge into t using s on true when matched then delete returning t.*",
                true,
            ),
            ("select $$ into $$", true),
            ("execute recent_orders(10)", true),
            ("call totals(null)", true),
            ("prepare recent_orders as select 1", false),
            ("handler t read first", false),
            ("help 'select'", false),
            ("select * into backup from t", false),
            ("with x as (select 1) select * into y from x", false),
            ("replace into t values (1) returning *", false),
            ("describe t", false),
            ("desc t", false),
            ("pragma table_info(t)", false),
            ("analyze t", false),
            ("copy t to stdout", false),
            ("do $$ begin perform 1; end $$", false),
            ("create function f() returns int as $$ select 1 $$ language sql", false),
        ],
    );
}

#[test]
fn mysql_adds_show_describe_table_maintenance_and_mariadb_returning() {
    assert_rows(
        Flavor::MySql,
        &[
            ("show tables", true),
            ("# why\nshow create table t", true),
            ("describe t", true),
            ("desc t", true),
            ("explain format=json select 1", true),
            ("table t", true),
            ("analyze table t", true),
            ("check table t", true),
            ("checksum table t", true),
            ("optimize table t", true),
            ("repair table t", true),
            ("select `into` from t", true),
            ("handler t read first", true),
            ("HANDLER t READ `PRIMARY` = (1) WHERE a > 2 LIMIT 3", true),
            ("handler t open", false),
            ("handler t open as `read`", false),
            ("handler t close", false),
            ("help 'select'", true),
            ("xa recover", true),
            ("XA RECOVER CONVERT XID", true),
            ("xa start 'recover'", false),
            ("xa commit 'x' one phase", false),
            ("execute stmt using @a", true),
            ("call p()", true),
            ("insert into t values (1) returning id", true),
            ("replace into t values (1) returning *", true),
            ("delete from t returning *", true),
            ("update t set a = 1 returning a", false),
            (
                "merge into t using s on true when matched then delete returning *",
                false,
            ),
            ("select a into @x from t", false),
            ("select * from t into outfile 'rows.csv'", false),
            ("with x as (select 1) select * from x into @y", false),
            ("pragma table_info(t)", false),
            ("fetch c into x", false),
            ("/*!40101 set names utf8 */", false),
            ("/*!50001 select 1 */", false),
        ],
    );
}

#[test]
fn sqlite_adds_pragma_queries_and_returning_but_has_no_table_or_show() {
    assert_rows(
        Flavor::Sqlite,
        &[
            ("pragma table_info(t)", true),
            ("PRAGMA main.index_list(\"t\")", true),
            ("pragma journal_mode", true),
            ("explain query plan select 1", true),
            ("update t set a = 1 returning *", true),
            ("replace into t values (1) returning *", true),
            ("insert or replace into t values (1) returning [id]", true),
            ("select * into y from x", true),
            ("call p()", false),
            ("pragma foreign_keys = on", false),
            ("pragma journal_mode=wal", false),
            ("table t", false),
            ("show tables", false),
            ("describe t", false),
            ("fetch all from c", false),
            ("analyze", false),
            ("vacuum", false),
            (
                "merge into t using s on true when matched then delete returning *",
                false,
            ),
        ],
    );
}

#[test]
fn generic_takes_every_query_word_and_ansi_returning() {
    assert_rows(
        Flavor::Generic,
        &[
            ("table t", true),
            ("show tables", true),
            ("describe t", true),
            ("desc t", true),
            ("select * into y from x", true),
            ("update t set a = 1 returning *", true),
            (
                "merge into t using s on true when matched then delete returning *",
                true,
            ),
            ("replace into t values (1) returning *", false),
            ("call p()", false),
            ("pragma table_info(t)", false),
            ("fetch all from c", false),
            ("analyze table t", false),
        ],
    );
}

#[test]
fn rows_are_judged_per_statement_of_a_script() {
    let sql = "create table t (a int); insert into t values (1) returning a; select * from t; drop table t";
    let verdicts: Vec<_> = crate::split::split(sql, Flavor::Postgres)
        .iter()
        .map(|statement| statement.returns_rows)
        .collect();
    assert_eq!(verdicts, [false, true, true, false]);
}

#[test]
fn data_modifying_verbs_and_with_queries_are_marked_as_changing_data() {
    let cases: &Verdicts = &[
        ("select 1", false),
        ("with t as (select 1) select * from t", false),
        ("with t as (select replace(a, 'b', 'c') from u) select * from t", false),
        ("explain select 1", false),
        ("insert into t values (1)", true),
        ("insert into t values (1) returning id", true),
        ("update t set a = 1", true),
        ("delete from t", true),
        ("with moved as (delete from t returning *) select * from moved", true),
        (
            "with added as (insert into t values (1) returning *) select * from added",
            true,
        ),
        ("with t as (select 1) update u set a = 1", true),
        ("with t as (select * from u for update) select * from t", true),
    ];
    for flavor in FLAVORS {
        for (sql, expected) in cases {
            assert_eq!(only(sql, flavor).modifies_data, *expected, "{flavor:?}: {sql:?}");
        }
    }
    for (flavor, replaces) in [
        (Flavor::Generic, false),
        (Flavor::Postgres, false),
        (Flavor::MySql, true),
        (Flavor::Sqlite, true),
        (Flavor::DuckDb, false),
    ] {
        let sql = "replace into t values (1)";
        assert_eq!(only(sql, flavor).modifies_data, replaces, "{flavor:?}: {sql:?}");
    }
    let sql = "with t as (select 1) replace into u select * from t";
    assert!(only(sql, Flavor::Sqlite).modifies_data);
}
