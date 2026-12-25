//! What the staged changes take along, lock or leave behind.

use crate::dialect::Dialect;
use crate::object::ObjectRef;
use crate::schema::{Check, ForeignKey, Index, Key};
use crate::split::{TokenKind, tokens};

use super::super::{Alter, IndexOn, NewIndex, TableEdits, Warning};
use super::Writer;
use super::names::{mentions, way_to_any_name};

impl TableEdits {
    /// Warns of the foreign keys that need what the change at `at` drops and are not dropped
    /// themselves.
    pub(super) fn warn_of_references(&self, writer: &mut Writer<'_>, at: usize, needs: &dyn Fn(&ForeignKey) -> bool) {
        let mut tables: Vec<ObjectRef> = Vec::new();
        for foreign in self
            .read
            .referenced_by
            .iter()
            .filter(|f| needs(f) && !self.is_dropped_key(f))
        {
            if !tables.contains(&foreign.table) {
                tables.push(foreign.table.clone());
            }
        }
        if !tables.is_empty() {
            writer.warn(at, Warning::Referenced(tables));
        }
    }

    pub(super) fn warn_of_drop(&self, writer: &mut Writer<'_>, at: usize, column: &str) {
        let read = &self.read;
        let dialect = writer.dialect;
        if !dialect.keeps_views_working() {
            writer.warn(at, Warning::BreaksViews);
        }
        if writer.has_own_cautions {
            return;
        }
        writer.warn(at, Warning::DeletesValues);
        let holds = |columns: &[String]| columns.iter().any(|name| name == column);
        let gone = |change: Alter| self.changes.contains(&change);
        let mut along: Vec<String> = Vec::new();
        if let Some(key) = read.primary_key.iter().find(|key| holds(&key.columns))
            && !gone(Alter::DropPrimaryKey)
        {
            along.push(key.handle());
        }
        let unique = read.unique_keys.iter().filter(|key| holds(&key.columns));
        along.extend(
            unique
                .map(Key::handle)
                .filter(|name| !gone(Alter::DropUnique(name.clone()))),
        );
        let foreign = read.foreign_keys.iter().filter(|key| holds(&key.columns));
        along.extend(
            foreign
                .map(ForeignKey::handle)
                .filter(|name| !gone(Alter::DropForeignKey(name.clone()))),
        );
        let checks = read
            .checks
            .iter()
            .filter(|check| mentions(&check.definition, column, dialect));
        along.extend(
            checks
                .map(Check::handle)
                .filter(|name| !gone(Alter::DropCheck(name.clone()))),
        );
        let indexes = read
            .indexes
            .iter()
            .filter(|index| !self.is_of_a_key(index) && uses(index, column, dialect));
        along.extend(
            indexes
                .map(|index| index.name.clone())
                .filter(|name| !gone(Alter::DropIndex(name.clone()))),
        );
        if !along.is_empty() {
            writer.warn(at, Warning::TakesAlong(along));
        }
        self.warn_of_references(writer, at, &|foreign| holds(&foreign.referenced_columns));
        self.warn_of_readers(writer, at, column);
    }

    /// Warns of the tables on the other end of a foreign key that the server locks along.
    pub(super) fn warn_of_links(&self, writer: &mut Writer<'_>) {
        for (at, change) in self.each() {
            let (tables, reads): (Vec<&ObjectRef>, bool) = match change {
                Alter::AddForeignKey(foreign) => (vec![&foreign.referenced_table], true),
                Alter::DropForeignKey(name) => {
                    let dropped = self
                        .read
                        .foreign_keys
                        .iter()
                        .filter(|foreign| foreign.handle() == *name);
                    (dropped.map(|foreign| &foreign.referenced_table).collect(), false)
                }
                Alter::DropColumn(column) => (self.referenced_from(column).collect(), false),
                Alter::SetType { column, .. } if !self.is_dropped(column) => {
                    let referencing =
                        self.read.referenced_by.iter().filter(|foreign| {
                            foreign.referenced_columns.contains(column) && !self.is_dropped_key(foreign)
                        });
                    let referencing = referencing.map(|foreign| &foreign.table);
                    (self.referenced_from(column).chain(referencing).collect(), false)
                }
                _ => continue,
            };
            let mut others: Vec<ObjectRef> = Vec::new();
            for table in tables {
                if *table != self.table && !others.contains(table) {
                    others.push(table.clone());
                }
            }
            if !others.is_empty() {
                writer.warn(at, Warning::LocksOthers { tables: others, reads });
            }
        }
    }

    /// The tables the foreign keys on `column` point at, but for keys that are dropped on their own.
    fn referenced_from<'a>(&'a self, column: &'a String) -> impl Iterator<Item = &'a ObjectRef> {
        self.read
            .foreign_keys
            .iter()
            .filter(move |foreign| {
                foreign.columns.contains(column) && !self.changes.contains(&Alter::DropForeignKey(foreign.handle()))
            })
            .map(|foreign| &foreign.referenced_table)
    }

    /// Warns of the typed expressions that use a name which goes to another column, or can reach one.
    pub(super) fn warn_of_moved(&self, writer: &mut Writer<'_>, moved: &[&str]) {
        if moved.is_empty() {
            return;
        }
        let dialect = writer.dialect;
        for (at, change) in self.each() {
            let typed: Vec<&String> = match change {
                Alter::AddCheck(check) => vec![&check.expression],
                Alter::AddIndex(index) => expressions(index),
                Alter::AddColumn(column) => column.generated.iter().map(|g| &g.expression).collect(),
                Alter::SetDefault { column, default } if !self.is_dropped(column) => default.iter().collect(),
                _ => continue,
            };
            let used: Vec<String> = moved
                .iter()
                .filter(|name| typed.iter().any(|sql| mentions(sql, name, dialect)))
                .map(|name| (*name).to_owned())
                .collect();
            if !used.is_empty() {
                writer.warn(at, Warning::MovedNames(used));
            }
            let through = typed
                .iter()
                .find_map(|sql| way_to_any_name(sql, &self.table.name, dialect));
            if let Some(through) = through {
                writer.warn(at, Warning::MayUseMovedNames(through));
            }
        }
    }

    fn is_dropped(&self, column: &str) -> bool {
        self.changes
            .iter()
            .any(|change| matches!(change, Alter::DropColumn(name) if name == column))
    }

    /// Whether the foreign key goes in this commit, on its own or with one of its columns.
    fn is_dropped_key(&self, foreign: &ForeignKey) -> bool {
        foreign.table == self.table
            && (self.changes.contains(&Alter::DropForeignKey(foreign.handle()))
                || foreign.columns.iter().any(|column| self.is_dropped(column)))
    }

    /// Warns of the computed columns that stay and read `column`.
    pub(super) fn warn_of_readers(&self, writer: &mut Writer<'_>, at: usize, column: &str) {
        let dialect = writer.dialect;
        let readers: Vec<String> = self
            .read
            .columns
            .iter()
            .filter(|reader| reader.name != column && !self.changes.contains(&Alter::DropColumn(reader.name.clone())))
            .filter(|reader| {
                let generated = reader.generated.as_ref();
                generated.is_some_and(|generated| mentions(&generated.expression, column, dialect))
            })
            .map(|reader| reader.name.clone())
            .collect();
        if !readers.is_empty() {
            writer.warn(at, Warning::ReadBy(readers));
        }
    }
}

/// The expressions of an index and its condition.
fn expressions(index: &NewIndex) -> Vec<&String> {
    let parts = index.parts.iter().filter_map(|part| match &part.on {
        IndexOn::Expression(sql) => Some(sql),
        IndexOn::Column(_) => None,
    });
    parts.chain(&index.predicate).collect()
}

/// Whether an index uses `column`: as a key, or in the server's text after the table's name.
fn uses(index: &Index, column: &str, dialect: &dyn Dialect) -> bool {
    let definition = index.definition.as_str();
    let method = tokens(definition, dialect.flavor())
        .find(|token| token.kind == TokenKind::Word && token.text(definition).eq_ignore_ascii_case("using"));
    let rest = method.map_or("", |token| &definition[token.range.end..]);
    index.columns.iter().any(|name| name == column) || mentions(rest, column, dialect)
}
