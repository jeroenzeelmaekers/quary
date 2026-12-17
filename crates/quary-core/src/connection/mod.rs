//! Saved connections: the secret-free config, the versioned store and connection URLs.

mod config;
mod id;
mod percent;
mod storage;
mod store;
mod tls;
mod url;

pub use crate::driver::DriverKind;
pub use config::{
    ConnectionConfig, ConnectionGroup, Environment, SafeMode, SshSettings, TlsMode, TlsSettings, UnknownFields,
    is_secret_option,
};
pub use id::{ConnectionId, GroupId, InvalidId, Timestamp};
pub use storage::{FileStorage, Storage, StorageError};
pub use store::{ConnectionStore, Migration, Schema, StoreError};
pub use tls::CertificateCheck;
pub use url::{ParsedUrl, Password, UrlError, UrlPart, format_connection_url, parse_connection_url};
