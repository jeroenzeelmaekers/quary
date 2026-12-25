//! How DuckDB spells SQL.

use quary_core::dialect::{self, Dialect, LocatorColumn, RowLocator};
use quary_core::object::ObjectKind;
use quary_core::split::Flavor;
use quary_core::type_class::TypeClass;

use crate::types::prints_in_the_session_zone;
use crate::value::{UnionValue, text_literal};

/// The number of a row. The driver says so in
/// [`has_no_locator`](quary_core::schema::TableStructure::has_no_locator) when a column has the name.
/// An update can still move a row, by which it gets another number.
pub const ROW_ID: &str = "rowid";

const LOCATOR: RowLocator = RowLocator {
    place: &[ROW_ID],
    columns: &[LocatorColumn::system(ROW_ID)],
    stays: true,
};

pub struct DuckDbDialect;

impl Dialect for DuckDbDialect {
    fn flavor(&self) -> Flavor {
        Flavor::DuckDb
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
                Some(true) => "TRUE".to_owned(),
                Some(false) => "FALSE".to_owned(),
                None => text_literal(value),
            },
            TypeClass::Other => match UnionValue::parse(value) {
                Some(value) => value.sql(),
                None => text_literal(value),
            },
            _ => text_literal(value),
        }
    }

    /// In quotes, so that the column's own type reads every digit: a bare number with a fraction and an
    /// exponent is a `DOUBLE` first.
    fn stored(&self, value: &str, class: TypeClass) -> String {
        match class {
            TypeClass::Bool | TypeClass::Other => self.literal(Some(value), class),
            _ => text_literal(value),
        }
    }

    /// A struct, a map, a union or a string of bits has to be written out.
    fn takes_empty_text(&self, _type_name: &str, class: TypeClass) -> bool {
        matches!(class, TypeClass::Text | TypeClass::Binary)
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
            _ => cast_to_text(expr),
        }
    }

    fn comparable(&self, expr: &str, _class: TypeClass, _type_name: &str) -> String {
        expr.to_owned()
    }

    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
        format!("{text} ILIKE {pattern}")
    }

    /// Without a function around the column, so that its index answers it. A column can have a collation
    /// that takes two texts for the same, which the second comparison does not.
    fn holds(&self, expr: &str, value: &str, class: TypeClass, _type_name: &str) -> String {
        let stored = self.stored(value, class);
        match class {
            TypeClass::Text => format!("{expr} = {stored} AND {}", same_text(expr, value)),
            _ => format!("{expr} = {stored}"),
        }
    }

    /// Any other value is compared as the text it prints, which tells apart what `=` does not, such as
    /// `0.0` and `-0.0`.
    fn unchanged(&self, expr: &str, value: Option<&str>, class: TypeClass, type_name: &str) -> String {
        let Some(value) = value else {
            return format!("{expr} IS NULL");
        };
        if class == TypeClass::Text {
            return same_text(expr, value);
        }
        if prints_in_the_session_zone(type_name) {
            return format!("{expr} = {}", text_literal(value));
        }
        if let Some(union) = UnionValue::parse(value).filter(|_| class == TypeClass::Other) {
            let member = text_literal(&union.member);
            let held = format!("union_extract({expr}, {member})");
            let same = match &union.text {
                Some(text) => format!("{} = {}", cast_to_text(&held), text_literal(text)),
                None => format!("{held} IS NULL"),
            };
            return format!("CAST(union_tag({expr}) AS VARCHAR) = {member} AND {same}");
        }
        format!("{} = {}", cast_to_text(expr), text_literal(value))
    }

    fn row_locator(&self, kind: ObjectKind) -> Option<RowLocator> {
        (kind == ObjectKind::Table).then_some(LOCATOR)
    }
}

fn cast_to_text(expr: &str) -> String {
    format!("CAST({expr} AS VARCHAR)")
}

fn same_text(expr: &str, value: &str) -> String {
    format!("{expr} COLLATE \"binary\" = {}", text_literal(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: DuckDbDialect = DuckDbDialect;

    #[test]
    fn a_literal_is_the_value_its_text_was_printed_from() {
        for (value, class, sql) in [
            ("5", TypeClass::Number, "5"),
            ("-1.5e+300", TypeClass::Number, "-1.5e+300"),
            ("inf", TypeClass::Number, "'inf'"),
            ("5; --", TypeClass::Number, "'5; --'"),
            ("true", TypeClass::Bool, "TRUE"),
            ("O'Brien", TypeClass::Text, "'O''Brien'"),
            ("a\0b", TypeClass::Text, "('a' || chr(0) || 'b')"),
            ("\\x00a", TypeClass::Binary, "'\\x00a'"),
            ("[1, 2]", TypeClass::Array, "'[1, 2]'"),
            ("{'a': 1}", TypeClass::Other, "'{''a'': 1}'"),
            (
                "union_value(\"num\" := '1')",
                TypeClass::Other,
                "union_value(\"num\" := '1')",
            ),
            (
                "union_value(\"num\" := '1')",
                TypeClass::Text,
                "'union_value(\"num\" := ''1'')'",
            ),
            (
                "union_value(\"num\" := 1)",
                TypeClass::Other,
                "'union_value(\"num\" := 1)'",
            ),
        ] {
            assert_eq!(D.literal(Some(value), class), sql, "{value:?} as {class:?}");
        }
        assert_eq!(D.literal(None, TypeClass::Number), "NULL");
    }

    #[test]
    fn a_stored_value_is_read_by_the_type_of_its_column() {
        assert_eq!(D.stored("0.1", TypeClass::Number), "'0.1'");
        assert_eq!(D.stored("t", TypeClass::Bool), "TRUE");
        assert_eq!(D.stored("a", TypeClass::Enum), "'a'");
    }

    #[test]
    fn a_key_is_found_through_its_index() {
        assert_eq!(D.holds("k", "5", TypeClass::Number, "INTEGER"), "k = '5'");
        assert_eq!(
            D.holds("k", "a", TypeClass::Text, "VARCHAR"),
            "k = 'a' AND k COLLATE \"binary\" = 'a'"
        );
    }

    #[test]
    fn a_column_is_unchanged_only_when_it_prints_the_same() {
        for (value, class, ty, sql) in [
            ("a", TypeClass::Text, "VARCHAR", "c COLLATE \"binary\" = 'a'"),
            ("0.1", TypeClass::Number, "DOUBLE", "CAST(c AS VARCHAR) = '0.1'"),
            (
                "2026-01-02 03:04:05+01",
                TypeClass::DateTime,
                "TIMESTAMP WITH TIME ZONE",
                "c = '2026-01-02 03:04:05+01'",
            ),
            (
                "2026-01-02",
                TypeClass::DateTime,
                "DATE",
                "CAST(c AS VARCHAR) = '2026-01-02'",
            ),
            (
                "union_value(\"a'b\" := 'NULL')",
                TypeClass::Other,
                "UNION(\"a'b\" VARCHAR)",
                "CAST(union_tag(c) AS VARCHAR) = 'a''b' AND CAST(union_extract(c, 'a''b') AS VARCHAR) = 'NULL'",
            ),
            (
                "union_value(\"n\" := NULL)",
                TypeClass::Other,
                "UNION(n INTEGER)",
                "CAST(union_tag(c) AS VARCHAR) = 'n' AND union_extract(c, 'n') IS NULL",
            ),
        ] {
            assert_eq!(D.unchanged("c", Some(value), class, ty), sql, "{value} in {ty}");
        }
        assert_eq!(D.unchanged("c", None, TypeClass::Text, "VARCHAR"), "c IS NULL");
    }

    #[test]
    fn empty_text_is_no_value_of_a_nested_type() {
        assert!(D.takes_empty_text("VARCHAR", TypeClass::Text));
        assert!(D.takes_empty_text("BLOB", TypeClass::Binary));
        assert!(!D.takes_empty_text("STRUCT(a INTEGER)", TypeClass::Other));
        assert!(!D.takes_empty_text("INTEGER[]", TypeClass::Array));
    }

    #[test]
    fn only_a_table_has_row_numbers() {
        assert_eq!(D.row_locator(ObjectKind::Table), Some(LOCATOR));
        assert_eq!(D.row_locator(ObjectKind::View), None);
        assert_eq!(D.placeholder(2), "$2");
        assert_eq!(D.like_ignoring_case("c", "'%a%'"), "c ILIKE '%a%'");
    }
}
