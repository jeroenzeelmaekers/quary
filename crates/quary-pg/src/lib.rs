//! Quary's Postgres driver: [`PgDriver`] opens sessions that speak the traits in `quary-core`.

mod dialect;
mod session;
mod types;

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

    /// The target is a connection URL or a `key=value` connection string. There is no TLS yet:
    /// fine for a local or tunnelled server, not for a remote one.
    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(PgSession::connect(target)?))
    }
}
