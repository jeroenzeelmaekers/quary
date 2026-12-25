//! How one database spells SQL. Every identifier and literal that goes into generated SQL is
//! written by a [`Dialect`], never by hand.

use crate::complete::needs_quotes;
use crate::form::Form;
use crate::object::{ObjectKind, ObjectRef};
use crate::split::Flavor;
use crate::type_class::TypeClass;

/// One value of a [`RowLocator`]: the SQL that reads it and the name its result column has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocatorColumn {
    pub name: &'static str,
    pub sql: &'static str,
}

impl LocatorColumn {
    /// A column the server names itself.
    pub const fn system(name: &'static str) -> LocatorColumn {
        LocatorColumn { name, sql: name }
    }
}

/// Where the server keeps a row, for a relation without a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowLocator {
    /// The `ORDER BY` keys that tell apart any two rows of a relation within one snapshot.
    pub place: &'static [&'static str],
    /// What addresses a row read earlier: the place and whatever else changes when the place is
    /// given to another row. Together they match the row as it was read or nothing, but for the case
    /// the docs of [`query::identity`](crate::query::identity) describe.
    pub columns: &'static [LocatorColumn],
}

/// How a transaction holds the rows of a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowLock {
    /// What a `SELECT` ends with.
    pub clause: &'static str,
    /// The statement that keeps the transaction from waiting long for rows another one holds.
    pub limit_wait: &'static str,
    /// The SQLSTATE of a wait that took too long.
    pub timed_out: &'static str,
    /// The SQLSTATE of a role that may read the rows but not hold them.
    pub denied: &'static str,
}

pub trait Dialect: Send + Sync {
    /// How the statement splitter reads this dialect's scripts under the server's default
    /// settings; a [`Syntax`](crate::split::Syntax) made from it can be told of others.
    fn flavor(&self) -> Flavor {
        Flavor::Generic
    }
    fn quote_ident(&self, name: &str) -> String;

    /// `name` for SQL a person reads and goes on typing: quoted only when it would mean something
    /// else without quotes, because it has capitals, spaces or signs or is a keyword. Generated SQL
    /// that nobody edits uses [`quote_ident`](Dialect::quote_ident).
    fn ident(&self, name: &str) -> String {
        if is_plain_name(name) && !needs_quotes(name) {
            name.to_owned()
        } else {
            self.quote_ident(name)
        }
    }

    /// A value as the server printed it, or `None` for `NULL`, written as a literal for a
    /// column of `class`.
    fn literal(&self, value: Option<&str>, class: TypeClass) -> String;

    /// `value` as an `INSERT` or `UPDATE` gives it to a column of `class`, so that the column's own
    /// type reads the text. The server may still round or cut the value to what the column holds, as
    /// `numeric(10,2)` does.
    fn stored(&self, value: &str, class: TypeClass) -> String {
        self.literal(Some(value), class)
    }

    /// What an `UPDATE` sets a column to, and an `INSERT` gives it, for its default. `None` when the
    /// database has no word for it, as SQLite: an `INSERT` then leaves the column out.
    fn default_value(&self) -> Option<&'static str> {
        Some("DEFAULT")
    }

    /// The statement that adds a row of nothing but defaults to `table`, a name already written as SQL.
    fn insert_defaults(&self, table: &str) -> String {
        format!("INSERT INTO {table} DEFAULT VALUES")
    }

    /// The clause that returns `limit` rows after skipping `offset`.
    fn limit_offset(&self, limit: u64, offset: u64) -> String;

    /// The placeholder for the bound parameter at `position`, counted from 1.
    fn placeholder(&self, position: usize) -> String;

    /// `expr`, a column of `class`, as text a `LIKE` pattern can be matched against.
    fn as_text(&self, expr: &str, class: TypeClass) -> String;

    /// `expr`, a column of `class` whose server type is `type_name`, in the form `=`, `<`, `IN`,
    /// `BETWEEN` and `ORDER BY` accept next to a [`literal`](Dialect::literal) of that class:
    /// unchanged unless the database cannot compare the type as it is.
    fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String;

    /// [`comparable`](Dialect::comparable) for `=`, `<`, `IN` and `BETWEEN` on a column whose type is a
    /// domain over `type_name`, for a database that finds the operators of a type but not of a domain
    /// over it.
    fn comparable_domain(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
        self.comparable(expr, class, type_name)
    }

    /// `value`, already checked against `class`, as the literal compared with a
    /// [`comparable`](Dialect::comparable) column whose server type is `type_name`. A database
    /// that would read the plain literal as another type, and so miss the value it shows, says here
    /// how to write it.
    fn compared_literal(&self, value: &str, class: TypeClass, _type_name: &str) -> String {
        self.literal(Some(value), class)
    }

    /// Whether a column is equal to a value when it prints as it, as
    /// [`unchanged`](Dialect::unchanged) tells: the type has no equality operator, or one that
    /// answers something else, or it prints values its literals cannot be written from.
    fn equal_when_printed_alike(&self, _class: TypeClass, _type_name: &str) -> bool {
        false
    }

    /// Whether a column of the type `type_name` fills its values up with spaces, which a cast to text
    /// takes off again.
    fn pads_values(&self, _type_name: &str) -> bool {
        false
    }

    /// The predicate that `text` matches the `LIKE` pattern `pattern` whatever the case of
    /// either, as far as the database can. Both are finished SQL; an `ESCAPE` clause may follow.
    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String;

    /// The first `count` characters of `text`, which is SQL for a text.
    fn first_chars(&self, text: &str, count: usize) -> String {
        format!("SUBSTRING({text}, 1, {count})")
    }

    /// The predicate that `expr`, a column of a key, equals `value`, which it was read with, in the
    /// form an index on the column can answer. `type_name` is the column's type as SQL, the way
    /// [`TableStructure`](crate::schema::TableStructure) has it, or empty when it is not known.
    fn holds(&self, expr: &str, value: &str, class: TypeClass, _type_name: &str) -> String {
        format!("{expr} = {}", self.literal(Some(value), class))
    }

    /// The predicate that `expr`, any column, still has the `value` it was read with, `None` for
    /// `NULL`. It works for a type without an equality operator, and never passes for a value the
    /// server prints differently.
    fn unchanged(&self, expr: &str, value: Option<&str>, class: TypeClass, type_name: &str) -> String {
        match value {
            Some(value) => self.holds(expr, value, class, type_name),
            None => format!("{expr} IS NULL"),
        }
    }

    /// Whether the server reads the text it prints for a value of the type `type_name`, so that the
    /// text can be edited and written back.
    fn reads_back(&self, _type_name: &str) -> bool {
        true
    }

    /// Whether empty text is a value of the type `type_name`, which is of `class`. For a type the
    /// dialect does not know the server decides.
    fn takes_empty_text(&self, _type_name: &str, class: TypeClass) -> bool {
        matches!(class, TypeClass::Text | TypeClass::Binary | TypeClass::Other)
    }

    /// How a transaction holds the rows it reads, when the database can: then a query waits for
    /// another transaction that changed them, such as a commit the server is still busy with.
    fn row_lock(&self) -> Option<RowLock> {
        None
    }

    /// How a value of the type `base` is written, for an edit to be checked before it is staged.
    /// `base` is the type's plain name, the one behind a domain: `int4`, `timestamptz`; `class` tells it
    /// from a type of the user's with the same name.
    fn form(&self, _base: &str, _class: TypeClass) -> Form {
        Form::Any
    }

    /// Where the server keeps a row of a relation of `kind`, when the database can tell:
    /// Postgres's `tableoid, ctid`. A row that is updated gets a new place, so it can still move
    /// between two reads.
    fn row_locator(&self, _kind: ObjectKind) -> Option<RowLocator> {
        None
    }

    fn qualified(&self, object: &ObjectRef) -> String {
        match &object.schema {
            Some(schema) => format!("{}.{}", self.quote_ident(schema), self.quote_ident(&object.name)),
            None => self.quote_ident(&object.name),
        }
    }

    fn select_all(&self, object: &ObjectRef) -> String {
        format!("SELECT * FROM {}", self.qualified(object))
    }

    /// A statement that creates `object`, a new one of `kind`, to fill in. It fails rather than
    /// replace one that is there. `None` for a kind the dialect has no such statement for.
    fn create_template(&self, kind: ObjectKind, object: &ObjectRef) -> Option<String> {
        (kind == ObjectKind::View).then(|| view_template(&self.qualified(object)))
    }
}

/// The statement that creates a view under the quoted `name`, to fill in.
pub fn view_template(name: &str) -> String {
    format!("CREATE VIEW {name} AS\nSELECT 1 AS id;\n")
}

/// Standard SQL: `"identifiers"`, `'strings'` with quotes doubled, `LIMIT … OFFSET …` and `?`
/// parameters.
pub struct AnsiDialect;

impl Dialect for AnsiDialect {
    fn quote_ident(&self, name: &str) -> String {
        double_quoted(name)
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        let Some(value) = value else {
            return "NULL".to_owned();
        };
        match class {
            TypeClass::Number if is_plain_number(value) => value.to_owned(),
            TypeClass::Bool => match bool_value(value) {
                Some(true) => "TRUE".to_owned(),
                Some(false) => "FALSE".to_owned(),
                None => single_quoted(value),
            },
            _ => single_quoted(value),
        }
    }

    fn limit_offset(&self, limit: u64, offset: u64) -> String {
        limit_then_offset(limit, offset)
    }

    fn placeholder(&self, _position: usize) -> String {
        "?".to_owned()
    }

    fn as_text(&self, expr: &str, class: TypeClass) -> String {
        match class {
            TypeClass::Text => expr.to_owned(),
            _ => format!("CAST({expr} AS VARCHAR)"),
        }
    }

    fn comparable(&self, expr: &str, _class: TypeClass, _type_name: &str) -> String {
        expr.to_owned()
    }

    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
        format!("LOWER({text}) LIKE LOWER({pattern})")
    }

    fn form(&self, base: &str, class: TypeClass) -> Form {
        Form::of(base, class)
    }
}

/// Whether `name` stays the same without quotes, keywords aside: a lower-case ASCII letter or `_`,
/// then more of them and digits.
fn is_plain_name(name: &str) -> bool {
    let starts = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
    starts
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `name` between double quotes, with the quotes inside it doubled.
pub fn double_quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `value` between single quotes, with the quotes inside it doubled.
pub fn single_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn limit_then_offset(limit: u64, offset: u64) -> String {
    match offset {
        0 => format!("LIMIT {limit}"),
        _ => format!("LIMIT {limit} OFFSET {offset}"),
    }
}

/// Whether `value` is safe to write unquoted: an optional minus, digits, an optional fraction
/// and an optional exponent, and nothing else.
pub fn is_plain_number(value: &str) -> bool {
    let rest = value.strip_prefix('-').unwrap_or(value);
    let (mantissa, exponent) = match rest.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (rest, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(whole)
        && fraction.is_none_or(digits)
        && exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)))
}

/// The boolean a server printed, in any of the spellings servers use.
pub fn bool_value(value: &str) -> Option<bool> {
    match value {
        "t" | "true" | "TRUE" => Some(true),
        "f" | "false" | "FALSE" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_quoted_with_embedded_quotes_doubled() {
        assert_eq!(AnsiDialect.quote_ident("orders"), "\"orders\"");
        assert_eq!(AnsiDialect.quote_ident("Order Lines"), "\"Order Lines\"");
        assert_eq!(AnsiDialect.quote_ident("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(AnsiDialect.quote_ident(""), "\"\"");
    }

    #[test]
    fn a_name_for_a_person_is_quoted_only_where_it_has_to_be() {
        for plain in ["orders", "order_lines", "_tmp", "t2", "name", "status"] {
            assert_eq!(AnsiDialect.ident(plain), plain);
        }
        for quoted in ["Orders", "order", "user", "2fast", "a b", "étage", "a$b", "x\"y", ""] {
            assert_eq!(AnsiDialect.ident(quoted), AnsiDialect.quote_ident(quoted));
        }
    }

    #[test]
    fn a_hostile_identifier_cannot_leave_its_quotes() {
        let hostile = "x\"; DROP TABLE users; --";
        let quoted = AnsiDialect.quote_ident(hostile);
        assert_eq!(quoted, "\"x\"\"; DROP TABLE users; --\"");
        let inner = &quoted[1..quoted.len() - 1];
        assert!(!inner.replace("\"\"", "").contains('"'));
    }

    #[test]
    fn objects_are_qualified_by_their_schema_when_they_have_one() {
        let lines = ObjectRef::new(Some("public"), "Order Lines");
        assert_eq!(AnsiDialect.qualified(&lines), "\"public\".\"Order Lines\"");
        assert_eq!(
            AnsiDialect.select_all(&lines),
            "SELECT * FROM \"public\".\"Order Lines\""
        );
        assert_eq!(
            AnsiDialect.select_all(&ObjectRef::new(None, "notes")),
            "SELECT * FROM \"notes\""
        );
    }

    #[test]
    fn null_is_written_bare_for_every_class() {
        assert_eq!(AnsiDialect.literal(None, TypeClass::Text), "NULL");
        assert_eq!(AnsiDialect.literal(None, TypeClass::Number), "NULL");
        assert_eq!(AnsiDialect.literal(Some("NULL"), TypeClass::Text), "'NULL'");
    }

    #[test]
    fn numbers_are_bare_only_when_they_are_nothing_but_a_number() {
        for plain in ["0", "42", "-7", "3.14", "-0.5", "1e10", "6.02E+23", "1.5e-7"] {
            assert_eq!(AnsiDialect.literal(Some(plain), TypeClass::Number), plain);
        }
        for odd in [
            "", "-", ".5", "5.", "1e", "1e+", "NaN", "Infinity", "$1.00", "1 000", "0x1F", "１２",
        ] {
            assert_eq!(AnsiDialect.literal(Some(odd), TypeClass::Number), format!("'{odd}'"));
        }
        assert_eq!(
            AnsiDialect.literal(Some("1; DROP TABLE users"), TypeClass::Number),
            "'1; DROP TABLE users'"
        );
        assert_eq!(AnsiDialect.literal(Some("1 OR 1=1"), TypeClass::Number), "'1 OR 1=1'");
        assert_eq!(AnsiDialect.literal(Some("42"), TypeClass::Text), "'42'");
    }

    #[test]
    fn booleans_are_keywords_when_recognised() {
        assert_eq!(AnsiDialect.literal(Some("t"), TypeClass::Bool), "TRUE");
        assert_eq!(AnsiDialect.literal(Some("false"), TypeClass::Bool), "FALSE");
        assert_eq!(
            AnsiDialect.literal(Some("true) OR (1=1"), TypeClass::Bool),
            "'true) OR (1=1'"
        );
    }

    #[test]
    fn hostile_text_stays_inside_its_quotes() {
        assert_eq!(AnsiDialect.literal(Some("O'Brien"), TypeClass::Text), "'O''Brien'");
        assert_eq!(
            AnsiDialect.literal(Some("'; DROP TABLE users; --"), TypeClass::Text),
            "'''; DROP TABLE users; --'"
        );
        assert_eq!(AnsiDialect.literal(Some("''"), TypeClass::Json), "''''''");
        assert_eq!(
            AnsiDialect.literal(Some("line\nbreak"), TypeClass::Other),
            "'line\nbreak'"
        );
    }

    #[test]
    fn paging_and_parameters_use_the_standard_forms() {
        assert_eq!(AnsiDialect.limit_offset(1000, 0), "LIMIT 1000");
        assert_eq!(AnsiDialect.limit_offset(1000, 2000), "LIMIT 1000 OFFSET 2000");
        assert_eq!(AnsiDialect.placeholder(1), "?");
        assert_eq!(AnsiDialect.placeholder(12), "?");
    }

    #[test]
    fn only_columns_that_are_not_text_are_cast_to_match_a_pattern() {
        assert_eq!(AnsiDialect.as_text("\"name\"", TypeClass::Text), "\"name\"");
        assert_eq!(
            AnsiDialect.as_text("\"id\"", TypeClass::Number),
            "CAST(\"id\" AS VARCHAR)"
        );
        assert_eq!(
            AnsiDialect.as_text("\"doc\"", TypeClass::Json),
            "CAST(\"doc\" AS VARCHAR)"
        );
    }

    #[test]
    fn standard_sql_compares_every_column_as_it_is_and_folds_case_with_lower() {
        assert_eq!(AnsiDialect.comparable("\"doc\"", TypeClass::Json, "json"), "\"doc\"");
        assert_eq!(
            AnsiDialect.like_ignoring_case("\"name\"", "'%a%'"),
            "LOWER(\"name\") LIKE LOWER('%a%')"
        );
    }

    #[test]
    fn a_value_read_as_null_is_looked_for_with_is_null() {
        let unchanged = |value| AnsiDialect.unchanged("c", value, TypeClass::Number, "int");
        assert_eq!(unchanged(Some("7")), "c = 7");
        assert_eq!(unchanged(None), "c IS NULL");
    }
}
