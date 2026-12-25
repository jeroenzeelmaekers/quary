//! What staging edits and writing statements need to know of a table.

use std::collections::{HashMap, HashSet};

use crate::object::ObjectRef;
use crate::query::page::query_columns;
use crate::query::{QueryColumn, QueryError, RowIdentity};
use crate::schema::{ColumnInfo, Identity, ReferentialAction, TableStructure};

use super::ChangeError;

/// What the statements need to know of the table. Columns are named by their index in it.
#[derive(Debug)]
pub(super) struct Table {
    pub(super) object: ObjectRef,
    pub(super) identity: RowIdentity,
    pub(super) columns: Vec<QueryColumn>,
    positions: HashMap<String, usize>,
    refused: Vec<Option<Refused>>,
    /// Each column's default expression, for a dialect without a word for it.
    pub(super) defaults: Vec<Option<String>>,
    /// The columns of the identity, empty when rows are addressed by their place.
    pub(super) key: Vec<usize>,
    /// The columns a row has to be read with, besides the key, before it can be changed.
    pub(super) checked: Vec<usize>,
    /// The columns of each primary key, unique key and unique index, the identity's included.
    pub(super) unique: Vec<Vec<usize>>,
    pub(super) self_references: Vec<SelfReference>,
    /// Whether deleting a row can delete or change others of the table, through a reference of its
    /// own or through another table.
    pub(super) deletes_spread: bool,
    pub(super) checks_whole_rows: bool,
    pub(super) resolves_conflicts: bool,
}

#[derive(Clone, Copy, Debug)]
enum Refused {
    Generated,
    AlwaysIdentity,
    LosesType,
}

/// A foreign key of the table that can point at its own rows.
#[derive(Debug)]
pub(super) struct SelfReference {
    /// Those of its columns the table has.
    pub(super) columns: Vec<usize>,
    /// Those of the referenced columns the table has.
    pub(super) referenced: Vec<usize>,
    /// Whether the table has every column of both. A key an inheriting table holds can name columns
    /// of its own, and then values do not tell which row references which.
    pub(super) is_complete: bool,
    /// Whether the server changes `columns` when a referenced row is changed or deleted.
    follows: bool,
    /// Whether the server gives `columns` up when a referenced key changes.
    pub(super) clears: bool,
}

impl Table {
    pub(super) fn new(
        object: ObjectRef,
        structure: &TableStructure,
        identity: RowIdentity,
        checks_whole_rows: bool,
    ) -> Table {
        let columns = query_columns(structure);
        let by_name: HashMap<String, usize> = columns
            .iter()
            .enumerate()
            .map(|(at, column)| (column.name.clone(), at))
            .collect();
        let position = |name: &String| by_name.get(name).copied();
        let positions = |names: &[String]| -> Option<Vec<usize>> {
            let found: Option<Vec<usize>> = names.iter().map(position).collect();
            found.filter(|found| !found.is_empty())
        };
        let key = match &identity {
            RowIdentity::Key(key) => key
                .iter()
                .map(|column| position(&column.name))
                .collect::<Option<Vec<usize>>>()
                .unwrap_or_default(),
            RowIdentity::Locator { .. } => Vec::new(),
        };
        let checked = match &identity {
            RowIdentity::Key(_) => Vec::new(),
            RowIdentity::Locator { checked, .. } => {
                checked.iter().filter_map(|column| position(&column.name)).collect()
            }
        };
        let keys = structure.primary_key.iter().chain(&structure.unique_keys);
        let indexes = structure.indexes.iter().filter(|index| index.unique);
        let mut unique: Vec<Vec<usize>> = Vec::new();
        let listed = keys
            .map(|key| &key.columns)
            .chain(indexes.map(|index| &index.columns))
            .filter_map(|names| positions(names));
        for columns in listed.chain(Some(key.clone()).filter(|key| !key.is_empty())) {
            if !unique.contains(&columns) {
                unique.push(columns);
            }
        }
        let own = structure.foreign_keys.iter().filter(|foreign| {
            foreign.referenced_table == object
                || structure.partition_of.contains(&foreign.referenced_table)
                || structure.referenced_by.contains(foreign)
        });
        let parts: HashSet<&ObjectRef> = structure.parts.iter().collect();
        let of_parts = structure
            .referenced_by
            .iter()
            .filter(|foreign| parts.contains(&foreign.table));
        let to_itself = own.chain(of_parts);
        let deletes_spread = to_itself
            .clone()
            .chain(&structure.referenced_by)
            .any(|foreign| acts(foreign.on_delete));
        let known = |names: &[String]| -> Vec<usize> { names.iter().filter_map(position).collect() };
        let self_references = to_itself
            .map(|foreign| SelfReference {
                columns: known(&foreign.columns),
                referenced: known(&foreign.referenced_columns),
                is_complete: positions(&foreign.columns).is_some() && positions(&foreign.referenced_columns).is_some(),
                follows: acts(foreign.on_update) || clears(foreign.on_delete),
                clears: clears(foreign.on_update),
            })
            .collect();
        Table {
            refused: structure.columns.iter().map(refused).collect(),
            defaults: structure.columns.iter().map(|column| column.default.clone()).collect(),
            object,
            identity,
            columns,
            positions: by_name,
            key,
            checked,
            unique,
            self_references,
            deletes_spread,
            checks_whole_rows,
            resolves_conflicts: structure.resolves_conflicts,
        }
    }

    pub(super) fn position(&self, name: &str) -> Option<usize> {
        self.positions.get(name).copied()
    }

    pub(super) fn known(&self, name: &str) -> Result<usize, ChangeError> {
        self.position(name)
            .ok_or_else(|| QueryError::UnknownColumn(name.to_owned()).into())
    }

    pub(super) fn writable(&self, name: &str) -> Result<usize, ChangeError> {
        let at = self.known(name)?;
        match self.refused.get(at).copied().flatten() {
            Some(Refused::Generated) => Err(ChangeError::Generated(name.to_owned())),
            Some(Refused::AlwaysIdentity) => Err(ChangeError::AlwaysIdentity(name.to_owned())),
            Some(Refused::LosesType) => Err(ChangeError::LosesType(name.to_owned())),
            None => Ok(at),
        }
    }

    /// Whether a value of the column that is not what was read shows that a row is another one. The
    /// server may have changed a column that references the same table, and what is generated from
    /// it, for an earlier statement of the commit.
    pub(super) fn tells_rows_apart(&self, at: usize) -> bool {
        let follows = |reference: &SelfReference| reference.follows && reference.columns.contains(&at);
        let generated = matches!(self.refused.get(at), Some(Some(Refused::Generated)));
        !generated && !self.key.contains(&at) && !self.self_references.iter().any(follows)
    }
}

/// Whether the server changes or deletes the referencing rows, rather than refuse the statement.
pub(super) fn acts(action: ReferentialAction) -> bool {
    !matches!(action, ReferentialAction::NoAction | ReferentialAction::Restrict)
}

pub(super) fn clears(action: ReferentialAction) -> bool {
    matches!(action, ReferentialAction::SetNull | ReferentialAction::SetDefault)
}

fn refused(column: &ColumnInfo) -> Option<Refused> {
    if column.generated.is_some() {
        Some(Refused::Generated)
    } else if column.identity == Some(Identity::Always) {
        Some(Refused::AlwaysIdentity)
    } else if column.loses_type {
        Some(Refused::LosesType)
    } else {
        None
    }
}
