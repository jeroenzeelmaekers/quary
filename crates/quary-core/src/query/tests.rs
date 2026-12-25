use super::*;
use crate::dialect::{AnsiDialect, single_quoted};

/// Postgres's spellings, kept here because core cannot depend on the driver crate: `ILIKE`,
/// `E''` strings for backslashes, and casts for `json` and `money`. `quary-pg` tests the real one.
struct PgLike;

impl Dialect for PgLike {
    fn quote_ident(&self, name: &str) -> String {
        AnsiDialect.quote_ident(name)
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        match value {
            Some(text) if text.contains('\\') => {
                format!("E{}", single_quoted(&text.replace('\\', "\\\\")))
            }
            _ => match AnsiDialect.literal(value, class).as_str() {
                "TRUE" => "true".to_owned(),
                "FALSE" => "false".to_owned(),
                other => other.to_owned(),
            },
        }
    }

    fn limit_offset(&self, limit: u64, offset: u64) -> String {
        AnsiDialect.limit_offset(limit, offset)
    }

    fn placeholder(&self, position: usize) -> String {
        format!("${position}")
    }

    fn as_text(&self, expr: &str, class: TypeClass) -> String {
        match class {
            TypeClass::Text => expr.to_owned(),
            _ => format!("CAST({expr} AS text)"),
        }
    }

    fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
        match (class, type_name) {
            (TypeClass::Json, _) => format!("CAST({expr} AS jsonb)"),
            (TypeClass::Number, "money") => format!("CAST({expr} AS numeric)"),
            _ => expr.to_owned(),
        }
    }

    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
        format!("{text} ILIKE {pattern}")
    }
}

const UUID: &str = "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c";

fn columns() -> Vec<QueryColumn> {
    vec![
        QueryColumn::new("id", "int4", TypeClass::Number),
        QueryColumn::new("name", "text", TypeClass::Text),
        QueryColumn::new("active", "bool", TypeClass::Bool),
        QueryColumn::new("born", "date", TypeClass::DateTime),
        QueryColumn::new("doc", "json", TypeClass::Json),
        QueryColumn::new("raw", "bytea", TypeClass::Binary),
        QueryColumn::new("key", "uuid", TypeClass::Uuid),
        QueryColumn::new("mood", "mood", TypeClass::Enum),
        QueryColumn::new("tags", "_text", TypeClass::Array),
        QueryColumn::new("place", "point", TypeClass::Other),
        QueryColumn::new("price", "money", TypeClass::Number),
    ]
}

fn people() -> TableQuery {
    TableQuery::new(ObjectRef::new(Some("public"), "people"), columns())
}

fn small() -> TableQuery {
    TableQuery::new(
        ObjectRef::new(None, "notes"),
        vec![
            QueryColumn::new("id", "int4", TypeClass::Number),
            QueryColumn::new("body", "text", TypeClass::Text),
        ],
    )
}

fn filtered(filters: Vec<Filter>) -> TableQuery {
    TableQuery { filters, ..people() }
}

fn dialects() -> [(&'static str, &'static dyn Dialect); 2] {
    [("ansi", &AnsiDialect), ("pg", &PgLike)]
}

fn condition(query: &TableQuery, dialect: &dyn Dialect) -> Result<String, QueryError> {
    let sql = query.count_sql(dialect)?;
    let marker = "\nWHERE ";
    let at = sql.find(marker).map(|at| at + marker.len()).unwrap_or(sql.len());
    Ok(sql[at..].to_owned())
}

fn one(column: &str, op: FilterOp, value: &str) -> Filter {
    Filter::new(column, op, FilterValue::one(value))
}

/// The SQL with every string replaced by `?` and every quoted name by `@`, which is what is
/// left for the server to read as syntax. Panics when a quote is left open.
fn skeleton(sql: &str) -> String {
    skeleton_where(sql, Backslash::Plain)
}

#[derive(Clone, Copy, PartialEq)]
enum Backslash {
    Plain,
    /// Postgres with `standard_conforming_strings` off reads a backslash in a plain string as
    /// an escape, so none may be written there.
    OnlyInEscapeStrings,
}

fn skeleton_where(sql: &str, backslash: Backslash) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let quote = chars[at];
        if quote != '\'' && quote != '"' {
            out.push(quote);
            at += 1;
            continue;
        }
        let before: Vec<char> = out.chars().rev().take(2).collect();
        let escapes = quote == '\''
            && before.first() == Some(&'E')
            && before.get(1).is_none_or(|c| !c.is_alphanumeric() && *c != '_');
        if escapes {
            out.pop();
        }
        at += 1;
        loop {
            match chars.get(at) {
                None => panic!("a quote is left open in: {sql}"),
                Some('\\') if escapes => at += 2,
                Some('\\') if quote == '\'' && backslash == Backslash::OnlyInEscapeStrings => {
                    panic!("a backslash in a plain string")
                }
                Some(c) if *c == quote && chars.get(at + 1) == Some(&quote) => at += 2,
                Some(c) if *c == quote => break,
                Some(_) => at += 1,
            }
        }
        at += 1;
        out.push(if quote == '\'' { '?' } else { '@' });
    }
    out
}

#[test]
fn the_skeleton_keeps_syntax_and_drops_quoted_text() {
    assert_eq!(skeleton("\"a\" = 'x''y' AND \"b\"\"c\" = 1"), "@ = ? AND @ = 1");
    assert_eq!(skeleton("\"a\" LIKE E'\\\\'' --' ESCAPE '!'"), "@ LIKE ? ESCAPE ?");
    assert_eq!(skeleton("\"a\" = 1 -- x"), "@ = 1 -- x");
}

#[test]
fn every_operator_is_written_in_each_dialect() {
    use FilterOp::*;
    let upper_uuid = UUID.to_uppercase();
    let cases: Vec<(Filter, &str, &str)> = vec![
        (one("id", Equal, "42"), "\"id\" = 42", "\"id\" = 42"),
        (one("id", NotEqual, "1"), "\"id\" <> 1", "\"id\" <> 1"),
        (one("id", Less, "1.5"), "\"id\" < 1.5", "\"id\" < 1.5"),
        (one("id", LessOrEqual, " 10 "), "\"id\" <= 10", "\"id\" <= 10"),
        (one("id", Greater, "-7"), "\"id\" > -7", "\"id\" > -7"),
        (one("id", GreaterOrEqual, "1e3"), "\"id\" >= 1e3", "\"id\" >= 1e3"),
        (one("id", Equal, "nan"), "\"id\" = 'NaN'", "\"id\" = 'NaN'"),
        (
            one("name", Equal, "O'Brien"),
            "\"name\" = 'O''Brien'",
            "\"name\" = 'O''Brien'",
        ),
        (
            one("name", NotEqual, "back\\slash"),
            "\"name\" <> 'back\\slash'",
            "\"name\" <> E'back\\\\slash'",
        ),
        (one("name", Equal, ""), "\"name\" = ''", "\"name\" = ''"),
        (one("name", Equal, "42"), "\"name\" = '42'", "\"name\" = '42'"),
        (one("active", Equal, "yes"), "\"active\" = TRUE", "\"active\" = true"),
        (
            one("active", NotEqual, "F"),
            "\"active\" <> FALSE",
            "\"active\" <> false",
        ),
        (
            one("born", GreaterOrEqual, " 2026-01-02 "),
            "\"born\" >= '2026-01-02'",
            "\"born\" >= '2026-01-02'",
        ),
        (
            one("doc", Equal, "{\"a\": \"it's\"}"),
            "\"doc\" = '{\"a\": \"it''s\"}'",
            "CAST(\"doc\" AS jsonb) = '{\"a\": \"it''s\"}'",
        ),
        (
            one("raw", Equal, "\\x6869"),
            "\"raw\" = '\\x6869'",
            "\"raw\" = E'\\\\x6869'",
        ),
        (
            one("key", Equal, &upper_uuid),
            "\"key\" = '6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c'",
            "\"key\" = '6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c'",
        ),
        (one("mood", Less, "happy"), "\"mood\" < 'happy'", "\"mood\" < 'happy'"),
        (
            one("tags", Equal, "{a,\"b c\"}"),
            "\"tags\" = '{a,\"b c\"}'",
            "\"tags\" = '{a,\"b c\"}'",
        ),
        (
            one("place", Equal, "(1,2)"),
            "\"place\" = '(1,2)'",
            "\"place\" = '(1,2)'",
        ),
        (
            one("price", Greater, "12.50"),
            "\"price\" > 12.50",
            "CAST(\"price\" AS numeric) > 12.50",
        ),
        (one("name", Like, "A%_"), "\"name\" LIKE 'A%_'", "\"name\" LIKE 'A%_'"),
        (
            one("name", NotLike, "50\\%"),
            "\"name\" NOT LIKE '50\\%'",
            "\"name\" NOT LIKE E'50\\\\%'",
        ),
        (
            one("id", Like, "4%"),
            "CAST(\"id\" AS VARCHAR) LIKE '4%'",
            "CAST(\"id\" AS text) LIKE '4%'",
        ),
        (
            one("name", Contains, "50%_off!"),
            "LOWER(\"name\") LIKE LOWER('%50!%!_off!!%') ESCAPE '!'",
            "\"name\" ILIKE '%50!%!_off!!%' ESCAPE '!'",
        ),
        (
            one("name", StartsWith, "a\\b"),
            "LOWER(\"name\") LIKE LOWER('a\\b%') ESCAPE '!'",
            "\"name\" ILIKE E'a\\\\b%' ESCAPE '!'",
        ),
        (
            one("name", EndsWith, "'s"),
            "LOWER(\"name\") LIKE LOWER('%''s') ESCAPE '!'",
            "\"name\" ILIKE '%''s' ESCAPE '!'",
        ),
        (
            one("name", Contains, ""),
            "LOWER(\"name\") LIKE LOWER('%%') ESCAPE '!'",
            "\"name\" ILIKE '%%' ESCAPE '!'",
        ),
        (
            one("key", Contains, "6F1C"),
            "LOWER(CAST(\"key\" AS VARCHAR)) LIKE LOWER('%6F1C%') ESCAPE '!'",
            "CAST(\"key\" AS text) ILIKE '%6F1C%' ESCAPE '!'",
        ),
        (
            one("id", StartsWith, "-4"),
            "LOWER(CAST(\"id\" AS VARCHAR)) LIKE LOWER('-4%') ESCAPE '!'",
            "CAST(\"id\" AS text) ILIKE '-4%' ESCAPE '!'",
        ),
        (
            Filter::new("id", In, FilterValue::many(&["1", "-2", "3"])),
            "\"id\" IN (1, -2, 3)",
            "\"id\" IN (1, -2, 3)",
        ),
        (
            Filter::new("id", In, FilterValue::many(&["-9"])),
            "\"id\" IN (-9)",
            "\"id\" IN (-9)",
        ),
        (
            Filter::new("name", NotIn, FilterValue::many(&["a", "b'c", "NULL"])),
            "\"name\" NOT IN ('a', 'b''c', 'NULL')",
            "\"name\" NOT IN ('a', 'b''c', 'NULL')",
        ),
        (
            Filter::new("doc", In, FilterValue::many(&["1", "2"])),
            "\"doc\" IN ('1', '2')",
            "CAST(\"doc\" AS jsonb) IN ('1', '2')",
        ),
        (
            Filter::new("id", Between, FilterValue::range("-5", "-1")),
            "\"id\" BETWEEN -5 AND -1",
            "\"id\" BETWEEN -5 AND -1",
        ),
        (
            Filter::new("born", Between, FilterValue::range("2026-01-01", "2026-12-31")),
            "\"born\" BETWEEN '2026-01-01' AND '2026-12-31'",
            "\"born\" BETWEEN '2026-01-01' AND '2026-12-31'",
        ),
        (
            Filter::new("doc", IsNull, FilterValue::None),
            "\"doc\" IS NULL",
            "\"doc\" IS NULL",
        ),
        (
            Filter::new("price", IsNotNull, FilterValue::None),
            "\"price\" IS NOT NULL",
            "\"price\" IS NOT NULL",
        ),
    ];
    let covered: Vec<FilterOp> = cases.iter().map(|(filter, _, _)| filter.op).collect();
    for op in FilterOp::ALL {
        assert!(covered.contains(&op), "{op:?} has no case");
    }
    for (filter, ansi, pg) in cases {
        let query = filtered(vec![filter.clone()]);
        assert_eq!(condition(&query, &AnsiDialect).as_deref(), Ok(ansi), "ansi {filter:?}");
        assert_eq!(condition(&query, &PgLike).as_deref(), Ok(pg), "pg {filter:?}");
    }
}

#[test]
fn any_column_contains_searches_every_column_as_text() {
    let query = TableQuery {
        filters: vec![Filter::any_column_contains("50%")],
        ..small()
    };
    assert_eq!(
        condition(&query, &AnsiDialect).as_deref(),
        Ok("(LOWER(CAST(\"id\" AS VARCHAR)) LIKE LOWER('%50!%%') ESCAPE '!' \
            OR LOWER(\"body\") LIKE LOWER('%50!%%') ESCAPE '!')")
    );
    assert_eq!(
        condition(&query, &PgLike).as_deref(),
        Ok("(CAST(\"id\" AS text) ILIKE '%50!%%' ESCAPE '!' OR \"body\" ILIKE '%50!%%' ESCAPE '!')")
    );
    let every_class = filtered(vec![Filter::any_column_contains("x")]);
    let written = condition(&every_class, &PgLike).expect("every class can be searched");
    assert_eq!(written.matches(" ILIKE '%x%' ESCAPE '!'").count(), columns().len());
    assert_eq!(written.matches("CAST(").count(), columns().len() - 1);
}

#[test]
fn any_column_takes_only_contains_and_needs_columns() {
    let wrong_op = Filter {
        column: FilterColumn::Any,
        op: FilterOp::Equal,
        value: FilterValue::one("x"),
    };
    let wrong_value = Filter {
        column: FilterColumn::Any,
        op: FilterOp::Contains,
        value: FilterValue::None,
    };
    let unlisted = TableQuery {
        filters: vec![Filter::any_column_contains("x")],
        ..TableQuery::new(ObjectRef::new(None, "notes"), Vec::new())
    };
    for (_, dialect) in dialects() {
        assert_eq!(
            filtered(vec![wrong_op.clone()]).to_sql(dialect),
            Err(QueryError::AnyColumnNeedsContains(FilterOp::Equal))
        );
        assert!(matches!(
            filtered(vec![wrong_value.clone()]).to_sql(dialect),
            Err(QueryError::WrongValues { .. })
        ));
        assert_eq!(unlisted.to_sql(dialect), Err(QueryError::NoColumnsToSearch));
    }
}

#[test]
fn filters_join_with_and_or_or() {
    let filters = vec![
        one("id", FilterOp::Greater, "1"),
        Filter::new("id", FilterOp::Between, FilterValue::range("2", "9")),
        Filter::any_column_contains("x"),
    ];
    let all = TableQuery {
        filters: filters.clone(),
        ..small()
    };
    let any = TableQuery {
        combine: Combine::Or,
        ..all.clone()
    };
    let searched = "(CAST(\"id\" AS text) ILIKE '%x%' ESCAPE '!' OR \"body\" ILIKE '%x%' ESCAPE '!')";
    assert_eq!(
        condition(&all, &PgLike),
        Ok(format!("\"id\" > 1 AND \"id\" BETWEEN 2 AND 9 AND {searched}"))
    );
    assert_eq!(
        condition(&any, &PgLike),
        Ok(format!("\"id\" > 1 OR \"id\" BETWEEN 2 AND 9 OR {searched}"))
    );
    assert_eq!(TableQuery::new(small().table, Vec::new()).combine, Combine::And);
}

#[test]
fn the_whole_statement_is_select_from_where_order_and_page() {
    let query = TableQuery {
        filters: vec![
            one("id", FilterOp::GreaterOrEqual, "-3"),
            one("body", FilterOp::Contains, "x"),
        ],
        combine: Combine::Or,
        raw_where: Some("  length(body) > 3  ".to_owned()),
        sort: vec![
            Sort::new("body", SortDir::Descending),
            Sort::new("id", SortDir::Ascending),
        ],
        limit: Some(1000),
        offset: 2000,
        ..small()
    };
    assert_eq!(
        query.to_sql(&PgLike).as_deref(),
        Ok("SELECT \"id\", \"body\"\n\
            FROM \"notes\"\n\
            WHERE (\"id\" >= -3 OR \"body\" ILIKE '%x%' ESCAPE '!') AND (\n\
            length(body) > 3\n\
            )\n\
            ORDER BY \"body\" DESC, \"id\" ASC\n\
            LIMIT 1000 OFFSET 2000")
    );
    assert_eq!(
        query.count_sql(&AnsiDialect).as_deref(),
        Ok("SELECT COUNT(*)\n\
            FROM \"notes\"\n\
            WHERE (\"id\" >= -3 OR LOWER(\"body\") LIKE LOWER('%x%') ESCAPE '!') AND (\n\
            length(body) > 3\n\
            )")
    );
}

#[test]
fn a_bare_query_selects_the_listed_columns_or_everything() {
    for (_, dialect) in dialects() {
        assert_eq!(
            small().to_sql(dialect).as_deref(),
            Ok("SELECT \"id\", \"body\"\nFROM \"notes\"")
        );
        assert_eq!(
            small().count_sql(dialect).as_deref(),
            Ok("SELECT COUNT(*)\nFROM \"notes\"")
        );
        let unlisted = TableQuery::new(ObjectRef::new(Some("app"), "notes"), Vec::new());
        assert_eq!(
            unlisted.to_sql(dialect).as_deref(),
            Ok("SELECT *\nFROM \"app\".\"notes\"")
        );
    }
}

#[test]
fn a_skipped_column_is_not_selected_and_still_filters_and_sorts() {
    let query = TableQuery {
        skipped: ["body".to_owned()].into(),
        filters: vec![one("body", FilterOp::Equal, "x")],
        sort: vec![Sort::new("body", SortDir::Ascending)],
        ..small()
    };
    assert_eq!(
        query.to_sql(&AnsiDialect).as_deref(),
        Ok("SELECT \"id\"\nFROM \"notes\"\nWHERE \"body\" = 'x'\nORDER BY \"body\" ASC")
    );
    let any = TableQuery {
        filters: vec![Filter::any_column_contains("x")],
        ..query.clone()
    };
    let everywhere = TableQuery {
        skipped: BTreeSet::new(),
        ..any.clone()
    };
    assert!(any.count_sql(&AnsiDialect).is_ok());
    assert_eq!(any.count_sql(&AnsiDialect), everywhere.count_sql(&AnsiDialect));
}

#[test]
fn a_skipped_key_is_selected_after_the_others_and_never_is_nothing_selected() {
    let id = QueryColumn::new("id", "int4", TypeClass::Number);
    let keyed = TableQuery {
        skipped: ["id".to_owned()].into(),
        identity: Some(RowIdentity::Key(vec![id])),
        ..small()
    };
    assert_eq!(
        keyed.to_sql(&AnsiDialect).as_deref(),
        Ok("SELECT \"body\", \"id\"\nFROM \"notes\"")
    );
    let nothing = TableQuery {
        skipped: ["id".to_owned(), "body".to_owned(), "gone".to_owned()].into(),
        ..small()
    };
    assert_eq!(nothing.to_sql(&AnsiDialect), small().to_sql(&AnsiDialect));
}

#[test]
fn a_page_of_a_table_without_a_key_keeps_its_order_when_a_column_of_it_is_skipped() {
    use super::page::tests::column;
    use super::page::{query_columns, stable_order};

    let structure = crate::schema::TableStructure {
        columns: vec![
            column("sku", TypeClass::Text, true),
            column("at", TypeClass::DateTime, true),
        ],
        ..Default::default()
    };
    let order = stable_order(&structure, ObjectKind::View, &AnsiDialect);
    let page = TableQuery {
        skipped: ["sku".to_owned()].into(),
        sort: order.sort,
        limit: Some(10),
        offset: 10,
        ..TableQuery::new(ObjectRef::new(None, "events"), query_columns(&structure))
    };
    assert_eq!(
        page.to_sql(&AnsiDialect).as_deref(),
        Ok("SELECT \"at\"\nFROM \"events\"\nORDER BY \"sku\" ASC, \"at\" ASC\nLIMIT 10 OFFSET 10")
    );
}

#[test]
fn sorting_lists_each_key_with_its_direction_and_leaves_nulls_to_the_server() {
    let query = TableQuery {
        sort: vec![
            Sort::new("name", SortDir::Ascending),
            Sort::new("doc", SortDir::Descending),
            Sort::new("price", SortDir::Ascending),
        ],
        ..people()
    };
    let ansi = query.to_sql(&AnsiDialect).expect("sortable");
    assert!(
        ansi.ends_with("\nORDER BY \"name\" ASC, \"doc\" DESC, \"price\" ASC"),
        "{ansi}"
    );
    let pg = query.to_sql(&PgLike).expect("sortable");
    assert!(
        pg.ends_with("\nORDER BY \"name\" ASC, CAST(\"doc\" AS jsonb) DESC, CAST(\"price\" AS numeric) ASC"),
        "{pg}"
    );
    assert!(!pg.contains("NULLS"));
    assert!(!query.count_sql(&PgLike).expect("countable").contains("ORDER BY"));
}

#[test]
fn a_query_without_a_sort_has_no_order_by() {
    let query = TableQuery {
        limit: Some(1000),
        ..small()
    };
    assert_eq!(
        query.to_sql(&PgLike).as_deref(),
        Ok("SELECT \"id\", \"body\"\nFROM \"notes\"\nLIMIT 1000")
    );
}

#[test]
fn paging_goes_through_the_dialect_and_an_offset_needs_a_limit() {
    struct FetchFirst;
    impl Dialect for FetchFirst {
        fn quote_ident(&self, name: &str) -> String {
            AnsiDialect.quote_ident(name)
        }
        fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
            AnsiDialect.literal(value, class)
        }
        fn limit_offset(&self, limit: u64, offset: u64) -> String {
            format!("OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY")
        }
        fn placeholder(&self, position: usize) -> String {
            AnsiDialect.placeholder(position)
        }
        fn as_text(&self, expr: &str, class: TypeClass) -> String {
            AnsiDialect.as_text(expr, class)
        }
        fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
            AnsiDialect.comparable(expr, class, type_name)
        }
        fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
            AnsiDialect.like_ignoring_case(text, pattern)
        }
    }
    let page = TableQuery {
        limit: Some(50),
        offset: 100,
        ..small()
    };
    assert!(
        page.to_sql(&FetchFirst)
            .expect("pageable")
            .ends_with("\nOFFSET 100 ROWS FETCH NEXT 50 ROWS ONLY")
    );
    assert!(
        page.to_sql(&AnsiDialect)
            .expect("pageable")
            .ends_with("\nLIMIT 50 OFFSET 100")
    );
    let largest = TableQuery {
        limit: Some(u64::MAX),
        offset: u64::MAX,
        ..small()
    };
    assert!(
        largest
            .to_sql(&AnsiDialect)
            .expect("pageable")
            .ends_with("\nLIMIT 18446744073709551615 OFFSET 18446744073709551615")
    );
    let unbounded = TableQuery { offset: 10, ..small() };
    assert_eq!(unbounded.to_sql(&AnsiDialect), Err(QueryError::OffsetWithoutLimit));
    assert!(unbounded.count_sql(&AnsiDialect).is_ok());
    assert!(!page.count_sql(&AnsiDialect).expect("countable").contains("LIMIT"));
}

#[test]
fn a_negative_literal_never_forms_a_comment() {
    use FilterOp::*;
    let mut filters: Vec<Filter> = [Equal, NotEqual, Less, LessOrEqual, Greater, GreaterOrEqual]
        .into_iter()
        .map(|op| one("id", op, "-7"))
        .collect();
    filters.push(Filter::new("id", In, FilterValue::many(&["-1", "-2", "-3"])));
    filters.push(Filter::new("id", NotIn, FilterValue::many(&["-1"])));
    filters.push(Filter::new("id", Between, FilterValue::range("-9", "-1")));
    filters.push(one("price", Greater, "-0.5"));
    filters.push(one("id", Equal, "-infinity"));
    for (name, dialect) in dialects() {
        for combine in [Combine::And, Combine::Or] {
            let query = TableQuery {
                combine,
                raw_where: Some("id <> - 1".to_owned()),
                limit: Some(10),
                ..filtered(filters.clone())
            };
            for sql in [query.to_sql(dialect), query.count_sql(dialect)] {
                let sql = sql.expect("negative numbers are numbers");
                assert!(!skeleton(&sql).contains("--"), "{name}: {sql}");
                assert!(sql.contains("BETWEEN -9 AND -1"), "{name}: {sql}");
                assert!(sql.contains("= -7"), "{name}: {sql}");
                for (at, _) in sql.match_indices('-') {
                    let before = sql[..at].chars().next_back();
                    assert!(matches!(before, Some(' ' | '(' | '\'')), "{name}: {sql}");
                }
            }
        }
    }
}

const HOSTILE: [&str; 22] = [
    "'",
    "''",
    "\"",
    "\"\"",
    "\\",
    "\\'",
    "\\\\'",
    "'; DROP TABLE x; --",
    "1; DROP TABLE x",
    "x\"; DROP TABLE x; --",
    "' OR '1'='1",
    "\\' OR 1=1 --",
    "*/ OR 1=1 /*",
    "-- comment",
    "%_!%%__!!",
    "$$ ; $$ $tag$ ' $tag$",
    "E'\\''",
    ") OR (1=1",
    "line\nbreak\r\n\ttab",
    "unicode ✓ 日本語 ʼ ＇ ＂ \u{2028} \u{feff} 🙂",
    "\u{1b}[31m bell \u{7} backspace \u{8}",
    "ＳＥＬＥＣＴ ‘smart’ “quotes”",
];

fn text_operators(value: &str) -> Vec<Filter> {
    use FilterOp::*;
    let mut filters: Vec<Filter> = [
        Equal,
        NotEqual,
        Less,
        LessOrEqual,
        Greater,
        GreaterOrEqual,
        Like,
        NotLike,
        Contains,
        StartsWith,
        EndsWith,
    ]
    .into_iter()
    .map(|op| one("name", op, value))
    .collect();
    filters.push(Filter::new("name", In, FilterValue::many(&[value, value])));
    filters.push(Filter::new("name", NotIn, FilterValue::many(&[value, value])));
    filters.push(Filter::new("name", Between, FilterValue::range(value, value)));
    filters.push(Filter::any_column_contains(value));
    for column in ["raw", "mood", "tags", "place", "born", "doc"] {
        filters.push(one(column, Equal, value));
        filters.push(one(column, Contains, value));
    }
    filters
}

#[test]
fn hostile_values_change_nothing_but_the_text_inside_the_quotes() {
    for (name, dialect) in dialects() {
        let backslash = match name {
            "pg" => Backslash::OnlyInEscapeStrings,
            _ => Backslash::Plain,
        };
        let skeleton = |sql: &str| skeleton_where(sql, backslash);
        let benign = TableQuery {
            limit: Some(10),
            sort: vec![Sort::new("id", SortDir::Ascending)],
            ..filtered(text_operators("benign"))
        };
        let expected = skeleton(&benign.to_sql(dialect).expect("benign"));
        let expected_count = skeleton(&benign.count_sql(dialect).expect("benign"));
        let long = "'\\\"%_!; -- ".repeat(10_000);
        for value in HOSTILE.into_iter().chain([long.as_str()]) {
            let query = TableQuery {
                filters: text_operators(value),
                ..benign.clone()
            };
            let sql = query.to_sql(dialect).expect("text columns take any text");
            assert!(skeleton(&sql) == expected, "{name}: {value:?} changed the statement");
            let count = query.count_sql(dialect).expect("text columns take any text");
            assert!(
                skeleton(&count) == expected_count,
                "{name}: {value:?} changed the count"
            );
        }
        for forbidden in ["--", "/*", ";", "'", "\"", "\\"] {
            assert!(!expected.contains(forbidden), "{name}: {forbidden} in {expected}");
        }
    }
}

#[test]
fn hostile_names_stay_inside_their_quotes() {
    for (name, dialect) in dialects() {
        let named = |schema: &str, table: &str, column: &str| TableQuery {
            filters: vec![
                one(column, FilterOp::Equal, "x"),
                one(column, FilterOp::Contains, "x"),
                Filter::new(column, FilterOp::IsNull, FilterValue::None),
                Filter::any_column_contains("x"),
            ],
            sort: vec![Sort::new(column, SortDir::Descending)],
            limit: Some(5),
            ..TableQuery::new(
                ObjectRef::new(Some(schema), table),
                vec![
                    QueryColumn::new(column, "text", TypeClass::Text),
                    QueryColumn::new("other", "int4", TypeClass::Number),
                ],
            )
        };
        let expected = skeleton(&named("s", "t", "c").to_sql(dialect).expect("benign"));
        let long = "\"; -- ".repeat(10_000);
        for hostile in HOSTILE.into_iter().chain([long.as_str()]) {
            let query = named(hostile, hostile, hostile);
            let sql = query.to_sql(dialect).expect("any name without NUL can be quoted");
            assert!(skeleton(&sql) == expected, "{name}: {hostile:?} changed the statement");
            assert!(sql.contains(&dialect.quote_ident(hostile)));
        }
        assert_eq!(
            named("a.b", "c\".\"d", "e")
                .to_sql(dialect)
                .expect("quotable")
                .lines()
                .nth(1),
            Some("FROM \"a.b\".\"c\"\".\"\"d\"")
        );
    }
}

#[test]
fn names_that_are_empty_or_hold_a_nul_are_refused() {
    let column = |name: &str| vec![QueryColumn::new(name, "text", TypeClass::Text)];
    for (_, dialect) in dialects() {
        for bad in ["", "a\0b", "\0"] {
            let invalid = Err(QueryError::InvalidName(bad.to_owned()));
            let table = TableQuery::new(ObjectRef::new(None, bad), column("a"));
            assert_eq!(table.to_sql(dialect), invalid);
            assert_eq!(table.count_sql(dialect), invalid);
            let schema = TableQuery::new(ObjectRef::new(Some(bad), "t"), column("a"));
            assert_eq!(schema.to_sql(dialect), invalid);
            let selected = TableQuery::new(ObjectRef::new(None, "t"), column(bad));
            assert_eq!(selected.to_sql(dialect), invalid);
            let filtered = TableQuery {
                filters: vec![one(bad, FilterOp::Equal, "x")],
                ..selected.clone()
            };
            assert_eq!(filtered.count_sql(dialect), invalid);
            let searched = TableQuery {
                filters: vec![Filter::any_column_contains("x")],
                ..selected.clone()
            };
            assert_eq!(searched.count_sql(dialect), invalid);
        }
    }
}

#[test]
fn a_column_the_query_does_not_list_is_refused() {
    for (_, dialect) in dialects() {
        let unknown = Err(QueryError::UnknownColumn("nope".to_owned()));
        assert_eq!(
            filtered(vec![one("nope", FilterOp::Equal, "1")]).to_sql(dialect),
            unknown
        );
        let sorted = TableQuery {
            sort: vec![Sort::new("nope", SortDir::Ascending)],
            ..people()
        };
        assert_eq!(sorted.to_sql(dialect), unknown);
        assert_eq!(
            filtered(vec![one("ID", FilterOp::Equal, "1")]).to_sql(dialect),
            Err(QueryError::UnknownColumn("ID".to_owned()))
        );
    }
}

#[test]
fn a_value_the_column_cannot_hold_is_an_error_for_every_comparison() {
    use FilterOp::*;
    let refused = [
        ("id", "abc"),
        ("id", ""),
        ("id", "1; DROP TABLE x"),
        ("id", "1 OR 1=1"),
        ("id", "1--"),
        ("id", "NULL"),
        ("price", "$1,000.00"),
        ("active", "maybe"),
        ("active", "true; SELECT 1"),
        ("key", "6f1c2f0e"),
        ("key", "not-a-uuid"),
        ("key", "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c' OR '1'='1"),
        ("born", " "),
        ("doc", ""),
    ];
    for (_, dialect) in dialects() {
        for (column, value) in refused {
            let class = columns().iter().find(|c| c.name == column).map(|c| c.class);
            let invalid = Err(QueryError::InvalidValue {
                column: column.to_owned(),
                class: class.unwrap_or_default(),
                value: value.to_owned(),
            });
            for op in [Equal, NotEqual, Less, LessOrEqual, Greater, GreaterOrEqual] {
                let query = filtered(vec![one(column, op, value)]);
                assert_eq!(query.to_sql(dialect), invalid, "{column} {op:?} {value:?}");
                assert_eq!(query.count_sql(dialect), invalid);
            }
            for list_op in [In, NotIn] {
                let listed = Filter::new(column, list_op, FilterValue::Many(vec![value.to_owned()]));
                assert_eq!(filtered(vec![listed]).to_sql(dialect), invalid);
            }
            let good = match column {
                "id" | "price" => "1",
                "active" => "true",
                "key" => UUID,
                "born" => "2026-01-02",
                _ => "{}",
            };
            let low = Filter::new(column, Between, FilterValue::range(value, good));
            let high = Filter::new(column, Between, FilterValue::range(good, value));
            assert_eq!(filtered(vec![low]).to_sql(dialect), invalid);
            assert_eq!(filtered(vec![high]).to_sql(dialect), invalid);
            let mixed = Filter::new(column, In, FilterValue::many(&[good, value]));
            assert_eq!(filtered(vec![mixed]).to_sql(dialect), invalid);
        }
    }
}

#[test]
fn a_pattern_on_a_typed_column_is_text_and_takes_anything() {
    for (_, dialect) in dialects() {
        for column in ["id", "active", "key", "born", "doc"] {
            for op in [
                FilterOp::Like,
                FilterOp::NotLike,
                FilterOp::Contains,
                FilterOp::StartsWith,
                FilterOp::EndsWith,
            ] {
                let query = filtered(vec![one(column, op, "abc' --")]);
                let sql = query.count_sql(dialect).expect("a pattern is text");
                assert!(sql.contains("abc'' --"), "{sql}");
                assert!(sql.contains("CAST("), "{sql}");
            }
        }
    }
}

#[test]
fn a_nul_in_a_value_is_refused_whatever_the_operator() {
    let nul = "a\0b";
    for (_, dialect) in dialects() {
        for filter in text_operators(nul) {
            let column = match &filter.column {
                FilterColumn::Named(name) => name.clone(),
                FilterColumn::Any => "id".to_owned(),
            };
            assert_eq!(
                filtered(vec![filter.clone()]).to_sql(dialect),
                Err(QueryError::NulInValue { column }),
                "{filter:?}"
            );
        }
        assert_eq!(
            filtered(vec![one("id", FilterOp::Equal, "1\0")]).to_sql(dialect),
            Err(QueryError::NulInValue {
                column: "id".to_owned()
            })
        );
    }
}

#[test]
fn an_operator_given_the_wrong_values_is_refused() {
    let shapes = [
        FilterValue::None,
        FilterValue::one("1"),
        FilterValue::many(&["1"]),
        FilterValue::range("1", "2"),
    ];
    for (_, dialect) in dialects() {
        for op in FilterOp::ALL {
            for (shape, value) in [Operands::None, Operands::One, Operands::Many, Operands::Range]
                .into_iter()
                .zip(shapes.clone())
            {
                let result = filtered(vec![Filter::new("id", op, value)]).count_sql(dialect);
                if shape == op.operands() {
                    assert!(result.is_ok(), "{op:?} {shape:?}: {result:?}");
                } else {
                    assert_eq!(
                        result,
                        Err(QueryError::WrongValues {
                            column: "id".to_owned(),
                            op
                        }),
                        "{op:?} {shape:?}"
                    );
                }
            }
        }
        for op in [FilterOp::In, FilterOp::NotIn] {
            assert_eq!(
                filtered(vec![Filter::new("id", op, FilterValue::Many(Vec::new()))]).to_sql(dialect),
                Err(QueryError::EmptyList {
                    column: "id".to_owned()
                })
            );
        }
    }
}

#[test]
fn a_raw_predicate_is_parenthesised_on_lines_of_its_own() {
    let raw = |text: &str| TableQuery {
        raw_where: Some(text.to_owned()),
        sort: vec![Sort::new("id", SortDir::Ascending)],
        limit: Some(10),
        ..small()
    };
    for (_, dialect) in dialects() {
        assert_eq!(
            raw("id > 5 OR body = 'x'").to_sql(dialect).as_deref(),
            Ok(
                "SELECT \"id\", \"body\"\nFROM \"notes\"\nWHERE (\nid > 5 OR body = 'x'\n)\nORDER BY \"id\" ASC\nLIMIT 10"
            )
        );
        assert_eq!(
            raw("id > 5").count_sql(dialect).as_deref(),
            Ok("SELECT COUNT(*)\nFROM \"notes\"\nWHERE (\nid > 5\n)")
        );
        let hashed = raw("id > 5 # (x)").to_sql(dialect).expect("one line with a hash");
        assert!(hashed.contains("# (x)\n)\nORDER BY \"id\" ASC\nLIMIT 10"), "{hashed}");
        for blank in ["", "   ", "\n\t"] {
            assert_eq!(
                raw(blank).to_sql(dialect).as_deref(),
                Ok("SELECT \"id\", \"body\"\nFROM \"notes\"\nORDER BY \"id\" ASC\nLIMIT 10")
            );
        }
    }
}

#[test]
fn a_raw_predicate_that_could_reshape_the_query_is_refused_before_any_sql_is_written() {
    use RawWhereError::*;
    let cases = [
        ("1=1 --", Comment),
        ("1=1 -- AND hidden", Comment),
        ("1=1 /*", Comment),
        ("1=1) OR (1=1", UnbalancedBracket),
        ("1=1) --", UnbalancedBracket),
        ("(1=1", UnbalancedBracket),
        ("1=1; DELETE FROM notes", Semicolon),
        ("body = 'open", UnterminatedQuote),
        ("body = '\\' ) OR ( body = '\\'", BackslashBeforeQuote),
        ("body = $$ ) OR ( $$", DollarQuote),
        ("1=1 # (\n) OR (1=1", HashBeforeLineBreak),
        ("id = 1\0", Nul),
    ];
    for (_, dialect) in dialects() {
        for (text, why) in cases {
            let query = TableQuery {
                filters: vec![one("id", FilterOp::Greater, "0")],
                raw_where: Some(text.to_owned()),
                limit: Some(10),
                ..small()
            };
            assert_eq!(query.to_sql(dialect), Err(QueryError::RawWhere(why)), "{text}");
            assert_eq!(query.count_sql(dialect), Err(QueryError::RawWhere(why)), "{text}");
        }
    }
}

#[test]
fn an_accepted_raw_predicate_leaves_the_rest_of_the_statement_as_it_was() {
    let accepted = [
        "id > 5",
        "body = '-- not a comment' OR body = ') OR (' OR body = ';'",
        "\"body\" LIKE '%/*%' AND (id IN (1, 2) OR id IS NULL)",
        "body = 'it''s' AND id = (SELECT max(id) FROM notes)",
        "body #>> '{a}' = ')'",
    ];
    for (name, dialect) in dialects() {
        for text in accepted {
            let query = TableQuery {
                filters: vec![one("id", FilterOp::Greater, "0")],
                raw_where: Some(text.to_owned()),
                sort: vec![Sort::new("id", SortDir::Ascending)],
                limit: Some(10),
                ..small()
            };
            let sql = query.to_sql(dialect).expect("accepted");
            let shape = skeleton(&sql);
            let (head, tail) = shape.split_once("\n)\n").expect("the predicate ends on its own line");
            assert!(
                head.starts_with("SELECT @, @\nFROM @\nWHERE (@ > 0) AND (\n"),
                "{name}: {sql}"
            );
            assert_eq!(tail, "ORDER BY @ ASC\nLIMIT 10", "{name}: {sql}");
            let inside = head.split_once("AND (\n").map(|(_, inside)| inside).unwrap_or_default();
            let mut depth = 0i32;
            for c in inside.chars() {
                depth += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                assert!(depth >= 0, "{name}: {sql}");
            }
            assert_eq!(depth, 0, "{name}: {sql}");
        }
    }
}

#[test]
fn a_domain_compares_as_the_type_it_is_over() {
    let price = QueryColumn {
        base: "money".to_owned(),
        ..QueryColumn::new("price", "amount", TypeClass::Number)
    };
    let query = TableQuery {
        filters: vec![Filter::new("price", FilterOp::Less, FilterValue::one("5"))],
        sort: vec![Sort::new("price", SortDir::Ascending)],
        ..TableQuery::new(ObjectRef::new(None, "t"), vec![price])
    };
    assert_eq!(
        query.to_sql(&PgLike).as_deref(),
        Ok("SELECT \"price\"\nFROM \"t\"\nWHERE CAST(\"price\" AS numeric) < 5\n\
             ORDER BY CAST(\"price\" AS numeric) ASC")
    );
}

#[test]
fn a_type_without_equality_is_compared_by_its_text_and_offers_no_order() {
    let path = QueryColumn {
        has_equality: false,
        ..QueryColumn::new("path", "jsonpath", TypeClass::Other)
    };
    let offered = path.operators(&PgLike);
    assert!(offered.contains(&FilterOp::Equal) && !offered.contains(&FilterOp::In));
    let query = TableQuery {
        filters: vec![Filter::excluding("path", Some("$"))],
        ..TableQuery::new(ObjectRef::new(None, "t"), vec![path])
    };
    let sql = query.to_sql(&PgLike).unwrap_or_default();
    assert!(
        sql.ends_with("(\"path\" IS NOT NULL AND NOT (\"path\" = '$'))"),
        "{sql}"
    );
}

#[test]
fn narrowing_keeps_every_condition_between_brackets() {
    let id = |value: &str| Filter::holding("id", Some(value));
    let query = |filters: Vec<Filter>, combine, raw: Option<&str>| TableQuery {
        filters,
        combine,
        raw_where: raw.map(str::to_owned),
        ..TableQuery::new(ObjectRef::new(None, "t"), columns())
    };
    let narrowed = |query: TableQuery| query.narrowed(&id("3"), &PgLike);
    for (query, expected) in [
        (query(Vec::new(), Combine::And, None), "\"id\" = 3"),
        (
            query(vec![id("1"), id("2")], Combine::Or, None),
            "(\"id\" = 1 OR \"id\" = 2) AND \"id\" = 3",
        ),
        (
            query(Vec::new(), Combine::And, Some(" a OR b ")),
            "(a OR b) AND \"id\" = 3",
        ),
        (
            query(vec![id("1"), id("2")], Combine::Or, Some("a OR b")),
            "((\"id\" = 1 OR \"id\" = 2) AND (a OR b)) AND \"id\" = 3",
        ),
    ] {
        assert_eq!(narrowed(query).as_deref(), Ok(expected));
    }
    let leaves_its_place = query(Vec::new(), Combine::And, Some("a) OR (b"));
    assert!(matches!(narrowed(leaves_its_place), Err(QueryError::RawWhere(_))));
}
