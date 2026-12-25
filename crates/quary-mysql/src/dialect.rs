//! How MySQL and MariaDB spell SQL, in forms that read the same under every `sql_mode` and in every
//! character set a session may choose.

use std::collections::HashMap;
use std::fmt::Write;

use quary_core::alter::{AlterError, Caution, Setting, Step, TableEdits, Unsupported, Written};
use quary_core::dialect::{self, Dialect, NameLimit, RowLock};
use quary_core::object::ObjectRef;
use quary_core::schema::TableStructure;
use quary_core::split::Flavor;
use quary_core::type_class::TypeClass;

use crate::alter;

/// How one server spells SQL, and whether the session reads a backslash as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MySqlDialect {
    pub(crate) is_mariadb: bool,
    /// Whether the session has `NO_BACKSLASH_ESCAPES`.
    pub(crate) plain_backslashes: bool,
}

/// MySQL, for a session with the usual backslash.
pub const MYSQL: MySqlDialect = MySqlDialect {
    is_mariadb: false,
    plain_backslashes: false,
};
/// MariaDB, for a session with the usual backslash.
pub const MARIADB: MySqlDialect = MySqlDialect {
    is_mariadb: true,
    ..MYSQL
};

impl MySqlDialect {
    /// The one for a server and a session, as a [`ServerProfile`](quary_core::driver::ServerProfile) needs it.
    pub(crate) fn of(is_mariadb: bool, plain_backslashes: bool) -> &'static MySqlDialect {
        const PLAIN_MYSQL: MySqlDialect = MySqlDialect {
            plain_backslashes: true,
            ..MYSQL
        };
        const PLAIN_MARIADB: MySqlDialect = MySqlDialect {
            plain_backslashes: true,
            ..MARIADB
        };
        match (is_mariadb, plain_backslashes) {
            (false, false) => &MYSQL,
            (true, false) => &MARIADB,
            (false, true) => &PLAIN_MYSQL,
            (true, true) => &PLAIN_MARIADB,
        }
    }
}

/// The types shown as text or bytes that have no empty value.
const NEVER_EMPTY: [&str; 12] = [
    "geometry",
    "point",
    "linestring",
    "polygon",
    "multipoint",
    "multilinestring",
    "multipolygon",
    "geomcollection",
    "geometrycollection",
    "vector",
    "inet4",
    "inet6",
];

/// The `sql_mode` a structure is changed under. A strict one, since the servers else cut a value that does
/// not fit a new type, and without the ban on zero dates, which would refuse a change to a table that has
/// them.
const CHANGING_MODE: &str = "STRICT_ALL_TABLES";
/// What the session keeps of its own `sql_mode` meanwhile, so that typed SQL means what it does in a tab.
/// `NO_BACKSLASH_ESCAPES` is not among them: MySQL writes the expressions of all columns again under it, with
/// every backslash doubled.
const KEPT_MODES: &[&str] = &[
    "ANSI_QUOTES",
    "PIPES_AS_CONCAT",
    "REAL_AS_FLOAT",
    "IGNORE_SPACE",
    "HIGH_NOT_PRECEDENCE",
];

/// How many seconds a change to a structure waits for a lock. Everyone else who wants the table queues behind
/// it, and the servers' own limit is a year and a day.
pub(crate) const LOCK_WAIT_SECONDS: &str = "3";

impl Dialect for MySqlDialect {
    fn flavor(&self) -> Flavor {
        Flavor::MySql
    }

    fn quote_ident(&self, name: &str) -> String {
        format!("`{}`", name.replace('`', "``"))
    }

    /// Neither server has a number that is not finite, so one is `NULL`, which equals nothing; as text
    /// it would equal zero.
    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        let Some(value) = value else {
            return "NULL".to_owned();
        };
        match class {
            TypeClass::Number if dialect::is_plain_number(value) => value.to_owned(),
            TypeClass::Number if value.parse().is_ok_and(|number: f64| !number.is_finite()) => "NULL".to_owned(),
            TypeClass::Binary => bytes(value).unwrap_or_else(|| string(value)),
            _ => string(value),
        }
    }

    /// A number is not quoted, since a `BIT` column takes text for bytes. A bare `-0` is an integer,
    /// which has no sign to keep.
    fn stored(&self, value: &str, class: TypeClass) -> String {
        match class {
            TypeClass::Number if value == "-0" => "-0e0".to_owned(),
            TypeClass::Number if !dialect::is_plain_number(value) => string(value),
            _ => self.literal(Some(value), class),
        }
    }

    fn insert_defaults(&self, table: &str) -> String {
        format!("INSERT INTO {table} () VALUES ()")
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
            TypeClass::Binary => format!("CONCAT('0x', LOWER(HEX({expr})))"),
            _ => printed(expr),
        }
    }

    /// MySQL compares `json` with a string as two JSON values, so it is compared as its text.
    fn comparable(&self, expr: &str, class: TypeClass, _type_name: &str) -> String {
        match class {
            TypeClass::Json => printed(expr),
            _ => expr.to_owned(),
        }
    }

    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
        format!("LOWER({text}) LIKE LOWER({pattern})")
    }

    fn takes_empty_text(&self, type_name: &str, class: TypeClass) -> bool {
        let is_text = matches!(class, TypeClass::Text | TypeClass::Binary | TypeClass::Other);
        is_text && !NEVER_EMPTY.contains(&type_name.split('(').next().unwrap_or_default())
    }

    /// Without a wait, since the limit for one is a setting of the session that the end of a transaction does
    /// not put back.
    fn row_lock(&self) -> Option<RowLock> {
        Some(RowLock {
            clause: "FOR UPDATE NOWAIT",
            limit_wait: "DO 0",
            timed_out: "55P03",
            denied: "42000",
        })
    }

    /// A `float` never equals the decimal number it prints as, and a strict server refuses to compare
    /// with a date that has a zero month or day. In the hour that a change of the clocks repeats, two
    /// moments of a `timestamp` print the same, and an index finds only the first. So these are found by
    /// their text: every row that prints the same is counted, and more than one refused. For a `timestamp`
    /// an index still narrows that to the days around it, so that no other row is read and locked.
    fn holds(&self, expr: &str, value: &str, class: TypeClass, type_name: &str) -> String {
        let has_zeros = value.starts_with("0000") || value.contains("-00");
        if class == TypeClass::DateTime && type_name.starts_with("timestamp") && !has_zeros {
            let (same, value) = (prints(expr, value), string(value));
            return format!("({same} AND {expr} BETWEEN {value} - INTERVAL 1 DAY AND {value} + INTERVAL 1 DAY)");
        }
        let as_text = match class {
            TypeClass::Json => true,
            TypeClass::Number => is_approximate(type_name),
            TypeClass::DateTime => has_zeros,
            _ => false,
        };
        if as_text {
            prints(expr, value)
        } else {
            format!("{expr} = {}", self.literal(Some(value), class))
        }
    }

    /// Compares what the server prints byte by byte, since a collation takes `a` for `A` and leaves
    /// out trailing spaces.
    fn unchanged(&self, expr: &str, value: Option<&str>, class: TypeClass, type_name: &str) -> String {
        match (value, class) {
            (None, _) => format!("{expr} IS NULL"),
            (Some(value), TypeClass::Number | TypeClass::Binary) => self.holds(expr, value, class, type_name),
            (Some(value), _) => prints(expr, value),
        }
    }

    fn alter(&self, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
        alter::alter(*self, table, step)
    }

    fn written_columns(&self, read: &TableStructure) -> HashMap<String, String> {
        let source = read.source.as_ref();
        source
            .map(|source| alter::definitions(&source.create))
            .unwrap_or_default()
    }

    /// No transaction can hold these, since every change commits by itself. Without
    /// `explicit_defaults_for_timestamp` a server gives a `timestamp` a default and an `ON UPDATE` that nobody
    /// wrote. Not every user may set it, so it is only looked at for such a column.
    fn structure_settings(&self, types: &[&str]) -> Vec<Setting> {
        let setting = |name: &str, value: &str, is_text: bool| Setting {
            name: name.to_owned(),
            read: format!("SELECT @@SESSION.{name}"),
            write: format!("SET SESSION {name}"),
            value: value.to_owned(),
            is_text,
            keeps: &[],
        };
        let mut settings = vec![
            setting("lock_wait_timeout", LOCK_WAIT_SECONDS, false),
            Setting {
                keeps: KEPT_MODES,
                ..setting("sql_mode", CHANGING_MODE, true)
            },
        ];
        if types.iter().any(|type_name| alter::is_timestamp(type_name)) {
            settings.push(setting("explicit_defaults_for_timestamp", "1", false));
        }
        settings
    }

    fn repeats_columns(&self) -> bool {
        true
    }

    fn cautions(&self, edits: &TableEdits) -> Result<Option<Vec<Caution>>, AlterError> {
        alter::cautions(*self, edits).map(Some)
    }

    fn locks_linked_tables(&self) -> bool {
        true
    }

    fn longest_name(&self) -> Option<NameLimit> {
        Some(NameLimit::Characters(64))
    }

    fn fills_new_columns(&self) -> bool {
        true
    }

    fn keeps_views_working(&self) -> bool {
        false
    }
}

/// Whether the type rounds, so that a value read from it equals no decimal number.
fn is_approximate(type_name: &str) -> bool {
    ["float", "double"].iter().any(|name| type_name.starts_with(name))
}

/// `expr` as the text the server sends for it.
fn printed(expr: &str) -> String {
    format!("CONVERT({expr} USING utf8mb4)")
}

fn prints(expr: &str, value: &str) -> String {
    format!("CAST({} AS BINARY) = CAST({} AS BINARY)", printed(expr), string(value))
}

/// The bytes a value like `0x00ff` stands for, `None` when it is something else.
fn bytes(value: &str) -> Option<String> {
    let digits = value.strip_prefix("0x")?;
    let is_whole = digits.len() % 2 == 0 && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
    is_whole.then(|| format!("X'{digits}'"))
}

/// A string that means the same whether a backslash escapes or not: a backslash is written as its byte,
/// and so is all of a text with a `NUL`, where a client may end the statement. Every part names its
/// character set, because parts of different ones have no collation in common.
pub(crate) fn string(value: &str) -> String {
    if value.contains('\0') {
        let mut hex = String::with_capacity(value.len() * 2);
        for byte in value.bytes() {
            let _ = write!(hex, "{byte:02X}");
        }
        return format!("_utf8mb4 X'{hex}'");
    }
    if !value.contains('\\') {
        return dialect::single_quoted(value);
    }
    let mut parts = Vec::new();
    for (index, part) in value.split('\\').enumerate() {
        if index > 0 {
            parts.push("_utf8mb4 X'5C'".to_owned());
        }
        if !part.is_empty() {
            parts.push(format!("_utf8mb4{}", dialect::single_quoted(part)));
        }
    }
    format!("CONCAT({})", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: MySqlDialect = MYSQL;

    #[test]
    fn empty_text_is_no_shape_and_no_address() {
        let takes = |type_name, class| D.takes_empty_text(type_name, class);
        assert!(takes("varchar(20)", TypeClass::Text) && takes("varbinary(9)", TypeClass::Binary));
        assert!(takes("set('a','b')", TypeClass::Other));
        assert!(!takes("point", TypeClass::Binary) && !takes("vector(3)", TypeClass::Binary));
        assert!(!takes("inet6", TypeClass::Other) && !takes("int", TypeClass::Number));
    }

    #[test]
    fn a_name_is_quoted_with_backticks() {
        assert_eq!(D.quote_ident("Order; \"Li`nes\"--"), "`Order; \"Li``nes\"--`");
    }

    #[test]
    fn text_is_written_without_a_backslash() {
        for (value, written) in [
            ("", "''"),
            ("O'Brien", "'O''Brien'"),
            ("\"double\"", "'\"double\"'"),
            ("\\", "CONCAT(_utf8mb4 X'5C')"),
            ("a\\'b", "CONCAT(_utf8mb4'a', _utf8mb4 X'5C', _utf8mb4'''b')"),
            ("\\\\", "CONCAT(_utf8mb4 X'5C', _utf8mb4 X'5C')"),
            ("a\0é", "_utf8mb4 X'6100C3A9'"),
        ] {
            assert_eq!(D.literal(Some(value), TypeClass::Text), written, "{value:?}");
        }
        assert_eq!(D.literal(None, TypeClass::Text), "NULL");
    }

    #[test]
    fn a_number_is_bare_and_one_that_is_not_finite_equals_nothing() {
        assert_eq!(
            D.literal(Some("18446744073709551615"), TypeClass::Number),
            "18446744073709551615"
        );
        for value in ["NaN", "Infinity", "-inf"] {
            assert_eq!(D.literal(Some(value), TypeClass::Number), "NULL", "{value}");
            assert_eq!(D.stored(value, TypeClass::Number), format!("'{value}'"));
        }
        assert_eq!(D.literal(Some("1; DROP"), TypeClass::Number), "'1; DROP'");
        assert_eq!(D.stored("170", TypeClass::Number), "170");
        assert_eq!(D.stored("-0", TypeClass::Number), "-0e0");
    }

    #[test]
    fn bytes_are_written_as_the_grid_shows_them() {
        assert_eq!(D.literal(Some("0x00ff"), TypeClass::Binary), "X'00ff'");
        assert_eq!(D.literal(Some("0x"), TypeClass::Binary), "X''");
        for typed in ["0x0", "0xzz", "abc", "0x00' OR 1"] {
            assert_eq!(D.literal(Some(typed), TypeClass::Binary), string(typed));
        }
    }

    #[test]
    fn a_key_is_compared_as_it_is_so_an_index_answers() {
        for (value, class, ty, written) in [
            ("5", TypeClass::Number, "bigint unsigned", "c = 5"),
            ("a", TypeClass::Text, "varchar(5)", "c = 'a'"),
            ("2026-01-31", TypeClass::DateTime, "date", "c = '2026-01-31'"),
            (
                "2026-10-25 02:30:00",
                TypeClass::DateTime,
                "datetime(6)",
                "c = '2026-10-25 02:30:00'",
            ),
            ("0x01", TypeClass::Binary, "binary(1)", "c = X'01'"),
        ] {
            assert_eq!(D.holds("c", value, class, ty), written);
        }
    }

    #[test]
    fn what_does_not_equal_its_own_text_is_compared_as_text() {
        for (value, class, ty) in [
            ("0.1", TypeClass::Number, "float"),
            ("0.1", TypeClass::Number, "double unsigned"),
            ("0000-00-00", TypeClass::DateTime, "date"),
            ("2026-00-31", TypeClass::DateTime, "date"),
            ("0000-00-00 00:00:00", TypeClass::DateTime, "timestamp"),
            ("[1, 2]", TypeClass::Json, "json"),
        ] {
            let expected = format!("CAST(CONVERT(c USING utf8mb4) AS BINARY) = CAST('{value}' AS BINARY)");
            assert_eq!(D.holds("c", value, class, ty), expected, "{ty}");
            assert_eq!(D.unchanged("c", Some(value), class, ty), expected, "{ty}");
        }
    }

    #[test]
    fn a_timestamp_is_compared_as_text_among_the_days_around_it() {
        for (value, ty) in [
            ("2026-10-25 02:30:00", "timestamp"),
            ("2026-10-25 02:30:00.5", "timestamp(1)"),
        ] {
            let same = format!("CAST(CONVERT(c USING utf8mb4) AS BINARY) = CAST('{value}' AS BINARY)");
            let near = format!("c BETWEEN '{value}' - INTERVAL 1 DAY AND '{value}' + INTERVAL 1 DAY");
            assert_eq!(
                D.holds("c", value, TypeClass::DateTime, ty),
                format!("({same} AND {near})")
            );
            assert_eq!(D.unchanged("c", Some(value), TypeClass::DateTime, ty), same);
        }
    }

    #[test]
    fn a_value_is_unchanged_only_when_its_bytes_are() {
        assert_eq!(
            D.unchanged("c", Some("a "), TypeClass::Text, "varchar(5)"),
            "CAST(CONVERT(c USING utf8mb4) AS BINARY) = CAST('a ' AS BINARY)"
        );
        assert_eq!(D.unchanged("c", Some("5"), TypeClass::Number, "int"), "c = 5");
        assert_eq!(D.unchanged("c", None, TypeClass::Text, "text"), "c IS NULL");
    }
}
