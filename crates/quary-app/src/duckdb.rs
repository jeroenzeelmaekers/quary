//! The DuckDB driver of a build that has it. DuckDB is a large library, so it is behind the feature `duckdb`.

#[cfg(test)]
pub use built::BUILT_IN;
pub use built::{check, driver};

/// What a build without DuckDB says of a database it cannot open.
pub const LEFT_OUT: &str = "This build of Quary has no DuckDB. Build it with the feature duckdb to open such files.";

#[cfg(feature = "duckdb")]
mod built {
    use std::sync::Arc;

    use quary_core::driver::Driver;

    pub use quary_duckdb::check;

    #[cfg(test)]
    pub const BUILT_IN: bool = true;

    pub fn driver() -> Option<Arc<dyn Driver>> {
        Some(Arc::new(quary_duckdb::DuckDbDriver))
    }
}

#[cfg(not(feature = "duckdb"))]
mod built {
    use std::sync::Arc;

    use quary_core::driver::{ConnectionTarget, Driver};
    use quary_core::error::DbError;

    #[cfg(test)]
    pub const BUILT_IN: bool = false;

    pub fn driver() -> Option<Arc<dyn Driver>> {
        None
    }

    pub fn check(_target: &ConnectionTarget) -> Result<(), DbError> {
        Err(DbError::new(super::LEFT_OUT))
    }
}
