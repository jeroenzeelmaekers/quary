//! Quary's Postgres driver: [`PgDriver`] opens sessions that speak the traits in `quary-core`.

mod dialect;
mod introspect;
mod session;
mod target;
mod tls;
mod types;

use quary_core::capabilities::{Capabilities, ExplainFormat, StructureChange};
use quary_core::dialect::Dialect;
use quary_core::driver::{ConnectionTarget, Driver, DriverKind, Session};
use quary_core::error::DbError;

pub use crate::dialect::PgDialect;
pub use crate::session::PgSession;
pub use crate::types::{oid_class, type_class};

pub struct PgDriver;

impl Driver for PgDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Postgres
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &PgDialect
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            schemas: true,
            databases: true,
            cancel: true,
            transactions: true,
            transactional_ddl: true,
            explain: &[ExplainFormat::Text, ExplainFormat::Json],
            row_id: Some("ctid"),
            column_origin: false,
            tls: true,
            file_based: false,
            structure: &StructureChange::ALL,
        }
    }

    /// The target is a connection URL or a `key=value` connection string. TLS follows libpq's
    /// `sslmode`, `sslrootcert`, `sslcert` and `sslkey`, through rustls; without a CA file the
    /// server is checked against the macOS trust store.
    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(PgSession::connect(target)?))
    }
}

#[cfg(test)]
mod tests {
    use quary_core::object::ObjectKind;

    use super::*;

    #[test]
    fn the_row_id_is_one_the_dialect_locates_rows_by() {
        let row_id = PgDriver.capabilities().row_id.unwrap_or_default();
        let locator = PgDialect.row_locator(ObjectKind::Table).unwrap_or_default();
        assert!(!row_id.is_empty() && locator.contains(row_id), "{locator}");
    }
}
