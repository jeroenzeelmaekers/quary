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
fn case_and_window_expressions_stay_on_one_line() {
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
