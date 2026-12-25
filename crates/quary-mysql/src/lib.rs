//! Quary's MySQL and MariaDB driver: [`MySqlDriver`] opens sessions that speak the traits in `quary-core`,
//! through the client in [`wire`].

mod alter;
mod ask;
mod cancel;
mod dialect;
mod greeting;
mod introspect;
mod session;
mod statement;
mod target;
mod types;
pub mod wire;

use quary_core::capabilities::{Capabilities, ExplainFormat, StructureChange};
use quary_core::dialect::Dialect;
use quary_core::driver::{ConnectionTarget, Driver, DriverKind, Session};
use quary_core::error::DbError;

pub use crate::dialect::{MARIADB, MYSQL, MySqlDialect};
use crate::session::MySqlSession;

/// The driver for both servers. They speak one protocol, and what differs is asked of the server a session
/// is connected to, so either opens the other's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MySqlDriver {
    MySql,
    MariaDb,
}

/// Whether `target` reads as a URL this driver can connect with, without connecting. The error repeats no
/// value.
pub fn check(target: &ConnectionTarget) -> Result<(), DbError> {
    target::check(target)
}

/// Databases take the place of schemas. Both servers commit before and after `CREATE`, `ALTER` and `DROP`, so
/// none of these can be rolled back.
pub(crate) const CAPABILITIES: Capabilities = Capabilities {
    schemas: true,
    databases: true,
    cancel: true,
    transactions: true,
    transactional_ddl: false,
    explain: &[ExplainFormat::Text, ExplainFormat::Json],
    column_origin: false,
    structure: &StructureChange::ALL,
};

impl Driver for MySqlDriver {
    fn kind(&self) -> DriverKind {
        match self {
            MySqlDriver::MySql => DriverKind::MySql,
            MySqlDriver::MariaDb => DriverKind::MariaDb,
        }
    }

    fn dialect(&self) -> &'static dyn Dialect {
        match self {
            MySqlDriver::MySql => &MYSQL,
            MySqlDriver::MariaDb => &MARIADB,
        }
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }

    /// The target is a `mysql://` or `mariadb://` URL, whose host may be the path of a socket. TLS follows
    /// `ssl-mode`, `ssl-ca`, `ssl-cert` and `ssl-key`.
    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(MySqlSession::connect(target)?))
    }
}
