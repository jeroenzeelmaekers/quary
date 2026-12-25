//! Quary's DuckDB driver: a DuckDB file, a database in memory, or one Parquet or CSV file to query.
//!
//! DuckDB itself is a large C++ library, so it is only built with the feature `engine`. Without it the
//! crate has the dialect and reads targets, but no driver.

#![cfg_attr(not(feature = "engine"), allow(dead_code))]

mod dialect;
#[cfg(feature = "engine")]
mod engine;
mod error;
mod introspect;
#[cfg(feature = "engine")]
mod session;
mod target;
mod types;
mod value;

pub use dialect::DuckDbDialect;
#[cfg(feature = "engine")]
pub use driver::DuckDbDriver;
pub use target::{check, shared_memory};

#[cfg(feature = "engine")]
mod driver {
    use quary_core::capabilities::{Capabilities, ExplainFormat, StructureChange};
    use quary_core::dialect::Dialect;
    use quary_core::driver::{ConnectionTarget, Driver, DriverKind, Session};
    use quary_core::error::DbError;

    use crate::dialect::DuckDbDialect;
    use crate::session::DuckDbSession;

    pub struct DuckDbDriver;

    impl Driver for DuckDbDriver {
        fn kind(&self) -> DriverKind {
            DriverKind::DuckDb
        }

        fn dialect(&self) -> &'static dyn Dialect {
            &DuckDbDialect
        }

        /// The dialect writes no change to a structure yet. A trigger is created with the user's own statement.
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                schemas: true,
                databases: false,
                cancel: true,
                transactions: true,
                transactional_ddl: true,
                explain: &[ExplainFormat::Text],
                column_origin: false,
                structure: &[StructureChange::Trigger],
            }
        }

        fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
            Ok(Box::new(DuckDbSession::connect(target)?))
        }
    }
}
