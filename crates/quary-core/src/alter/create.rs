//! Tables that do not exist yet.

use crate::changes::{Change, Statement};
use crate::dialect::Dialect;
use crate::object::ObjectRef;

use super::plan::{referencing, unique_names};
use super::{AlterError, IndexOn, NewCheck, NewColumn, NewForeignKey, NewIndex, NewKey, Step, check};

/// A table to create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableDraft {
    pub table: ObjectRef,
    pub columns: Vec<NewColumn>,
    pub primary_key: Option<NewKey>,
    pub unique_keys: Vec<NewKey>,
    pub checks: Vec<NewCheck>,
    pub foreign_keys: Vec<NewForeignKey>,
    pub indexes: Vec<NewIndex>,
    pub comment: Option<String>,
}

impl TableDraft {
    /// A table without anything in it yet.
    pub fn new(table: ObjectRef) -> TableDraft {
        TableDraft {
            table,
            columns: Vec::new(),
            primary_key: None,
            unique_keys: Vec::new(),
            checks: Vec::new(),
            foreign_keys: Vec::new(),
            indexes: Vec::new(),
            comment: None,
        }
    }

    /// The statements that create the table, its indexes and its comments, the table first.
    pub fn to_statements(&self, dialect: &dyn Dialect) -> Result<Vec<Statement>, AlterError> {
        self.check(dialect)?;
        let table = Step::CreateTable(self.clone());
        let steps = std::iter::once(table).chain(self.indexes.iter().cloned().map(Step::AddIndex));
        let mut statements = Vec::new();
        for step in steps {
            let written = dialect
                .alter(&self.table, &step)
                .map_err(|error| AlterError::Unsupported { change: None, error })?;
            statements.extend(written.into_iter().map(|written| Statement {
                sql: written.sql,
                change: Change::Create,
                rows: None,
            }));
        }
        Ok(statements)
    }

    fn check(&self, dialect: &dyn Dialect) -> Result<(), AlterError> {
        if let Some(schema) = &self.table.schema {
            check::name(schema, dialect)?;
        }
        check::name(&self.table.name, dialect)?;
        check::comment(self.comment.as_ref())?;
        if self.columns.is_empty() {
            return Err(AlterError::NoColumns);
        }
        for column in &self.columns {
            check::column(column, dialect)?;
        }
        let columns = unique_names(self.columns.iter().map(|column| column.name.as_str()))?;
        for key in self.primary_key.iter().chain(&self.unique_keys) {
            check::given_name(key.name.as_ref(), dialect)?;
            columns.hold(&key.columns)?;
        }
        for condition in &self.checks {
            check::condition(condition, dialect)?;
        }
        for foreign in &self.foreign_keys {
            referencing(foreign, &self.table, &columns, dialect)?;
        }
        for index in &self.indexes {
            check::index(index, dialect)?;
            for part in &index.parts {
                if let IndexOn::Column(name) = &part.on {
                    columns.hold(std::slice::from_ref(name))?;
                }
            }
        }
        Ok(())
    }
}
