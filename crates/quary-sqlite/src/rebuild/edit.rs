//! Writes the changed places of a `CREATE TABLE` into its text, and what each column of the new table
//! gets from the old one.

use std::ops::Range;

use quary_core::alter::{Alter, AlterError, NewColumn, NewForeignKey, NewKey, Step, TableEdits, Unsupported, clause};
use quary_core::dialect::Dialect;
use quary_core::schema::{DependentKind, TableSource, TableStructure};

use crate::alter::beside;
use crate::ddl::Text;
use crate::dialect::SqliteDialect;

use super::parse::{self, Column, Constraint, Kind, Table};
use super::{first_value, mentions, order};

pub struct NewTable {
    pub create: String,
    /// Each column that is written, and the value it gets from a row of the old table.
    pub values: Vec<(String, String)>,
    /// The names of the new columns.
    pub added: Vec<String>,
    pub without_row_id: bool,
    /// The new foreign keys, by the names the columns have in the new table.
    pub foreign_keys: Vec<NewForeignKey>,
    /// Whether `values` holds the numbers of the rows.
    pub numbers_rows: bool,
    /// Whether the numbers that were given out before have to be remembered.
    pub keeps_sequence: bool,
}

/// The table of `edits` with its changes, created as `name`, which is finished SQL.
pub fn new_table(
    edits: &TableEdits,
    source: &TableSource,
    dropped: &[&str],
    name: &str,
) -> Result<NewTable, AlterError> {
    let text = Text::of(&source.create);
    let table = parse::table(&text).map_err(|at| not_understood(text.text(at)))?;
    if !agree(edits.read(), &table) {
        return Err(not_understood(text.text(table.name)));
    }
    let mut writer = Writer {
        edits,
        text: &text,
        table: &table,
        dropped,
        gone: Vec::new(),
        patch: Patch::default(),
        added: Vec::new(),
        constraints: Vec::new(),
        foreign_keys: Vec::new(),
    };
    writer
        .patch
        .replace(writer.bytes(&(table.name..table.name + 1)), name.to_owned());
    let is_type = |change: &Alter| matches!(change, Alter::SetType { .. });
    for types in [true, false] {
        let changes = edits.changes().iter().enumerate();
        for (at, change) in changes.filter(|(_, change)| is_type(change) == types) {
            writer.change(at, change)?;
        }
    }
    writer.check_dropped(source)?;
    writer.cut_items()?;
    let mut create = writer
        .patch
        .applied_to(&source.create)
        .ok_or_else(|| not_understood(name))?;
    let (kept, added) = (writer.kept_columns(), &writer.added);
    let new_names = || added.iter().map(|column| column.name.as_str());
    let in_place = kept.iter().map(|column| column.name.as_str()).chain(new_names());
    let mut names = edits.order()?;
    names.retain(|name| !dropped.contains(name));
    names.extend(new_names());
    if !in_place.eq(names.iter().copied()) {
        create = order::arranged(&create, &names).ok_or_else(|| not_understood(name))?;
    }
    let new_text = Text::of(&create);
    let new = parse::table(&new_text).map_err(|at| not_understood(new_text.text(at)))?;
    if !writer.is_as_wanted(&new, &new_text, &names) {
        return Err(not_understood(name));
    }
    writer.check_numbering(&new, &new_text)?;
    if names_the_table(&new, &new_text, &edits.table().name) {
        return Err(AlterError::Unsupported {
            change: None,
            error: Unsupported {
                what: "make a table again while a check or a computed column of it writes the name of the table",
            },
        });
    }
    let row_id = new.row_id(&new_text).map(|column| column.name.as_str());
    let old_row_id = table.row_id(&text).map(|column| column.name.as_str());
    let mut values = Vec::new();
    for column in kept.iter().filter(|column| !column.has(Kind::Generated)) {
        let using = writer.conversion(&column.name);
        let value = using.map_or_else(
            || SqliteDialect.quote_ident(&column.name),
            |sql| format!("({})", sql.trim()),
        );
        let is_number = row_id == Some(column.name.as_str());
        let stays = using.is_none() && old_row_id == row_id;
        let value = if is_number && !stays { never_null(&value) } else { value };
        values.push((column.name.clone(), value));
    }
    let mut numbers_rows = row_id.is_some();
    for column in added.iter().filter(|column| column.generated.is_none()) {
        let is_number = row_id == Some(column.name.as_str());
        if is_number && column.fill.is_none() && column.default.is_none() {
            numbers_rows = false;
            continue;
        }
        let value = first_value(column);
        values.push((column.name.clone(), if is_number { never_null(&value) } else { value }));
    }
    Ok(NewTable {
        values,
        added: added.iter().map(|column| column.name.clone()).collect(),
        without_row_id: new.without_row_id,
        foreign_keys: writer.foreign_keys,
        numbers_rows,
        keeps_sequence: table.is_autoincrement() && new.is_autoincrement(),
        create,
    })
}

/// `value` for the column that is the row's number. SQLite would make up a number for `NULL`, and
/// refuses a text that is none.
fn never_null(value: &str) -> String {
    format!("coalesce({value}, 'NULL')")
}

fn not_understood(near: &str) -> AlterError {
    AlterError::NotUnderstood {
        near: format!("\"{near}\""),
    }
}

/// Whether a check or a computed column says `table.column`: the new table has another name at first, so
/// SQLite would not find it.
fn names_the_table(new: &Table, text: &Text<'_>, table: &str) -> bool {
    let mut of_columns = new
        .every_constraint()
        .filter(|constraint| matches!(constraint.kind, Kind::Check | Kind::Generated))
        .flat_map(|constraint| constraint.tokens.clone());
    of_columns.any(|at| text.is_symbol(at + 1, ".") && text.name(at).eq_ignore_ascii_case(table))
}

/// The tokens of `sql`, whatever stands between them.
fn spelled(sql: &str) -> String {
    let text = Text::of(sql);
    let tokens: Vec<&str> = (0..text.tokens.len()).map(|at| text.text(at)).collect();
    tokens.join(" ")
}

/// The type of a column and everything else about it, in an order of its own.
fn described(column: &Column, text: &Text<'_>) -> (String, Vec<String>) {
    let constraints = column.constraints.iter();
    let mut constraints: Vec<String> = constraints
        .map(|constraint| spelled(text.slice(constraint.tokens.clone())))
        .collect();
    constraints.sort();
    (spelled(text.slice(column.type_name.clone())), constraints)
}

fn same(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// Whether the text says the same as what SQLite says of the table.
fn agree(read: &TableStructure, table: &Table) -> bool {
    let of = |kind: Kind| {
        table
            .every_constraint()
            .filter(move |constraint| constraint.kind == kind)
    };
    let key = table
        .primary_key()
        .map(|key| key.columns.as_slice())
        .unwrap_or_default();
    let read_key = read.primary_key.as_ref().map(|key| key.columns.as_slice());
    let names = table.columns.iter().map(|column| &column.name);
    let foreign = of(Kind::ForeignKey);
    names.eq(read.columns.iter().map(|column| &column.name))
        && same(key, read_key.unwrap_or_default())
        && of(Kind::Check).count() == read.checks.len()
        && of(Kind::ForeignKey).count() == read.foreign_keys.len()
        && foreign
            .zip(&read.foreign_keys)
            .all(|(written, read)| same(&written.columns, &read.columns))
}

struct Writer<'a> {
    edits: &'a TableEdits,
    text: &'a Text<'a>,
    table: &'a Table,
    dropped: &'a [&'a str],
    /// The first token of each constraint that goes.
    gone: Vec<usize>,
    patch: Patch,
    added: Vec<&'a NewColumn>,
    /// The new constraints as SQL.
    constraints: Vec<String>,
    foreign_keys: Vec<NewForeignKey>,
}

impl<'a> Writer<'a> {
    fn change(&mut self, at: usize, change: &'a Alter) -> Result<(), AlterError> {
        let refused = |step: Step| AlterError::Unsupported {
            change: Some(at),
            error: step.unsupported(),
        };
        match change {
            Alter::SetType {
                column,
                type_name,
                using,
            } => {
                let Some(column) = self.kept(column)? else {
                    return Ok(());
                };
                if let Some(using) = using {
                    self.typed(using, || format!("the conversion of \"{}\"", column.name))?;
                }
                let type_name = type_name.trim();
                if column.type_name.is_empty() {
                    self.patch.put(self.end_of_type(column), format!(" {type_name}"));
                } else {
                    self.patch.replace(self.bytes(&column.type_name), type_name.to_owned());
                }
            }
            Alter::SetDefault { column, default } => {
                let Some(column) = self.kept(column)? else {
                    return Ok(());
                };
                self.remove(column, Kind::Default);
                if let Some(default) = default {
                    self.after_type(column, format!(" DEFAULT ({})", default.trim()));
                }
            }
            Alter::SetNullable { column, nullable } => {
                let Some(column) = self.kept(column)? else {
                    return Ok(());
                };
                match (nullable, column.has(Kind::NotNull)) {
                    (true, true) => self.remove(column, Kind::NotNull),
                    (true, false) if self.leaves_the_key(column) => {}
                    (true, false) => {
                        return Err(AlterError::Unsupported {
                            change: Some(at),
                            error: Unsupported {
                                what: "allow NULL in a column of this primary key",
                            },
                        });
                    }
                    (false, stays) => {
                        self.remove(column, Kind::Null);
                        if !stays {
                            self.after_type(column, " NOT NULL".to_owned());
                        }
                    }
                }
            }
            Alter::AddColumn(column) => {
                let taken = self.renamed().find(|(old, _)| old.eq_ignore_ascii_case(&column.name));
                if let Some((old, _)) = taken {
                    return Err(AlterError::Renamed {
                        what: "the new column".to_owned(),
                        name: old.to_owned(),
                    });
                }
                let generated = column.generated.iter().map(|generated| &generated.expression);
                for sql in column.fill.iter().chain(generated) {
                    self.typed(sql, || format!("the value of \"{}\"", column.name))?;
                }
                self.added.push(column);
            }
            Alter::DropPrimaryKey => {
                let key = self.table.primary_key().map(|key| key.tokens.start);
                self.gone.extend(key);
            }
            Alter::DropUnique(name) => {
                let read = self.edits.read().unique_keys.iter();
                let columns: Vec<&Vec<String>> = read
                    .filter(|key| key.handle() == *name)
                    .map(|key| &key.columns)
                    .collect();
                self.drop_constraints(name, |_, constraint| {
                    constraint.kind == Kind::Unique && columns.iter().any(|columns| same(columns, &constraint.columns))
                })?;
            }
            Alter::DropForeignKey(name) => {
                let read = &self.edits.read().foreign_keys;
                self.drop_nth(name, Kind::ForeignKey, |nth| read[nth].handle() == *name)?;
            }
            Alter::DropCheck(name) => {
                let read = &self.edits.read().checks;
                self.drop_nth(name, Kind::Check, |nth| read[nth].handle() == *name)?;
            }
            Alter::AddPrimaryKey(key) => {
                let key = Step::AddPrimaryKey(self.key(key));
                self.constraints.extend(clause(&SqliteDialect, &key));
            }
            Alter::AddUnique(key) => {
                let key = Step::AddUnique(self.key(key));
                self.constraints.extend(clause(&SqliteDialect, &key));
            }
            Alter::AddForeignKey(foreign) => {
                let table = self.edits.table();
                let Some(referenced_table) = beside(table, &foreign.referenced_table) else {
                    return Err(refused(Step::AddForeignKey(foreign.clone())));
                };
                let to_itself = foreign.referenced_table == *table;
                let foreign = NewForeignKey {
                    columns: self.old_names(&foreign.columns),
                    referenced_table,
                    referenced_columns: if to_itself {
                        self.old_names(&foreign.referenced_columns)
                    } else {
                        foreign.referenced_columns.clone()
                    },
                    ..foreign.clone()
                };
                self.foreign_keys.push(foreign.clone());
                self.constraints
                    .extend(clause(&SqliteDialect, &Step::AddForeignKey(foreign)));
            }
            Alter::AddCheck(check) => {
                self.typed(&check.expression, || "the new check".to_owned())?;
                let step = Step::AddCheck(check.clone());
                self.constraints.extend(clause(&SqliteDialect, &step));
            }
            Alter::DropColumn(_)
            | Alter::OrderColumns(_)
            | Alter::RenameTable(_)
            | Alter::RenameColumn { .. }
            | Alter::TableComment(_)
            | Alter::SetComment { .. }
            | Alter::AddIndex(_)
            | Alter::DropIndex(_) => {}
        }
        Ok(())
    }

    fn is_dropped(&self, column: &str) -> bool {
        self.dropped.contains(&column)
    }

    fn kept_columns(&self) -> Vec<&'a Column> {
        let columns = self.table.columns.iter();
        columns.filter(|column| !self.is_dropped(&column.name)).collect()
    }

    /// The column called `name`, `None` when it is dropped.
    fn kept(&self, name: &str) -> Result<Option<&'a Column>, AlterError> {
        if self.is_dropped(name) {
            return Ok(None);
        }
        let found = self.table.columns.iter().find(|column| column.name == name);
        found
            .map(Some)
            .ok_or_else(|| AlterError::UnknownColumn(name.to_owned()))
    }

    fn conversion(&self, column: &str) -> Option<&'a String> {
        self.edits.changes().iter().find_map(|change| match change {
            Alter::SetType {
                column: name, using, ..
            } if name == column => using.as_ref(),
            _ => None,
        })
    }

    /// The columns that get another name after the rebuild, with that name.
    fn renamed(&self) -> impl Iterator<Item = (&'a str, &'a str)> + use<'a> {
        let edits = self.edits;
        edits.changes().iter().filter_map(|change| match change {
            Alter::RenameColumn { column, name } => Some((column.as_str(), name.as_str())),
            _ => None,
        })
    }

    /// The names the columns have until then.
    fn old_names(&self, names: &[String]) -> Vec<String> {
        let old = |name: &String| {
            let found = self.renamed().find(|(old, new)| new == name && !self.is_dropped(old));
            found.map_or_else(|| name.clone(), |(old, _)| old.to_owned())
        };
        names.iter().map(old).collect()
    }

    fn key(&self, key: &NewKey) -> NewKey {
        NewKey {
            name: key.name.clone(),
            columns: self.old_names(&key.columns),
        }
    }

    /// Refuses typed SQL that uses a column that is renamed: it was written with the new name, and runs
    /// before the column has it.
    fn typed(&self, sql: &str, what: impl FnOnce() -> String) -> Result<(), AlterError> {
        let used = self
            .renamed()
            .flat_map(|(old, new)| [new, old])
            .find(|name| mentions(sql, name));
        match used {
            Some(name) => Err(AlterError::Renamed {
                what: what(),
                name: name.to_owned(),
            }),
            None => Ok(()),
        }
    }

    fn bytes(&self, tokens: &Range<usize>) -> Range<usize> {
        let place = |at: usize| self.text.tokens.get(at).map(|token| token.range.clone());
        let start = place(tokens.start).map_or(self.text.sql.len(), |range| range.start);
        let end = tokens
            .end
            .checked_sub(1)
            .and_then(place)
            .map_or(start, |range| range.end);
        start..end
    }

    /// Where the name and the type of `column` end.
    fn end_of_type(&self, column: &Column) -> usize {
        self.bytes(&(column.tokens.start..column.type_name.end)).end
    }

    fn after_type(&mut self, column: &Column, sql: String) {
        let at = self.end_of_type(column);
        self.patch.put(at, sql);
    }

    fn remove(&mut self, column: &Column, kind: Kind) {
        for constraint in column.constraints.iter().filter(|constraint| constraint.kind == kind) {
            let bytes = self.bytes(&constraint.tokens);
            self.patch.cut(self.text.sql, bytes);
        }
    }

    fn drop_constraints(&mut self, name: &str, is_it: impl Fn(usize, &Constraint) -> bool) -> Result<(), AlterError> {
        let all = self.table.every_constraint().enumerate();
        let found: Vec<usize> = all
            .filter(|(at, constraint)| is_it(*at, constraint))
            .map(|(_, constraint)| constraint.tokens.start)
            .collect();
        if found.is_empty() {
            return Err(AlterError::Unknown(name.to_owned()));
        }
        self.gone.extend(found);
        Ok(())
    }

    /// Drops the constraints of `kind` whose place among those of the same kind `is_it`. What was read
    /// of them is in the order they are written, which [`agree`] made certain of.
    fn drop_nth(&mut self, name: &str, kind: Kind, is_it: impl Fn(usize) -> bool) -> Result<(), AlterError> {
        let of_kind = self
            .table
            .every_constraint()
            .filter(|constraint| constraint.kind == kind);
        let starts: Vec<usize> = of_kind
            .enumerate()
            .filter(|(nth, _)| is_it(*nth))
            .map(|(_, constraint)| constraint.tokens.start)
            .collect();
        self.drop_constraints(name, |_, constraint| starts.contains(&constraint.tokens.start))
    }

    fn is_gone(&self, constraint: &Constraint) -> bool {
        self.gone.contains(&constraint.tokens.start)
    }

    /// Refuses to drop a column that a key, a check, a computed column or an index needs and that stays.
    fn check_dropped(&self, source: &TableSource) -> Result<(), AlterError> {
        for dropped in self.dropped {
            let of_columns = self.kept_columns().into_iter().flat_map(|column| &column.constraints);
            let uses = |constraint: &&Constraint| match constraint.kind {
                Kind::Check | Kind::Generated => mentions(self.text.slice(constraint.tokens.clone()), dropped),
                _ => constraint.columns.iter().any(|name| name.eq_ignore_ascii_case(dropped)),
            };
            let user = of_columns
                .chain(&self.table.constraints)
                .filter(|constraint| !self.is_gone(constraint))
                .find(uses);
            let index = source.dependents.iter().find(|dependent| {
                let after_name = dependent.sql.find('(').map_or("", |open| &dependent.sql[open..]);
                dependent.own
                    && dependent.kind == DependentKind::Index
                    && !self.edits.changes().contains(&Alter::DropIndex(dependent.name.clone()))
                    && mentions(after_name, dropped)
            });
            let by = match (user, index) {
                (Some(constraint), _) if !constraint.name.is_empty() => {
                    format!("the constraint \"{}\"", constraint.name)
                }
                (Some(constraint), _) => self.text.slice(constraint.tokens.clone()).to_owned(),
                (None, Some(index)) => format!("the index \"{}\"", index.name),
                (None, None) => continue,
            };
            return Err(AlterError::StillUsed {
                what: format!("the column \"{dropped}\""),
                by,
            });
        }
        Ok(())
    }

    /// Takes out what is dropped, with the commas that are left over, and puts in what is new.
    fn cut_items(&mut self) -> Result<(), AlterError> {
        let (text, table) = (self.text, self.table);
        let mut items: Vec<(&Range<usize>, bool)> = Vec::new();
        let mut last_column = None;
        for column in &table.columns {
            let stays = !self.is_dropped(&column.name);
            items.push((&column.tokens, stays));
            if !stays {
                continue;
            }
            last_column = Some(&column.tokens);
            for constraint in column
                .constraints
                .iter()
                .filter(|constraint| self.gone.contains(&constraint.tokens.start))
            {
                let bytes = self.bytes(&constraint.tokens);
                self.patch.cut(text.sql, bytes);
            }
        }
        for constraint in &table.constraints {
            items.push((&constraint.tokens, !self.is_gone(constraint)));
        }
        let last_kept = items.iter().rposition(|(_, stays)| *stays);
        let (Some(last_column), Some(last_kept)) = (last_column, last_kept) else {
            return Err(AlterError::NoColumns);
        };
        let mut needs_comma = false;
        for (at, (tokens, stays)) in items.iter().enumerate() {
            needs_comma |= *stays;
            if !stays {
                let bytes = self.bytes(tokens);
                self.patch.cut(text.sql, bytes);
            }
            if text.is_symbol(tokens.end, ",") {
                if needs_comma && at < last_kept {
                    needs_comma = false;
                } else {
                    let comma = self.bytes(&(tokens.end..tokens.end + 1));
                    self.patch.cut(text.sql, comma);
                }
            }
        }
        let line = |sql: String| format!(",\n  {sql}");
        let columns = self.added.iter().map(|column| Step::AddColumn((*column).clone()));
        let columns: String = columns
            .filter_map(|step| clause(&SqliteDialect, &step))
            .map(line)
            .collect();
        let constraints: String = self.constraints.iter().cloned().map(line).collect();
        let (after_columns, after_all) = (self.bytes(last_column).end, self.bytes(items[last_kept].0).end);
        self.patch.put(after_columns, columns);
        self.patch.put(after_all, constraints);
        Ok(())
    }

    /// What [`described`] has to say of a column in the new table.
    fn expected(&self, column: &Column) -> (String, Vec<String>) {
        let mut type_name = spelled(self.text.slice(column.type_name.clone()));
        let mut replaced = Vec::new();
        let mut constraints = Vec::new();
        for change in self.edits.changes() {
            match change {
                Alter::SetType {
                    column: name,
                    type_name: new,
                    ..
                } if *name == column.name => type_name = spelled(new),
                Alter::SetDefault { column: name, default } if *name == column.name => {
                    replaced.push(Kind::Default);
                    constraints.extend(default.iter().map(|sql| spelled(&format!("DEFAULT ({sql})"))));
                }
                Alter::SetNullable { column: name, nullable } if *name == column.name => {
                    if *nullable {
                        replaced.push(Kind::NotNull);
                    } else {
                        replaced.push(Kind::Null);
                        constraints.extend((!column.has(Kind::NotNull)).then(|| "NOT NULL".to_owned()));
                    }
                }
                _ => {}
            }
        }
        let stay = column.constraints.iter();
        let stay = stay.filter(|constraint| !self.is_gone(constraint) && !replaced.contains(&constraint.kind));
        constraints.extend(stay.map(|constraint| spelled(self.text.slice(constraint.tokens.clone()))));
        constraints.sort();
        (type_name, constraints)
    }

    /// Whether `new`, as it is read from the finished `text`, has all that stays and all that is new, and
    /// nothing else, with its columns in the order of `names`.
    fn is_as_wanted(&self, new: &Table, text: &Text<'_>, names: &[&str]) -> bool {
        let kept = self.kept_columns();
        let is_as_added = |now: &Column| {
            let added = self.added.iter().find(|column| column.name == now.name);
            let sql = added.and_then(|column| clause(&SqliteDialect, &Step::AddColumn((*column).clone())));
            sql.is_some_and(|sql| spelled(&sql) == spelled(text.slice(now.tokens.clone())))
        };
        let columns_as_wanted = new
            .columns
            .iter()
            .map(|column| column.name.as_str())
            .eq(names.iter().copied())
            && new
                .columns
                .iter()
                .all(|now| match kept.iter().find(|old| old.name == now.name) {
                    Some(old) => self.expected(old) == described(now, text),
                    None => is_as_added(now),
                });
        let stay = self
            .table
            .constraints
            .iter()
            .filter(|constraint| !self.is_gone(constraint));
        let mut wanted: Vec<String> = stay
            .map(|constraint| spelled(self.text.slice(constraint.tokens.clone())))
            .chain(self.constraints.iter().map(|sql| spelled(sql)))
            .collect();
        let of_the_table = new.constraints.iter();
        let mut constraints: Vec<String> = of_the_table
            .map(|constraint| spelled(text.slice(constraint.tokens.clone())))
            .collect();
        wanted.sort();
        constraints.sort();
        columns_as_wanted && wanted == constraints && new.without_row_id == self.table.without_row_id
    }

    /// Whether the column is in the primary key, which goes, and not in a new one.
    fn leaves_the_key(&self, column: &Column) -> bool {
        let changes = self.edits.changes();
        let keyed = |change: &Alter| match change {
            Alter::AddPrimaryKey(key) => self.old_names(&key.columns).contains(&column.name),
            _ => false,
        };
        changes.contains(&Alter::DropPrimaryKey) && !changes.iter().any(keyed)
    }

    /// Refuses to end the numbering of the rows while the column stays their key: it would hold `NULL` for
    /// every row that is added without a number.
    fn check_numbering(&self, new: &Table, text: &Text<'_>) -> Result<(), AlterError> {
        let old = self
            .table
            .row_id(self.text)
            .filter(|column| !self.is_dropped(&column.name));
        let Some(old) = old.filter(|_| new.row_id(text).is_none()) else {
            return Ok(());
        };
        let is_the_key = |key: &Constraint| same(&key.columns, std::slice::from_ref(&old.name));
        if !new.primary_key().is_some_and(is_the_key) {
            return Ok(());
        }
        let retypes = |change: &Alter| matches!(change, Alter::SetType { column, .. } if *column == old.name);
        Err(AlterError::Unsupported {
            change: self.edits.changes().iter().position(retypes),
            error: Unsupported {
                what: "number the rows by a column of another type. INTEGER already holds 64 bits, so leave it, or \
                       drop the primary key too",
            },
        })
    }
}

/// Changes to a text, each at a place of the text as it was.
#[derive(Default)]
struct Patch(Vec<(Range<usize>, String)>);

impl Patch {
    fn replace(&mut self, range: Range<usize>, by: String) {
        self.0.push((range, by));
    }

    fn put(&mut self, at: usize, sql: String) {
        self.0.push((at..at, sql));
    }

    /// Takes `range` out with the spaces before it. A line break stays, since it can end a comment.
    fn cut(&mut self, text: &str, range: Range<usize>) {
        let before = text[..range.start].trim_end_matches([' ', '\t']).len();
        self.0.push((before..range.end, String::new()));
    }

    /// `None` when two changes are in each other's way.
    fn applied_to(&self, text: &str) -> Option<String> {
        let mut changes: Vec<&(Range<usize>, String)> = self.0.iter().collect();
        changes.sort_by_key(|(range, _)| (range.start, range.end));
        let mut applied = String::with_capacity(text.len());
        let mut at = 0;
        for (range, by) in changes {
            push_apart(&mut applied, text.get(at..range.start)?);
            push_apart(&mut applied, by);
            at = range.end;
        }
        push_apart(&mut applied, text.get(at..)?);
        Some(applied)
    }
}

/// Adds `next` with a space before it where two words would become one: SQL needs none between
/// `varchar(20)` and `NOT NULL`.
fn push_apart(sql: &mut String, next: &str) {
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$') || !c.is_ascii();
    if sql.chars().next_back().is_some_and(is_word) && next.chars().next().is_some_and(is_word) {
        sql.push(' ');
    }
    sql.push_str(next);
}
