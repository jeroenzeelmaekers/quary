//! Saved connections: the secret-free config, the versioned store, the list the welcome window
//! shows and connection URLs.

mod changes;
mod config;
mod draft;
mod form;
mod id;
mod launch;
mod list;
mod percent;
mod plan;
mod storage;
mod store;
mod tls;
mod transfer;
mod url;

pub use crate::driver::DriverKind;
pub use changes::Note;
pub use config::{
    ConnectionConfig, ConnectionGroup, Environment, SafeMode, SshSettings, TlsMode, TlsSettings, UnknownFields,
    is_secret_option,
};
pub use draft::{ConnectionDraft, Problem, TextField, is_socket_host};
pub use form::{DatabaseField, FormDescriptor, ServerFields};
pub use id::{ConnectionId, GroupId, InvalidId, Timestamp};
pub use launch::{LAUNCH_USAGE, Launch, LaunchError};
pub use list::{ConnectionFilter, ListSection, Step, after_removing, keep, reachable, sections, step};
pub use plan::ConnectPlan;
pub use storage::{FileStorage, Storage, StorageError};
pub use store::{ConnectionStore, Migration, Schema, StoreError};
pub use tls::CertificateCheck;
pub use transfer::{Conflict, ExportError, Import, ImportError, Merged, OnConflict, Review, export_connections};
pub use url::{
    ParsedUrl, Password, UrlError, UrlPart, format_connection_url, looks_like_connection_url, parse_connection_url,
};
