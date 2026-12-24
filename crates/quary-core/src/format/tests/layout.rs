use super::assert_format;
use crate::split::Flavor;

#[test]
fn each_clause_of_a_query_starts_a_line() {
    let sql = r##"select id,name,count(*) as n from customers c left join orders o on o.cid=c.id and o.x=1 where a=1 and (b=2 or c=3) and d between 1 and 2 group by id,name having count(*)>1 order by n desc nulls last,id limit 10 offset 5"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT
  id,
  name,
  count(*) AS n
FROM customers c
LEFT JOIN orders o ON o.cid = c.id
  AND o.x = 1
WHERE a = 1
  AND (b = 2 OR c = 3)
  AND d BETWEEN 1 AND 2
GROUP BY
  id,
  name
HAVING count(*) > 1
ORDER BY
  n DESC NULLS LAST,
  id
LIMIT 10 OFFSET 5"##,
    );
}

#[test]
fn subqueries_are_indented() {
    let sql = r##"with a as (select 1), b as materialized (select x from a where x in (select 1)) select * from a, b union all select 1 for update"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"WITH a AS (
  SELECT 1
),
b AS MATERIALIZED (
  SELECT x
  FROM a
  WHERE x IN (
    SELECT 1
  )
)
SELECT *
FROM
  a,
  b
UNION ALL
SELECT 1
FOR UPDATE"##,
    );
}

#[test]
fn an_insert_with_a_conflict_clause() {
    let sql = r##"insert into t (a,b) values (1,2),(3,4) on conflict (a) do update set b=excluded.b,c=1 where t.b returning id"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"INSERT INTO t (a, b)
VALUES
  (1, 2),
  (3, 4)
ON CONFLICT (a) DO UPDATE SET
  b = excluded.b,
  c = 1
WHERE t.b
RETURNING id"##,
    );
}

#[test]
fn an_insert_with_a_duplicate_key_clause() {
    let sql = r##"insert into t (a) values (1) on duplicate key update a=values(a), b=2"##;
    assert_format(
        Flavor::MySql,
        sql,
        r##"INSERT INTO t (a)
VALUES (1)
ON DUPLICATE KEY UPDATE
  a = VALUES(a),
  b = 2"##,
    );
}

#[test]
fn an_update_with_a_subquery() {
    let sql = r##"update t set a=1, b=(select max(x) from u) where id=:id"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"UPDATE t
SET
  a = 1,
  b = (
    SELECT max(x)
    FROM u
  )
WHERE id = :id"##,
    );
}

#[test]
fn a_delete_with_using() {
    let sql = r##"delete from t using u where t.id=u.id returning *"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"DELETE FROM t
USING u
WHERE t.id = u.id
RETURNING *"##,
    );
}

#[test]
fn a_merge_starts_a_line_per_branch() {
    let sql = r##"merge into t using s on t.id=s.id when matched then update set a=1 when not matched then insert (a) values (1)"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"MERGE INTO t
USING s ON t.id = s.id
WHEN MATCHED THEN UPDATE SET a = 1
WHEN NOT MATCHED THEN INSERT (a) VALUES (1)"##,
    );
}

#[test]
fn the_columns_of_a_table_get_a_line_each() {
    let sql = r##"create table if not exists t (id int primary key, name text not null default 'x', check (id>0))"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE TABLE IF NOT EXISTS t (
  id int PRIMARY KEY,
  name text NOT NULL DEFAULT 'x',
  CHECK (id > 0)
)"##,
    );
}

#[test]
fn a_view_is_formatted_from_its_query_on() {
    let sql = r##"create view v as select a, b from t"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE VIEW v AS
SELECT
  a,
  b
FROM t"##,
    );
}

#[test]
fn the_properties_of_a_function_may_follow_its_body() {
    let sql = r##"create function f() returns table (a int) as 'select 1' language sql stable strict"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE FUNCTION f() RETURNS TABLE (a int) AS 'select 1' LANGUAGE sql STABLE STRICT"##,
    );
}

#[test]
fn names_like_routine_properties_keep_their_case_in_a_body() {
    let sql = r##"create procedure p() not deterministic select language.name, strict.a from languages language, stable strict where language.id=1"##;
    assert_format(
        Flavor::MySql,
        sql,
        r##"CREATE PROCEDURE p() NOT DETERMINISTIC SELECT language.name, strict.a FROM languages language, stable strict WHERE language.id = 1"##,
    );
}

#[test]
fn a_returned_query_ends_the_properties_of_a_function() {
    let sql = r##"create function f() returns int deterministic return (select 1) + returns"##;
    assert_format(
        Flavor::MySql,
        sql,
        r##"CREATE FUNCTION f() RETURNS int DETERMINISTIC return (
  SELECT 1
) + returns"##,
    );
}

#[test]
fn queries_named_ties_and_ordinality_are_common_table_expressions() {
    let sql = r##"with ties as (select 1 a), b as (select 2) select a from ties"##;
    assert_format(
        Flavor::MySql,
        sql,
        r##"WITH ties AS (
  SELECT 1 a
),
b AS (
  SELECT 2
)
SELECT a
FROM ties"##,
    );
}

#[test]
fn a_query_named_ordinality_may_name_its_columns() {
    let sql = r##"with ordinality (a) as (select 1) select a from ordinality"##;
    assert_format(
        Flavor::MySql,
        sql,
        r##"WITH ordinality (a) AS (
  SELECT 1
)
SELECT a
FROM ordinality"##,
    );
}

#[test]
fn an_index_is_read_with_and_without_unique() {
    let sql = r##"create index concurrently i on t (a desc)"##;
    assert_format(Flavor::Postgres, sql, r##"CREATE INDEX CONCURRENTLY i ON t (a DESC)"##);
}

#[test]
fn a_unique_index_is_read_like_any_other() {
    let sql = r##"create unique index concurrently i on t (a desc)"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE UNIQUE INDEX CONCURRENTLY i ON t (a DESC)"##,
    );
}

#[test]
fn with_ordinality_is_no_common_table_expression() {
    let sql = r##"select v, n from unnest(a) with ordinality as t(v, n), u where n > 1"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT
  v,
  n
FROM
  unnest(a) WITH ORDINALITY AS t(v, n),
  u
WHERE n > 1"##,
    );
}

#[test]
fn named_windows_and_a_fetch_get_a_line() {
    let sql = r##"select rank() over w, sum(a) over (w rows between 1 preceding and current row) from t window w as (partition by c order by d), v as (order by e) order by a desc offset 5 rows fetch first 5 rows with ties"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT
  rank() OVER w,
  sum(a) OVER (w ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)
FROM t
WINDOW
  w AS (PARTITION BY c ORDER BY d),
  v AS (ORDER BY e)
ORDER BY a DESC
OFFSET 5 ROWS
FETCH FIRST 5 ROWS WITH TIES"##,
    );
}

#[test]
fn lateral_is_a_keyword_before_a_subquery_or_a_function() {
    let sql = r##"select * from t, lateral (select 1) x left join lateral f(t.a) y on true"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT *
FROM
  t,
  LATERAL (
    SELECT 1
  ) x
LEFT JOIN LATERAL f(t.a) y ON true"##,
    );
}

#[test]
fn the_properties_of_a_function_are_keywords() {
    let sql = r##"create function f(language int) returns setof int language sql stable strict security definer as 'select 1'"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE FUNCTION f(language int) RETURNS SETOF int LANGUAGE sql STABLE STRICT SECURITY DEFINER AS 'select 1'"##,
    );
}

#[test]
fn generated_columns_are_read() {
    let sql =
        r##"create table t (id int generated always as identity primary key, b int generated by default as identity)"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE TABLE t (
  id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  b int GENERATED BY DEFAULT AS IDENTITY
)"##,
    );
}

#[test]
fn the_type_of_a_column_is_changed() {
    let sql = r##"alter table t alter column c type text"##;
    assert_format(Flavor::Postgres, sql, r##"ALTER TABLE t ALTER COLUMN c TYPE text"##);
}

#[test]
fn a_table_made_from_a_query_may_have_no_data() {
    let sql = r##"create table t as select 1 with no data"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE TABLE t AS
SELECT 1
WITH NO DATA"##,
    );
}

#[test]
fn a_checked_view_keeps_its_option_on_a_line() {
    let sql = r##"create view v as select a from t with check option"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE VIEW v AS
SELECT a
FROM t
WITH CHECK OPTION"##,
    );
}

#[test]
fn an_index_hint_is_read() {
    let sql = r##"select a from t force index (i) where a=1"##;
    assert_format(
        Flavor::MySql,
        sql,
        r##"SELECT a
FROM t FORCE INDEX (i)
WHERE a = 1"##,
    );
}

#[test]
fn names_that_look_like_the_newer_keywords_keep_their_case() {
    let sql = r##"select a over, b window, lateral, c type, no, data, generated always from t fetch"##;
    assert_format(
        Flavor::Sqlite,
        sql,
        r##"SELECT
  a over,
  b window,
  lateral,
  c type,
  no,
  data,
  generated always
FROM t fetch"##,
    );
}

#[test]
fn a_long_list_is_broken_by_its_width() {
    let sql = r##"select id from t where id in (1000,1001,1002,1003,1004,1005,1006,1007,1008,1009,1010,1011,1012,1013,1014,1015,1016,1017,1018,1019,1020,1021,1022,1023,1024,1025,1026,1027,1028,1029)
 and b=1"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT id
FROM t
WHERE id IN (
  1000, 1001, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1009, 1010, 1011, 1012, 1013, 1014, 1015,
  1016, 1017, 1018, 1019, 1020, 1021, 1022, 1023, 1024, 1025, 1026, 1027, 1028, 1029
)
  AND b = 1"##,
    );
}

#[test]
fn a_long_list_of_columns_is_broken_by_its_width() {
    let sql = r##"insert into orders (order_id,customer_id,shipping_address,billing_address,created_at,updated_at,total_amount,discount,currency) values (1,2,3,4,5,6,7,8,9)"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"INSERT INTO orders (
  order_id, customer_id, shipping_address, billing_address, created_at, updated_at, total_amount,
  discount, currency
)
VALUES (1, 2, 3, 4, 5, 6, 7, 8, 9)"##,
    );
}

#[test]
fn a_long_case_gets_a_line_per_branch() {
    let sql = r##"select a, case when status='pending' and total>100 then 'large pending order' when status='shipped' then 'on its way' else 'anything else' end as label from orders"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT
  a,
  CASE
    WHEN status = 'pending' AND total > 100 THEN 'large pending order'
    WHEN status = 'shipped' THEN 'on its way'
    ELSE 'anything else'
  END AS label
FROM orders"##,
    );
}

#[test]
fn a_long_alter_table_gets_a_line_per_action() {
    let sql = r##"alter table customers add column nickname text not null default '', add column birthday date, drop column legacy_code"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"ALTER TABLE customers ADD COLUMN nickname text NOT NULL DEFAULT '',
  ADD COLUMN birthday date,
  DROP COLUMN legacy_code"##,
    );
}

#[test]
fn line_breaks_that_were_typed_do_not_break_a_short_list() {
    let sql = r##"select a from t where b in (1,
2,
3)"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT a
FROM t
WHERE b IN (1, 2, 3)"##,
    );
}

#[test]
fn short_case_and_window_expressions_stay_on_one_line() {
    let sql = r##"select case when a then 1 else 2 end as x, sum(b) over (partition by c order by d desc rows between unbounded preceding and current row) from t"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT
  CASE WHEN a THEN 1 ELSE 2 END AS x,
  sum(b) OVER (PARTITION BY c ORDER BY d DESC ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)
FROM t"##,
    );
}

#[test]
fn distinct_on_stays_with_select() {
    let sql = r##"select distinct on (a, b) a, b from (values (1,2),(3,4)) v(a,b)"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT DISTINCT ON (a, b)
  a,
  b
FROM (
  VALUES
    (1, 2),
    (3, 4)
) v(a, b)"##,
    );
}

#[test]
fn is_distinct_from_is_no_clause() {
    let sql = r##"select a from t where a is distinct from b"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT a
FROM t
WHERE a IS DISTINCT FROM b"##,
    );
}

#[test]
fn comments_stay_in_place() {
    let sql = r##"select a,
-- about b
b, c /* about c */, /* about d */ d -- last
from t
/* which rows */
where /* never */ false and x -- why
= 1"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT
  a,
  -- about b
  b,
  c /* about c */,
  /* about d */ d -- last
FROM t
/* which rows */
WHERE /* never */ false
  AND x -- why
    = 1"##,
    );
}

#[test]
fn a_script_keeps_its_terminators_and_comments() {
    let sql = r##"select 1; select a,b from t; -- done
   update t set a=1 where b=2"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT 1;
SELECT
  a,
  b
FROM t; -- done
UPDATE t
SET a = 1
WHERE b = 2"##,
    );
}

#[test]
fn a_statement_that_is_no_query_stays_on_its_line() {
    let sql = r##"create trigger c after insert or update on t for each row execute function f()"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"CREATE TRIGGER c AFTER INSERT OR UPDATE ON t FOR EACH ROW EXECUTE FUNCTION f()"##,
    );
}
