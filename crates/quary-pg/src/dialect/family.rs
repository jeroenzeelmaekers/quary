//! How the servers that speak Postgres's protocol spell SQL where they differ from it.

use std::collections::HashMap;

use quary_core::alter::{AlterError, Caution, Rebuild, Setting, Step, TableEdits, Unsupported, Written};
use quary_core::dialect::{self, Dialect, NameLimit, RowLocator, RowLock};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::TableStructure;
use quary_core::split::Flavor;
use quary_core::type_class::TypeClass;

use super::{PgDialect, string};
use crate::ddl;

/// The methods of [`Dialect`] a relative of Postgres has in common with it, and that none of them
/// finds a row by its place. Each dialect writes out all the others, so that a method `Dialect` gets
/// later does not fall back to its default unseen.
macro_rules! spelled_like_postgres {
    () => {
        fn rebuild(&self, edits: &TableEdits) -> Result<Option<Rebuild>, AlterError> {
            PgDialect.rebuild(edits)
        }

        fn written_columns(&self, read: &TableStructure) -> HashMap<String, String> {
            PgDialect.written_columns(read)
        }

        fn structure_settings(&self, types: &[&str]) -> Vec<Setting> {
            PgDialect.structure_settings(types)
        }

        fn repeats_columns(&self) -> bool {
            PgDialect.repeats_columns()
        }

        fn cautions(&self, edits: &TableEdits) -> Result<Option<Vec<Caution>>, AlterError> {
            PgDialect.cautions(edits)
        }

        fn fills_new_columns(&self) -> bool {
            PgDialect.fills_new_columns()
        }

        fn keeps_views_working(&self) -> bool {
            PgDialect.keeps_views_working()
        }

        fn flavor(&self) -> Flavor {
            PgDialect.flavor()
        }

        fn quote_ident(&self, name: &str) -> String {
            PgDialect.quote_ident(name)
        }

        fn limit_offset(&self, limit: u64, offset: u64) -> String {
            PgDialect.limit_offset(limit, offset)
        }

        fn placeholder(&self, position: usize) -> String {
            PgDialect.placeholder(position)
        }

        fn as_text(&self, expr: &str, class: TypeClass) -> String {
            PgDialect.as_text(expr, class)
        }

        fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
            PgDialect.comparable(expr, class, type_name)
        }

        fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
            PgDialect.like_ignoring_case(text, pattern)
        }

        fn replacing(&self, _expr: &str, value: &str, class: TypeClass, _type_name: &str) -> String {
            self.stored(value, class)
        }

        fn or_fail(&self) -> &'static str {
            PgDialect.or_fail()
        }

        fn default_value(&self) -> Option<&'static str> {
            PgDialect.default_value()
        }

        fn reads_back(&self, type_name: &str) -> bool {
            PgDialect.reads_back(type_name)
        }

        fn takes_empty_text(&self, type_name: &str, class: TypeClass) -> bool {
            PgDialect.takes_empty_text(type_name, class)
        }

        fn insert_defaults(&self, table: &str) -> String {
            PgDialect.insert_defaults(table)
        }

        fn qualified(&self, object: &ObjectRef) -> String {
            PgDialect.qualified(object)
        }

        fn select_all(&self, object: &ObjectRef) -> String {
            PgDialect.select_all(object)
        }

        fn row_locator(&self, _kind: ObjectKind) -> Option<RowLocator> {
            None
        }
    };
}

/// The methods of [`Dialect`] that change a structure, for a relative on which none was tried.
macro_rules! changes_no_structure {
    () => {
        fn alter(&self, _table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
            Err(step.unsupported())
        }

        fn hold_structure(&self, _table: &ObjectRef, _read: &TableStructure) -> Option<String> {
            None
        }

        fn limit_lock_wait(&self) -> Option<&'static str> {
            None
        }

        fn locks_linked_tables(&self) -> bool {
            false
        }

        fn longest_name(&self) -> Option<NameLimit> {
            None
        }
    };
}

/// A fork of Postgres whose `ctid` does not name one row of a table, so there is no row locator.
pub struct PlacelessDialect;

#[deny(clippy::missing_trait_methods)]
impl Dialect for PlacelessDialect {
    spelled_like_postgres!();

    fn alter(&self, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
        ddl::alter(self, table, step)
    }

    fn hold_structure(&self, table: &ObjectRef, read: &TableStructure) -> Option<String> {
        PgDialect.hold_structure(table, read)
    }

    fn limit_lock_wait(&self) -> Option<&'static str> {
        PgDialect.limit_lock_wait()
    }

    fn locks_linked_tables(&self) -> bool {
        PgDialect.locks_linked_tables()
    }

    fn longest_name(&self) -> Option<NameLimit> {
        PgDialect.longest_name()
    }

    fn row_lock(&self) -> Option<RowLock> {
        PgDialect.row_lock()
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        PgDialect.literal(value, class)
    }

    fn stored(&self, value: &str, class: TypeClass) -> String {
        PgDialect.stored(value, class)
    }

    fn holds(&self, expr: &str, value: &str, class: TypeClass, type_name: &str) -> String {
        PgDialect.holds(expr, value, class, type_name)
    }

    fn unchanged(&self, expr: &str, value: Option<&str>, class: TypeClass, type_name: &str) -> String {
        PgDialect.unchanged(expr, value, class, type_name)
    }
}

/// CockroachDB has no `ctid`, and prints some values another way in a query than on the wire.
pub struct CockroachDialect;

#[deny(clippy::missing_trait_methods)]
impl Dialect for CockroachDialect {
    spelled_like_postgres!();
    changes_no_structure!();

    fn row_lock(&self) -> Option<RowLock> {
        PgDialect.row_lock()
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        PgDialect.literal(value, class)
    }

    fn stored(&self, value: &str, class: TypeClass) -> String {
        PgDialect.stored(value, class)
    }

    fn holds(&self, expr: &str, value: &str, class: TypeClass, type_name: &str) -> String {
        PgDialect.holds(expr, value, class, type_name)
    }

    /// `format` prints most types as the wire does. A cast does for the rest: `format` writes the
    /// sign of a negative zero, an array and a collated text differently. Neither prints a `boolean`
    /// or the spaces at the end of a `character`, which are compared as they are.
    fn unchanged(&self, expr: &str, value: Option<&str>, class: TypeClass, type_name: &str) -> String {
        let Some(value) = value else {
            return format!("{expr} IS NOT DISTINCT FROM NULL");
        };
        match class {
            TypeClass::Bool => format!("{expr} = {}", self.literal(Some(value), class)),
            TypeClass::Text if type_name.starts_with("character(") || type_name == "character" => {
                format!("{expr} = {}", string(value))
            }
            TypeClass::Number | TypeClass::Array | TypeClass::Text => {
                format!("CAST({expr} AS text) = {}", string(value))
            }
            _ if value.is_empty() => format!("({expr} IS DISTINCT FROM NULL AND format('%s', {expr}) = '')"),
            _ => format!("format('%s', {expr}) = {}", string(value)),
        }
    }
}

/// Redshift has no `ctid`, no `format`, and its string constants read a backslash as an escape, as
/// Postgres 8.0 did.
pub struct RedshiftDialect;

#[deny(clippy::missing_trait_methods)]
impl Dialect for RedshiftDialect {
    spelled_like_postgres!();
    changes_no_structure!();

    /// It has no `FOR UPDATE`, and its rows are never edited.
    fn row_lock(&self) -> Option<RowLock> {
        None
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        match value {
            Some(value) if value.contains('\\') => dialect::single_quoted(&value.replace('\\', "\\\\")),
            _ => PgDialect.literal(value, class),
        }
    }

    fn stored(&self, value: &str, class: TypeClass) -> String {
        match class {
            TypeClass::Number => self.literal(Some(value), TypeClass::Text),
            _ => self.literal(Some(value), class),
        }
    }

    fn holds(&self, expr: &str, value: &str, class: TypeClass, _type_name: &str) -> String {
        format!("{expr} = {}", self.literal(Some(value), class))
    }

    fn unchanged(&self, expr: &str, value: Option<&str>, class: TypeClass, type_name: &str) -> String {
        match value {
            Some(value) => self.holds(expr, value, class, type_name),
            None => format!("{expr} IS NULL"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cockroach_compares_a_value_with_the_text_it_was_read_as() {
        let unchanged = |value, class, type_name: &str| CockroachDialect.unchanged("\"v\"", value, class, type_name);
        assert_eq!(
            unchanged(Some("-0"), TypeClass::Number, "double precision"),
            "CAST(\"v\" AS text) = '-0'"
        );
        assert_eq!(unchanged(Some("t"), TypeClass::Bool, "boolean"), "\"v\" = true");
        assert_eq!(
            unchanged(Some("ab  "), TypeClass::Text, "character(4)"),
            "\"v\" = 'ab  '"
        );
        assert_eq!(
            unchanged(Some("a\\b"), TypeClass::Text, "character varying(20)"),
            "CAST(\"v\" AS text) = E'a\\\\b'"
        );
        assert_eq!(
            unchanged(Some("10.0.0.1"), TypeClass::Other, "inet"),
            "format('%s', \"v\") = '10.0.0.1'"
        );
        assert_eq!(
            unchanged(Some(""), TypeClass::Other, "tsvector"),
            "(\"v\" IS DISTINCT FROM NULL AND format('%s', \"v\") = '')"
        );
        assert_eq!(
            unchanged(None, TypeClass::Json, "jsonb"),
            "\"v\" IS NOT DISTINCT FROM NULL"
        );
    }

    #[test]
    fn redshift_reads_a_backslash_as_an_escape_in_every_constant() {
        assert_eq!(RedshiftDialect.literal(Some("a\\b'c"), TypeClass::Text), "'a\\\\b''c'");
        assert_eq!(RedshiftDialect.literal(Some("plain"), TypeClass::Text), "'plain'");
        assert_eq!(RedshiftDialect.stored("1.5", TypeClass::Number), "'1.5'");
        assert_eq!(RedshiftDialect.literal(None, TypeClass::Text), "NULL");
    }
}
