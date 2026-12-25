//! What the connection form asks for each kind of database: its fields, their defaults and the
//! examples shown in empty ones. It is keyed by [`DriverKind`] rather than by driver, since a
//! connection can be saved for a database Quary cannot connect to yet.

use crate::driver::DriverKind;

/// The fields a connection of one kind has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormDescriptor {
    /// Host, port, user and password; `None` for a database without a server.
    pub server: Option<ServerFields>,
    pub database: DatabaseField,
    pub tls: bool,
    pub ssh: bool,
    pub url_example: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerFields {
    /// The host a connection reaches when none is given.
    pub default_host: &'static str,
    /// The port the server listens on by default.
    pub default_port: u16,
    pub user_example: &'static str,
}

/// Where a connection's database is: a name on a server, or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseField {
    Name { example: &'static str },
    File { example: &'static str },
}

impl DatabaseField {
    pub fn is_file(self) -> bool {
        matches!(self, Self::File { .. })
    }
}

const POSTGRES: FormDescriptor = FormDescriptor {
    server: Some(ServerFields {
        default_host: "localhost",
        default_port: 5432,
        user_example: "postgres",
    }),
    database: DatabaseField::Name { example: "postgres" },
    tls: true,
    ssh: true,
    url_example: "postgres://user@localhost:5432/database",
};

const MYSQL: FormDescriptor = FormDescriptor {
    server: Some(ServerFields {
        default_host: "localhost",
        default_port: 3306,
        user_example: "root",
    }),
    database: DatabaseField::Name { example: "shop" },
    tls: true,
    ssh: true,
    url_example: "mysql://user@localhost:3306/database",
};

const MARIADB: FormDescriptor = FormDescriptor {
    url_example: "mariadb://user@localhost:3306/database",
    ..MYSQL
};

const SQLITE: FormDescriptor = FormDescriptor {
    server: None,
    database: DatabaseField::File {
        example: "~/data/notes.db",
    },
    tls: false,
    ssh: false,
    url_example: "sqlite:~/data/notes.db",
};

const DUCKDB: FormDescriptor = FormDescriptor {
    database: DatabaseField::File {
        example: "~/data/shop.duckdb",
    },
    url_example: "duckdb:~/data/shop.duckdb",
    ..SQLITE
};

impl DriverKind {
    /// What the connection form asks for a database of this kind.
    pub fn form(self) -> &'static FormDescriptor {
        match self {
            Self::Postgres => &POSTGRES,
            Self::MySql => &MYSQL,
            Self::MariaDb => &MARIADB,
            Self::Sqlite | Self::Demo => &SQLITE,
            Self::DuckDb => &DUCKDB,
        }
    }

    /// The port a server of this kind listens on by default; none where there is no server.
    pub fn default_port(self) -> Option<u16> {
        self.form().server.map(|server| server.default_port)
    }

    /// The host a server connection reaches when none is given.
    pub fn default_host(self) -> &'static str {
        self.form().server.map_or("", |server| server.default_host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::parse_connection_url;

    #[test]
    fn a_file_has_no_server_to_reach_or_secure() {
        for kind in DriverKind::SAVEABLE {
            let form = kind.form();
            assert_eq!(form.server.is_none(), form.database.is_file(), "{kind:?}");
            assert_eq!(form.server.is_some(), form.tls && form.ssh, "{kind:?}");
        }
    }

    #[test]
    fn each_url_example_is_a_url_of_its_kind_on_the_default_port() {
        for kind in DriverKind::SAVEABLE {
            let parsed = parse_connection_url(kind.form().url_example).unwrap_or_else(|err| panic!("{}", err.message));
            assert_eq!(parsed.config.driver, kind);
            assert_eq!(parsed.config.port, kind.default_port(), "{kind:?}");
        }
    }
}
