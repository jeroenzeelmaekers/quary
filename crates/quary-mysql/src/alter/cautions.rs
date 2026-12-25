//! What a change to a column takes along or runs into on MySQL and MariaDB, which differ in it.

use quary_core::alter::{Alter, AlterError, Caution, TableEdits, Unsupported, Warning, mentions};
use quary_core::object::ObjectRef;
use quary_core::schema::{Check, ForeignKey, Index, Key, TableStructure};

use super::column;
use crate::dialect::MySqlDialect;

const CHECK_OF_COLUMN: Unsupported = Unsupported {
    what: "drop a check that is written with its column: MODIFY COLUMN without the check takes it away",
};

/// What to know of each change that core has no words of its own for. An error is a change that the server
/// would refuse without saying why.
pub(crate) fn cautions(dialect: MySqlDialect, edits: &TableEdits) -> Result<Vec<Caution>, AlterError> {
    let users = Users { dialect, edits };
    let mut cautions = Vec::new();
    for (at, change) in edits.changes().iter().enumerate() {
        let warnings = match change {
            Alter::DropCheck(name) if dialect.is_mariadb && is_of_a_column(edits.read(), name) => {
                return Err(AlterError::Unsupported {
                    change: Some(at),
                    error: CHECK_OF_COLUMN,
                });
            }
            Alter::DropColumn(column) => users.of_dropped(column),
            Alter::RenameColumn { column, .. } if !users.is_dropped(column) => users.of_renamed(column),
            Alter::SetType { column, type_name, .. } if !users.is_dropped(column) => {
                users.of_retyped(column, type_name)
            }
            Alter::SetNullable {
                column,
                nullable: false,
            } if users.gets_the_present(column) => vec![Warning::FillsWithNow],
            Alter::AddColumn(column) if column.fill.is_some() => vec![Warning::MayKeepFill],
            _ => Vec::new(),
        };
        cautions.extend(warnings.into_iter().map(|warning| Caution {
            change: Some(at),
            warning,
        }));
    }
    Ok(cautions)
}

/// Whether the only check of this name stands in the definition of the column of the same name, where
/// MariaDB's `DROP CONSTRAINT` does not find it.
fn is_of_a_column(read: &TableStructure, name: &str) -> bool {
    let create = read.source.as_ref().map(|source| source.create.as_str());
    let definitions = column::definitions(create.unwrap_or_default());
    let is_only = read.checks.iter().filter(|check| check.name == name).count() == 1;
    is_only
        && definitions
            .get(name)
            .is_some_and(|definition| column::has_check(definition))
}

/// Finds what uses a column and does not go in the same commit.
struct Users<'a> {
    dialect: MySqlDialect,
    edits: &'a TableEdits,
}

impl Users<'_> {
    fn is_dropped(&self, column: &str) -> bool {
        self.goes(&Alter::DropColumn(column.to_owned()))
    }

    fn goes(&self, change: &Alter) -> bool {
        self.edits.changes().contains(change)
    }

    /// Whether a row without a value gets the present time when the column becomes `NOT NULL`, instead of
    /// stopping the change. Both servers do that while they convert a value to a `timestamp`, whatever the
    /// default is, and MariaDB also where the type stays.
    fn gets_the_present(&self, column: &str) -> bool {
        let retyped = self.edits.changes().iter().find_map(|change| match change {
            Alter::SetType {
                column: name,
                type_name,
                ..
            } if name == column => Some(type_name.as_str()),
            _ => None,
        });
        let mut columns = self.edits.read().columns.iter();
        let read = columns.find(|read| read.name == column);
        let type_name = retyped.or(read.map(|read| read.type_name.as_str()));
        !self.is_dropped(column)
            && type_name.is_some_and(column::is_timestamp)
            && (self.dialect.is_mariadb || retyped.is_some())
    }

    /// The server takes along what is only on the column, refuses it for what other columns or tables need, and
    /// for a key on several columns depends on which server it is.
    fn of_dropped(&self, column: &str) -> Vec<Warning> {
        let read = self.edits.read();
        let mut along = Vec::new();
        let mut blocking: Vec<String> = self.foreign_keys(column).map(ForeignKey::handle).collect();
        let primary = read.primary_key.iter().filter(|_| !self.goes(&Alter::DropPrimaryKey));
        let unique = read.unique_keys.iter();
        let unique = unique.filter(|key| !self.goes(&Alter::DropUnique(key.handle())));
        for key in primary.chain(unique).filter(|key| holds(&key.columns, column)) {
            if self.dialect.is_mariadb && key.columns.len() > 1 {
                blocking.push(Key::handle(key));
            } else {
                along.push(Key::handle(key));
            }
        }
        for check in self.checks(column) {
            let others = read.columns.iter().filter(|other| other.name != column);
            if others
                .clone()
                .any(|other| mentions(&check.definition, &other.name, &self.dialect))
            {
                blocking.push(check.handle());
            } else {
                along.push(check.handle());
            }
        }
        let is_plain = |index: &&Index| !index.primary && read.unique_keys.iter().all(|key| key.name != index.name);
        let staying = |index: &&Index| !self.goes(&Alter::DropIndex(index.name.clone()));
        for index in read.indexes.iter().filter(is_plain).filter(staying) {
            if holds(&index.columns, column) {
                along.push(index.name.clone());
            } else if self.is_computed_from(index, column) {
                blocking.push(index.name.clone());
            }
        }
        blocking.extend(self.computed(column));
        let mut warnings = vec![Warning::DeletesOnlyValues];
        warnings.extend((!along.is_empty()).then_some(Warning::TakesAlong(along)));
        warnings.extend((!blocking.is_empty()).then_some(Warning::UsedBy(blocking)));
        let tables = self
            .referencing(column)
            .fold(Vec::new(), |mut tables: Vec<ObjectRef>, foreign| {
                if !tables.contains(&foreign.table) {
                    tables.push(foreign.table.clone());
                }
                tables
            });
        warnings.extend((!tables.is_empty()).then_some(Warning::Referenced(tables)));
        warnings
    }

    /// MariaDB writes the new name where the old one was used, and MySQL refuses.
    fn of_renamed(&self, column: &str) -> Vec<Warning> {
        if self.dialect.is_mariadb {
            return Vec::new();
        }
        let indexes = self.edits.read().indexes.iter();
        let indexes = indexes.filter(|index| {
            !self.goes(&Alter::DropIndex(index.name.clone()))
                && !holds(&index.columns, column)
                && self.is_computed_from(index, column)
        });
        let used_by: Vec<String> = self
            .checks(column)
            .map(Check::handle)
            .chain(self.computed(column))
            .chain(indexes.map(|index| index.name.clone()))
            .collect();
        (!used_by.is_empty())
            .then_some(Warning::UsedBy(used_by))
            .into_iter()
            .collect()
    }

    fn of_retyped(&self, column: &str, type_name: &str) -> Vec<Warning> {
        let mut read = self.edits.read().columns.iter();
        let from = read
            .find(|read| read.name == column)
            .map(|read| read.type_name.as_str());
        let had_labels = from.is_some_and(|from| ["enum(", "set("].iter().any(|kind| from.starts_with(kind)));
        let mut warnings = vec![if had_labels && column::holds_numbers(type_name) {
            Warning::TurnsLabelsIntoPlaces
        } else {
            Warning::ConvertsOnly
        }];
        let own = self.foreign_keys(column).map(ForeignKey::handle);
        let mut linked: Vec<String> = own.collect();
        for foreign in self.referencing(column) {
            let name = foreign.handle();
            if !linked.contains(&name) {
                linked.push(name);
            }
        }
        if !linked.is_empty() {
            warnings.push(if self.dialect.is_mariadb {
                Warning::UsedBy(linked)
            } else {
                Warning::MustMatch(linked)
            });
        }
        warnings
    }

    fn foreign_keys(&self, column: &str) -> impl Iterator<Item = &ForeignKey> {
        let keys = self.edits.read().foreign_keys.iter();
        keys.filter(move |key| holds(&key.columns, column) && !self.goes(&Alter::DropForeignKey(key.handle())))
    }

    /// The foreign keys that point at the column, those of the table itself included.
    fn referencing(&self, column: &str) -> impl Iterator<Item = &ForeignKey> {
        let keys = self.edits.read().referenced_by.iter();
        keys.filter(move |key| {
            let goes = key.table == *self.edits.table() && self.goes(&Alter::DropForeignKey(key.handle()));
            holds(&key.referenced_columns, column) && !goes
        })
    }

    fn checks(&self, column: &str) -> impl Iterator<Item = &Check> {
        let checks = self.edits.read().checks.iter();
        checks.filter(move |check| {
            mentions(&check.definition, column, &self.dialect) && !self.goes(&Alter::DropCheck(check.handle()))
        })
    }

    /// The computed columns that read the column.
    fn computed(&self, column: &str) -> impl Iterator<Item = String> {
        let columns = self.edits.read().columns.iter();
        let columns = columns.filter(move |reader| reader.name != column && !self.is_dropped(&reader.name));
        let reading = columns.filter(move |reader| {
            let generated = reader.generated.as_ref();
            generated.is_some_and(|generated| mentions(&generated.expression, column, &self.dialect))
        });
        reading.map(|reader| reader.name.clone())
    }

    /// Whether the index is on an expression that reads the column. What stands before the columns in its
    /// definition can be of the same name.
    fn is_computed_from(&self, index: &Index, column: &str) -> bool {
        let parts = index.definition.split_once('(').map_or("", |(_, parts)| parts);
        mentions(parts, column, &self.dialect)
    }
}

fn holds(columns: &[String], column: &str) -> bool {
    columns.iter().any(|name| name == column)
}
