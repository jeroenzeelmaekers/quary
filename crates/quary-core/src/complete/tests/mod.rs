mod speed;

use super::*;
use crate::dialect::double_quoted;
use crate::error::DbError;
use crate::schema::{ColumnInfo, ForeignKey, ReferentialAction, SchemaInfo, TableStructure};
use crate::split::{Flavor, StatementFinder, TYPING_BUDGET};
use crate::type_class::TypeClass;

/// Postgres's spelling, as far as suggestions need it.
struct Postgres;

impl Dialect for Postgres {
    fn flavor(&self) -> Flavor {
        Flavor::Postgres
    }

    fn quote_ident(&self, name: &str) -> String {
        double_quoted(name)
    }

    fn literal(&self, _value: Option<&str>, _class: TypeClass) -> String {
        String::new()
    }

    fn limit_offset(&self, _limit: u64, _offset: u64) -> String {
        String::new()
    }

    fn placeholder(&self, _position: usize) -> String {
        String::new()
    }

    fn as_text(&self, expr: &str, _class: TypeClass) -> String {
        expr.to_owned()
    }

    fn comparable(&self, expr: &str, _class: TypeClass, _type_name: &str) -> String {
        expr.to_owned()
    }

    fn like_ignoring_case(&self, _text: &str, _pattern: &str) -> String {
        String::new()
    }
}

fn object(schema: Option<&str>, name: &str, kind: ObjectKind) -> SchemaObject {
    SchemaObject {
        object: ObjectRef::new(schema, name),
        kind,
        estimated_rows: None,
        comment: None,
        arguments: (kind == ObjectKind::Function).then(|| "bigint".to_owned()),
        returns: None,
    }
}

fn structure(columns: &[&str], keys: &[(&str, &str, &str)]) -> TableStructure {
    let column = |column: &&str| {
        let (name, type_name) = column.split_once(':').unwrap_or((*column, "text"));
        ColumnInfo {
            name: name.to_owned(),
            type_name: type_name.to_owned(),
            type_class: TypeClass::Text,
            base_type: None,
            has_equality: true,
            orderable: true,
            ties_differ: false,
            nullable: true,
            default: None,
            identity: None,
            generated: None,
            comment: None,
            enum_values: Vec::new(),
        }
    };
    let key = |&(table, column, referenced): &(&str, &str, &str)| ForeignKey {
        name: format!("{table}_{column}_fkey"),
        table: ObjectRef::new(Some("public"), table),
        columns: vec![column.to_owned()],
        referenced_table: ObjectRef::new(Some("public"), referenced),
        referenced_columns: vec!["id".to_owned()],
        on_update: ReferentialAction::NoAction,
        on_delete: ReferentialAction::NoAction,
    };
    TableStructure {
        columns: columns.iter().map(column).collect(),
        foreign_keys: keys.iter().map(key).collect(),
        ..TableStructure::default()
    }
}

/// Loads the schemas `names`, with only `public` in the search path.
fn schemas(cache: &mut SchemaCache, names: &[&str]) {
    schemas_in_path(cache, names, &["public"]);
}

fn schemas_in_path(cache: &mut SchemaCache, names: &[&str], path: &[&str]) {
    let place = |name: &str| (1..).zip(path).find(|(_, other)| **other == name).map(|(at, _)| at);
    let ticket = cache.load_schemas().expect("the schemas load once");
    let infos = names.iter().map(|&name| SchemaInfo {
        name: name.to_owned(),
        owner: None,
        comment: None,
        search_order: place(name),
    });
    cache.store_schemas(ticket, Ok(infos.collect()));
}

fn objects(cache: &mut SchemaCache, schema: Option<&str>, objects: Vec<SchemaObject>) {
    let ticket = cache.load_objects(schema).expect("a schema loads once");
    cache.store_objects(ticket, schema, Ok(objects));
}

fn describe(cache: &mut SchemaCache, schema: &str, table: &str, structure: TableStructure) {
    let table = ObjectRef::new(Some(schema), table);
    let ticket = cache.load_structure(&table).expect("a structure loads once");
    cache.store_structure(ticket, &table, Ok(structure));
}

fn shop() -> SchemaCache {
    let mut cache = SchemaCache::default();
    schemas(&mut cache, &["audit", "public", "unread"]);
    let table = |name| object(Some("public"), name, ObjectKind::Table);
    objects(
        &mut cache,
        Some("public"),
        vec![
            table("customers"),
            table("order_lines"),
            table("orders"),
            table("Étiquettes"),
            table("user"),
            object(Some("public"), "order_total", ObjectKind::Function),
            object(Some("public"), "ship_order", ObjectKind::Procedure),
            object(Some("public"), "orders_id_seq", ObjectKind::Sequence),
        ],
    );
    objects(
        &mut cache,
        Some("audit"),
        vec![object(Some("audit"), "events", ObjectKind::Table)],
    );
    describe(
        &mut cache,
        "public",
        "customers",
        structure(&["id:bigint", "name:text", "Größe:text"], &[]),
    );
    describe(
        &mut cache,
        "public",
        "orders",
        structure(
            &["id:bigint", "customer_id:bigint", "total:numeric"],
            &[("orders", "customer_id", "customers")],
        ),
    );
    describe(
        &mut cache,
        "public",
        "order_lines",
        structure(
            &["order_id:bigint", "sku:text"],
            &[("order_lines", "order_id", "orders")],
        ),
    );
    cache
}

fn request<'a>(sql: &'a str, caret: usize, asked: bool, catalog: &'a SchemaCache) -> Option<Request<'a>> {
    let statement = StatementFinder::default().around(sql, Flavor::Postgres, caret, TYPING_BUDGET)?;
    Some(Request {
        sql,
        statement,
        caret,
        asked,
        search_path_may_differ: mentions_search_path(sql),
        dialect: &Postgres,
        catalog,
    })
}

fn unmarked(marked: &str) -> (String, usize) {
    let caret = marked.find('|').expect("the caret is marked");
    (marked.replacen('|', "", 1), caret)
}

fn completed(marked: &str, asked: bool, catalog: &SchemaCache) -> Option<Completion> {
    let (sql, caret) = unmarked(marked);
    complete(&request(&sql, caret, asked, catalog)?)
}

/// What `⌃Space` inserts at the `|` in `marked`, best first.
fn asked(marked: &str) -> Vec<String> {
    let items = completed(marked, true, &shop()).map_or_else(Vec::new, |completion| completion.items);
    items.into_iter().map(|item| item.insert).collect()
}

/// What shows by itself after the letter before the `|` in `marked` was typed.
fn typed(marked: &str) -> Vec<String> {
    let items = completed(marked, false, &shop()).map_or_else(Vec::new, |completion| completion.items);
    items.into_iter().map(|item| item.insert).collect()
}

fn accepted(marked: &str) -> String {
    let (mut sql, _) = unmarked(marked);
    let completion = completed(marked, true, &shop()).expect("something can stand here");
    let first = completion.items.first().expect("something is suggested");
    sql.replace_range(completion.replace, &first.insert);
    sql
}

const TABLES: [&str; 9] = [
    "customers",
    "order_lines",
    "orders",
    "\"Étiquettes\"",
    "\"user\"",
    "audit.events",
    "audit",
    "public",
    "unread",
];

#[test]
fn tables_views_and_schemas_come_where_a_relation_is_named() {
    for marked in [
        "SELECT * FROM |",
        "SELECT * FROM orders, |",
        "SELECT * FROM orders o JOIN |",
        "SELECT * FROM orders o LEFT JOIN | ON true",
        "SELECT 1; SELECT * FROM | -- note",
        "INSERT INTO |",
        "UPDATE |",
        "UPDATE | SET total = 1",
        "DELETE FROM |",
        "DROP TABLE IF EXISTS |",
        "TRUNCATE |",
        "SELECT * FROM (orders JOIN |)",
        "GRANT SELECT ON |",
        "REVOKE ALL ON |",
        "REFRESH MATERIALIZED VIEW |",
    ] {
        assert_eq!(asked(marked), TABLES, "{marked:?}");
    }
    assert_eq!(asked("SELECT * FROM public.|").len(), 5);
    assert_eq!(asked("SELECT * FROM audit.|"), ["events"]);
    assert_eq!(asked("SELECT * FROM audit.ev|"), ["events"]);
    assert_eq!(asked("SELECT * FROM nowhere.|"), [""; 0]);
    assert_eq!(asked("CALL |"), ["ship_order"]);
}

#[test]
fn names_after_a_point_are_the_columns_of_that_relation() {
    let orders = ["id", "customer_id", "total"];
    for marked in [
        "SELECT o.| FROM orders o",
        "SELECT o.| FROM orders AS o",
        "SELECT orders.| FROM orders",
        "SELECT public.orders.| FROM orders",
        "SELECT * FROM orders o WHERE o.|",
        "SELECT * FROM customers c JOIN orders o ON o.|",
        "SELECT * FROM orders o WHERE EXISTS (SELECT 1 FROM customers c WHERE c.id = o.|)",
        "SELECT x.| FROM (SELECT * FROM orders) x",
        "WITH x AS (SELECT * FROM orders) SELECT x.| FROM x",
        "SELECT \"O\".| FROM orders \"O\"",
        "UPDATE orders o SET total = o.|",
        "SELECT orders.|",
        "SELECT count(o.| FROM orders o",
        "SELECT * FROM orders o, LATERAL (SELECT o.|) x",
        "SELECT (SELECT o.|) FROM orders o",
    ] {
        assert_eq!(asked(marked), orders, "{marked:?}");
    }
    assert_eq!(asked("SELECT o.cust| FROM orders o"), ["customer_id"]);
    assert_eq!(asked("SELECT c.| FROM orders o"), [""; 0]);
    assert_eq!(
        asked("SELECT orders.| FROM orders o"),
        [""; 0],
        "its alias hides the name"
    );
    assert_eq!(
        asked("SELECT * FROM orders o, (SELECT o.|) x"),
        [""; 0],
        "it stands beside it"
    );
    assert_eq!(asked("SELECT 1.|"), [""; 0]);
}

#[test]
fn a_query_in_brackets_has_the_columns_it_returns() {
    let cases: &[(&str, &[&str])] = &[
        (
            "SELECT x.| FROM (SELECT id, total AS amount, count(*), sum(total) s, 1 + 1 FROM orders) x",
            &["id", "amount", "count", "s"],
        ),
        (
            "WITH x (a, b) AS (SELECT id, total FROM orders) SELECT x.| FROM x",
            &["a", "b"],
        ),
        (
            "WITH x AS (SELECT o.*, c.name FROM orders o JOIN customers c ON true) SELECT x.| FROM x",
            &["id", "customer_id", "total", "name"],
        ),
        (
            "WITH a AS (SELECT id FROM orders), b AS (SELECT * FROM a) SELECT b.| FROM b",
            &["id"],
        ),
        (
            "WITH x AS (DELETE FROM orders RETURNING id::text, total) SELECT x.| FROM x",
            &["id", "total"],
        ),
        ("SELECT g.| FROM generate_series(1, 3) AS g(n)", &["n"]),
        ("WITH RECURSIVE x AS (SELECT * FROM x) SELECT x.| FROM x", &[]),
    ];
    for (marked, columns) in cases {
        assert_eq!(asked(marked), *columns, "{marked:?}");
    }
}

#[test]
fn an_expression_starts_with_the_columns_in_scope() {
    for marked in [
        "SELECT | FROM orders",
        "SELECT id, | FROM orders",
        "SELECT * FROM orders WHERE |",
        "SELECT * FROM orders WHERE id = 1 AND |",
        "SELECT * FROM orders ORDER BY |",
        "SELECT * FROM orders GROUP BY id, |",
        "SELECT sum(|) FROM orders",
        "SELECT sum(| FROM orders",
        "UPDATE orders SET id = |",
        "DELETE FROM orders WHERE |",
        "SELECT * FROM orders WHERE (id = 1 OR |)",
    ] {
        let found = asked(marked);
        assert_eq!(found[..3], ["id", "customer_id", "total"], "{marked:?}");
        assert!(found.contains(&"order_total".to_owned()), "{marked:?}");
        assert!(found.contains(&"coalesce".to_owned()), "{marked:?}");
        assert!(found.contains(&"CASE".to_owned()), "{marked:?}");
        assert!(!found.contains(&"customers".to_owned()), "{marked:?}");
    }
}

#[test]
fn a_column_two_relations_have_is_qualified_and_says_where_it_is_from() {
    let sql = "SELECT i| FROM orders o JOIN customers c ON c.id = o.customer_id";
    let completion = completed(sql, true, &shop()).expect("columns stand here");
    let shown: Vec<(&str, Option<&str>)> = completion
        .items
        .iter()
        .take(2)
        .map(|item| (item.label.as_str(), item.detail.as_deref()))
        .collect();
    assert_eq!(shown, [("o.id", Some("bigint · o")), ("c.id", Some("bigint · c"))]);
    assert_eq!(asked("SELECT tot| FROM orders o JOIN customers c ON true")[0], "total");
}

#[test]
fn a_join_is_completed_from_the_foreign_keys_between_its_sides() {
    let cases: &[(&str, &str)] = &[
        (
            "SELECT * FROM orders JOIN customers |",
            "ON orders.customer_id = customers.id",
        ),
        ("SELECT * FROM orders o JOIN customers c |", "ON o.customer_id = c.id"),
        ("SELECT * FROM customers c JOIN orders o |", "ON o.customer_id = c.id"),
        ("SELECT * FROM orders o JOIN customers c on|", "on o.customer_id = c.id"),
        ("SELECT * FROM orders o JOIN customers c ON |", "o.customer_id = c.id"),
        (
            "SELECT * FROM customers c JOIN orders o ON o.customer_id = c.id JOIN order_lines l |",
            "ON l.order_id = o.id",
        ),
        (
            "SELECT * FROM orders o JOIN customers c | WHERE o.id = 1",
            "ON o.customer_id = c.id",
        ),
    ];
    for (marked, condition) in cases {
        assert_eq!(
            asked(marked).first().map(String::as_str),
            Some(*condition),
            "{marked:?}"
        );
    }
    let unrelated = asked("SELECT * FROM customers c JOIN order_lines l |");
    assert_eq!(unrelated[0], "ON");
    assert_eq!(asked("SELECT * FROM orders o JOIN customers c USING (|)"), ["id"]);
}

fn conditions(marked: &str) -> Vec<String> {
    let items = completed(marked, true, &shop()).map_or_else(Vec::new, |completion| completion.items);
    let joins = items.into_iter().filter(|item| item.kind == SuggestionKind::Join);
    joins.map(|item| item.insert).collect()
}

#[test]
fn a_join_that_has_its_condition_gets_no_second_one() {
    for marked in [
        "SELECT * FROM orders o JOIN customers c | ON true",
        "SELECT * FROM orders o JOIN customers c | USING (id)",
        "SELECT * FROM orders o JOIN customers c ON | o.customer_id = c.id",
        "SELECT * FROM orders o, customers x JOIN order_lines l |",
    ] {
        assert_eq!(conditions(marked), [""; 0], "{marked:?}");
    }
    assert_eq!(
        conditions("SELECT * FROM orders o JOIN customers c | JOIN order_lines l ON true"),
        ["ON o.customer_id = c.id"]
    );
}

#[test]
fn an_alias_being_typed_is_no_join_condition() {
    for alias in ["ol", "oi", "ord", "li", "us", "wh"] {
        for relation in [
            "FROM orders",
            "FROM customers c JOIN orders",
            "FROM orders o JOIN order_lines",
        ] {
            let marked = format!("SELECT * {relation} {alias}|");
            assert_eq!(conditions(&marked), [""; 0], "{marked:?}");
            let found = completed(&marked, false, &shop()).expect("an alias stands here");
            assert!(found.tentative, "{marked:?}");
        }
    }
    let found = completed("SELECT * FROM ord|", false, &shop()).expect("a table stands here");
    assert!(!found.tentative);
}

#[test]
fn the_columns_a_statement_writes_come_where_it_lists_them() {
    let orders = ["id", "customer_id", "total"];
    for marked in [
        "INSERT INTO orders (|",
        "INSERT INTO orders (id, |) VALUES (1)",
        "INSERT INTO public.orders AS o (id, |)",
        "UPDATE orders SET |",
        "UPDATE orders o SET id = 1, | WHERE id = 1",
        "INSERT INTO orders (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET |",
    ] {
        assert_eq!(asked(marked), orders, "{marked:?}");
    }
}

#[test]
fn keywords_follow_what_stands_before_them() {
    let cases: &[(&str, &str)] = &[
        ("SEL|", "SELECT"),
        ("sel|", "select"),
        ("SELECT * FROM orders WH|", "WHERE"),
        ("SELECT * FROM orders o le|", "left join"),
        ("SELECT * FROM orders ORDER |", "BY"),
        ("SELECT * FROM orders ORDER BY id de|", "desc"),
        ("SELECT id FR| orders", "FROM"),
        ("SELECT * FROM orders WHERE id = 1 GR|", "GROUP BY"),
        ("SELECT * FROM orders WHERE total IS|", "IS NULL"),
        ("DELETE |", "FROM"),
        ("INSERT |", "INTO"),
        ("INSERT INTO orders VAL|", "VALUES"),
        ("UPDATE orders SE|", "SET"),
        ("WITH x AS (|)", "SELECT"),
        ("WITH x AS (SELECT 1) |", "SELECT"),
        ("EXPLAIN |", "SELECT"),
        ("SELECT 1 UNION |", "SELECT"),
        ("SELECT * FROM orders WHERE id IN (sel|)", "select"),
        ("DROP TAB|", "TABLE"),
        ("SELECT 1; sel|", "select"),
        ("SELECT * FROM orders LEFT |", "JOIN"),
    ];
    for (marked, keyword) in cases {
        assert_eq!(asked(marked).first().map(String::as_str), Some(*keyword), "{marked:?}");
    }
}

#[test]
fn nothing_comes_in_strings_comments_numbers_and_new_names() {
    for marked in [
        "SELECT 'ord|",
        "SELECT 'ord|er' FROM orders",
        "SELECT E'\\'ord|",
        "SELECT $$ ord| $$",
        "SELECT 1 -- ord|",
        "SELECT 1 -- ord|\nFROM orders",
        "SELECT /* ord| */ 1",
        "SELECT /* ord|",
        "SELECT 12|",
        "SELECT $1|",
        "SELECT $na|",
        "SELECT :na|",
        "SELECT id AS |",
        "SELECT id::te|",
        "SELECT * FROM orders AS o|",
        "CREATE TABLE o|",
        "CREATE TABLE t (o|",
        "WITH o|",
        "SELECT * FROM orders LIMIT |",
        "COPY orders FROM stdin;\n1\tord|\n\\.\n",
    ] {
        assert_eq!(asked(marked), [""; 0], "{marked:?}");
    }
}

#[test]
fn typing_opens_the_list_only_where_it_helps() {
    assert_eq!(typed("SELECT * FROM o|")[0], "orders");
    assert_eq!(typed("SELECT o.| FROM orders o").len(), 3);
    assert_eq!(typed("SELECT * FROM \"|")[0], "\"customers\"");
    for quiet in [
        "|",
        "SELECT * FROM |",
        "SELECT * FROM orders|",
        "SELECT * FROM ORDERS|",
        "SELECT|",
        "SELECT * FROM orders o|",
        "SELECT id t| FROM orders",
        "SELECT * FROM orders WHERE id = 1 a|",
    ] {
        assert_eq!(typed(quiet), [""; 0], "{quiet:?}");
    }
    let mut cache = shop();
    let ticket = cache.load_objects(Some("unread")).expect("a schema loads once");
    let mixed = object(Some("unread"), "Customer", ObjectKind::Table);
    cache.store_objects(ticket, Some("unread"), Ok(vec![mixed]));
    let found = completed("SELECT * FROM unread.customer|", false, &cache).expect("a table stands here");
    assert_eq!(found.items[0].insert, "\"Customer\"");
    for (marked, first) in [
        ("SELECT * FROM user|", "\"user\""),
        ("SELECT * FROM events|", "audit.events"),
        ("SELECT id| FROM orders o JOIN customers c ON true", "o.id"),
    ] {
        assert_eq!(typed(marked).first().map(String::as_str), Some(first), "{marked:?}");
    }
    assert_eq!(typed("SELECT * FROM orders wh|")[0], "where");
    assert_eq!(
        typed("SELECT * FROM orders o JOIN customers c on|")[0],
        "on o.customer_id = c.id"
    );
}

#[test]
fn accepting_replaces_exactly_the_word_at_the_caret() {
    let cases: &[(&str, &str)] = &[
        ("SELECT * FROM cust|", "SELECT * FROM customers"),
        ("SELECT * FROM cu|st WHERE 1 = 1", "SELECT * FROM customers WHERE 1 = 1"),
        ("SELECT * FROM | c", "SELECT * FROM customers c"),
        ("SELECT * FROM |c", "SELECT * FROM customers c"),
        ("SELECT * FROM |\"c\"", "SELECT * FROM customers \"c\""),
        ("SELECT o.|, 1 FROM orders o", "SELECT o.id, 1 FROM orders o"),
        ("SELECT * FROM \"cu|st\" c", "SELECT * FROM \"customers\" c"),
        ("SELECT * FROM \"cust\"| c", "SELECT * FROM \"customers\" c"),
        (
            "SELECT * FROM \"cu| c WHERE \"x\" = 1",
            "SELECT * FROM \"customers\" c WHERE \"x\" = 1",
        ),
        (
            "SELECT * FROM \"cu|\nWHERE \"x\" = 1",
            "SELECT * FROM \"customers\"\nWHERE \"x\" = 1",
        ),
        ("SELECT * FROM étiq| e", "SELECT * FROM \"Étiquettes\" e"),
        ("SELECT * FROM \"Éti|quettes\" e", "SELECT * FROM \"Étiquettes\" e"),
        (
            "SELECT 'é', grö|ß FROM customers",
            "SELECT 'é', \"Größe\" FROM customers",
        ),
        (
            "SELECT c.\"Gr|\" FROM customers c",
            "SELECT c.\"Größe\" FROM customers c",
        ),
        ("SELECT * FROM use|", "SELECT * FROM \"user\""),
        ("SELECT * FROM even|", "SELECT * FROM audit.events"),
        ("SELECT * FROM audit.even|x", "SELECT * FROM audit.events"),
        (
            "select 1; select * from cust|; select 2",
            "select 1; select * from customers; select 2",
        ),
    ];
    for (marked, expected) in cases {
        assert_eq!(accepted(marked), *expected, "{marked:?}");
    }
}

#[test]
fn a_name_gets_its_schema_unless_the_search_path_finds_it() {
    let mut cache = SchemaCache::default();
    schemas_in_path(&mut cache, &["app", "public", "shared"], &["app", "shared"]);
    let table = |schema, name| object(Some(schema), name, ObjectKind::Table);
    let inserts = |cache: &SchemaCache| -> Vec<String> {
        let found = completed("SELECT * FROM t|", true, cache).expect("a table stands here");
        found.items.into_iter().map(|item| item.insert).collect()
    };
    objects(&mut cache, Some("public"), vec![table("public", "t1")]);
    objects(
        &mut cache,
        Some("shared"),
        vec![table("shared", "t2"), table("shared", "t3")],
    );
    assert_eq!(
        inserts(&cache),
        ["shared.t2", "shared.t3", "public.t1"],
        "what is in app is not known yet"
    );
    objects(&mut cache, Some("app"), vec![table("app", "t3")]);
    assert_eq!(inserts(&cache), ["t3", "t2", "shared.t3", "public.t1"]);
}

#[test]
fn a_script_that_sets_the_search_path_gets_every_name_with_its_schema() {
    for before in [
        "SET search_path = audit;",
        "set local SEARCH_PATH to audit;",
        "SELECT set_config('search_path', 'audit', false);",
    ] {
        assert_eq!(asked(&format!("{before} SELECT * FROM ord|"))[0], "public.orders");
        assert_eq!(asked(&format!("{before} SELECT * FROM public.ord|"))[0], "orders");
        assert_eq!(
            typed(&format!("{before} SELECT * FROM orders|")),
            [""; 0],
            "the name may be the one the script means"
        );
    }
    for other in ["", "search", "_path", "search-path", "é_path", "research_pat"] {
        assert!(!mentions_search_path(other), "{other:?}");
    }
}

#[test]
fn a_finished_name_is_left_alone_while_the_search_path_is_not_all_read() {
    let mut cache = SchemaCache::default();
    schemas_in_path(&mut cache, &["app", "public"], &["app", "public"]);
    let orders = object(Some("public"), "orders", ObjectKind::Table);
    objects(&mut cache, Some("public"), vec![orders]);
    let typed = |cache: &SchemaCache, marked: &str| -> Vec<String> {
        let found = completed(marked, false, cache).expect("a table stands here");
        found.items.into_iter().map(|item| item.insert).collect()
    };
    let finished = ["SELECT * FROM orders|", "SELECT * FROM \"orders\"|"];
    for marked in finished {
        assert_eq!(typed(&cache, marked), [""; 0], "app is not read: {marked:?}");
    }
    assert_eq!(typed(&cache, "SELECT * FROM order|"), ["public.orders"]);
    let ticket = cache.load_objects(Some("app")).expect("a schema loads once");
    cache.store_objects(ticket, Some("app"), Err(DbError::new("permission denied")));
    for marked in finished {
        assert_eq!(typed(&cache, marked), [""; 0], "app cannot be read: {marked:?}");
    }
}

#[test]
fn a_keyword_the_server_takes_as_a_name_is_left_alone_once_it_is_finished() {
    let mut cache = SchemaCache::default();
    schemas(&mut cache, &["public"]);
    let names = ["events", "position", "user"];
    let tables = names.map(|name| object(Some("public"), name, ObjectKind::Table));
    objects(&mut cache, Some("public"), tables.into());
    let columns = ["timestamp", "time", "position", "user"];
    describe(&mut cache, "public", "events", structure(&columns, &[]));
    let typed = |marked: &str| -> Vec<String> {
        let found = completed(marked, false, &cache).expect("a name stands here");
        found.items.into_iter().map(|item| item.insert).collect()
    };
    for finished in [
        "SELECT * FROM events ORDER BY timestamp|",
        "SELECT * FROM events ORDER BY time|",
        "SELECT * FROM events ORDER BY position|",
        "SELECT * FROM position|",
        "SELECT * FROM public.user|",
        "SELECT e.user| FROM events e",
    ] {
        assert_eq!(typed(finished), [""; 0], "{finished:?}");
    }
    assert_eq!(typed("SELECT * FROM events ORDER BY timest|")[0], "\"timestamp\"");
    assert_eq!(typed("SELECT * FROM events ORDER BY user|")[0], "\"user\"");
}

#[test]
fn a_word_is_a_likely_new_name_only_where_one_can_stand() {
    let is_tentative = |marked: &str| {
        let found = completed(marked, false, &shop()).expect("a word stands here");
        assert!(!found.items.is_empty(), "{marked:?}");
        found.tentative
    };
    for marked in [
        "SELECT id fr| FROM orders",
        "SELECT * FROM orders wh|",
        "UPDATE orders se|",
        "DELETE FROM orders RETURNING id un|",
    ] {
        assert!(is_tentative(marked), "{marked:?}");
    }
    for marked in [
        "SELECT * FROM orders WHERE id = 1 an|",
        "SELECT * FROM orders ORDER BY id de|",
        "UPDATE orders SET total = 1 wh|",
        "DROP ta|",
        "SELECT * FROM orders LIMIT 1 of|",
    ] {
        assert!(!is_tentative(marked), "{marked:?}");
    }
}

#[test]
fn a_suggestion_means_the_same_however_it_is_inserted() {
    let mut cache = SchemaCache::default();
    schemas_in_path(&mut cache, &["app", "public"], &["app", "public"]);
    let table = |schema| object(Some(schema), "orders", ObjectKind::Table);
    objects(&mut cache, Some("public"), vec![table("public")]);
    let find = |cache: &SchemaCache| completed("SELECT * FROM ord|", true, cache).expect("a table stands here");
    let before = find(&cache).items;
    objects(&mut cache, Some("app"), Vec::new());
    let after = find(&cache).items;
    assert_eq!([&before[0].insert, &after[0].insert], ["public.orders", "orders"]);
    assert!(before[0].means_the_same(&after[0]));
    let mut both = SchemaCache::default();
    schemas(&mut both, &["app"]);
    objects(&mut both, Some("app"), vec![table("app")]);
    assert!(!before[0].means_the_same(&find(&both).items[0]), "another schema");
}

#[test]
fn columns_are_taken_out_of_the_catalog_once_however_wide_the_query() {
    let names: Vec<String> = (0..1_600).map(|n| format!("c{n:04}")).collect();
    let columns: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut cache = SchemaCache::default();
    schemas(&mut cache, &["public"]);
    objects(
        &mut cache,
        Some("public"),
        vec![object(Some("public"), "wide", ObjectKind::Table)],
    );
    describe(&mut cache, "public", "wide", structure(&columns, &[]));
    let list = names.join(", ");
    let sql = format!("WITH w AS (SELECT {list} FROM wide a JOIN wide b ON true) SELECT 1 FROM w x, w y WHERE ");
    let statement = Statement::read(&sql, 0..sql.len(), sql.len(), Flavor::Postgres).expect("no string is open");
    let scope = Scope::new(&statement, &cache, &Postgres, false);
    let reach = scope.in_reach();
    assert_eq!(reach[0].len(), 2);
    for relation in &reach[0] {
        assert_eq!(scope.columns(relation).len(), 1_600);
    }
    assert_eq!(scope.listed.get(), 1_600);
}

#[test]
fn what_is_missing_is_asked_for_once_and_never_again_after_a_failure() {
    let mut cache = SchemaCache::default();
    let wanted = |cache: &SchemaCache, marked: &str| completed(marked, true, cache).map(|found| found.wanted);
    assert_eq!(
        wanted(&cache, "SELECT * FROM |"),
        Some(vec![]),
        "the schemas come first"
    );
    schemas(&mut cache, &["audit", "public"]);
    let public = Wanted::Objects(Some("public".to_owned()));
    assert_eq!(wanted(&cache, "SELECT * FROM |"), Some(vec![public]));
    let audit = Wanted::Objects(Some("audit".to_owned()));
    assert_eq!(wanted(&cache, "SELECT * FROM audit.|"), Some(vec![audit]));
    assert_eq!(wanted(&cache, "SELECT * FROM typo.|"), Some(vec![]));
    let loading = cache.load_objects(Some("public")).expect("nothing loads it yet");
    assert_eq!(wanted(&cache, "SELECT * FROM |"), Some(vec![]));
    let orders = object(Some("public"), "orders", ObjectKind::Table);
    let table = orders.object.clone();
    cache.store_objects(loading, Some("public"), Ok(vec![orders]));
    let columns = "SELECT | FROM orders";
    assert_eq!(wanted(&cache, "SELECT | FROM ordrs"), Some(vec![]));
    assert_eq!(wanted(&cache, columns), Some(vec![Wanted::Structure(table.clone())]));
    let loading = cache.load_structure(&table).expect("nothing loads it yet");
    assert_eq!(wanted(&cache, columns), Some(vec![]));
    cache.store_structure(loading, &table, Err(DbError::new("permission denied")));
    assert_eq!(wanted(&cache, columns), Some(vec![]), "a failure is not tried again");
}

#[test]
fn a_database_without_schemas_has_its_objects_at_the_top() {
    let mut cache = SchemaCache::default();
    cache.set_has_schemas(false);
    let first = completed("SELECT * FROM |", true, &cache).expect("a relation stands here");
    assert_eq!(first.wanted, [Wanted::Objects(None)]);
    objects(&mut cache, None, vec![object(None, "notes", ObjectKind::Table)]);
    let found = completed("SELECT * FROM |", true, &cache).expect("a relation stands here");
    assert_eq!(found.items.len(), 1);
    assert_eq!(found.items[0].insert, "notes");
}

#[test]
fn hostile_text_ends_and_never_panics() {
    let nested = "WITH x AS (SELECT * FROM (".repeat(40);
    let texts = [
        nested.as_str(),
        "((((|",
        "))))",
        "SELECT . . . FROM ,,, JOIN ON ( ) AS",
        "\"\"\"\"\"é\"é$é$",
        "WITH WITH AS AS (((",
        "a.b.c.d.e.f",
        "INSERT INTO ( ( UPDATE SET SET",
        "FROM (JOIN (USING (USING",
        "WITH a AS (SELECT * FROM a, a, a, a), b AS (SELECT * FROM a, b, b) SELECT * FROM b, b, b, ",
    ];
    let catalog = shop();
    for sql in texts {
        for caret in (0..=sql.len()).filter(|&at| sql.is_char_boundary(at)) {
            for asked in [true, false] {
                if let Some(request) = request(sql, caret, asked, &catalog)
                    && let Some(found) = complete(&request)
                {
                    assert!(
                        found.replace.start <= caret && caret <= found.replace.end,
                        "{sql:?} at {caret}"
                    );
                    assert!(sql.get(found.replace).is_some(), "{sql:?} at {caret}");
                }
            }
        }
    }
}
