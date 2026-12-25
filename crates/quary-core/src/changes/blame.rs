//! Which staged cells an error of the server is about.

use crate::error::DbError;
use crate::schema::TableStructure;

use super::staged::{NewValue, RowRef, Staged};

impl Staged {
    /// The staged columns of `row` that the server's `error` is about: the one it names, else those
    /// of the constraint it names, else those whose value it quotes as one it cannot read. The only
    /// one there is when it refuses a value without saying which, and empty when nobody can tell or
    /// the error is about another table, which a trigger wrote to.
    pub fn blamed(&self, row: &RowRef, error: &DbError, structure: &TableStructure) -> Vec<String> {
        let staged: Vec<&str> = match row {
            RowRef::Read(key) => self.rows.get(key).map(|row| row.edits.keys().collect::<Vec<_>>()),
            RowRef::Inserted(id) => self.inserted.get(id).map(|row| row.values.keys().collect()),
        }
        .unwrap_or_default()
        .into_iter()
        .map(|&at| self.table.columns[at].name.as_str())
        .collect();
        let of_this_table = error
            .table
            .as_ref()
            .is_none_or(|table| *table == self.table.object || structure.parts.contains(table));
        if !of_this_table {
            return Vec::new();
        }
        let is_blamed = |name: &&str| {
            error.column.as_deref() == Some(*name)
                || error
                    .constraint
                    .as_deref()
                    .is_some_and(|constraint| structure.constrains(constraint, name))
        };
        let named: Vec<&str> = staged.iter().copied().filter(is_blamed).collect();
        let quotes = |name: &&str| match self.cell(row, name) {
            Some(NewValue::Value(text)) => !text.is_empty() && error.message.contains(&format!("\"{text}\"")),
            _ => false,
        };
        let is_of = |class: &str| error.sqlstate.as_deref().is_some_and(|code| code.starts_with(class));
        let refuses_a_value = error.column.is_none() && (is_of("22") || is_of("23"));
        let blamed = if !named.is_empty() {
            named
        } else if staged.len() == 1 && refuses_a_value {
            staged
        } else if is_of("22") {
            staged.into_iter().filter(quotes).collect()
        } else {
            Vec::new()
        };
        blamed.into_iter().map(str::to_owned).collect()
    }
}
