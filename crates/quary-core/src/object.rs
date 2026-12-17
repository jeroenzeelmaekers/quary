//! The things a database holds that the sidebar lists and a tab opens.

/// Names one object. `schema` is `None` where the database has no namespaces.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ObjectRef {
    pub schema: Option<String>,
    pub name: String,
}

impl ObjectRef {
    pub fn new(schema: Option<&str>, name: &str) -> ObjectRef {
        ObjectRef {
            schema: schema.map(str::to_owned),
            name: name.to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectKind {
    Table,
    /// A table whose rows live in its partitions.
    PartitionedTable,
    /// A table whose rows live on another server.
    ForeignTable,
    View,
    MaterializedView,
    Function,
    Procedure,
    Sequence,
    Enum,
    /// A standalone composite type.
    Composite,
    /// A type that adds constraints to another.
    Domain,
    Extension,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DbObject {
    pub object: ObjectRef,
    pub kind: ObjectKind,
    /// The server's row estimate, `None` when it has none yet.
    pub estimated_rows: Option<u64>,
}
