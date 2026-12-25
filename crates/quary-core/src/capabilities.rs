//! What a database can do through its driver, so the interface asks this instead of which
//! database it is.

/// What one driver supports. Whether it uses TLS, or a file rather than a server, is in the
/// [`FormDescriptor`](crate::connection::FormDescriptor) of its kind, and what addresses a row
/// without a key in [`Dialect::row_locator`](crate::dialect::Dialect::row_locator).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Whether the database's objects live in namespaces that
    /// [`Session::schemas`](crate::driver::Session::schemas) lists: schemas, or MySQL's databases.
    /// When `false`, `schemas` is never called, `schema_objects(None)` returns every object, and
    /// each [`ObjectRef`](crate::object::ObjectRef) has no schema.
    pub schemas: bool,
    /// Whether one server holds several databases a connection can choose from.
    pub databases: bool,
    /// Whether a statement can be stopped while it runs.
    pub cancel: bool,
    pub transactions: bool,
    /// Whether a rollback also undoes `CREATE`, `ALTER` and `DROP`.
    pub transactional_ddl: bool,
    /// The forms a query plan can be read in; empty when the database explains nothing.
    pub explain: &'static [ExplainFormat],
    /// Whether the driver tells which table column each result column reads.
    pub column_origin: bool,
    /// The changes the database can make to a table that exists.
    pub structure: &'static [StructureChange],
}

impl Capabilities {
    pub fn can_change(&self, change: StructureChange) -> bool {
        self.structure.contains(&change)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExplainFormat {
    Text,
    Json,
}

/// One kind of change to the structure of a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StructureChange {
    RenameTable,
    AddColumn,
    DropColumn,
    RenameColumn,
    ColumnType,
    ColumnNullability,
    ColumnDefault,
    /// Another place for a column among the others.
    ColumnOrder,
    PrimaryKey,
    UniqueKey,
    ForeignKey,
    Check,
    Index,
    Trigger,
    Comment,
}

impl StructureChange {
    pub const ALL: [StructureChange; 15] = [
        Self::RenameTable,
        Self::AddColumn,
        Self::DropColumn,
        Self::RenameColumn,
        Self::ColumnType,
        Self::ColumnNullability,
        Self::ColumnDefault,
        Self::ColumnOrder,
        Self::PrimaryKey,
        Self::UniqueKey,
        Self::ForeignKey,
        Self::Check,
        Self::Index,
        Self::Trigger,
        Self::Comment,
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_structure_changes_are_supported() {
        let sqlite_like = Capabilities {
            schemas: false,
            databases: false,
            cancel: true,
            transactions: true,
            transactional_ddl: true,
            explain: &[ExplainFormat::Text],
            column_origin: false,
            structure: &[StructureChange::AddColumn, StructureChange::RenameColumn],
        };
        let supported: Vec<_> = StructureChange::ALL
            .into_iter()
            .filter(|change| sqlite_like.can_change(*change))
            .collect();
        assert_eq!(supported, [StructureChange::AddColumn, StructureChange::RenameColumn]);
    }
}
