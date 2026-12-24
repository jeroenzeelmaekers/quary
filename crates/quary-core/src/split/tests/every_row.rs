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
