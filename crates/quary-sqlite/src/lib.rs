//! Quary's SQLite driver: a database in a file or in memory, with SQLite built in.

mod affinity;
mod alter;
mod ddl;
mod dialect;
mod error;
mod introspect;
mod rebuild;
mod session;
mod target;
mod value;

use quary_core::capabilities::{Capabilities, ExplainFormat, StructureChange};
use quary_core::dialect::Dialect;
use quary_core::driver::{ConnectionTarget, Driver, DriverKind, Session};
use quary_core::error::DbError;

pub use dialect::SqliteDialect;
pub use target::{check, shared_memory};

pub struct SqliteDriver;

impl Driver for SqliteDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Sqlite
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &SqliteDialect
    }

    /// Every structure change but a comment, which SQLite does not keep. Those without an `ALTER TABLE` of
    /// their own make the table again.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            schemas: true,
            databases: false,
            cancel: true,
            transactions: true,
            transactional_ddl: true,
            explain: &[ExplainFormat::Text],
            column_origin: false,
            structure: &[
                StructureChange::RenameTable,
                StructureChange::AddColumn,
                StructureChange::DropColumn,
                StructureChange::RenameColumn,
                StructureChange::ColumnType,
                StructureChange::ColumnNullability,
                StructureChange::ColumnDefault,
                StructureChange::ColumnOrder,
                StructureChange::PrimaryKey,
                StructureChange::UniqueKey,
                StructureChange::ForeignKey,
                StructureChange::Check,
                StructureChange::Index,
                StructureChange::Trigger,
            ],
        }
    }

    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(session::SqliteSession::connect(target)?))
    }
}
