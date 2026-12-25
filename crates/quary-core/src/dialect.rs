//! How one database spells SQL. Every identifier and literal that goes into generated SQL is
//! written by a [`Dialect`], never by hand.

use std::collections::HashMap;
use std::fmt;

use crate::alter::{self, AlterError, Caution, Rebuild, Setting, Step, TableEdits, Unsupported, Written};
use crate::object::{ObjectKind, ObjectRef};
use crate::schema::TableStructure;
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
    /// Whether the place is a number the row carries, as SQLite's `rowid` is, instead of where it
    /// lies. An update then leaves a row where it was, so the place alone puts the rows in order. It
    /// is not the row's for good: the number of a deleted row can go to a new one, and SQLite's
    /// `VACUUM` may number the rows of a table without an `INTEGER PRIMARY KEY` again. Nothing in the
    /// place shows either, so a statement has to require every column of the row to be unchanged, and
    /// a row can only be changed when all of them were read.
    pub stays: bool,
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

/// How long a name can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameLimit {
    /// In UTF-8.
    Bytes(usize),
    Characters(usize),
}

impl NameLimit {
    pub fn fits(self, name: &str) -> bool {
        match self {
            NameLimit::Bytes(most) => name.len() <= most,
            NameLimit::Characters(most) => name.chars().count() <= most,
        }
    }
}

impl fmt::Display for NameLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NameLimit::Bytes(most) => write!(f, "{most} bytes"),
            NameLimit::Characters(most) => write!(f, "{most} characters"),
        }
    }
}

pub trait Dialect: Send + Sync {
    /// How the statement splitter reads this dialect's scripts under the server's default
    /// settings; a [`Syntax`](crate::split::Syntax) made from it can be told of others.
    fn flavor(&self) -> Flavor {
        Flavor::Generic
    }
    fn quote_ident(&self, name: &str) -> String;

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
    /// database has no word for it, as SQLite: an `UPDATE` then writes the column's own default
    /// expression, and an `INSERT` leaves the column out.
    fn default_value(&self) -> Option<&'static str> {
        Some("DEFAULT")
    }

    /// [`stored`](Dialect::stored) for an `UPDATE` of `expr`, a column whose server type is `type_name`.
    /// Where one column holds values of several kinds and `value` can be read as more than one, the cell
    /// keeps the kind it has.
    fn replacing(&self, _expr: &str, value: &str, class: TypeClass, _type_name: &str) -> String {
        self.stored(value, class)
    }

    /// What follows `INSERT` or `UPDATE`, with a space before it, to make the statement fail rather than
    /// replace or skip a row, on a table that
    /// [`resolves_conflicts`](crate::schema::TableStructure::resolves_conflicts).
    fn or_fail(&self) -> &'static str {
        ""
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

    /// The predicate that `text` matches the `LIKE` pattern `pattern` whatever the case of
    /// either, as far as the database can. Both are finished SQL; an `ESCAPE` clause may follow.
    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String;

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

    /// Where the server keeps a row of a relation of `kind`, when the database can tell:
    /// Postgres's `tableoid, ctid`. A row that is updated gets a new place, so it can still move
    /// between two reads.
    fn row_locator(&self, _kind: ObjectKind) -> Option<RowLocator> {
        None
    }

    /// The statements that do `step` to `table`, or that the database has none for it: it never
    /// writes one that does something else. A dialect that only knows the usual spelling calls
    /// [`alter::common`].
    fn alter(&self, _table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
        Err(step.unsupported())
    }

    /// How the database makes the changes of `edits` that it has no statement for, by making the table
    /// again. `None` when [`alter`](Dialect::alter) writes them all, or nothing does. An error stops every
    /// change: a rebuild that is not certain to keep everything is refused.
    fn rebuild(&self, _edits: &TableEdits) -> Result<Option<Rebuild>, AlterError> {
        Ok(None)
    }

    /// The statement that keeps others from changing the structure of `table` until the transaction
    /// ends, while they still read and write its rows. `read` is what the changes were staged on, which
    /// tells whether other tables inherit from it and are changed along.
    fn hold_structure(&self, _table: &ObjectRef, _read: &TableStructure) -> Option<String> {
        None
    }

    /// The statement that limits how long the statements of a transaction wait for a lock. It runs
    /// first in the transaction of a commit and ends with it. Others queue behind a change to a
    /// structure that waits, so a database that waits without end needs one. It takes the place of a
    /// limit the user set for the session, a shorter one too, until the transaction ends.
    fn limit_lock_wait(&self) -> Option<&'static str> {
        None
    }

    /// Whether adding or dropping a foreign key, or changing the type of a column in one, also locks
    /// the table at the other end.
    fn locks_linked_tables(&self) -> bool {
        false
    }

    /// The longest name the database keeps whole.
    fn longest_name(&self) -> Option<NameLimit> {
        None
    }

    /// What the session is set to while the structure of a table is changed, on every database: a limit on
    /// the wait for a lock where no transaction can hold one, or the mode that decides how the statements
    /// are read. `types` are those of the columns that are written, for a setting that only some of them
    /// need.
    fn structure_settings(&self, _types: &[&str]) -> Vec<Setting> {
        Vec::new()
    }

    /// What stands behind the name of each column in the statement that created the table, by that name.
    /// Only for a database that repeats a whole column to change it: it goes along in
    /// [`NewColumn::kept`](crate::alter::NewColumn::kept), so that what the structure has no field for is
    /// repeated too.
    fn written_columns(&self, _read: &TableStructure) -> HashMap<String, String> {
        HashMap::new()
    }

    /// Whether a statement that changes a column repeats all of it, as MySQL's `MODIFY` does. Every change to
    /// the columns then comes as one [`Step::RepeatColumns`].
    fn repeats_columns(&self) -> bool {
        false
    }

    /// What dropping, renaming, retyping and adding columns takes along or runs into, in the words of this
    /// database, for each such change of `edits`. `None` where that is as in Postgres. An error stops every
    /// change.
    fn cautions(&self, _edits: &TableEdits) -> Result<Option<Vec<Caution>>, AlterError> {
        Ok(None)
    }

    /// Whether a new column that needs a value and gets none is filled with an empty one, such as `0`,
    /// instead of refused on a table with rows.
    fn fills_new_columns(&self) -> bool {
        false
    }

    /// Whether the server refuses to drop, or changes along, what a view uses.
    fn keeps_views_working(&self) -> bool {
        true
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

    fn alter(&self, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
        alter::common(self, table, step)
    }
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
