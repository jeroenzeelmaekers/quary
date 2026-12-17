//! Where a workspace's data comes from: a driver and the target it connects to. The workspace's
//! sessions open their connections from it.

use std::sync::Arc;

use quary_core::connection::{ConnectionConfig, DriverKind, format_connection_url, parse_connection_url};
use quary_core::driver::{ConnectionTarget, Driver};

use crate::demo::DemoDriver;

#[derive(Clone)]
pub struct Source {
    pub driver: Arc<dyn Driver>,
    pub target: ConnectionTarget,
    /// What the window showing it is called.
    pub name: String,
}

impl Source {
    pub fn demo() -> Source {
        Source {
            driver: Arc::new(DemoDriver),
            target: ConnectionTarget::default(),
            name: "Demo".to_owned(),
        }
    }

    /// The server at `url`, named after its database, else its host.
    pub fn postgres(url: String) -> Source {
        let name = parse_connection_url(&url)
            .ok()
            .and_then(|parsed| parsed.config.database.or(Some(parsed.config.host)))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Postgres".to_owned());
        Source {
            driver: Arc::new(quary_pg::PgDriver),
            target: ConnectionTarget::new(url),
            name,
        }
    }

    /// A saved connection, without its secrets; `None` for a database Quary has no driver for.
    pub fn saved(config: &ConnectionConfig) -> Option<Source> {
        (config.driver == DriverKind::Postgres).then(|| Source {
            name: config.name.clone(),
            ..Source::postgres(format_connection_url(config, None))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_names_its_window_after_the_database_else_the_host() {
        assert_eq!(Source::postgres("postgres://localhost:5432/shop".into()).name, "shop");
        assert_eq!(Source::postgres("postgres://db.example/".into()).name, "db.example");
        assert_eq!(Source::postgres("not a url".into()).name, "Postgres");
    }

    #[test]
    fn a_saved_connection_keeps_its_name_and_leaves_its_password_out() {
        let mut config = ConnectionConfig::new("Local shop", DriverKind::Postgres);
        config.host = "localhost".into();
        config.database = Some("shop".into());
        let source = Source::saved(&config).expect("postgres has a driver");
        assert_eq!(source.name, "Local shop");
        assert_eq!(source.target.as_str(), format_connection_url(&config, None));
        assert!(Source::saved(&ConnectionConfig::new("Mail", DriverKind::Sqlite)).is_none());
    }
}
