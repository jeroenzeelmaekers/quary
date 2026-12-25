//! How SQLite spells SQL.

use quary_core::alter::{AlterError, Rebuild, Step, TableEdits, Unsupported, Written};
use quary_core::dialect::{self, Dialect, LocatorColumn, RowLocator};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::split::Flavor;
use quary_core::type_class::TypeClass;

use crate::affinity::Affinity;
use crate::alter;
use crate::rebuild;
use crate::value::{Printed, text_literal};

/// The name of the row's number that a table's own columns are least likely to have. The driver says
/// so in [`has_no_locator`](quary_core::schema::TableStructure::has_no_locator) when one does. SQLite
/// names the result column after the primary key or `rowid`, so the alias has to be written, which a
/// name that differs from the SQL brings about.
pub const ROW_ID: &str = "_rowid_";

const LOCATOR: RowLocator = RowLocator {
    place: &[ROW_ID],
    columns: &[LocatorColumn {
        name: ROW_ID,
        sql: "_ROWID_",
    }],
    stays: true,
};

pub struct SqliteDialect;

impl Dialect for SqliteDialect {
    fn flavor(&self) -> Flavor {
        Flavor::Sqlite
    }

    /// In backticks: SQLite takes a name in double quotes that it does not know for a string, so a
    /// statement on a column that is gone would compare the text instead of failing.
    fn quote_ident(&self, name: &str) -> String {
        format!("`{}`", name.replace('`', "``"))
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        let Some(value) = value else {
            return "NULL".to_owned();
        };
        match class {
            TypeClass::Bool => match dialect::bool_value(value) {
                Some(true) => "TRUE".to_owned(),
                Some(false) => "FALSE".to_owned(),
                None => as_printed(value),
            },
            TypeClass::Number | TypeClass::Binary | TypeClass::Other => as_printed(value),
            _ => match Printed::bytes(value) {
                Some(bytes) => bytes.sql().to_owned(),
                None => text_literal(value),
            },
        }
    }

    /// In a column of text the value is the text itself, also when it looks like a blob.
    fn stored(&self, value: &str, class: TypeClass) -> String {
        match class {
            TypeClass::Number | TypeClass::Bool | TypeClass::Binary | TypeClass::Other => {
                self.literal(Some(value), class)
            }
            _ => text_literal(value),
        }
    }

    /// The value is one that a column of this type can hold and that prints as `value`, of the kind the
    /// cell held when there is one. Otherwise a text column gets text, and any other a number or a blob.
    fn replacing(&self, expr: &str, value: &str, class: TypeClass, type_name: &str) -> String {
        let readings = possible(value, type_name);
        let [printed, Printed::Text(text)] = readings.as_slice() else {
            return self.stored(value, class);
        };
        let kind = match printed {
            Printed::Integer(_) => "integer",
            Printed::Real(_) => "real",
            Printed::Blob(_) => "blob",
            Printed::Text(_) => return self.stored(value, class),
        };
        let printed = printed.sql();
        match class {
            TypeClass::Number | TypeClass::Bool | TypeClass::Binary | TypeClass::Other => {
                format!("CASE typeof({expr}) WHEN 'text' THEN {text} ELSE {printed} END")
            }
            _ => format!("CASE typeof({expr}) WHEN '{kind}' THEN {printed} ELSE {text} END"),
        }
    }

    /// Over the table's own `ON CONFLICT` clause. It also takes the place of the ones in the statements of
    /// a trigger that the change fires, so only such a table gets it.
    fn or_fail(&self) -> &'static str {
        " OR ABORT"
    }

    /// SQLite has no word for it in an `UPDATE`.
    fn default_value(&self) -> Option<&'static str> {
        None
    }

    fn limit_offset(&self, limit: u64, offset: u64) -> String {
        dialect::limit_then_offset(limit, offset)
    }

    fn placeholder(&self, _position: usize) -> String {
        "?".to_owned()
    }

    fn as_text(&self, expr: &str, class: TypeClass) -> String {
        match class {
            TypeClass::Text => expr.to_owned(),
            _ => format!("CAST({expr} AS TEXT)"),
        }
    }

    fn comparable(&self, expr: &str, _class: TypeClass, _type_name: &str) -> String {
        expr.to_owned()
    }

    /// Only the letters `a` to `z` have a case here, as in all of SQLite.
    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
        format!("LOWER({text}) LIKE LOWER({pattern})")
    }

    /// Without a function around the column, so that its index answers it. A key that holds both the
    /// number 5 and the text `5` is found twice, and the statement then changes nothing. A column can
    /// take two texts for the same that its key tells apart, which the second comparison does too.
    fn holds(&self, expr: &str, value: &str, _class: TypeClass, type_name: &str) -> String {
        let readings = possible(value, type_name);
        match readings.as_slice() {
            [Printed::Text(text)] => format!("{expr} = {text} AND {expr} = {text} COLLATE BINARY"),
            [only] => format!("{expr} = {}", only.sql()),
            several => {
                let sql: Vec<&str> = several.iter().map(Printed::sql).collect();
                format!("{expr} IN ({})", sql.join(", "))
            }
        }
    }

    /// The `+` keeps the column from turning the value into its own type, and the collation from
    /// taking another text for the same.
    fn unchanged(&self, expr: &str, value: Option<&str>, _class: TypeClass, type_name: &str) -> String {
        let Some(value) = value else {
            return format!("{expr} IS NULL");
        };
        let conditions: Vec<String> = possible(value, type_name)
            .iter()
            .map(|reading| match reading {
                Printed::Integer(sql) => format!("(+{expr} = {sql} AND typeof({expr}) = 'integer')"),
                Printed::Real(sql) => format!("(+{expr} = {sql} AND typeof({expr}) = 'real')"),
                Printed::Blob(sql) => format!("+{expr} = {sql}"),
                Printed::Text(sql) => format!("+{expr} = {sql} COLLATE BINARY"),
            })
            .collect();
        match conditions.as_slice() {
            [only] => only.clone(),
            several => format!("({})", several.join(" OR ")),
        }
    }

    fn row_locator(&self, kind: ObjectKind) -> Option<RowLocator> {
        (kind == ObjectKind::Table).then_some(LOCATOR)
    }

    fn alter(&self, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
        alter::alter(table, step)
    }

    fn rebuild(&self, edits: &TableEdits) -> Result<Option<Rebuild>, AlterError> {
        rebuild::rebuild(edits)
    }
}

/// `value` as SQL for the value that prints so, a number or a blob before text.
fn as_printed(value: &str) -> String {
    match Printed::other_than_text(value).or_else(|| Printed::bytes(value)) {
        Some(printed) => printed.sql().to_owned(),
        None => text_literal(value),
    }
}

/// The values that print as `value` and that a column declared as `type_name` can hold. One for numbers
/// turns the text of any number into it, but not the word `Infinity`.
fn possible(value: &str, type_name: &str) -> Vec<Printed> {
    let affinity = Affinity::of(type_name);
    let mut readings = Printed::readings(value);
    let is_number = |reading: &Printed| matches!(reading, Printed::Integer(_) | Printed::Real(_));
    match affinity {
        Affinity::Text => readings.retain(|reading| !is_number(reading)),
        Affinity::Numeric if value.ends_with("Infinity") => {}
        Affinity::Numeric if readings.iter().any(is_number) => readings.retain(is_number),
        Affinity::Numeric | Affinity::None => {}
    }
    readings
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: SqliteDialect = SqliteDialect;

    #[test]
    fn a_name_is_quoted_so_that_it_can_only_be_a_name() {
        assert_eq!(D.quote_ident("order"), "`order`");
        assert_eq!(D.quote_ident("a`b\"c"), "`a``b\"c`");
    }

    #[test]
    fn a_literal_is_the_value_its_text_was_printed_from() {
        for (value, class, sql) in [
            ("5", TypeClass::Number, "5"),
            ("1.5", TypeClass::Number, "1.5"),
            ("1.50", TypeClass::Number, "'1.50'"),
            ("007", TypeClass::Number, "'007'"),
            ("Infinity", TypeClass::Number, "9e999"),
            ("NaN", TypeClass::Number, "'NaN'"),
            ("5; --", TypeClass::Number, "'5; --'"),
            ("true", TypeClass::Bool, "TRUE"),
            ("0", TypeClass::Bool, "0"),
            ("5", TypeClass::Text, "'5'"),
            ("O'Brien", TypeClass::Text, "'O''Brien'"),
            ("X'00FF'", TypeClass::Text, "X'00FF'"),
            ("X'00FF'", TypeClass::Json, "X'00FF'"),
            ("CAST(X'FF' AS TEXT)", TypeClass::Text, "CAST(X'FF' AS TEXT)"),
            ("CAST(X'FF' AS TEXT)", TypeClass::Other, "CAST(X'FF' AS TEXT)"),
            ("X'0', 1", TypeClass::Text, "'X''0'', 1'"),
            ("X'00FF'", TypeClass::Binary, "X'00FF'"),
            ("X'00', 1", TypeClass::Binary, "'X''00'', 1'"),
            ("5", TypeClass::Other, "5"),
            ("05", TypeClass::Other, "'05'"),
            ("2026-01-02", TypeClass::DateTime, "'2026-01-02'"),
            ("a\0b", TypeClass::Text, "('a' || char(0) || 'b')"),
        ] {
            assert_eq!(D.literal(Some(value), class), sql, "{value:?} as {class:?}");
        }
        assert_eq!(D.literal(None, TypeClass::Number), "NULL");
        assert_eq!(D.stored("X'00FF'", TypeClass::Text), "'X''00FF'''");
        assert_eq!(D.stored("X'00FF'", TypeClass::Binary), "X'00FF'");
    }

    #[test]
    fn an_edited_cell_keeps_its_kind_where_the_text_can_be_read_as_two() {
        let replacing = |value, class, ty| D.replacing("a", value, class, ty);
        for ty in ["", "ANY", "BLOB"] {
            assert_eq!(
                replacing("13", TypeClass::Other, ty),
                "CASE typeof(a) WHEN 'text' THEN '13' ELSE 13 END"
            );
        }
        for (class, ty) in [(TypeClass::Text, "TEXT"), (TypeClass::Json, "JSON")] {
            assert_eq!(
                replacing("X'8B38'", class, ty),
                "CASE typeof(a) WHEN 'blob' THEN X'8B38' ELSE 'X''8B38''' END"
            );
        }
        for (value, class, ty, sql) in [
            ("13", TypeClass::Text, "TEXT", "'13'"),
            ("13", TypeClass::Number, "INTEGER", "13"),
            ("007", TypeClass::Other, "", "'007'"),
            ("true", TypeClass::Bool, "BOOLEAN", "TRUE"),
            ("CAST(X'FF' AS TEXT)", TypeClass::Other, "", "CAST(X'FF' AS TEXT)"),
        ] {
            assert_eq!(replacing(value, class, ty), sql, "{value} in {ty}");
        }
    }

    #[test]
    fn a_key_is_found_through_its_index() {
        let holds = |value, ty| D.holds("k", value, TypeClass::Other, ty);
        assert_eq!(holds("5", "INTEGER"), "k = 5");
        assert_eq!(holds("5", "TEXT"), "k = '5' AND k = '5' COLLATE BINARY");
        assert_eq!(holds("5", ""), "k IN (5, '5')");
        assert_eq!(holds("a", "INTEGER"), "k = 'a' AND k = 'a' COLLATE BINARY");
        assert_eq!(holds("Infinity", "INTEGER"), "k IN (9e999, 'Infinity')");
        assert_eq!(holds("X'00'", "BLOB"), "k IN (X'00', 'X''00''')");
    }

    #[test]
    fn a_column_is_unchanged_only_with_the_same_value_of_the_same_kind() {
        let unchanged = |value, ty| D.unchanged("c", Some(value), TypeClass::Other, ty);
        assert_eq!(unchanged("a", "TEXT"), "+c = 'a' COLLATE BINARY");
        assert_eq!(unchanged("5", "TEXT"), "+c = '5' COLLATE BINARY");
        assert_eq!(unchanged("5", "INTEGER"), "(+c = 5 AND typeof(c) = 'integer')");
        assert_eq!(unchanged("5.0", "REAL"), "(+c = 5.0 AND typeof(c) = 'real')");
        assert_eq!(
            unchanged("5", ""),
            "((+c = 5 AND typeof(c) = 'integer') OR +c = '5' COLLATE BINARY)"
        );
        assert_eq!(
            unchanged("X'00'", "BLOB"),
            "(+c = X'00' OR +c = 'X''00''' COLLATE BINARY)"
        );
        assert_eq!(D.unchanged("c", None, TypeClass::Text, "TEXT"), "c IS NULL");
    }

    #[test]
    fn only_a_table_has_row_numbers() {
        assert_eq!(D.row_locator(ObjectKind::Table), Some(LOCATOR));
        assert_eq!(D.row_locator(ObjectKind::View), None);
    }
}
