//! Where a workspace's data comes from: a driver and the target it connects to. The workspace's
//! sessions open their connections from it.

use std::sync::Arc;

use quary_core::connection::{ConnectionConfig, DriverKind, Password, format_connection_url, parse_connection_url};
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

    /// A saved connection with the password read from the Keychain, if it has one; `None` for a
    /// database Quary has no driver for.
    pub fn saved(config: &ConnectionConfig, password: Option<&Password>) -> Option<Source> {
        (config.driver == DriverKind::Postgres).then(|| Source {
            name: config.name.clone(),
            ..Source::postgres(format_connection_url(config, password))
        })
    }

    /// Whether Quary has a driver for a saved connection's database.
    pub fn supports(config: &ConnectionConfig) -> bool {
        config.driver == DriverKind::Postgres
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
    fn a_saved_connection_keeps_its_name_and_takes_the_password_it_is_given() {
        let mut config = ConnectionConfig::new("Local shop", DriverKind::Postgres);
        config.host = "localhost".into();
        config.user = Some("app".into());
        config.database = Some("shop".into());
        let source = Source::saved(&config, None).expect("postgres has a driver");
        assert_eq!(source.name, "Local shop");
        assert_eq!(source.target.as_str(), format_connection_url(&config, None));
        let password = Password::new("generated-test-password");
        let with = Source::saved(&config, Some(&password)).expect("postgres has a driver");
        assert_eq!(with.target.as_str(), format_connection_url(&config, Some(&password)));
        assert!(with.target.as_str().contains("generated-test-password"));
        let sqlite = ConnectionConfig::new("Mail", DriverKind::Sqlite);
        assert!(Source::saved(&sqlite, None).is_none());
        assert!(!Source::supports(&sqlite) && Source::supports(&config));
    }
}
