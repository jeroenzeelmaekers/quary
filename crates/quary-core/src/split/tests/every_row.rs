use super::{FLAVORS, only};
use crate::split::{Flavor, split};

const EVERY_FLAVOR: &[(&str, bool)] = &[
    ("update t set a = 1", true),
    ("DELETE FROM t", true),
    ("(delete from t)", true),
    ("-- where a = 1\ndelete from t /* where a = 1 */", true),
    ("delete from t returning 'where'", true),
    ("update t set a = 1 where b = 2", false),
    ("delete from t where true", false),
    ("update t set a = (select b from u where u.id = t.id)", true),
    ("update t set a = (select b from u) where id = 1", false),
    ("update t set a = 1 from (select * from u where b) u", true),
    ("delete from t where id in (select id from u)", false),
    ("with u as (select * from v where a = 1) delete from t", true),
    ("with u as (select * from v) update t set a = 1 where b = 2", false),
    ("with gone as (delete from t returning *) select * from gone", true),
    (
        "with gone as (delete from t returning *) select * from gone where a = 1",
        true,
    ),
    (
        "with gone as (delete from t where a = 1 returning *) select * from gone",
        false,
    ),
    (
        "with a as (update t set b = 1 where c), d as (delete from u) select 1",
        true,
    ),
    ("explain delete from t", false),
    ("explain analyze delete from t", true),
    ("explain (analyze, verbose) update t set a = 1", true),
    ("explain analyze delete from t where a = 1", false),
    (
        "explain analyze with x as (delete from t returning *) select * from x",
        true,
    ),
    ("explain analyze select 1", false),
    ("select * from t for update", false),
    ("with x as (select 1) select * from t for update", false),
    ("insert into t values (1) on conflict (id) do update set a = 1", false),
    ("insert into t values (1) on duplicate key update a = 1", false),
    ("merge into t using s on t.id = s.id when matched then delete", false),
    (
        "create table t (a int references u on delete cascade on update cascade)",
        false,
    ),
    ("grant update, delete on t to u", false),
    ("truncate t", false),
    ("select 'delete from t'", false),
];

#[test]
fn an_update_or_delete_without_a_where_of_its_own_is_marked() {
    for flavor in FLAVORS {
        for (sql, expected) in EVERY_FLAVOR {
            assert_eq!(only(sql, flavor).writes_every_row, *expected, "{flavor:?}: {sql:?}");
        }
    }
}

#[test]
fn a_write_is_found_wherever_the_statement_runs_it() {
    use Flavor::{Generic, MySql, Postgres, Sqlite};
    let cases = [
        (
            Postgres,
            "with gone as (with x as (select 1) delete from t returning *) select * from gone",
        ),
        (
            Postgres,
            "copy (with x as (select 1) delete from t returning *) to stdout",
        ),
        (
            Postgres,
            "create table kept as with d as (delete from t returning *) select * from d",
        ),
        (Postgres, "delete from t returning id as where"),
        (
            Postgres,
            "create table kept as with d as (delete from t returning id as where) select * from d",
        ),
        (Postgres, "with merge as (select 1) delete from t"),
        (Postgres, "with recursive select as (select 1) update t set a = 1"),
        (Postgres, "with a as (select 1), values as (select 2) delete from t"),
        (Postgres, "explain (\"analyze\") delete from t"),
        (Postgres, "prepare p as delete from t"),
        (
            Postgres,
            "with recursive r as (select 1) search breadth first by id set key update t set a = 1",
        ),
        (Postgres, "update t set a = :where"),
        (Sqlite, "update t set a = $where, b = @where, c = :where"),
        (
            Generic,
            "create table u as with d as (insert into v values (1) on conflict do nothing) select 1 delete from t",
        ),
        (MySql, "begin not atomic if merge then delete from t"),
        (
            MySql,
            "begin not atomic insert into log values (1) while @a do update t set b = 1",
        ),
        (
            MySql,
            "delimiter //\nbegin not atomic insert into log values (1); while @a do update t set b = 1; set @a = 0; end while; end//",
        ),
        (
            MySql,
            "delimiter //\nbegin not atomic delete from t; while (select 1 from u) do set @a = 1; end while; end//",
        ),
        (MySql, "analyze delete from t"),
        (MySql, "ANALYZE FORMAT=JSON UPDATE t SET a = 1"),
        (MySql, "set statement max_statement_time = 1 for delete from t"),
        (MySql, "set statement max_statement_time = 1 for update t set a = 1"),
        (MySql, "desc analyze delete from t"),
        (MySql, "describe analyze update t set a = 1"),
        (MySql, "explain /*!80018 analyze */ delete from t"),
        (MySql, "update t set t.where = 1"),
        (MySql, "set @where = 1, @b = (select 1 for update) for delete from t"),
        (MySql, "/*!80000 delete from t */"),
        (MySql, "select 1 /*!80000 into @a */; /*!80000 update t set a = 1 */"),
        (Sqlite, "with replace as (select 1) delete from t"),
        (Generic, "delete from t select * from u where a = 1"),
        (Generic, "delete from t delete from u where a = 1"),
    ];
    for (flavor, sql) in cases {
        let last = split(sql, flavor).pop();
        assert!(last.is_some_and(|s| s.writes_every_row), "{flavor:?}: {sql:?}");
    }
}

#[test]
fn a_write_with_a_where_and_statements_that_only_name_one_are_not_marked() {
    use Flavor::{MySql, Postgres, Sqlite};
    let cases = [
        (
            Postgres,
            "with gone as (with x as (select 1) delete from t where a = 1 returning *) select * from gone",
        ),
        (
            Postgres,
            "create table kept as with d as (delete from t where a returning *) select * from d",
        ),
        (Postgres, "with merge as (select 1) delete from t where a = 1"),
        (Postgres, "prepare p as delete from t where a = $1"),
        (Postgres, "update only t as x set a = $1 where x.b = $2 returning *"),
        (Postgres, "update t set a = '{}'::int[], b = c[1] where d"),
        (Postgres, "delete from t using u where t.id = u.id"),
        (Postgres, "delete from t where current of c"),
        (Postgres, "select * from t for no key update"),
        (Postgres, "update t set a = :where where b = :b"),
        (
            Postgres,
            "insert into t values (1) on conflict on constraint c do update set a = 1 where t.b",
        ),
        (
            Sqlite,
            "insert into t values (1) on conflict (a) do update set a = 1 on conflict (b) do update set b = 1",
        ),
        (Postgres, "select a as delete from t"),
        (
            Postgres,
            "alter default privileges in schema s grant update, delete on tables to u",
        ),
        (Postgres, "create policy p on t for delete using (true)"),
        (
            Postgres,
            "create constraint trigger c after delete or update on t for each row execute function f()",
        ),
        (
            Postgres,
            "create function f() returns void begin atomic delete from t; end",
        ),
        (Postgres, "create rule r as on delete to v do instead delete from t"),
        (Postgres, "explain (verbose) delete from t"),
        (MySql, "analyze delete from t where a = 1"),
        (
            MySql,
            "set statement max_statement_time = 1 for delete from t where a = 1",
        ),
        (MySql, "desc analyze delete from t where a = 1"),
        (MySql, "describe delete from t"),
        (MySql, "update t set a = 1. where b = 2"),
        (MySql, "update t set a = {d '2026-01-01'} where b = 2"),
        (MySql, "delete t from t join u on t.id = u.id where u.a = 1"),
        (MySql, "select t.update, @delete from t"),
        (MySql, "analyze table t"),
        (MySql, "create procedure p() begin delete from t; end"),
        (MySql, "create event e on schedule every 1 day do delete from t"),
    ];
    for (flavor, sql) in cases {
        assert!(!only(sql, flavor).writes_every_row, "{flavor:?}: {sql:?}");
    }
}

#[test]
fn a_column_named_after_a_write_is_marked_since_the_scanner_cannot_tell() {
    assert!(only("select update from t", Flavor::Postgres).writes_every_row);
}

#[test]
fn a_write_another_statement_runs_changes_data() {
    let changes = |sql, flavor| only(sql, flavor).modifies_data;
    assert!(changes("analyze delete from t where a = 1", Flavor::MySql));
    assert!(changes("explain analyze update t set a = 1", Flavor::Postgres));
    assert!(changes(
        "create table kept as with d as (delete from t returning *) select * from d",
        Flavor::Postgres
    ));
    for sql in [
        "explain analyze insert into t values (1)",
        "explain (analyze) merge into t using s on true when matched then do nothing",
        "copy (insert into t values (1) returning *) to stdout",
        "create table x as with d as (insert into t values (1) returning *) select * from d",
        "prepare p as insert into t values ($1)",
    ] {
        assert!(changes(sql, Flavor::Postgres), "{sql:?}");
        assert!(!only(sql, Flavor::Postgres).writes_every_row, "{sql:?}");
    }
    for sql in [
        "analyze insert into t values (1)",
        "analyze replace t values (1)",
        "analyze format=json replace into t values (1)",
        "set statement max_statement_time = 1 for insert into t values (1)",
        "/*!80000 insert into t values (1) */",
    ] {
        assert!(changes(sql, Flavor::MySql), "{sql:?}");
    }
    assert!(!changes("analyze table t", Flavor::MySql));
    assert!(!changes("explain insert into t values (1)", Flavor::Postgres));
    assert!(!changes("grant insert on t to u", Flavor::Postgres));
    assert!(!changes(
        "create trigger c after insert on t for each row execute function f()",
        Flavor::Postgres
    ));
    assert!(!changes("explain delete from t", Flavor::Postgres));
    assert!(!changes("select * from t for update", Flavor::Postgres));
    assert!(!changes("grant delete on t to u", Flavor::Postgres));
}

#[test]
fn a_copy_of_a_deleting_query_is_marked_in_postgres() {
    let marked = |sql| only(sql, Flavor::Postgres).writes_every_row;
    assert!(marked("copy (delete from t returning *) to stdout"));
    assert!(!marked("copy (delete from t where a = 1 returning *) to stdout"));
    assert!(marked("explain analyse delete from t"));
}

#[test]
fn a_where_only_the_server_may_read_does_not_count() {
    assert!(only("delete from t /*!80000 where a = 1 */", Flavor::MySql).writes_every_row);
}

#[test]
fn each_statement_of_a_script_is_marked_on_its_own() {
    let sql = "delete from t; delete from t where a = 1; select 1; update t set a = 1";
    for flavor in FLAVORS {
        let marks: Vec<bool> = split(sql, flavor).iter().map(|s| s.writes_every_row).collect();
        assert_eq!(marks, [true, false, false, true], "{flavor:?}");
    }
}
