//! Saved connections: the secret-free config, the versioned store, the list the welcome window
//! shows and connection URLs.

mod config;
mod draft;
mod form;
mod id;
mod list;
pub(crate) mod percent;
mod plan;
mod storage;
mod store;
mod tls;
mod url;

pub use crate::driver::DriverKind;
pub use config::{
    ConnectionConfig, ConnectionGroup, Environment, SafeMode, SshSettings, TlsMode, TlsSettings, UnknownFields,
    is_secret_option,
};
pub use draft::{ConnectionDraft, Problem, TextField, is_socket_host};
pub use form::{DatabaseField, FormDescriptor, ServerFields};
pub use id::{ConnectionId, GroupId, InvalidId, Timestamp};
pub use list::{ConnectionFilter, ListSection, Step, after_removing, keep, reachable, sections, step};
pub use plan::ConnectPlan;
#[cfg(test)]
pub(crate) use storage::test_support;
pub use storage::{FileStorage, Storage, StorageError};
pub use store::{ConnectionStore, Migration, Schema, StoreError};
pub use tls::CertificateCheck;
pub use url::{ParsedUrl, Password, UrlError, UrlPart, format_connection_url, parse_connection_url};
