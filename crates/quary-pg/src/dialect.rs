//! How Postgres spells SQL.

mod family;

use quary_core::alter::{Step, Unsupported, Written};
use quary_core::dialect::{self, Dialect, LocatorColumn, NameLimit, RowLocator, RowLock};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::TableStructure;
use quary_core::split::Flavor;
use quary_core::type_class::TypeClass;

use crate::ddl;
use crate::server::SHORT_WAIT;

pub use family::{CockroachDialect, PlacelessDialect, RedshiftDialect};

pub struct PgDialect;

/// `ctid` is a row's place in its table's file and `tableoid` the table, which tells apart the
/// partitions and inheriting tables a query on their parent reads.
///
/// Neither is enough to find a row again, since the place can go to another row in two ways.
/// `VACUUM` frees the place of a deleted row for a later one, which a later transaction wrote, so
/// its `xmin` differs. `VACUUM FULL` and `CLUSTER` move rows and keep their `xmin`, but write them to
/// a new file, so the table's file node differs. An `ALTER TABLE` that rewrites the table changes
/// both.
const LOCATOR: RowLocator = RowLocator {
    place: &["tableoid", "ctid"],
    columns: &[
        LocatorColumn::system("tableoid"),
        LocatorColumn::system("ctid"),
        LocatorColumn::system("xmin"),
        LocatorColumn {
            name: "quary_filenode",
            sql: "pg_catalog.pg_relation_filenode(tableoid)",
        },
    ],
    stays: false,
};

/// The types whose input function refuses every text.
const PRINTED_ONLY: &[&str] = &[
    "anyarray",
    "gtsvector",
    "pg_brin_bloom_summary",
    "pg_brin_minmax_multi_summary",
    "pg_dependencies",
    "pg_mcv_list",
    "pg_ndistinct",
    "pg_node_tree",
];

/// The types of [`TypeClass::Other`] whose input function refuses empty text, without what is in
/// parentheses.
const NEVER_EMPTY: &[&str] = &[
    "aclitem",
    "bit",
    "box",
    "cid",
    "cidr",
    "circle",
    "datemultirange",
    "daterange",
    "inet",
    "int4multirange",
    "int4range",
    "int8multirange",
    "int8range",
    "jsonpath",
    "line",
    "lseg",
    "macaddr",
    "macaddr8",
    "nummultirange",
    "numrange",
    "path",
    "pg_lsn",
    "pg_snapshot",
    "point",
    "polygon",
    "regclass",
    "regcollation",
    "regconfig",
    "regdictionary",
    "regnamespace",
    "regoper",
    "regoperator",
    "regproc",
    "regprocedure",
    "regrole",
    "regtype",
    "tid",
    "tsmultirange",
    "tsrange",
    "tstzmultirange",
    "tstzrange",
    "txid_snapshot",
    "xid",
    "xid8",
];

const EQUALS: &str = "OPERATOR(pg_catalog.=)";

impl Dialect for PgDialect {
    fn flavor(&self) -> Flavor {
        Flavor::Postgres
    }

    fn quote_ident(&self, name: &str) -> String {
        dialect::double_quoted(name)
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        let Some(value) = value else {
            return "NULL".to_owned();
        };
        match class {
            TypeClass::Number if dialect::is_plain_number(value) => value.to_owned(),
            TypeClass::Bool => match dialect::bool_value(value) {
                Some(true) => "true".to_owned(),
                Some(false) => "false".to_owned(),
                None => string(value),
            },
            _ => string(value),
        }
    }

    /// A number is quoted, so the server reads it as the column's own type: it would round a bare
    /// `1.5` to fit an `integer` column, and a bare `-0` loses its sign.
    fn stored(&self, value: &str, class: TypeClass) -> String {
        match class {
            TypeClass::Number => string(value),
            _ => self.literal(Some(value), class),
        }
    }

    fn limit_offset(&self, limit: u64, offset: u64) -> String {
        dialect::limit_then_offset(limit, offset)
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

    /// `json` has no comparison operators and `money` none against a number, so they are
    /// compared as `jsonb` and `numeric`.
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

    /// Every value is quoted, so the server reads it as the column's own type: a bare `0.1` is a
    /// `numeric`, which no `real` equals. For a composite or a `regclass` it would pick another type,
    /// so a value of an uncommon type is cast.
    ///
    /// The operator is named with its schema, or one a user defined for a closer match, such as
    /// `varchar`, would be taken. An uncommon type can come from an extension, along with its operator.
    fn holds(&self, expr: &str, value: &str, class: TypeClass, type_name: &str) -> String {
        let literal = match class {
            TypeClass::Other if !type_name.is_empty() => {
                return format!("{expr} = CAST({} AS {type_name})", string(value));
            }
            TypeClass::Number => string(value),
            _ => self.literal(Some(value), class),
        };
        format!("{expr} {EQUALS} {literal}")
    }

    /// Compares the text `format` prints, which is what the server sent, so it needs no equality
    /// operator (`json`, `xml` and `point` have none, and `box` compares areas) and tells `1.0` from
    /// `1.00`. `format` prints `NULL` as empty text, and `IS NULL` is true for a composite value
    /// whose fields are all `NULL`.
    fn unchanged(&self, expr: &str, value: Option<&str>, _class: TypeClass, _type_name: &str) -> String {
        match value {
            None => format!("{expr} IS NOT DISTINCT FROM NULL"),
            Some("") => format!("({expr} IS DISTINCT FROM NULL AND {})", prints(expr, "")),
            Some(value) => prints(expr, value),
        }
    }

    fn reads_back(&self, type_name: &str) -> bool {
        let name = type_name.strip_prefix("pg_catalog.").unwrap_or(type_name);
        !PRINTED_ONLY.contains(&name)
    }

    fn takes_empty_text(&self, type_name: &str, class: TypeClass) -> bool {
        let name = type_name.strip_prefix("pg_catalog.").unwrap_or(type_name);
        let name = name.split_once('(').map_or(name, |(name, _)| name);
        match class {
            TypeClass::Text | TypeClass::Binary => true,
            TypeClass::Other => !NEVER_EMPTY.contains(&name),
            _ => false,
        }
    }

    fn row_lock(&self) -> Option<RowLock> {
        Some(RowLock {
            clause: "FOR UPDATE",
            limit_wait: "SET LOCAL lock_timeout = '2s'",
            timed_out: "55P03",
            denied: "42501",
        })
    }

    /// Views have no place for a row, and a foreign table's are the remote server's to give.
    fn row_locator(&self, kind: ObjectKind) -> Option<RowLocator> {
        match kind {
            ObjectKind::Table | ObjectKind::PartitionedTable | ObjectKind::MaterializedView => Some(LOCATOR),
            _ => None,
        }
    }

    fn alter(&self, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
        ddl::alter(self, table, step)
    }

    /// Every other change to the structure needs a lock this one keeps out, and readers and writers
    /// need none of those. Partitions are left alone, but tables that inherit from it are held too:
    /// someone could give one of them a child, which would lose a dropped column unseen.
    fn hold_structure(&self, table: &ObjectRef, read: &TableStructure) -> Option<String> {
        let only = if read.has_inheriting_tables { "" } else { "ONLY " };
        Some(format!(
            "LOCK TABLE {only}{} IN SHARE UPDATE EXCLUSIVE MODE",
            self.qualified(table)
        ))
    }

    fn limit_lock_wait(&self) -> Option<&'static str> {
        Some(SHORT_WAIT)
    }

    fn locks_linked_tables(&self) -> bool {
        true
    }

    fn longest_name(&self) -> Option<NameLimit> {
        Some(NameLimit::Bytes(63))
    }
}

/// That `expr` prints as `value`, byte for byte whatever the column's collation.
fn prints(expr: &str, value: &str) -> String {
    format!(
        "pg_catalog.format('%s', {expr}) COLLATE pg_catalog.\"C\" {EQUALS} {}",
        string(value)
    )
}

/// A string constant that reads the same whatever `standard_conforming_strings` is set to: one
/// holding a backslash is written in the escape form with its backslashes doubled.
fn string(value: &str) -> String {
    if value.contains('\\') {
        format!("E'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
    } else {
        dialect::single_quoted(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_and_materialized_views_end_their_order_with_the_row_s_place() {
        for kind in [
            ObjectKind::Table,
            ObjectKind::PartitionedTable,
            ObjectKind::MaterializedView,
        ] {
            assert_eq!(PgDialect.row_locator(kind), Some(LOCATOR));
        }
        for kind in [ObjectKind::View, ObjectKind::ForeignTable] {
            assert_eq!(PgDialect.row_locator(kind), None);
        }
        let query = quary_core::query::TableQuery {
            tiebreak: Some(ObjectKind::Table),
            limit: Some(10),
            ..quary_core::query::TableQuery::new(ObjectRef::new(Some("public"), "t"), Vec::new())
        };
        assert_eq!(
            query.to_sql(&PgDialect).ok().as_deref(),
            Some("SELECT *\nFROM \"public\".\"t\"\nORDER BY tableoid, ctid\nLIMIT 10")
        );
        let view = quary_core::query::TableQuery {
            tiebreak: Some(ObjectKind::View),
            ..query
        };
        assert_eq!(
            view.to_sql(&PgDialect).ok().as_deref(),
            Some("SELECT *\nFROM \"public\".\"t\"\nLIMIT 10")
        );
    }

    #[test]
    fn scripts_are_split_the_postgres_way() {
        let script = "select $$a;b$$; select 2";
        assert_eq!(quary_core::split::split(script, PgDialect.flavor()).len(), 2);
        assert_eq!(quary_core::split::split(script, dialect::AnsiDialect.flavor()).len(), 3);
    }

    #[test]
    fn identifiers_are_quoted_with_embedded_quotes_doubled() {
        assert_eq!(PgDialect.quote_ident("orders"), "\"orders\"");
        assert_eq!(PgDialect.quote_ident("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(PgDialect.quote_ident("select"), "\"select\"");
        assert_eq!(PgDialect.quote_ident("back\\slash"), "\"back\\slash\"");
    }

    #[test]
    fn a_hostile_identifier_cannot_leave_its_quotes() {
        assert_eq!(
            PgDialect.quote_ident("t\"; DROP TABLE users; --"),
            "\"t\"\"; DROP TABLE users; --\""
        );
        assert_eq!(PgDialect.quote_ident("\"\""), "\"\"\"\"\"\"");
        assert_eq!(PgDialect.quote_ident("line\nbreak"), "\"line\nbreak\"");
    }

    #[test]
    fn selecting_a_table_quotes_its_schema_and_name() {
        let lines = ObjectRef::new(Some("public"), "Order Lines");
        assert_eq!(PgDialect.select_all(&lines), "SELECT * FROM \"public\".\"Order Lines\"");
        let hostile = ObjectRef::new(Some("a.b"), "c\".\"d");
        assert_eq!(PgDialect.qualified(&hostile), "\"a.b\".\"c\"\".\"\"d\"");
    }

    #[test]
    fn null_numbers_and_booleans_are_written_bare() {
        assert_eq!(PgDialect.literal(None, TypeClass::Uuid), "NULL");
        assert_eq!(PgDialect.literal(Some("-12.50"), TypeClass::Number), "-12.50");
        assert_eq!(PgDialect.literal(Some("1e-7"), TypeClass::Number), "1e-7");
        assert_eq!(PgDialect.literal(Some("t"), TypeClass::Bool), "true");
        assert_eq!(PgDialect.literal(Some("f"), TypeClass::Bool), "false");
    }

    #[test]
    fn numbers_and_booleans_that_are_not_plain_are_quoted() {
        assert_eq!(PgDialect.literal(Some("NaN"), TypeClass::Number), "'NaN'");
        assert_eq!(PgDialect.literal(Some("$1,000.00"), TypeClass::Number), "'$1,000.00'");
        assert_eq!(
            PgDialect.literal(Some("1; DROP TABLE users"), TypeClass::Number),
            "'1; DROP TABLE users'"
        );
        assert_eq!(PgDialect.literal(Some("1 --"), TypeClass::Number), "'1 --'");
        assert_eq!(
            PgDialect.literal(Some("true; SELECT 1"), TypeClass::Bool),
            "'true; SELECT 1'"
        );
    }

    #[test]
    fn a_stored_number_is_quoted_so_its_column_reads_it() {
        assert_eq!(PgDialect.stored("1.5", TypeClass::Number), "'1.5'");
        assert_eq!(PgDialect.stored("-0", TypeClass::Number), "'-0'");
        assert_eq!(PgDialect.stored("t", TypeClass::Bool), "true");
        assert_eq!(PgDialect.stored("", TypeClass::Text), "''");
    }

    #[test]
    fn every_other_class_is_a_quoted_string() {
        assert_eq!(PgDialect.literal(Some("O'Brien"), TypeClass::Text), "'O''Brien'");
        assert_eq!(PgDialect.literal(Some("42"), TypeClass::Text), "'42'");
        assert_eq!(
            PgDialect.literal(Some("2026-01-02 03:04:05+01"), TypeClass::DateTime),
            "'2026-01-02 03:04:05+01'"
        );
        assert_eq!(
            PgDialect.literal(Some("{\"a\": \"it's\"}"), TypeClass::Json),
            "'{\"a\": \"it''s\"}'"
        );
        assert_eq!(
            PgDialect.literal(Some("{a,\"b c\"}"), TypeClass::Array),
            "'{a,\"b c\"}'"
        );
        assert_eq!(
            PgDialect.literal(Some("6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c"), TypeClass::Uuid),
            "'6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c'"
        );
        assert_eq!(PgDialect.literal(Some("happy"), TypeClass::Enum), "'happy'");
        assert_eq!(PgDialect.literal(Some(""), TypeClass::Other), "''");
    }

    #[test]
    fn hostile_text_stays_inside_its_quotes() {
        assert_eq!(
            PgDialect.literal(Some("'; DROP TABLE users; --"), TypeClass::Text),
            "'''; DROP TABLE users; --'"
        );
        assert_eq!(
            PgDialect.literal(Some("$$; SELECT 1; $$"), TypeClass::Text),
            "'$$; SELECT 1; $$'"
        );
        assert_eq!(PgDialect.literal(Some("a\nb"), TypeClass::Text), "'a\nb'");
    }

    #[test]
    fn backslashes_cannot_escape_the_closing_quote() {
        assert_eq!(PgDialect.literal(Some("\\"), TypeClass::Text), "E'\\\\'");
        assert_eq!(
            PgDialect.literal(Some("\\'; DROP TABLE users; --"), TypeClass::Text),
            "E'\\\\''; DROP TABLE users; --'"
        );
        assert_eq!(
            PgDialect.literal(Some("C:\\temp\\new"), TypeClass::Text),
            "E'C:\\\\temp\\\\new'"
        );
        assert_eq!(PgDialect.literal(Some("\\x6869"), TypeClass::Binary), "E'\\\\x6869'");
    }

    #[test]
    fn paging_and_parameters_use_the_postgres_forms() {
        assert_eq!(PgDialect.limit_offset(1000, 0), "LIMIT 1000");
        assert_eq!(PgDialect.limit_offset(1000, 3000), "LIMIT 1000 OFFSET 3000");
        assert_eq!(PgDialect.placeholder(1), "$1");
        assert_eq!(PgDialect.placeholder(12), "$12");
    }

    #[test]
    fn only_columns_that_are_not_text_are_cast_to_match_a_pattern() {
        assert_eq!(PgDialect.as_text("\"name\"", TypeClass::Text), "\"name\"");
        assert_eq!(PgDialect.as_text("\"key\"", TypeClass::Uuid), "CAST(\"key\" AS text)");
        assert_eq!(
            PgDialect.as_text("\"tags\"", TypeClass::Array),
            "CAST(\"tags\" AS text)"
        );
    }

    #[test]
    fn json_and_money_are_compared_as_types_that_have_the_operators() {
        assert_eq!(
            PgDialect.comparable("\"doc\"", TypeClass::Json, "json"),
            "CAST(\"doc\" AS jsonb)"
        );
        assert_eq!(
            PgDialect.comparable("\"doc\"", TypeClass::Json, "jsonb"),
            "CAST(\"doc\" AS jsonb)"
        );
        assert_eq!(
            PgDialect.comparable("\"price\"", TypeClass::Number, "money"),
            "CAST(\"price\" AS numeric)"
        );
        assert_eq!(PgDialect.comparable("\"id\"", TypeClass::Number, "int4"), "\"id\"");
        assert_eq!(PgDialect.comparable("\"key\"", TypeClass::Uuid, "uuid"), "\"key\"");
        assert_eq!(PgDialect.comparable("\"mood\"", TypeClass::Enum, "money"), "\"mood\"");
    }

    #[test]
    fn a_value_read_from_a_column_is_compared_in_the_column_s_own_type() {
        for (value, class, predicate) in [
            ("0.1", TypeClass::Number, "c OPERATOR(pg_catalog.=) '0.1'"),
            ("$1,000.00", TypeClass::Number, "c OPERATOR(pg_catalog.=) '$1,000.00'"),
            ("t", TypeClass::Bool, "c OPERATOR(pg_catalog.=) true"),
            ("(0,1)", TypeClass::Other, "c OPERATOR(pg_catalog.=) '(0,1)'"),
            (
                "O'Brien \\",
                TypeClass::Text,
                "c OPERATOR(pg_catalog.=) E'O''Brien \\\\'",
            ),
        ] {
            assert_eq!(PgDialect.holds("c", value, class, ""), predicate);
        }
        assert_eq!(
            PgDialect.holds("c", "(1,O'Brien)", TypeClass::Other, "\"Odd\".pair"),
            "c = CAST('(1,O''Brien)' AS \"Odd\".pair)"
        );
    }

    #[test]
    fn a_column_is_unchanged_when_it_prints_the_same_text() {
        let unchanged = |value| PgDialect.unchanged("c", value, TypeClass::Json, "json");
        assert_eq!(
            unchanged(Some("O'Brien")),
            "pg_catalog.format('%s', c) COLLATE pg_catalog.\"C\" OPERATOR(pg_catalog.=) 'O''Brien'"
        );
        assert_eq!(
            unchanged(Some("")),
            "(c IS DISTINCT FROM NULL AND pg_catalog.format('%s', c) COLLATE pg_catalog.\"C\" OPERATOR(pg_catalog.=) '')"
        );
        assert_eq!(unchanged(None), "c IS NOT DISTINCT FROM NULL");
    }

    #[test]
    fn a_type_the_server_only_prints_is_not_read_back() {
        for printed in ["pg_node_tree", "pg_catalog.pg_mcv_list", "anyarray"] {
            assert!(!PgDialect.reads_back(printed), "{printed}");
        }
        for read in ["text", "integer", "tsvector", "mood[]", "character varying(40)"] {
            assert!(PgDialect.reads_back(read), "{read}");
        }
    }

    #[test]
    fn empty_text_is_a_value_only_of_types_that_read_it() {
        for (name, class) in [
            ("text", TypeClass::Text),
            ("bytea", TypeClass::Binary),
            ("bit varying(5)", TypeClass::Other),
            ("tsvector", TypeClass::Other),
            ("public.shape", TypeClass::Other),
        ] {
            assert!(PgDialect.takes_empty_text(name, class), "{name}");
        }
        for (name, class) in [
            ("integer", TypeClass::Number),
            ("timestamp(3) with time zone", TypeClass::DateTime),
            ("jsonb", TypeClass::Json),
            ("text[]", TypeClass::Array),
            ("inet", TypeClass::Other),
            ("bit(3)", TypeClass::Other),
            ("pg_catalog.int4range", TypeClass::Other),
        ] {
            assert!(!PgDialect.takes_empty_text(name, class), "{name}");
        }
        assert!(NEVER_EMPTY.is_sorted());
    }

    #[test]
    fn matching_without_case_is_ilike() {
        assert_eq!(
            PgDialect.like_ignoring_case("\"name\"", "'%a%'"),
            "\"name\" ILIKE '%a%'"
        );
    }
}
