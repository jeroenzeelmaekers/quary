use super::{assert_format, assert_minified};
use crate::split::Flavor;

#[test]
fn postgres_quoting_and_comments_are_kept() {
    let sql = r##"select "Order", U&"d\0061t", E'it\'s', $fn$ select ';' from x $fn$, $1::int, j->>'k', tags[1:2], x'ff' -- names, strings
from "Sales"."Orders" o /* outer /* nested */ still */ where note = 'a'
  'b' and o."from" is not null and p #> '{a}' = '{}'"##;
    assert_format(
        Flavor::Postgres,
        sql,
        r##"SELECT
  "Order",
  U&"d\0061t",
  E'it\'s',
  $fn$ select ';' from x $fn$,
  $1::int,
  j->>'k',
  tags[1:2],
  x'ff' -- names, strings
FROM "Sales"."Orders" o /* outer /* nested */ still */
WHERE note = 'a'
  'b'
  AND o."from" IS NOT NULL
  AND p #> '{a}' = '{}'"##,
    );
    assert_minified(
        Flavor::Postgres,
        sql,
        r##"select "Order", U&"d\0061t", E'it\'s', $fn$ select ';' from x $fn$, $1::int, j->>'k', tags[1:2], x'ff' /* names, strings */ from "Sales"."Orders" o /* outer /* nested */ still */ where note = 'a'
'b' and o."from" is not null and p #> '{a}' = '{}'"##,
    );
}

#[test]
fn mysql_quoting_and_comments_are_kept() {
    let sql = r##"select `from`, "it""s", 'don\'t', @total:=@total+1, _utf8'x' # a note
from `my-db`.`t` -- another
where a = 1--1 /*!80000 and b = 2 */ and name like "x%""##;
    assert_format(
        Flavor::MySql,
        sql,
        r##"SELECT
  `from`,
  "it""s",
  'don\'t',
  @total := @total+1,
  _utf8'x' # a note
FROM `my-db`.`t` -- another
WHERE a = 1--1 /*!80000 and b = 2 */
  AND name LIKE "x%""##,
    );
    assert_minified(
        Flavor::MySql,
        sql,
        r##"select `from`, "it""s", 'don\'t', @total := @total+1, _utf8'x' /* a note */ from `my-db`.`t` /* another */ where a = 1--1 /*!80000 and b = 2 */ and name like "x%""##,
    );
}

#[test]
fn sqlite_quoting_and_comments_are_kept() {
    let sql = r##"select [order], `group`, "from", 'C:\' -- a note
from [my table] where a glob '*;*' /* why */ and b = ?1 and c = :c"##;
    assert_format(
        Flavor::Sqlite,
        sql,
        r##"SELECT
  [order],
  `group`,
  "from",
  'C:\' -- a note
FROM [my table]
WHERE a GLOB '*;*' /* why */
  AND b = ?1
  AND c = :c"##,
    );
    assert_minified(
        Flavor::Sqlite,
        sql,
        r##"select [order], `group`, "from", 'C:\' /* a note */ from [my table] where a glob '*;*' /* why */ and b = ?1 and c = :c"##,
    );
}
