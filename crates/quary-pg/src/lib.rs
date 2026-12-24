//! Quary's Postgres driver: [`PgDriver`] opens sessions that speak the traits in `quary-core`.

mod dialect;
mod introspect;
mod session;
mod target;
mod tls;
mod types;

use quary_core::dialect::Dialect;
use quary_core::driver::{ConnectionTarget, Driver, DriverKind, Session};
use quary_core::error::DbError;

pub use crate::dialect::PgDialect;
pub use crate::session::PgSession;
pub use crate::types::{oid_class, type_class};

pub struct PgDriver;

/// Whether `target` reads as a URL or connection string this driver can connect with, without
/// connecting. The error repeats no value.
pub fn check(target: &ConnectionTarget) -> Result<(), DbError> {
    target::parse(target.as_str()).map(drop)
}

impl Driver for PgDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Postgres
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &PgDialect
    }

    /// The target is a connection URL or a `key=value` connection string. TLS follows libpq's
    /// `sslmode`, `sslrootcert`, `sslcert` and `sslkey`, through rustls; without a CA file
    /// only `verify-full` checks the server, against the macOS trust store.
    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(PgSession::connect(target)?))
    }
}
