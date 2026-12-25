//! Quary's domain, with no UI and no drivers: result sets and SQL helpers.

pub mod capabilities;
pub mod changes;
pub mod connection;
pub mod diagnostics;
pub mod dialect;
pub mod display;
pub mod driver;
pub mod error;
pub mod format;
pub mod grid;
mod marks;
pub mod object;
pub mod prefs;
pub mod query;
pub mod row_format;
pub mod schema;
pub mod script;
pub mod secrets;
pub mod selection;
pub mod session;
pub mod split;
pub mod sql;
pub mod sql_file;
pub mod ssh;
pub mod storage;
pub mod type_class;
pub mod widths;
