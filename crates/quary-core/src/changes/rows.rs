//! Edits that treat rows of the table and new rows alike, and copies of either.

use std::collections::HashSet;

use crate::dialect::Dialect;
use crate::schema::{ColumnInfo, TableStructure};

use super::ChangeError;
use super::read::ReadRow;
use super::staged::{InsertId, NewValue, RowRef, Staged};

/// The functions that make a new UUID.
const UUIDS: &[&str] = &[
    "gen_random_uuid",
    "uuid_generate_v1",
    "uuid_generate_v1mc",
    "uuid_generate_v4",
    "uuidv4",
    "uuidv7",
    "uuid",
];

/// A row to edit or to copy: one that was read, or a new one.
#[derive(Clone, Debug)]
pub enum AnyRow {
    Read(ReadRow),
    Inserted(InsertId),
}

/// What a copy of a row takes from it. The rest gets the column's default: what the server numbers
/// or computes, a type whose text it does not read back or does not say all of the value, and the part of
/// a primary or unique key that has a new default for each row. When a default in the key is another for every row there will ever be,
/// such as `gen_random_uuid()`, the copy takes the rest of the key: a date or a tenant stays.
#[derive(Clone, Debug)]
pub struct CopyPlan {
    copied: Vec<String>,
    /// The keys a copy repeats, since no part of them gets a new value by itself. Of an index on an
    /// expression, the expression. A partial index is not one: it may not hold the row at all.
    repeated: Vec<Vec<String>>,
}

impl CopyPlan {
    pub fn new(structure: &TableStructure, dialect: &dyn Dialect) -> CopyPlan {
        let keys = structure.primary_key.iter().chain(&structure.unique_keys);
        let indexes = structure.indexes.iter().filter(|index| index.unique);
        let listed = keys
            .map(|key| (&key.columns, false))
            .chain(indexes.map(|index| (&index.columns, index.predicate.is_some())));
        let mut renewed: HashSet<&str> = HashSet::new();
        let mut repeated: Vec<Vec<String>> = Vec::new();
        for (names, is_partial) in listed {
            let of_key = structure.columns.iter().filter(|c| names.contains(&c.name));
            let varying: Vec<&ColumnInfo> = of_key
                .filter(|c| c.identity.is_some() || c.default.as_deref().is_some_and(varies))
                .collect();
            let unique: Vec<&ColumnInfo> = varying.iter().copied().filter(|c| is_always_new(c)).collect();
            let new = if unique.is_empty() { varying } else { unique };
            if new.is_empty() && !is_partial && !repeated.contains(names) {
                repeated.push(names.clone());
            }
            renewed.extend(new.iter().map(|c| c.name.as_str()));
        }
        repeated.retain(|names| !names.iter().any(|name| renewed.contains(name.as_str())));
        let is_copied = |c: &&ColumnInfo| {
            !is_numbered(c)
                && c.generated.is_none()
                && !c.loses_type
                && dialect.reads_back(&c.type_name)
                && !renewed.contains(c.name.as_str())
        };
        let copied = structure.columns.iter().filter(is_copied);
        CopyPlan {
            copied: copied.map(|c| c.name.clone()).collect(),
            repeated,
        }
    }
}

/// The function the default `sql` calls first, without its schema.
fn called(sql: &str) -> Option<&str> {
    let sql = sql.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
    let (name, _) = sql.split_once('(')?;
    name.rsplit('.').next()
}

/// Whether the server numbers the column by itself.
fn is_numbered(column: &ColumnInfo) -> bool {
    let calls = column.default.as_deref().and_then(called);
    column.identity.is_some() || calls.is_some_and(|name| name.eq_ignore_ascii_case("nextval"))
}

/// Whether the column's default never gives a value it gave before.
fn is_always_new(column: &ColumnInfo) -> bool {
    let calls = column.default.as_deref().and_then(called);
    is_numbered(column) || calls.is_some_and(|name| UUIDS.iter().any(|uuid| uuid.eq_ignore_ascii_case(name)))
}

/// Whether the default `sql` can give each row another value: anything but a plain literal, with or
/// without a cast.
fn varies(sql: &str) -> bool {
    let sql = sql.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '(' | '-' | '+'));
    let word = |word: &str| {
        let start = sql
            .get(..word.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(word));
        start && !sql[word.len()..].starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '(' | '.'))
    };
    let is_literal = sql.starts_with(|c: char| c == '\'' || c.is_ascii_digit());
    !(is_literal || ["true", "false", "null"].into_iter().any(word))
}

impl Staged {
    /// Sets a cell of a row: [`Staged::update`] or [`Staged::update_inserted`].
    pub fn set(&mut self, row: &AnyRow, column: &str, new: NewValue) -> Result<(), ChangeError> {
        match row {
            AnyRow::Read(row) => self.update(row, column, new),
            AnyRow::Inserted(id) => self.update_inserted(*id, column, new),
        }
    }

    /// What a row holds in a column as it is shown: the staged value, else the one that was read. The
    /// edits of a deleted row do not show. `None` for a column that was not read.
    fn shown(&self, row: &AnyRow, column: &str) -> Option<NewValue> {
        let row = match row {
            AnyRow::Read(row) => row,
            AnyRow::Inserted(id) => return self.cell(&RowRef::Inserted(*id), column).cloned(),
        };
        let at = self.table.position(column)?;
        let staged = self.rows.get(row.key()).filter(|staged| !staged.deleted);
        if let Some(edit) = staged.and_then(|staged| staged.edits.get(&at)) {
            return Some(edit.new.clone());
        }
        let value = row.read.get(at)?;
        Some(value.clone().map_or(NewValue::Null, NewValue::Value))
    }

    /// Stages a copy of each of `rows` after the new rows there are, as `plan` says. Returns the keys
    /// that a copy repeats: the server refuses it until one of their columns has another value.
    pub fn duplicate<'a>(&mut self, rows: &[AnyRow], plan: &'a CopyPlan) -> Result<Vec<&'a [String]>, ChangeError> {
        let mut clashes = vec![false; plan.repeated.len()];
        for row in rows {
            let values: Vec<(&str, NewValue)> = plan
                .copied
                .iter()
                .filter_map(|name| Some((name.as_str(), self.shown(row, name)?)))
                .collect();
            for (names, clashes) in plan.repeated.iter().zip(&mut clashes) {
                let is_free = |value: &NewValue| matches!(value, NewValue::Null | NewValue::Default);
                let mut of_key = values.iter().filter(|(name, _)| names.iter().any(|n| n == name));
                *clashes |= !of_key.any(|(_, value)| is_free(value));
            }
            self.insert(values)?;
        }
        let repeated = plan.repeated.iter().zip(clashes);
        Ok(repeated
            .filter(|(_, clashes)| *clashes)
            .map(|(names, _)| &names[..])
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::varies;

    #[test]
    fn only_a_plain_literal_is_the_same_for_every_row() {
        for same in [
            "0",
            "'draft'::mood",
            "(-1)",
            "('-1'::integer)::bigint",
            "true",
            "NULL::text",
        ] {
            assert!(!varies(same), "{same}");
        }
        for new in [
            "gen_random_uuid()",
            "nextval('items_id_seq'::regclass)",
            "CURRENT_TIMESTAMP",
            "(now() AT TIME ZONE 'utc'::text)",
            "null_or_next()",
            "truest",
        ] {
            assert!(varies(new), "{new}");
        }
    }
}
