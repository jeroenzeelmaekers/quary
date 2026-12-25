//! How an edited row is addressed: which columns tell it apart, the values it had when it was
//! read, and the predicate that finds it again.
//!
//! [`RowIdentity::resolve`] picks the columns from the table's structure: the row key
//! ([`TableStructure::row_key`]: the primary key, else the first unique key over `NOT NULL`
//! columns), else the dialect's row locator ([`Dialect::row_locator`]), else none, and then the
//! relation is [`ReadOnly`] for a reason the interface can show.
//!
//! A [`TableQuery`](super::TableQuery) given the identity selects its columns even when the tab
//! hides them. [`RowIdentity::locate`] finds them in the result, [`KeyReader::key`] takes the
//! [`RowKey`] of each row as it was read, and [`RowIdentity::predicate`] writes the condition of
//! the `UPDATE` or `DELETE` that changes the row.
//!
//! A predicate matches the row that was read or no row, when it was changed or deleted since. The
//! caller checks that each statement touched exactly one row, and adds
//! [`QueryColumn::unchanged`] for the columns it writes: a row found by its key may hold values
//! that someone else changed. A [`ChangeSet`](crate::changes::ChangeSet) does both.
//!
//! # Printed values
//!
//! A key holds values as the server printed them, so the settings that say how it prints must lose
//! nothing and be the same when the row is read and when the statement runs. Each driver sets them
//! when it connects. A script in a query tab can change them, so before its result is edited the
//! session that read it has to be the one that writes, with those settings as they were when the
//! rows were read and none of them lossy (in Postgres `extra_float_digits` below 1 or a
//! `DateStyle` other than ISO); otherwise the result is read-only. In Postgres two settings the
//! driver leaves alone have to be the same as well: `search_path`, which decides whether a
//! `regclass` prints with its schema and which table or type a bare name means, and `lc_monetary`,
//! which says how `money` prints and is read.
//!
//! # A place reused within one transaction
//!
//! A transaction that created or already truncated a table empties it in place when it truncates it
//! again, so in Postgres a row it inserts next can repeat the whole locator of one it read before.
//! Only the session that ran those statements can have read such a row. A table tab never does, but
//! a script in a query tab can, so before the result of a keyless table is edited, `DELETE`
//! included, the statement also needs [`QueryColumn::unchanged`] for every column of the result.
//! [`ChangeSet::checking_whole_rows`](crate::changes::ChangeSet::checking_whole_rows) writes it so.

use std::fmt;

use crate::dialect::{Dialect, RowLocator};
use crate::grid::Value;
use crate::object::ObjectKind;
use crate::schema::TableStructure;
use crate::type_class::TypeClass;

use super::{QueryColumn, QueryError, checked_name, page};

/// The columns that address one row of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowIdentity {
    /// The columns of the primary key or of a unique key over `NOT NULL` columns, in key order.
    Key(Vec<QueryColumn>),
    /// The place the server keeps the row at.
    Locator {
        place: RowLocator,
        /// The columns to read along with the place, since the row there may be another one by the time
        /// it is changed: all of the table's for a place that [stays](RowLocator::stays), else none.
        checked: Vec<QueryColumn>,
    },
}

/// Why the rows of a table, a view or a result cannot be edited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOnly {
    View,
    MaterializedView,
    ForeignTable,
    /// No key that covers every row, and some of the rows live on another server.
    ForeignParts,
    /// No key, and the database has no row id for the relation.
    NoIdentity,
    /// The server does not check the table's keys, so none of them surely names one row.
    UncheckedKeys,
    /// The result leaves out these columns of the table's key.
    MissingColumns(Vec<String>),
    /// The table's rows are only addressed by their place, which the result leaves out.
    MissingLocator,
}

/// The values that address one row, as the server printed them when the row was read. No two rows
/// one query reads share a key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RowKey(Vec<Box<str>>);

impl RowKey {
    /// The values, in the order of [`RowIdentity::names`].
    pub(crate) fn values(&self) -> &[Box<str>] {
        &self.0
    }
}

/// Where a result holds the columns of a [`RowIdentity`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyReader {
    columns: Vec<(String, usize)>,
}

impl RowIdentity {
    /// What addresses a row of the relation of `kind` that `structure` describes, or why its rows
    /// cannot be edited.
    pub fn resolve(
        structure: &TableStructure,
        kind: ObjectKind,
        dialect: &dyn Dialect,
    ) -> Result<RowIdentity, ReadOnly> {
        if kind == ObjectKind::MaterializedView {
            return Err(ReadOnly::MaterializedView);
        }
        if let Some(key) = key_columns(structure) {
            return Ok(RowIdentity::Key(key));
        }
        if let Some(locator) = page::row_locator(structure, kind, dialect) {
            return Ok(RowIdentity::Locator {
                place: locator,
                checked: if locator.stays {
                    page::query_columns(structure)
                } else {
                    Vec::new()
                },
            });
        }
        Err(match kind {
            ObjectKind::View => ReadOnly::View,
            ObjectKind::ForeignTable => ReadOnly::ForeignTable,
            _ if structure.has_foreign_parts => ReadOnly::ForeignParts,
            _ if structure.has_unchecked_keys => ReadOnly::UncheckedKeys,
            _ => ReadOnly::NoIdentity,
        })
    }

    /// The names of the columns, in the order a [`RowKey`] holds their values.
    pub fn names(&self) -> Vec<&str> {
        match self {
            RowIdentity::Key(columns) => columns.iter().map(|column| column.name.as_str()).collect(),
            RowIdentity::Locator { place, .. } => place.columns.iter().map(|column| column.name).collect(),
        }
    }

    /// Finds the identity's columns in a result, where `position` tells the index of the result
    /// column that holds the table column of a name.
    pub fn locate(&self, position: impl Fn(&str) -> Option<usize>) -> Result<KeyReader, ReadOnly> {
        let mut columns = Vec::new();
        let mut missing = Vec::new();
        for name in self.names() {
            match position(name) {
                Some(at) => columns.push((name.to_owned(), at)),
                None => missing.push(name.to_owned()),
            }
        }
        if missing.is_empty() {
            return Ok(KeyReader { columns });
        }
        Err(match self {
            RowIdentity::Key(_) => ReadOnly::MissingColumns(missing),
            RowIdentity::Locator { .. } => ReadOnly::MissingLocator,
        })
    }

    /// The condition of a `WHERE` that the row read as `key` passes, without the keyword.
    pub fn predicate(&self, key: &RowKey, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let columns: Vec<(String, TypeClass, &str)> = match self {
            RowIdentity::Key(columns) => columns
                .iter()
                .map(|column| {
                    Ok((
                        dialect.quote_ident(checked_name(&column.name)?),
                        column.class,
                        column.ty.as_str(),
                    ))
                })
                .collect::<Result<_, QueryError>>()?,
            RowIdentity::Locator { place, .. } => place
                .columns
                .iter()
                .map(|column| (column.sql.to_owned(), TypeClass::Other, ""))
                .collect(),
        };
        if columns.is_empty() || columns.len() != key.0.len() {
            return Err(QueryError::WrongRowKey);
        }
        let conditions: Vec<String> = columns
            .iter()
            .zip(&key.0)
            .map(|((sql, class, ty), value)| dialect.holds(sql, value, *class, ty))
            .collect();
        Ok(conditions.join(" AND "))
    }
}

impl KeyReader {
    /// The key of `row` as the server sent it, before any edit. A row without a value in one of
    /// the columns cannot be addressed.
    pub fn key(&self, row: &[Value]) -> Result<RowKey, QueryError> {
        self.columns
            .iter()
            .map(|(name, at)| match row.get(*at).and_then(|value| value.as_deref()) {
                Some(value) if value.contains('\0') => Err(QueryError::NulInValue { column: name.clone() }),
                Some(value) => Ok(Box::<str>::from(value)),
                None => Err(QueryError::NullInRowKey { column: name.clone() }),
            })
            .collect::<Result<_, QueryError>>()
            .map(RowKey)
    }
}

/// The row key, unless inheriting tables can hold it a second time.
fn key_columns(structure: &TableStructure) -> Option<Vec<QueryColumn>> {
    if structure.has_inheriting_tables {
        return None;
    }
    let listed = page::query_columns(structure);
    let key: Vec<QueryColumn> = structure
        .row_key()?
        .iter()
        .map(|name| listed.iter().find(|column| column.name == *name).cloned())
        .collect::<Option<_>>()?;
    Some(key).filter(|key| !key.is_empty())
}

impl fmt::Display for ReadOnly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadOnly::View => f.write_str("Read-only: a view has no key that tells its rows apart"),
            ReadOnly::MaterializedView => {
                f.write_str("Read-only: a materialized view only changes when it is refreshed")
            }
            ReadOnly::ForeignTable => f.write_str("Read-only: a foreign table has no key that tells its rows apart"),
            ReadOnly::ForeignParts => f.write_str(
                "Read-only: some of the table's rows live on another server, with no key to tell them apart",
            ),
            ReadOnly::NoIdentity => {
                f.write_str("Read-only: the table has no primary key and no unique key without NULLs")
            }
            ReadOnly::UncheckedKeys => {
                f.write_str("Read-only: the server does not check this table's keys, so two rows can share one")
            }
            ReadOnly::MissingLocator => f.write_str(
                "Read-only: the table has no key for all its rows, and the result does not say which row is which",
            ),
            ReadOnly::MissingColumns(names) => {
                let names: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
                write!(
                    f,
                    "Read-only: the result leaves out {}, which the table's rows are told apart by",
                    names.join(", ")
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::AnsiDialect;
    use crate::grid::SortDir;
    use crate::object::ObjectRef;
    use crate::query::page::tests::{Located, Numbered, column, key};
    use crate::query::{Filter, FilterOp, FilterValue, Sort, TableQuery};

    fn structure() -> TableStructure {
        TableStructure {
            columns: vec![
                column("tenant", TypeClass::Text, false),
                column("id", TypeClass::Number, false),
                column("email", TypeClass::Text, true),
                column("code", TypeClass::Uuid, false),
            ],
            ..TableStructure::default()
        }
    }

    fn keyed(columns: &[&str]) -> TableStructure {
        TableStructure {
            primary_key: Some(key(columns)),
            ..structure()
        }
    }

    fn resolved(structure: &TableStructure) -> RowIdentity {
        RowIdentity::resolve(structure, ObjectKind::Table, &Located).expect("the table has an identity")
    }

    fn row(values: &[Option<&str>]) -> Vec<Value> {
        values.iter().map(|value| value.map(Into::into)).collect()
    }

    fn key_of(identity: &RowIdentity, values: &[&str]) -> RowKey {
        let names = identity.names();
        let reader = identity
            .locate(|name| names.iter().position(|n| *n == name))
            .expect("every column is there");
        let values: Vec<Option<&str>> = values.iter().map(|value| Some(*value)).collect();
        reader.key(&row(&values)).expect("every value is there")
    }

    fn selecting(columns: &[&str], identity: RowIdentity) -> TableQuery {
        let all = page::query_columns(&structure());
        TableQuery {
            identity: Some(identity),
            ..TableQuery::new(
                ObjectRef::new(None, "t"),
                all.into_iter().filter(|c| columns.contains(&c.name.as_str())).collect(),
            )
        }
    }

    #[test]
    fn the_primary_key_comes_before_any_unique_key_or_locator() {
        let table = TableStructure {
            unique_keys: vec![key(&["code"])],
            ..keyed(&["id"])
        };
        let identity = resolved(&table);
        assert_eq!(
            identity,
            RowIdentity::Key(vec![QueryColumn::new("id", "", TypeClass::Number)])
        );
        assert_eq!(
            identity.predicate(&key_of(&identity, &["7"]), &AnsiDialect).as_deref(),
            Ok("\"id\" = 7")
        );
    }

    #[test]
    fn a_composite_key_keeps_its_column_order_and_needs_every_value() {
        let identity = resolved(&keyed(&["id", "tenant"]));
        assert_eq!(identity.names(), ["id", "tenant"]);
        assert_eq!(
            identity
                .predicate(&key_of(&identity, &["7", "O'Brien"]), &AnsiDialect)
                .as_deref(),
            Ok("\"id\" = 7 AND \"tenant\" = 'O''Brien'")
        );
    }

    #[test]
    fn the_first_unique_key_without_nullable_columns_stands_in_for_a_primary_key() {
        let mut table = structure();
        table.unique_keys = vec![key(&["email"]), key(&["tenant", "email"]), key(&["code"]), key(&["id"])];
        assert_eq!(resolved(&table).names(), ["code"]);
        assert!(RowIdentity::resolve(&table, ObjectKind::Table, &AnsiDialect).is_ok());
    }

    #[test]
    fn a_table_whose_unique_keys_allow_null_falls_back_to_the_locator() {
        let mut table = structure();
        table.unique_keys = vec![key(&["email"]), key(&["tenant", "email"])];
        let identity = resolved(&table);
        assert_eq!(identity.names(), ["ctid", "file"]);
        assert_eq!(
            identity
                .predicate(&key_of(&identity, &["(0,1)", "744"]), &Located)
                .as_deref(),
            Ok("ctid = '(0,1)' AND file_of(ctid) = '744'")
        );
    }

    #[test]
    fn a_key_that_inheriting_tables_can_repeat_gives_way_to_the_locator() {
        let mut table = keyed(&["id"]);
        table.has_inheriting_tables = true;
        assert_eq!(resolved(&table).names(), ["ctid", "file"]);
        table.has_foreign_parts = true;
        assert_eq!(
            RowIdentity::resolve(&table, ObjectKind::Table, &Located),
            Err(ReadOnly::ForeignParts)
        );
    }

    #[test]
    fn a_column_is_compared_with_the_value_it_was_read_with() {
        let column = QueryColumn::new("note", "text", TypeClass::Text);
        assert_eq!(
            column.unchanged(Some("a"), &AnsiDialect).as_deref(),
            Ok("\"note\" = 'a'")
        );
        assert_eq!(column.unchanged(None, &AnsiDialect).as_deref(), Ok("\"note\" IS NULL"));
        assert_eq!(
            column.unchanged(Some("a\0"), &AnsiDialect),
            Err(QueryError::NulInValue {
                column: "note".to_owned()
            })
        );
    }

    #[test]
    fn a_key_over_no_columns_or_unknown_ones_is_not_used() {
        let unusable: [&[&str]; 3] = [&[], &["gone"], &["id", "gone"]];
        for columns in unusable {
            assert_eq!(resolved(&keyed(columns)).names(), ["ctid", "file"], "{columns:?}");
        }
    }

    #[test]
    fn a_relation_without_an_identity_is_read_only_and_says_why() {
        let refused = |table: &TableStructure, kind| {
            RowIdentity::resolve(table, kind, &Located).expect_err("the relation is read-only")
        };
        let keyless = structure();
        let foreign = TableStructure {
            has_foreign_parts: true,
            ..structure()
        };
        assert_eq!(refused(&keyless, ObjectKind::View), ReadOnly::View);
        assert_eq!(refused(&keyless, ObjectKind::ForeignTable), ReadOnly::ForeignTable);
        assert_eq!(refused(&foreign, ObjectKind::Table), ReadOnly::ForeignParts);
        assert_eq!(
            refused(&keyed(&["id"]), ObjectKind::MaterializedView),
            ReadOnly::MaterializedView
        );
        assert_eq!(
            RowIdentity::resolve(&keyless, ObjectKind::Table, &AnsiDialect),
            Err(ReadOnly::NoIdentity)
        );
        let unchecked = TableStructure {
            has_unchecked_keys: true,
            ..keyed(&["id"])
        };
        assert_eq!(
            RowIdentity::resolve(&unchecked, ObjectKind::Table, &AnsiDialect),
            Err(ReadOnly::UncheckedKeys)
        );
        let placeless = TableStructure {
            has_no_locator: true,
            ..structure()
        };
        assert_eq!(refused(&placeless, ObjectKind::Table), ReadOnly::NoIdentity);
        assert_eq!(
            page::stable_order(&placeless, ObjectKind::Table, &Located).tiebreak,
            None
        );
        assert_eq!(
            ReadOnly::NoIdentity.to_string(),
            "Read-only: the table has no primary key and no unique key without NULLs"
        );
    }

    #[test]
    fn a_hidden_key_column_is_selected_after_the_shown_ones_and_can_still_sort() {
        let query = TableQuery {
            sort: vec![
                Sort::new("tenant", SortDir::Ascending),
                Sort::new("id", SortDir::Ascending),
            ],
            ..selecting(&["tenant", "email"], resolved(&keyed(&["tenant", "id"])))
        };
        assert_eq!(
            query.to_sql(&AnsiDialect).as_deref(),
            Ok("SELECT \"tenant\", \"email\", \"id\"\nFROM \"t\"\nORDER BY \"tenant\" ASC, \"id\" ASC")
        );
        let shown = selecting(&["tenant", "id"], resolved(&keyed(&["id"])));
        assert_eq!(
            shown.to_sql(&AnsiDialect).as_deref(),
            Ok("SELECT \"tenant\", \"id\"\nFROM \"t\"")
        );
    }

    #[test]
    fn a_hidden_key_column_is_neither_searched_nor_filtered() {
        let query = TableQuery {
            filters: vec![Filter::any_column_contains("a")],
            ..selecting(&["email"], resolved(&keyed(&["id"])))
        };
        let sql = query.to_sql(&AnsiDialect).expect("the query is valid");
        let (_, conditions) = sql.split_once("WHERE").expect("the query has a condition");
        assert!(!conditions.contains("\"id\""), "{sql}");
        let named = TableQuery {
            filters: vec![Filter::new("id", FilterOp::Equal, FilterValue::one("1"))],
            ..query
        };
        assert_eq!(
            named.to_sql(&AnsiDialect),
            Err(QueryError::UnknownColumn("id".to_owned()))
        );
    }

    #[test]
    fn the_locator_is_selected_last_even_after_a_star() {
        let identity = resolved(&structure());
        let listed = selecting(&["email"], identity.clone());
        assert_eq!(
            listed.to_sql(&Located).as_deref(),
            Ok("SELECT \"email\", ctid, file_of(ctid) AS \"file\"\nFROM \"t\"")
        );
        assert_eq!(
            selecting(&[], identity).to_sql(&Located).as_deref(),
            Ok("SELECT *, ctid, file_of(ctid) AS \"file\"\nFROM \"t\"")
        );
        assert_eq!(
            selecting(&[], resolved(&keyed(&["id"]))).to_sql(&Located).as_deref(),
            Ok("SELECT *\nFROM \"t\"")
        );
        assert_eq!(listed.count_sql(&Located).as_deref(), Ok("SELECT COUNT(*)\nFROM \"t\""));
    }

    #[test]
    fn a_place_a_new_row_can_take_is_read_with_every_column() {
        let identity = RowIdentity::resolve(&structure(), ObjectKind::Table, &Numbered).expect("rows have a place");
        let all: Vec<String> = match &identity {
            RowIdentity::Locator { checked, .. } => checked.iter().map(|column| column.name.clone()).collect(),
            RowIdentity::Key(_) => Vec::new(),
        };
        assert_eq!(all, ["tenant", "id", "email", "code"]);
        let sql = selecting(&["email"], identity).to_sql(&Numbered);
        let sql = sql.expect("the query is written");
        for name in all {
            assert!(sql.contains(&format!("\"{name}\"")), "{sql}");
        }
    }

    #[test]
    fn the_key_is_read_from_wherever_the_result_holds_its_columns() {
        let identity = resolved(&keyed(&["tenant", "id"]));
        let result = ["email", "id", "tenant"];
        let reader = identity
            .locate(|name| result.iter().position(|n| *n == name))
            .expect("the key is in the result");
        let first = reader.key(&row(&[None, Some("7"), Some("a")]));
        assert_eq!(first, Ok(key_of(&identity, &["a", "7"])));
        assert_ne!(first, reader.key(&row(&[None, Some("8"), Some("a")])));
    }

    #[test]
    fn a_result_without_the_whole_key_is_read_only_and_names_what_it_leaves_out() {
        let identity = resolved(&keyed(&["tenant", "id"]));
        let missing = identity
            .locate(|name| (name == "tenant").then_some(0))
            .expect_err("the id is missing");
        assert_eq!(missing, ReadOnly::MissingColumns(vec!["id".to_owned()]));
        assert_eq!(
            missing.to_string(),
            "Read-only: the result leaves out \"id\", which the table's rows are told apart by"
        );
    }

    #[test]
    fn a_result_of_a_keyless_table_never_names_the_locator_s_columns() {
        let missing = resolved(&structure())
            .locate(|name| (name == "ctid").then_some(0))
            .expect_err("the locator is not complete");
        assert_eq!(missing, ReadOnly::MissingLocator);
        let message = missing.to_string();
        assert!(!message.contains("ctid") && !message.contains("file"), "{message}");
    }

    #[test]
    fn a_row_without_a_value_in_its_key_cannot_be_addressed() {
        let reader = resolved(&keyed(&["id"]))
            .locate(|_| Some(0))
            .expect("the key is in the result");
        let null = QueryError::NullInRowKey {
            column: "id".to_owned(),
        };
        assert_eq!(reader.key(&row(&[None])), Err(null.clone()));
        assert_eq!(reader.key(&[]), Err(null));
        assert_eq!(
            reader.key(&row(&[Some("a\0")])),
            Err(QueryError::NulInValue {
                column: "id".to_owned()
            })
        );
    }

    #[test]
    fn a_key_of_another_identity_never_writes_a_wider_predicate() {
        let single = resolved(&keyed(&["id"]));
        let pair = resolved(&keyed(&["tenant", "id"]));
        assert_eq!(
            pair.predicate(&key_of(&single, &["7"]), &AnsiDialect),
            Err(QueryError::WrongRowKey)
        );
        assert_eq!(
            RowIdentity::Key(Vec::new()).predicate(&RowKey(Vec::new()), &AnsiDialect),
            Err(QueryError::WrongRowKey)
        );
    }

    #[test]
    fn hostile_names_and_values_stay_inside_their_quotes() {
        let identity = RowIdentity::Key(vec![QueryColumn::new("a\" OR 1=1 --", "text", TypeClass::Text)]);
        assert_eq!(
            identity
                .predicate(&key_of(&identity, &["' OR 1=1 --"]), &AnsiDialect)
                .as_deref(),
            Ok("\"a\"\" OR 1=1 --\" = ''' OR 1=1 --'")
        );
    }
}
