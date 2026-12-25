//! The staged changes as statements, in the order the [module](super) describes.

mod columns;
mod names;
mod order;
mod warn;

use std::collections::HashSet;

use crate::changes::{Change, Statement};
use crate::dialect::Dialect;
use crate::object::{ObjectKind, ObjectRef};
use crate::schema::{ColumnInfo, Index};

use super::{
    Alter, AlterError, Caution, ColumnEdit, Cost, IndexOn, Kept, NewColumn, NewForeignKey, Proof, Retype, Setting,
    Step, TableEdits, Warning, check,
};
use columns::change_columns;
use names::{moved, names, refuse_moved};

pub use names::mentions;

/// What a commit of [`TableEdits`] runs, and what to know first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Each is for the changes [`Change::Alter`] names. A change can take several.
    pub statements: Vec<Statement>,
    /// What the session is set to before the transaction and gets back after it.
    pub settings: Vec<Setting>,
    /// What has to hold for the commit to go through.
    pub checks: Vec<Proof>,
    pub cautions: Vec<Caution>,
    /// See [`Rebuild::names`](super::Rebuild::names).
    pub names: Vec<(String, String)>,
}

impl Plan {
    /// What a commit runs, to show before it does, with a note of what is left out: the statements that
    /// change something, and the checks. `in_transaction` where the database takes back changes to a
    /// structure.
    pub fn script(&self, in_transaction: bool) -> String {
        let mut lines: Vec<String> = self.settings.iter().map(|setting| setting.to(&setting.value)).collect();
        if in_transaction {
            lines.push("BEGIN".to_owned());
        }
        for done in 0..=self.statements.len() {
            if let Some(before) = done.checked_sub(1) {
                lines.push(self.statements[before].sql.clone());
            }
            lines.extend(self.checks_after(done).map(|check| check.sql.clone()));
        }
        if in_transaction {
            lines.push("COMMIT".to_owned());
        }
        let mut script = lines.iter().map(|line| format!("{line};\n")).collect::<String>();
        for setting in &self.settings {
            if !setting.keeps.is_empty() {
                let kept = setting.keeps.join(", ");
                script.push_str(&format!(
                    "-- {} keeps {kept} where the session has them\n",
                    setting.name
                ));
            }
            script.push_str(&format!("-- {} goes back to what it was\n", setting.name));
        }
        if !self.statements.is_empty() {
            script.push_str("-- Not shown: what locks the table, and what reads its structure and the settings\n");
        }
        script
    }

    /// The checks that run once the first `done` statements have.
    pub(super) fn checks_after(&self, done: usize) -> impl Iterator<Item = &Proof> {
        let all = self.statements.len();
        self.checks
            .iter()
            .filter(move |check| check.after.map_or(all, |after| after.min(all)) == done)
    }
}

/// The names the columns of a table will have.
pub(super) struct Names<'a>(HashSet<&'a str>);

impl Names<'_> {
    /// Whether `columns` are some of them.
    pub(super) fn hold(&self, columns: &[String]) -> Result<(), AlterError> {
        if columns.is_empty() {
            return Err(AlterError::NoColumns);
        }
        match columns.iter().find(|column| !self.0.contains(column.as_str())) {
            Some(missing) => Err(AlterError::UnknownColumn(missing.clone())),
            None => Ok(()),
        }
    }
}

pub(super) fn unique_names<'a>(names: impl Iterator<Item = &'a str>) -> Result<Names<'a>, AlterError> {
    let mut seen = HashSet::new();
    for name in names {
        if !seen.insert(name) {
            return Err(AlterError::DuplicateColumn(name.to_owned()));
        }
    }
    Ok(Names(seen))
}

pub(super) fn referencing(
    foreign: &NewForeignKey,
    table: &ObjectRef,
    columns: &Names<'_>,
    dialect: &dyn Dialect,
) -> Result<(), AlterError> {
    check::given_name(foreign.name.as_ref(), dialect)?;
    check::name(&foreign.referenced_table.name, dialect)?;
    columns.hold(&foreign.columns)?;
    if foreign.referenced_columns.is_empty() {
        return Ok(());
    }
    if foreign.referenced_columns.len() != foreign.columns.len() {
        return Err(AlterError::ReferencedColumns);
    }
    if foreign.referenced_table == *table {
        return columns.hold(&foreign.referenced_columns);
    }
    foreign
        .referenced_columns
        .iter()
        .try_for_each(|name| check::name(name, dialect))
}

/// A column that was read, and the index and value of each change to it.
struct Column<'a> {
    read: &'a ColumnInfo,
    dropped: Option<usize>,
    renamed: Option<(usize, &'a str)>,
    retyped: Option<(usize, &'a str, Option<&'a String>)>,
    default: Option<(usize, Option<&'a String>)>,
    nullable: Option<(usize, bool)>,
    comment: Option<(usize, Option<&'a String>)>,
    /// See [`Kept::sql`].
    written: Option<String>,
}

impl<'a> Column<'a> {
    fn new(read: &'a ColumnInfo) -> Column<'a> {
        Column {
            read,
            dropped: None,
            renamed: None,
            retyped: None,
            default: None,
            nullable: None,
            comment: None,
            written: None,
        }
    }

    /// The column as it was read, but for a new name.
    fn unchanged(&self) -> NewColumn {
        let read = NewColumn::from(self.read);
        NewColumn {
            name: self.name().to_owned(),
            kept: self.written.clone().map(|sql| {
                Box::new(Kept {
                    sql,
                    read: read.clone(),
                })
            }),
            ..read
        }
    }

    fn name(&self) -> &'a str {
        self.renamed.map_or(self.read.name.as_str(), |(_, name)| name)
    }

    fn check(&self, dialect: &dyn Dialect) -> Result<(), AlterError> {
        let name = self.name();
        if self.renamed.is_some() {
            check::name(name, dialect)?;
        }
        if let Some((_, type_name, using)) = self.retyped {
            check::type_name(name, type_name, dialect)?;
            if let Some(using) = using {
                if self.read.generated.is_some() {
                    return Err(AlterError::ServerValue(name.to_owned()));
                }
                check::expression(using, || format!("the conversion of \"{name}\""))?;
            }
        }
        if let Some((_, Some(default))) = self.default {
            if self.read.identity.is_some() || self.read.generated.is_some() {
                return Err(AlterError::ServerValue(name.to_owned()));
            }
            check::expression(default, || format!("the default of \"{name}\""))?;
        }
        match self.comment {
            Some((_, comment)) => check::comment(comment),
            None => Ok(()),
        }
    }
}

struct Writer<'a> {
    edits: &'a TableEdits,
    dialect: &'a dyn Dialect,
    plan: Plan,
    /// The changes that a [rebuild](Dialect::rebuild) makes.
    done: Vec<usize>,
    /// Whether a statement so far keeps others from reading the table until the commit.
    blocks_reads: bool,
    /// The types of the columns that were written so far.
    types: Vec<String>,
    /// Whether the dialect says itself what a change takes along or runs into.
    has_own_cautions: bool,
}

impl Writer<'_> {
    fn is_done(&self, change: usize) -> bool {
        self.done.contains(&change)
    }

    /// Starts with the statements that make the table again, when some of the changes need that.
    fn rebuild(&mut self) -> Result<(), AlterError> {
        let Some(rebuild) = self.dialect.rebuild(self.edits)? else {
            return Ok(());
        };
        let statement = |sql: String| Statement {
            sql,
            change: Change::Alter(rebuild.done.clone()),
            rows: None,
        };
        self.plan.statements = rebuild.statements.into_iter().map(statement).collect();
        self.plan.settings = rebuild.settings;
        self.plan.checks = rebuild.checks;
        self.plan.cautions = rebuild.cautions;
        self.plan.names = rebuild.names;
        self.done = rebuild.done;
        Ok(())
    }

    fn step(&mut self, change: usize, step: Step) -> Result<(), AlterError> {
        self.write(&[change], &step)
    }

    /// Changes the types of columns in one step, after asking for each alone, which tells the one the
    /// database cannot do.
    fn retype(&mut self, changes: &[usize], types: Vec<Retype>) -> Result<(), AlterError> {
        if changes.iter().all(|change| self.is_done(*change)) {
            return Ok(());
        }
        for (change, one) in changes.iter().zip(&types) {
            self.ask(*change, &Step::ChangeTypes(vec![one.clone()]))?;
        }
        self.write(changes, &Step::ChangeTypes(types))
    }

    /// The error of a step the database cannot do. Nothing is written.
    fn ask(&self, change: usize, step: &Step) -> Result<(), AlterError> {
        match self.dialect.alter(&self.edits.table, step) {
            Ok(_) => Ok(()),
            Err(error) => Err(AlterError::Unsupported {
                change: Some(change),
                error,
            }),
        }
    }

    fn write(&mut self, changes: &[usize], step: &Step) -> Result<(), AlterError> {
        self.write_at_cost_of(changes, changes, step)
    }

    /// Writes `step` for `changes`, of which only `costly` get a warning of what it costs.
    fn write_at_cost_of(&mut self, changes: &[usize], costly: &[usize], step: &Step) -> Result<(), AlterError> {
        if changes.iter().all(|change| self.is_done(*change)) {
            return Ok(());
        }
        self.refuse_renamed(step)?;
        let written = self
            .dialect
            .alter(&self.edits.table, step)
            .map_err(|error| AlterError::Unsupported {
                change: changes.first().copied(),
                error,
            })?;
        self.types.extend(types_of(step).map(str::to_owned));
        for written in written {
            self.plan.statements.push(Statement {
                sql: written.sql,
                change: Change::Alter(changes.to_vec()),
                rows: None,
            });
            self.blocks_reads |= written.blocks_reads;
            let reads = !self.blocks_reads;
            let warning = match written.cost {
                Cost::Brief => continue,
                Cost::Scans => Warning::Scans { reads },
                Cost::BuildsIndex => Warning::BuildsIndex { reads },
                Cost::Rewrites if reads => Warning::Copies,
                Cost::Rewrites => Warning::Rewrites,
            };
            for change in costly {
                self.warn(*change, warning.clone());
            }
        }
        Ok(())
    }

    /// Refuses to repeat the text of a column that names another one which has a new name by now.
    fn refuse_renamed(&self, step: &Step) -> Result<(), AlterError> {
        let repeated: Vec<&NewColumn> = match step {
            Step::ChangeColumn { column, .. } => vec![column],
            Step::ChangeTypes(types) => types.iter().map(|new| &new.column).collect(),
            Step::RepeatColumns(columns) => columns.iter().map(|new| &new.column).collect(),
            Step::MoveColumns(moves) => moves.iter().map(|moved| &moved.column).collect(),
            _ => return Ok(()),
        };
        for column in repeated {
            let Some(kept) = &column.kept else { continue };
            for change in &self.edits.changes {
                if let Alter::RenameColumn { column: old, .. } = change
                    && !self.edits.changes.contains(&Alter::DropColumn(old.clone()))
                    && names(&kept.sql, old, self.dialect)
                {
                    return Err(AlterError::Renamed {
                        what: format!("the definition of \"{}\"", column.name),
                        name: old.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Warns that what knows a column or the table by its old name does not find it any more.
    fn warn_of_name(&mut self, change: usize) {
        self.warn(
            change,
            if self.dialect.keeps_views_working() {
                Warning::KeepsOldName
            } else {
                Warning::BreaksViews
            },
        );
    }

    fn warn(&mut self, change: usize, warning: Warning) {
        let caution = Caution {
            change: Some(change),
            warning,
        };
        if !self.plan.cautions.contains(&caution) {
            self.plan.cautions.push(caution);
        }
    }
}

impl TableEdits {
    /// The statements that make the staged changes, and what they lock, rewrite or lose. Nothing is
    /// written when one of the changes cannot be.
    pub fn plan(&self, dialect: &dyn Dialect) -> Result<Plan, AlterError> {
        if !matches!(
            self.read.kind,
            None | Some(ObjectKind::Table | ObjectKind::PartitionedTable)
        ) {
            return Err(AlterError::NotATable);
        }
        self.order()?;
        let mut columns = self.columns()?;
        let mut written = dialect.written_columns(&self.read);
        for column in &mut columns {
            column.written = written.remove(&column.read.name);
        }
        for column in columns.iter().filter(|column| column.dropped.is_none()) {
            column.check(dialect)?;
        }
        let added: Vec<(usize, &NewColumn)> = self
            .each()
            .filter_map(|(at, change)| match change {
                Alter::AddColumn(column) => Some((at, column)),
                _ => None,
            })
            .collect();
        for (_, column) in &added {
            check::column(column, dialect)?;
        }
        self.check_others(&columns, &added, dialect)?;
        let moved = moved(&columns, &added);
        refuse_moved(&moved, &self.table.name, &columns, &added, dialect)?;
        let own = dialect.cautions(self)?;
        let mut writer = Writer {
            edits: self,
            dialect,
            plan: Plan::default(),
            done: Vec::new(),
            blocks_reads: false,
            types: Vec::new(),
            has_own_cautions: own.is_some(),
        };
        writer.rebuild()?;
        self.drop_keys(&mut writer)?;
        columns.sort_by_key(|column| column.read.generated.is_none());
        for (at, column) in columns.iter().filter_map(|c| Some((c.dropped?, c.read))) {
            writer.step(at, Step::DropColumn(column.name.clone()))?;
            self.warn_of_drop(&mut writer, at, &column.name);
        }
        columns.retain(|column| column.dropped.is_none());
        columns.sort_by_key(|column| self.read.columns.iter().position(|read| read.name == column.read.name));
        self.rename(&mut writer, &columns, &added)?;
        let new = added.first().map(|(at, _)| *at);
        change_columns(&mut writer, &columns, added)?;
        self.order_columns(&mut writer, &columns)?;
        if let Some(at) = new.filter(|_| columns.len() < self.read.columns.len()) {
            writer.warn(at, Warning::ChangesOrder);
        }
        self.add_keys(&mut writer)?;
        self.name_and_comment(&mut writer, &columns)?;
        self.warn_of_moved(&mut writer, &moved);
        if dialect.locks_linked_tables() {
            self.warn_of_links(&mut writer);
        }
        if writer.plan.statements.is_empty() {
            return Ok(writer.plan);
        }
        writer.plan.cautions.extend(own.into_iter().flatten());
        let types: Vec<&str> = writer.types.iter().map(String::as_str).collect();
        let mut settings = dialect.structure_settings(&types);
        settings.append(&mut writer.plan.settings);
        writer.plan.settings = settings;
        if !self.read.parts.is_empty() {
            writer.plan.cautions.push(Caution {
                change: None,
                warning: Warning::AlsoChanges(self.read.parts.len()),
            });
        }
        Ok(writer.plan)
    }

    fn each(&self) -> impl Iterator<Item = (usize, &Alter)> {
        self.changes.iter().enumerate()
    }

    fn columns(&self) -> Result<Vec<Column<'_>>, AlterError> {
        let mut columns: Vec<Column<'_>> = self.read.columns.iter().map(Column::new).collect();
        for (at, change) in self.each() {
            let name = match change {
                Alter::DropColumn(column)
                | Alter::RenameColumn { column, .. }
                | Alter::SetType { column, .. }
                | Alter::SetDefault { column, .. }
                | Alter::SetNullable { column, .. }
                | Alter::SetComment { column, .. } => column,
                _ => continue,
            };
            let column = columns
                .iter_mut()
                .find(|column| column.read.name == *name)
                .ok_or_else(|| AlterError::UnknownColumn(name.clone()))?;
            match change {
                Alter::DropColumn(_) => column.dropped = Some(at),
                Alter::RenameColumn { name, .. } => column.renamed = Some((at, name)),
                Alter::SetType { type_name, using, .. } => column.retyped = Some((at, type_name, using.as_ref())),
                Alter::SetDefault { default, .. } => column.default = Some((at, default.as_ref())),
                Alter::SetNullable { nullable, .. } => column.nullable = Some((at, *nullable)),
                Alter::SetComment { comment, .. } => column.comment = Some((at, comment.as_ref())),
                _ => {}
            }
        }
        Ok(columns)
    }

    /// Checks the table's own changes, and the keys, checks and indexes against the columns there
    /// will be.
    fn check_others(
        &self,
        columns: &[Column<'_>],
        added: &[(usize, &NewColumn)],
        dialect: &dyn Dialect,
    ) -> Result<(), AlterError> {
        let kept = columns.iter().filter(|column| column.dropped.is_none());
        let names = kept
            .map(|column| column.name())
            .chain(added.iter().map(|(_, column)| column.name.as_str()));
        let names = unique_names(names)?;
        let read = &self.read;
        let gone = |name: &String| self.changes.contains(&Alter::DropColumn(name.clone()));
        let mut keyed = read
            .primary_key
            .as_ref()
            .is_some_and(|key| !self.changes.contains(&Alter::DropPrimaryKey) && !key.columns.iter().any(gone));
        let known = |found: bool, name: &String| found.then_some(()).ok_or_else(|| AlterError::Unknown(name.clone()));
        for change in &self.changes {
            match change {
                Alter::RenameTable(name) => check::name(name, dialect)?,
                Alter::TableComment(comment) => check::comment(comment.as_ref())?,
                Alter::AddPrimaryKey(key) => {
                    if std::mem::replace(&mut keyed, true) {
                        return Err(AlterError::SecondPrimaryKey);
                    }
                    check::given_name(key.name.as_ref(), dialect)?;
                    names.hold(&key.columns)?;
                }
                Alter::AddUnique(key) => {
                    check::given_name(key.name.as_ref(), dialect)?;
                    names.hold(&key.columns)?;
                }
                Alter::AddForeignKey(foreign) => referencing(foreign, &self.table, &names, dialect)?,
                Alter::AddCheck(condition) => check::condition(condition, dialect)?,
                Alter::AddIndex(index) => {
                    check::index(index, dialect)?;
                    for part in &index.parts {
                        if let IndexOn::Column(name) = &part.on {
                            names.hold(std::slice::from_ref(name))?;
                        }
                    }
                }
                Alter::DropPrimaryKey if read.primary_key.is_none() => {
                    return Err(AlterError::Unknown("primary key".to_owned()));
                }
                Alter::DropUnique(name) => known(read.unique_keys.iter().any(|key| key.handle() == *name), name)?,
                Alter::DropForeignKey(name) => known(read.foreign_keys.iter().any(|key| key.handle() == *name), name)?,
                Alter::DropCheck(name) => known(read.checks.iter().any(|check| check.handle() == *name), name)?,
                Alter::DropIndex(name) => {
                    let index = read.indexes.iter().find(|index| index.name == *name);
                    known(index.is_some(), name)?;
                    if index.is_some_and(|index| self.is_of_a_key(index)) {
                        return Err(AlterError::IndexOfKey(name.clone()));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn is_of_a_key(&self, index: &Index) -> bool {
        let made_by_a_key = index.definition.is_empty();
        index.primary || made_by_a_key || self.read.unique_keys.iter().any(|key| key.name == index.name)
    }

    fn drop_keys(&self, writer: &mut Writer<'_>) -> Result<(), AlterError> {
        for (at, change) in self.each() {
            if let Alter::DropForeignKey(name) = change {
                writer.step(at, Step::DropForeignKey(name.clone()))?;
            }
        }
        for (at, change) in self.each() {
            if let Alter::DropCheck(name) = change {
                writer.step(at, Step::DropCheck(name.clone()))?;
            }
        }
        for (at, change) in self.each() {
            if let Alter::DropIndex(name) = change {
                writer.step(at, Step::DropIndex(name.clone()))?;
                if let Some(index) = self.read.indexes.iter().find(|i| i.name == *name && i.unique) {
                    self.warn_of_references(writer, at, &|foreign| same(&foreign.referenced_columns, &index.columns));
                }
            }
        }
        for (at, change) in self.each() {
            if let Alter::DropUnique(name) = change {
                writer.step(at, Step::DropUnique(name.clone()))?;
                if let Some(key) = self.read.unique_keys.iter().find(|key| key.handle() == *name) {
                    self.warn_of_references(writer, at, &|foreign| same(&foreign.referenced_columns, &key.columns));
                }
            }
        }
        for (at, change) in self.each() {
            if let (Alter::DropPrimaryKey, Some(key)) = (change, &self.read.primary_key) {
                writer.step(at, Step::DropPrimaryKey(key.name.clone()))?;
                self.warn_of_references(writer, at, &|foreign| same(&foreign.referenced_columns, &key.columns));
            }
        }
        Ok(())
    }

    /// Renames columns so that each name is free by the time a column takes it.
    fn rename(
        &self,
        writer: &mut Writer<'_>,
        columns: &[Column<'_>],
        added: &[(usize, &NewColumn)],
    ) -> Result<(), AlterError> {
        let mut taken: HashSet<String> = columns.iter().map(|column| column.read.name.clone()).collect();
        let mut waiting: Vec<(usize, String, &str)> = columns
            .iter()
            .filter_map(|column| {
                let (at, to) = column.renamed?;
                Some((at, column.read.name.clone(), to))
            })
            .collect();
        for (at, _, _) in &waiting {
            writer.warn_of_name(*at);
        }
        while !waiting.is_empty() {
            let free = waiting.iter().position(|(_, _, to)| !taken.contains(*to));
            let (at, from, to) = match free {
                Some(next) => {
                    let (at, from, to) = waiting.remove(next);
                    (at, from, to.to_owned())
                }
                None => {
                    let used = |name: &str| {
                        taken.contains(name)
                            || waiting.iter().any(|(_, _, to)| *to == name)
                            || added.iter().any(|(_, column)| column.name == name)
                    };
                    let parked = (1..=waiting.len() + taken.len() + added.len() + 1)
                        .map(|number| format!("quary_renamed_{number}"))
                        .find(|name| !used(name))
                        .unwrap_or_default();
                    let (at, from, _) = &mut waiting[0];
                    (*at, std::mem::replace(from, parked.clone()), parked)
                }
            };
            taken.remove(&from);
            taken.insert(to.clone());
            writer.step(at, Step::RenameColumn { from, to })?;
        }
        Ok(())
    }

    fn add_keys(&self, writer: &mut Writer<'_>) -> Result<(), AlterError> {
        for (at, change) in self.each() {
            if let Alter::AddPrimaryKey(key) = change {
                writer.step(at, Step::AddPrimaryKey(key.clone()))?;
            }
        }
        for (at, change) in self.each() {
            if let Alter::AddUnique(key) = change {
                writer.step(at, Step::AddUnique(key.clone()))?;
            }
        }
        for (at, change) in self.each() {
            if let Alter::AddIndex(index) = change {
                writer.step(at, Step::AddIndex(index.clone()))?;
            }
        }
        for (at, change) in self.each() {
            if let Alter::AddCheck(check) = change {
                writer.step(at, Step::AddCheck(check.clone()))?;
            }
        }
        for (at, change) in self.each() {
            if let Alter::AddForeignKey(foreign) = change {
                writer.step(at, Step::AddForeignKey(foreign.clone()))?;
            }
        }
        Ok(())
    }

    fn name_and_comment(&self, writer: &mut Writer<'_>, columns: &[Column<'_>]) -> Result<(), AlterError> {
        let is_repeated = writer.dialect.repeats_columns();
        for column in columns.iter().filter(|_| !is_repeated) {
            if let Some((at, _)) = column.comment {
                let (column, edit) = (after(column), ColumnEdit::Comment);
                writer.step(at, Step::ChangeColumn { column, edit })?;
            }
        }
        for (at, change) in self.each() {
            if let Alter::TableComment(comment) = change {
                writer.step(at, Step::TableComment(comment.clone()))?;
            }
        }
        for (at, change) in self.each() {
            if let Alter::RenameTable(name) = change {
                writer.step(at, Step::RenameTable(name.clone()))?;
                writer.warn_of_name(at);
            }
        }
        Ok(())
    }
}

/// The column as it is after every change to it.
fn after(column: &Column<'_>) -> NewColumn {
    let read = column.unchanged();
    NewColumn {
        type_name: column.retyped.map_or(read.type_name, |(_, name, _)| name.to_owned()),
        default: column.default.map_or(read.default, |(_, default)| default.cloned()),
        nullable: column.nullable.map_or(read.nullable, |(_, nullable)| nullable),
        comment: column.comment.map_or(read.comment, |(_, comment)| comment.cloned()),
        ..read
    }
}

/// The types of the columns that `step` writes.
fn types_of(step: &Step) -> impl Iterator<Item = &str> {
    let columns: Vec<&NewColumn> = match step {
        Step::AddColumn(column) | Step::ChangeColumn { column, .. } => vec![column],
        Step::ChangeTypes(types) => types.iter().map(|new| &new.column).collect(),
        Step::RepeatColumns(columns) => columns.iter().map(|new| &new.column).collect(),
        Step::MoveColumns(moves) => moves.iter().map(|moved| &moved.column).collect(),
        _ => Vec::new(),
    };
    columns.into_iter().map(|column| column.type_name.as_str())
}

fn same(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|name| b.contains(name))
}
