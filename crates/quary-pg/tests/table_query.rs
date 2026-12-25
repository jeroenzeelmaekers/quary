//! `TableQuery` against a real server: every operator on a table with a column of each type
//! class, checked by the rows that come back. Ignored by default and skipped when the fixture server
//! is absent: `docker compose up -d --wait && cargo test -p quary-pg -- --ignored`.

use quary_core::dialect::Dialect;
use quary_core::driver::{Driver, Event, RunOptions, Session};
use quary_core::error::DbError;
use quary_core::grid::{Row, SortDir};
use quary_core::object::ObjectRef;
use quary_core::query::page::query_columns;
use quary_core::query::{
    Combine, Filter, FilterOp, FilterValue, Operands, QueryColumn, QueryError, RawWhereError, Sort, TableQuery,
};
use quary_core::type_class::TypeClass;
use quary_pg::PgDriver;

const HOSTILE_COLUMN: &str = "we\"ird -- col";
const KEY_ONE: &str = "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c";

fn session() -> Option<Box<dyn Session>> {
    quary_testkit::pg()
}

fn dialect() -> &'static dyn Dialect {
    PgDriver.dialect()
}

fn try_run(session: &mut dyn Session, sql: &str) -> Result<(Vec<QueryColumn>, Vec<Row>), DbError> {
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    session.run(sql, &RunOptions::default(), &mut |event| match event {
        Event::Begin(begun) => {
            columns = begun
                .iter()
                .map(|c| QueryColumn::new(&c.name, &c.ty, c.class))
                .collect();
        }
        Event::Rows(batch) => rows.extend(batch),
        Event::Notice(_) | Event::Finished(_) | Event::Statement(_) | Event::Failed(_) | Event::Transaction(_) => {}
    })?;
    Ok((columns, rows))
}

fn run(session: &mut dyn Session, sql: &str) -> (Vec<QueryColumn>, Vec<Row>) {
    match try_run(session, sql) {
        Ok(outcome) => outcome,
        Err(err) => panic!("{sql}\nfailed: {err}"),
    }
}

struct Fixture {
    schema: String,
    query: TableQuery,
}

impl Fixture {
    /// Five rows: four with a value in every column and a fifth that is `NULL` but for its id.
    fn create(session: &mut dyn Session, schema: &str) -> Fixture {
        let d = dialect();
        let table = ObjectRef::new(Some(schema), "Every \"Class\"--");
        let text = |value: &str| d.literal(Some(value), TypeClass::Text);
        run(session, "SET standard_conforming_strings = on");
        run(
            session,
            &format!("DROP SCHEMA IF EXISTS {} CASCADE", d.quote_ident(schema)),
        );
        run(
            session,
            &format!(
                "CREATE SCHEMA {schema}; \
                 CREATE TYPE {schema}.mood AS ENUM ('sad', 'ok', 'happy'); \
                 CREATE TABLE {table} (id int4 PRIMARY KEY, amount numeric, price money, label text, \
                 code varchar(12), flag bool, day date, at timestamptz, doc jsonb, legacy json, raw bytea, \
                 key uuid, feeling {schema}.mood, tags text[], host inet, {hostile} text); \
                 INSERT INTO {table} VALUES \
                 (1, -12.50, 10.00, 'Alpha', 'A-1', true, '2026-01-01', '2026-01-01 10:00+00', \
                  '{{\"a\": 1}}', '{{\"a\":   1}}', '\\x6869', '{KEY_ONE}', 'sad', '{{a,b}}', '10.0.0.1', 'w'), \
                 (2, 0, 1000.00, {percent}, 'B_2', false, '2026-02-02', '2026-02-02 10:00+00', \
                  {quoted_doc}, {quoted_doc}, '\\x00ff', '00000000-0000-0000-0000-000000000002', 'ok', \
                  '{{\"b c\"}}', '10.0.0.2', 'x'), \
                 (3, 7.25, -3.50, {backslash}, 'c3', true, '2026-03-03', '2026-03-03 10:00+00', \
                  '[1, 2]', '[1, 2]', '\\x', '00000000-0000-0000-0000-000000000003', 'happy', '{{}}', \
                  '192.168.1.1', 'y'), \
                 (4, 'NaN', 12.50, {injection}, '%', false, '2026-04-04', '2026-04-04 10:00+00', \
                  '\"text\"', '\"text\"', '\\x27', '00000000-0000-0000-0000-000000000004', 'happy', \
                  '{{x,y,z}}', '::1', 'z'), \
                 (5, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
                schema = d.quote_ident(schema),
                table = d.qualified(&table),
                hostile = d.quote_ident(HOSTILE_COLUMN),
                percent = text("50%_off!"),
                quoted_doc = text("{\"b\": \"it's\"}"),
                backslash = text("O'Brien \\ back"),
                injection = text("1; DROP TABLE x --"),
            ),
        );
        let (columns, _) = run(session, &format!("{} LIMIT 0", d.select_all(&table)));
        assert_eq!(columns.len(), 16);
        Fixture {
            schema: schema.to_owned(),
            query: TableQuery::new(table, columns),
        }
    }

    fn drop(self, session: &mut dyn Session) {
        run(session, "SET standard_conforming_strings = on");
        run(
            session,
            &format!("DROP SCHEMA {} CASCADE", dialect().quote_ident(&self.schema)),
        );
    }

    fn filtered(&self, filters: Vec<Filter>) -> TableQuery {
        TableQuery {
            filters,
            sort: vec![Sort::new("id", SortDir::Ascending)],
            ..self.query.clone()
        }
    }
}

fn ids(session: &mut dyn Session, query: &TableQuery) -> Vec<i64> {
    let sql = match query.to_sql(dialect()) {
        Ok(sql) => sql,
        Err(err) => panic!("{query:?} could not be built: {err}"),
    };
    let (_, rows) = run(session, &sql);
    let found: Vec<i64> = rows
        .iter()
        .map(|row| match row[0].as_deref().map(str::parse) {
            Some(Ok(id)) => id,
            _ => panic!("{sql}\nreturned a row without an id"),
        })
        .collect();
    let count_sql = match query.count_sql(dialect()) {
        Ok(count_sql) => count_sql,
        Err(err) => panic!("{query:?} could not be counted: {err}"),
    };
    let (_, counted) = run(session, &count_sql);
    if query.limit.is_none() {
        assert_eq!(
            counted[0][0].as_deref(),
            Some(found.len().to_string().as_str()),
            "{count_sql}"
        );
    }
    found
}

fn one(column: &str, op: FilterOp, value: &str) -> Filter {
    Filter::new(column, op, FilterValue::one(value))
}

fn many(column: &str, op: FilterOp, values: &[&str]) -> Filter {
    Filter::new(column, op, FilterValue::many(values))
}

fn between(column: &str, low: &str, high: &str) -> Filter {
    Filter::new(column, FilterOp::Between, FilterValue::range(low, high))
}

fn operator_cases() -> Vec<(Filter, Vec<i64>)> {
    use FilterOp::*;
    vec![
        (one("id", Equal, "2"), vec![2]),
        (one("id", NotEqual, "2"), vec![1, 3, 4, 5]),
        (one("id", Less, "3"), vec![1, 2]),
        (one("id", LessOrEqual, "3"), vec![1, 2, 3]),
        (one("id", Greater, "3"), vec![4, 5]),
        (one("id", GreaterOrEqual, "3"), vec![3, 4, 5]),
        (one("id", Greater, "-1"), vec![1, 2, 3, 4, 5]),
        (one("id", Equal, "99999999999999999999"), vec![]),
        (one("id", Less, "2.5"), vec![1, 2]),
        (one("id", Contains, "3"), vec![3]),
        (many("id", In, &["1", "-2", "4"]), vec![1, 4]),
        (many("id", NotIn, &["1", "-2", "4"]), vec![2, 3, 5]),
        (between("id", "2", "4"), vec![2, 3, 4]),
        (one("amount", Equal, "-12.5"), vec![1]),
        (one("amount", Less, "0"), vec![1]),
        (one("amount", Equal, "nan"), vec![4]),
        (one("amount", Greater, ".5"), vec![3, 4]),
        (between("amount", "-20", "1e0"), vec![1, 2]),
        (many("amount", In, &["-12.50", "7.25"]), vec![1, 3]),
        (one("amount", StartsWith, "-12"), vec![1]),
        (one("price", Greater, "12"), vec![2, 4]),
        (one("price", Equal, "-3.5"), vec![3]),
        (one("price", Equal, "$1,000.00"), vec![2]),
        (one("price", NotEqual, "$1,000.00"), vec![1, 3, 4]),
        (between("price", "-5", "11"), vec![1, 3]),
        (many("price", NotIn, &["10", "12.5"]), vec![2, 3]),
        (one("label", Equal, "50%_off!"), vec![2]),
        (one("label", Equal, "O'Brien \\ back"), vec![3]),
        (one("label", Equal, "1; DROP TABLE x --"), vec![4]),
        (one("label", NotEqual, "Alpha"), vec![2, 3, 4]),
        (one("label", Greater, "O"), vec![3]),
        (one("label", Like, "A%"), vec![1]),
        (one("label", Like, "a%"), vec![]),
        (one("label", NotLike, "A%"), vec![2, 3, 4]),
        (one("label", Like, "50\\%\\_%"), vec![2]),
        (one("label", Like, "_lpha"), vec![1]),
        (one("label", Contains, "ALPHA"), vec![1]),
        (one("label", Contains, "%"), vec![2]),
        (one("label", Contains, "_"), vec![2]),
        (one("label", Contains, "%_"), vec![2]),
        (one("label", Contains, "!"), vec![2]),
        (one("label", Contains, "\\"), vec![3]),
        (one("label", Contains, "'"), vec![3]),
        (one("label", Contains, "n \\ b"), vec![3]),
        (one("label", Contains, ""), vec![1, 2, 3, 4]),
        (one("label", StartsWith, "o'b"), vec![3]),
        (one("label", StartsWith, "%"), vec![]),
        (one("label", EndsWith, "x --"), vec![4]),
        (one("label", EndsWith, "OFF!"), vec![2]),
        (many("label", In, &["Alpha", "O'Brien \\ back", "nobody"]), vec![1, 3]),
        (many("label", NotIn, &["Alpha", "50%_off!"]), vec![3, 4]),
        (between("label", "A", "B"), vec![1]),
        (one("code", StartsWith, "b_"), vec![2]),
        (one("code", Equal, "%"), vec![4]),
        (one("code", Contains, "%"), vec![4]),
        (one("code", Like, "_-_"), vec![1]),
        (one("flag", Equal, "yes"), vec![1, 3]),
        (one("flag", NotEqual, "TRUE"), vec![2, 4]),
        (many("flag", In, &["f", "0"]), vec![2, 4]),
        (one("flag", Contains, "TRU"), vec![1, 3]),
        (one("day", GreaterOrEqual, "2026-02-02"), vec![2, 3, 4]),
        (one("day", Equal, " 2026-03-03 "), vec![3]),
        (between("day", "2026-01-15", "2026-03-15"), vec![2, 3]),
        (many("day", In, &["2026-01-01", "April 4 2026"]), vec![1, 4]),
        (one("day", Contains, "-03-"), vec![3]),
        (one("at", Less, "2026-02-01"), vec![1]),
        (one("at", GreaterOrEqual, "2026-03-03 10:00:00+00"), vec![3, 4]),
        (one("doc", Equal, "{\"a\":1}"), vec![1]),
        (one("doc", Equal, "{\"b\": \"it's\"}"), vec![2]),
        (one("doc", NotEqual, "[1,2]"), vec![1, 2, 4]),
        (many("doc", In, &["[1, 2]", "\"text\""]), vec![3, 4]),
        (one("doc", Contains, "IT'S"), vec![2]),
        (one("legacy", Equal, "{\"a\": 1}"), vec![1]),
        (many("legacy", In, &["[1,2]", "\"text\""]), vec![3, 4]),
        (one("legacy", Contains, "it's"), vec![2]),
        (one("legacy", Like, "{\"a\":   1}"), vec![1]),
        (one("raw", Equal, "\\x6869"), vec![1]),
        (one("raw", Equal, "\\x"), vec![3]),
        (one("raw", Equal, "hi"), vec![1]),
        (one("raw", Contains, "FF"), vec![2]),
        (many("raw", In, &["\\x27", "\\x00ff"]), vec![2, 4]),
        (one("key", Equal, &KEY_ONE.to_uppercase()), vec![1]),
        (one("key", NotEqual, &format!("{{{KEY_ONE}}}")), vec![2, 3, 4]),
        (
            many(
                "key",
                In,
                &[
                    "00000000000000000000000000000002",
                    "00000000-0000-0000-0000-000000000003",
                ],
            ),
            vec![2, 3],
        ),
        (one("key", StartsWith, "6F1C"), vec![1]),
        (one("feeling", Equal, "happy"), vec![3, 4]),
        (one("feeling", Greater, "sad"), vec![2, 3, 4]),
        (many("feeling", In, &["sad", "ok"]), vec![1, 2]),
        (between("feeling", "ok", "happy"), vec![2, 3, 4]),
        (one("feeling", Contains, "APP"), vec![3, 4]),
        (one("tags", Equal, "{a,b}"), vec![1]),
        (one("tags", Equal, "{}"), vec![3]),
        (one("tags", Contains, "b c"), vec![2]),
        (many("tags", In, &["{x,y,z}", "{\"b c\"}"]), vec![2, 4]),
        (one("host", Equal, "10.0.0.1"), vec![1]),
        (one("host", Greater, "10.0.0.1"), vec![2, 3, 4]),
        (one("host", StartsWith, "10."), vec![1, 2]),
        (one(HOSTILE_COLUMN, Equal, "w"), vec![1]),
        (one(HOSTILE_COLUMN, Contains, "Z"), vec![4]),
        (many(HOSTILE_COLUMN, In, &["x", "y"]), vec![2, 3]),
        (Filter::any_column_contains("happy"), vec![3, 4]),
        (Filter::any_column_contains("%"), vec![2, 4]),
        (Filter::any_column_contains("10.0.0"), vec![1, 2]),
        (Filter::any_column_contains("6869"), vec![1]),
        (Filter::any_column_contains("'; DROP TABLE x; --"), vec![]),
        (Filter::any_column_contains("\\"), vec![1, 2, 3, 4]),
        (Filter::any_column_contains("2026-03-03"), vec![3]),
    ]
}

#[test]
#[ignore = "needs a Postgres server"]
fn every_operator_returns_the_rows_it_describes_under_both_string_settings() {
    let Some(mut session) = session() else { return };
    let fixture = Fixture::create(&mut *session, "quary table query operators");
    let names: Vec<String> = fixture.query.columns.iter().map(|c| c.name.clone()).collect();
    let cases = operator_cases();
    for op in FilterOp::ALL {
        assert!(
            op.operands() == Operands::None || cases.iter().any(|(f, _)| f.op == op),
            "{op:?} has no case"
        );
    }
    for conforming in quary_testkit::pg_string_settings(&mut *session) {
        run(
            &mut *session,
            &format!("SET standard_conforming_strings = {conforming}"),
        );
        for (filter, expected) in &cases {
            let query = fixture.filtered(vec![filter.clone()]);
            assert_eq!(
                &ids(&mut *session, &query),
                expected,
                "{conforming}: {}",
                query.to_sql(dialect()).unwrap_or_default()
            );
        }
        for name in &names {
            let null = fixture.filtered(vec![Filter::new(name, FilterOp::IsNull, FilterValue::None)]);
            let expected: &[i64] = if name == "id" { &[] } else { &[5] };
            assert_eq!(ids(&mut *session, &null), expected, "{conforming}: {name} IS NULL");
            let not_null = fixture.filtered(vec![Filter::new(name, FilterOp::IsNotNull, FilterValue::None)]);
            let expected: &[i64] = if name == "id" { &[1, 2, 3, 4, 5] } else { &[1, 2, 3, 4] };
            assert_eq!(
                ids(&mut *session, &not_null),
                expected,
                "{conforming}: {name} IS NOT NULL"
            );
        }
    }
    fixture.drop(&mut *session);
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_filter_made_from_a_cell_finds_its_row_whatever_the_type() {
    let Some(mut session) = session() else { return };
    let schema = "quary table query cells";
    let d = dialect();
    let table = ObjectRef::new(Some(schema), "cells");
    let quoted = d.quote_ident(schema);
    let types = [
        ("char(5)", "'ab'", "'abcde'"),
        ("jsonpath", "'$.a'", "'$.b'"),
        ("pg_snapshot", "'10:20:10,14'", "'10:20:'"),
        ("real", "'0.1'", "'0.2'"),
        ("double precision", "'0.1'", "'NaN'"),
        ("double precision", "'1e-300'", "0"),
        ("numeric", "0.10", "0.2"),
        ("money", "1000.5::money", "0::money"),
        ("text", "''", "' '"),
        ("text", "'50%_\"''\\'", "'x'"),
        ("char(4)", "'ab'", "'b'"),
        ("xml", "'<a/>'", "'<b/>'"),
        ("point", "'(1,2)'", "'(2,1)'"),
        ("box", "'(1,1),(0,0)'", "'(3,3),(2,2)'"),
        ("point[]", "array['(1,2)'::point]", "'{}'"),
        ("json", "'{\"a\":  1}'", "'[]'"),
        ("jsonb", "'{\"a\":  1}'", "'[]'"),
        ("json[]", "array['{\"a\": 1}'::json]", "'{}'"),
        ("timestamptz", "'2026-03-29 02:30:00.123456+00'", "'infinity'"),
        ("interval", "'1 mon -1 day 00:00:01'", "'0'"),
        ("bytea", "'\\x00ff'", "''"),
        ("int4range", "'[1,5)'", "'empty'"),
        ("bit(3)", "b'101'", "b'000'"),
        ("inet", "'10.0.0.1'", "'::1'"),
        ("tsvector", "'a b'", "'c'"),
    ];
    run(&mut *session, "SET standard_conforming_strings = on");
    run(&mut *session, &format!("DROP SCHEMA IF EXISTS {quoted} CASCADE"));
    run(&mut *session, &format!("CREATE SCHEMA {quoted}"));
    run(
        &mut *session,
        &format!(
            "CREATE TYPE {quoted}.mood AS ENUM ('sad', 'ok'); \
             CREATE DOMAIN {quoted}.a_mood AS {quoted}.mood; \
             CREATE DOMAIN {quoted}.over_a_mood AS {quoted}.a_mood; \
             CREATE TYPE {quoted}.pair AS (a int, b text); \
             CREATE TYPE {quoted}.holder AS (id int, doc json); \
             CREATE DOMAIN {quoted}.a_real AS real; \
             CREATE DOMAIN {quoted}.over_a_domain AS {quoted}.a_real; \
             CREATE DOMAIN {quoted}.a_xml AS xml; \
             CREATE DOMAIN {quoted}.a_point AS point; \
             CREATE DOMAIN {quoted}.a_money AS money; \
             CREATE DOMAIN {quoted}.a_json AS json; \
             CREATE DOMAIN {quoted}.a_code AS char(5); \
             CREATE DOMAIN {quoted}.a_mask AS bit(3); \
             CREATE DOMAIN {quoted}.a_pair AS {quoted}.pair"
        ),
    );
    let made = [
        ("mood", "'sad'", "'ok'"),
        ("a_mood", "'sad'", "'ok'"),
        ("over_a_mood", "'sad'", "'ok'"),
        ("pair", "'(1,b)'", "'(2,)'"),
        ("holder", "row(1, '{\"a\": 1}')", "row(2, null)"),
        ("a_real", "'0.1'", "'0.2'"),
        ("over_a_domain", "'0.1'", "'0.2'"),
        ("a_xml", "'<a/>'", "'<b/>'"),
        ("a_xml[]", "array['<a/>'::xml]", "'{}'"),
        ("a_point", "'(1,2)'", "'(2,1)'"),
        ("a_money", "1000.5::money", "0::money"),
        ("a_json", "'{\"a\":  1}'", "'[]'"),
        ("a_code", "'ab'", "'abcde'"),
        ("a_mask", "b'101'", "b'000'"),
        ("a_pair", "'(1,b)'", "'(2,)'"),
    ];
    let types = types
        .into_iter()
        .map(|(ty, value, other)| (ty.to_owned(), value, other))
        .chain(made.map(|(ty, value, other)| (format!("{quoted}.{ty}"), value, other)));
    for (ty, value, other) in types {
        let name = d.qualified(&table);
        run(&mut *session, &format!("DROP TABLE IF EXISTS {name}"));
        run(&mut *session, &format!("CREATE TABLE {name} (id int4, v {ty})"));
        run(
            &mut *session,
            &format!("INSERT INTO {name} VALUES (1, {value}), (2, {other}), (3, NULL)"),
        );
        let (_, rows) = run(&mut *session, &format!("SELECT * FROM {name} ORDER BY id"));
        let columns = match session.table_structure(&table) {
            Ok(structure) => query_columns(&structure),
            Err(err) => panic!("the structure of a table with a {ty} could not be read: {err}"),
        };
        let query = |filter| TableQuery {
            filters: vec![filter],
            sort: vec![Sort::new("id", SortDir::Ascending)],
            ..TableQuery::new(table.clone(), columns.clone())
        };
        let shown = |row: usize| rows[row][1].as_deref();
        assert_eq!(ids(&mut *session, &query(Filter::holding("v", shown(0)))), [1], "{ty}");
        assert_eq!(ids(&mut *session, &query(Filter::holding("v", shown(1)))), [2], "{ty}");
        assert_eq!(ids(&mut *session, &query(Filter::holding("v", shown(2)))), [3], "{ty}");
        assert_eq!(
            ids(&mut *session, &query(Filter::excluding("v", shown(0)))),
            [2],
            "{ty}"
        );
        assert_eq!(
            ids(&mut *session, &query(Filter::excluding("v", shown(2)))),
            [1, 2],
            "{ty}"
        );
        for op in columns[1].operators(d).iter().copied() {
            let value = shown(0).unwrap_or_default();
            let value = match op.operands() {
                Operands::None => FilterValue::None,
                Operands::One => FilterValue::one(value),
                Operands::Many => FilterValue::many(&[value]),
                Operands::Range => FilterValue::range(value, value),
            };
            if columns[1].base == "money" && op != FilterOp::Equal && op != FilterOp::NotEqual {
                continue;
            }
            let sql = query(Filter::new("v", op, value))
                .to_sql(d)
                .expect("the filter is written");
            assert!(try_run(&mut *session, &sql).is_ok(), "{ty}: {sql}");
        }
        let anywhere = Filter::any_column_contains(shown(0).unwrap_or_default().trim_end());
        assert_eq!(ids(&mut *session, &query(anywhere)).first(), Some(&1), "{ty}");
        if columns[1].class == TypeClass::Text && columns[1].has_equality {
            let end = shown(0).unwrap_or_default().trim_end();
            let ends = ids(&mut *session, &query(one("v", FilterOp::EndsWith, end)));
            assert!(ends.contains(&1), "{ty}");
        }
        let sorted = TableQuery {
            sort: vec![Sort::new("v", SortDir::Descending)],
            ..query(Filter::holding("v", shown(0)))
        };
        let orderable = session
            .table_structure(&table)
            .is_ok_and(|structure| structure.columns[1].orderable);
        assert!(!orderable || ids(&mut *session, &sorted) == [1], "{ty}");
    }
    run(&mut *session, &format!("DROP SCHEMA {quoted} CASCADE"));
}

#[test]
#[ignore = "needs a Postgres server"]
fn filters_combine_sort_and_page_on_the_server() {
    let Some(mut session) = session() else { return };
    let fixture = Fixture::create(&mut *session, "quary table query paging");
    for conforming in quary_testkit::pg_string_settings(&mut *session) {
        run(
            &mut *session,
            &format!("SET standard_conforming_strings = {conforming}"),
        );
        let both = vec![
            one("flag", FilterOp::Equal, "true"),
            one("amount", FilterOp::Greater, "0"),
        ];
        assert_eq!(ids(&mut *session, &fixture.filtered(both.clone())), [3]);
        let either = TableQuery {
            combine: Combine::Or,
            ..fixture.filtered(both)
        };
        assert_eq!(ids(&mut *session, &either), [1, 3, 4]);
        let or_with_search = TableQuery {
            combine: Combine::Or,
            raw_where: Some("id <> 4 OR id IS NULL".to_owned()),
            ..fixture.filtered(vec![
                one("id", FilterOp::Equal, "1"),
                Filter::any_column_contains("drop table"),
            ])
        };
        assert_eq!(ids(&mut *session, &or_with_search), [1]);

        let sorted = |sort: Vec<Sort>, limit: Option<u64>, offset: u64| TableQuery {
            sort,
            limit,
            offset,
            ..fixture.query.clone()
        };
        let desc = vec![Sort::new("id", SortDir::Descending)];
        assert_eq!(ids(&mut *session, &sorted(desc.clone(), Some(2), 0)), [5, 4]);
        assert_eq!(ids(&mut *session, &sorted(desc.clone(), Some(2), 1)), [4, 3]);
        assert_eq!(ids(&mut *session, &sorted(desc.clone(), Some(2), 4)), [1]);
        assert_eq!(ids(&mut *session, &sorted(desc, Some(0), 0)), [0i64; 0]);
        let by_flag = vec![
            Sort::new("flag", SortDir::Ascending),
            Sort::new("id", SortDir::Descending),
        ];
        assert_eq!(ids(&mut *session, &sorted(by_flag.clone(), None, 0)), [4, 2, 3, 1, 5]);
        let hidden = TableQuery {
            skipped: ["flag".to_owned()].into(),
            ..sorted(by_flag, Some(2), 2)
        };
        assert_eq!(
            ids(&mut *session, &hidden),
            [3, 1],
            "a hidden column still orders the pages"
        );
        let by_price = vec![Sort::new("price", SortDir::Descending)];
        assert_eq!(ids(&mut *session, &sorted(by_price, Some(4), 1)), [2, 4, 1, 3]);
        let by_json = vec![
            Sort::new("legacy", SortDir::Ascending),
            Sort::new("id", SortDir::Ascending),
        ];
        assert_eq!(ids(&mut *session, &sorted(by_json, None, 0)).len(), 5);
        let by_hostile = vec![Sort::new(HOSTILE_COLUMN, SortDir::Descending)];
        assert_eq!(ids(&mut *session, &sorted(by_hostile, Some(2), 0)), [5, 4]);

        let raw = |text: &str| TableQuery {
            raw_where: Some(text.to_owned()),
            limit: Some(2),
            ..fixture.filtered(vec![one("id", FilterOp::Greater, "1")])
        };
        assert_eq!(ids(&mut *session, &raw("id % 2 = 0 OR id = 5")), [2, 4]);
        assert_eq!(ids(&mut *session, &raw("doc #>> '{b}' = 'it''s'")), [2]);
        assert_eq!(
            ids(&mut *session, &raw("label = ') OR (1=1' OR label LIKE '%--%'")),
            [4]
        );
        assert_eq!(
            ids(&mut *session, &raw("id IN (\n  SELECT 3\n  UNION SELECT 5\n)")),
            [3, 5]
        );
        assert_eq!(ids(&mut *session, &raw("id # 1 = 2 # (1)")), [2]);
        for (reshaping, why) in [
            ("1=1 --", RawWhereError::Comment),
            ("1=1) OR (1=1", RawWhereError::UnbalancedBracket),
            ("1=1; DROP SCHEMA public", RawWhereError::Semicolon),
            ("label = $$ ) OR ( $$", RawWhereError::DollarQuote),
            ("label = '\\' ) OR ( label = '\\'", RawWhereError::BackslashBeforeQuote),
        ] {
            assert_eq!(
                raw(reshaping).to_sql(dialect()),
                Err(QueryError::RawWhere(why)),
                "{reshaping}"
            );
        }
        let invalid_sql = raw("ORDER BY 1").to_sql(dialect()).expect("lexically contained");
        assert!(try_run(&mut *session, &invalid_sql).is_err());
    }
    fixture.drop(&mut *session);
}

#[test]
#[ignore = "needs a Postgres server"]
fn values_a_column_cannot_hold_fail_in_the_builder_or_on_the_server_never_silently() {
    let Some(mut session) = session() else { return };
    let fixture = Fixture::create(&mut *session, "quary table query errors");
    for (column, value) in [
        ("id", "abc"),
        ("amount", "1; DROP TABLE x"),
        ("price", "a lot"),
        ("flag", "maybe"),
        ("key", "not-a-uuid"),
        ("key", "6f1c2f0e"),
        ("day", ""),
        ("doc", " "),
    ] {
        let query = fixture.filtered(vec![one(column, FilterOp::Equal, value)]);
        assert!(
            matches!(query.to_sql(dialect()), Err(QueryError::InvalidValue { .. })),
            "{column} = {value:?}"
        );
    }
    for conforming in quary_testkit::pg_string_settings(&mut *session) {
        run(
            &mut *session,
            &format!("SET standard_conforming_strings = {conforming}"),
        );
        for (column, value, sqlstate) in [
            ("feeling", "furious", "22P02"),
            ("day", "not a day", "22007"),
            ("day", "2026-02-30", "22008"),
            ("doc", "{broken", "22P02"),
            ("legacy", "{broken", "22P02"),
            ("tags", "not an array", "22P02"),
            ("host", "300.1.1.1", "22P02"),
            ("raw", "\\xZZ", "22023"),
            ("id", "NaN", "22P02"),
        ] {
            let query = fixture.filtered(vec![one(column, FilterOp::Equal, value)]);
            let sql = query
                .to_sql(dialect())
                .expect("the builder cannot know this type's values");
            let err = match try_run(&mut *session, &sql) {
                Err(err) => err,
                Ok(_) => panic!("{conforming}: the server took {sql}"),
            };
            assert_eq!(err.sqlstate.as_deref(), Some(sqlstate), "{conforming}: {sql}: {err}");
        }
        let hostile_everywhere: Vec<Filter> = ["'; DROP TABLE x; --", "\\'; SELECT pg_sleep(10); --", "$$;$$"]
            .into_iter()
            .flat_map(|value| {
                [
                    one("label", FilterOp::Equal, value),
                    one("label", FilterOp::Like, value),
                    one("label", FilterOp::Contains, value),
                    one("code", FilterOp::EndsWith, value),
                    many("label", FilterOp::NotIn, &[value, value]),
                    between("label", value, value),
                    Filter::any_column_contains(value),
                    one(HOSTILE_COLUMN, FilterOp::StartsWith, value),
                ]
            })
            .collect();
        for filter in hostile_everywhere {
            let found = ids(&mut *session, &fixture.filtered(vec![filter.clone()]));
            let expected: &[i64] = if filter.op == FilterOp::NotIn {
                &[1, 2, 3, 4]
            } else {
                &[]
            };
            assert_eq!(found, expected, "{conforming}: {filter:?}");
        }
        assert_eq!(ids(&mut *session, &fixture.filtered(Vec::new())), [1, 2, 3, 4, 5]);
    }
    fixture.drop(&mut *session);
}
