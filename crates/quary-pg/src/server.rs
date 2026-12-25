//! Which server answers on the Postgres protocol, told by what it says of itself and never by its
//! host or port, and what differs there.

use postgres::{Client, SimpleQueryMessage};
use quary_core::capabilities::{Capabilities, ExplainFormat, StructureChange};
use quary_core::dialect::Dialect;

use crate::dialect::{CockroachDialect, PgDialect, PlacelessDialect, RedshiftDialect};

const WHO: &str = "SELECT version(), current_setting('server_version')";
const TIMESCALE: &str = "SELECT extversion FROM pg_extension WHERE extname = 'timescaledb'";

/// The settings that make a server print values which read back as the same value: every digit of a
/// float, dates in the ISO order, intervals and `bytea` in the forms the grid shows.
const PRINT_EXACTLY: &[(&str, &str)] = &[
    ("extra_float_digits", "1"),
    ("DateStyle", "'ISO'"),
    ("IntervalStyle", "'postgres'"),
    ("bytea_output", "'hex'"),
];
const REDSHIFT_PRINTS_EXACTLY: &[(&str, &str)] = &[("extra_float_digits", "2"), ("DateStyle", "'ISO'")];

/// How long a read of the structure side waits for a table another session has locked, since it shares
/// its connection with the sidebar, which would wait with it. A change to a structure waits as long,
/// since others queue behind it.
pub(crate) const SHORT_WAIT: &str = "SET LOCAL lock_timeout = '3s'";
/// Redshift has no limit for locks alone.
const REDSHIFT_SHORT_WAIT: &str = "SET LOCAL statement_timeout = 10000";

/// The most rows Redshift returns for one `FETCH` on a cluster of one node.
const REDSHIFT_FETCH: usize = 1_000;

/// Every structure change but another order of the columns, which Postgres has no statement for.
pub(crate) const POSTGRES: Capabilities = Capabilities {
    schemas: true,
    databases: true,
    cancel: true,
    transactions: true,
    transactional_ddl: true,
    explain: &[ExplainFormat::Text, ExplainFormat::Json],
    column_origin: false,
    structure: &[
        StructureChange::RenameTable,
        StructureChange::AddColumn,
        StructureChange::DropColumn,
        StructureChange::RenameColumn,
        StructureChange::ColumnType,
        StructureChange::ColumnNullability,
        StructureChange::ColumnDefault,
        StructureChange::PrimaryKey,
        StructureChange::UniqueKey,
        StructureChange::ForeignKey,
        StructureChange::Check,
        StructureChange::Index,
        StructureChange::Trigger,
        StructureChange::Comment,
    ],
};

/// A `CREATE`, `ALTER` or `DROP` commits the transaction around it, and a plan is only text. No
/// change to a structure was tried there yet, so its dialect writes none.
const COCKROACH: Capabilities = Capabilities {
    transactional_ddl: false,
    explain: &[ExplainFormat::Text],
    structure: &[],
    ..POSTGRES
};

/// As on CockroachDB, no change to a structure was tried.
const REDSHIFT: Capabilities = Capabilities {
    explain: &[ExplainFormat::Text],
    structure: &[],
    ..POSTGRES
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Family {
    #[default]
    Postgres,
    Cockroach,
    Redshift,
    /// A fork that spreads a table over several servers, so `ctid` does not name one row.
    Spread,
}

/// The forks whose rows are spread over servers: what their `version()` holds, and their name.
const SPREAD: [(&str, &str); 2] = [("-YB-", "YugabyteDB"), ("Greenplum Database", "Greenplum")];

impl Family {
    /// Whether a backslash in a plain string escapes, for a server on which no setting changes that:
    /// CockroachDB refuses to turn `standard_conforming_strings` off, and Redshift may not know it.
    pub fn escapes(self) -> Option<bool> {
        match self {
            Family::Postgres | Family::Spread => None,
            Family::Cockroach => Some(false),
            Family::Redshift => Some(true),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Server {
    pub family: Family,
    /// The version, then the product in brackets when it is not Postgres itself.
    pub version: String,
    /// Postgres's own major version, 0 for a server that only speaks its protocol.
    pub major: u32,
}

impl Server {
    pub fn identify(client: &mut Client) -> Result<Server, postgres::Error> {
        let said = first_row(client, WHO)?;
        let field = |i: usize| said.get(i).cloned().flatten().unwrap_or_default();
        let mut server = Server::read(&field(0), &field(1));
        if server.family == Family::Postgres
            && let Some(Some(extension)) = first_row(client, TIMESCALE)?.first()
        {
            server.version = format!("{} (TimescaleDB {extension})", server.version);
        }
        Ok(server)
    }

    /// The server that answers `version()` and `server_version` like this.
    fn read(version: &str, server_version: &str) -> Server {
        let after = |mark: &str| {
            let (_, rest) = version.split_once(mark)?;
            let start = rest.find(|c: char| c.is_ascii_digit())?;
            rest[start..].split([' ', ',', ')']).next()
        };
        if version.starts_with("CockroachDB") {
            return Server {
                family: Family::Cockroach,
                version: format!("{} (CockroachDB)", after("CockroachDB").unwrap_or_default()),
                major: 0,
            };
        }
        if version.contains("Redshift") {
            return Server {
                family: Family::Redshift,
                version: format!("{} (Redshift)", after("Redshift").unwrap_or_default()),
                major: 0,
            };
        }
        let major = server_version
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|digits| digits.parse().ok())
            .unwrap_or_default();
        match SPREAD.iter().find(|(mark, _)| version.contains(mark)) {
            Some((_, product)) => Server {
                family: Family::Spread,
                version: format!("{server_version} ({product})"),
                major,
            },
            None => Server {
                family: Family::Postgres,
                version: server_version.to_owned(),
                major,
            },
        }
    }

    pub fn capabilities(&self) -> Capabilities {
        match self.family {
            Family::Postgres | Family::Spread => POSTGRES,
            Family::Cockroach => COCKROACH,
            Family::Redshift => REDSHIFT,
        }
    }

    pub fn dialect(&self) -> &'static dyn Dialect {
        match self.family {
            Family::Postgres => &PgDialect,
            Family::Cockroach => &CockroachDialect,
            Family::Redshift => &RedshiftDialect,
            Family::Spread => &PlacelessDialect,
        }
    }

    /// The statements that make values read back as the same value, for the session or only for the
    /// open transaction.
    pub fn print_exactly(&self, locally: bool) -> String {
        let settings = match self.family {
            Family::Redshift => REDSHIFT_PRINTS_EXACTLY,
            _ => PRINT_EXACTLY,
        };
        let scope = if locally { "SET LOCAL" } else { "SET" };
        let statements: Vec<String> = settings
            .iter()
            .map(|(name, value)| format!("{scope} {name} = {value}"))
            .collect();
        statements.join("; ")
    }

    /// The statement that limits how long the open transaction waits for a lock.
    pub fn short_wait(&self) -> &'static str {
        match self.family {
            Family::Redshift => REDSHIFT_SHORT_WAIT,
            _ => SHORT_WAIT,
        }
    }

    /// What comes before a query to read it through a cursor.
    pub fn declare(&self) -> &'static str {
        match self.family {
            Family::Redshift => "DECLARE quary_rows CURSOR FOR ",
            _ => "DECLARE quary_rows NO SCROLL CURSOR FOR ",
        }
    }

    /// The most rows to ask for at once.
    pub fn largest_fetch(&self) -> usize {
        match self.family {
            Family::Redshift => REDSHIFT_FETCH,
            _ => usize::MAX,
        }
    }

    /// Whether `pg_stat_activity` lists the backends with their transactions and the server ends one
    /// when asked, so a holder can be told from a stranger.
    pub fn names_backends(&self) -> bool {
        !matches!(self.family, Family::Cockroach | Family::Redshift)
    }

    /// Whether `pg_prepared_statements` tells what columns a statement returns.
    pub fn tells_result_types(&self) -> bool {
        self.major >= 16
    }
}

/// The first row `sql` returns, empty when there is none.
fn first_row(client: &mut Client, sql: &str) -> Result<Vec<Option<String>>, postgres::Error> {
    let messages = client.simple_query(sql)?;
    let row = messages.iter().find_map(|message| match message {
        SimpleQueryMessage::Row(row) => Some(row),
        _ => None,
    });
    Ok(row
        .map(|row| (0..row.len()).map(|i| row.get(i).map(str::to_owned)).collect())
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use quary_core::object::ObjectKind;

    fn read(version: &str, server_version: &str) -> (Family, String, u32) {
        let server = Server::read(version, server_version);
        (server.family, server.version, server.major)
    }

    #[test]
    fn a_server_is_known_by_what_it_says_of_itself() {
        assert_eq!(
            read("PostgreSQL 17.2 on aarch64-unknown-linux-musl, compiled by gcc", "17.2"),
            (Family::Postgres, "17.2".to_owned(), 17)
        );
        assert_eq!(
            read("PostgreSQL 19beta1 on x86_64", "19beta1"),
            (Family::Postgres, "19beta1".to_owned(), 19)
        );
        assert_eq!(
            read(
                "CockroachDB CCL v26.2.15 (aarch64-unknown-linux-gnu, built 2026/12/01 10:00:00, go1.25)",
                "13.0.0"
            ),
            (Family::Cockroach, "26.2.15 (CockroachDB)".to_owned(), 0)
        );
        assert_eq!(
            read(
                "PostgreSQL 8.0.2 on i686-pc-linux-gnu, compiled by GCC gcc (GCC) 3.4.2, Redshift 1.0.12103",
                "8.0.2"
            ),
            (Family::Redshift, "1.0.12103 (Redshift)".to_owned(), 0)
        );
        assert_eq!(
            read("PostgreSQL 15.2-YB-2.25.0.0-b0 on x86_64", "15.2-YB-2.25.0.0-b0"),
            (Family::Spread, "15.2-YB-2.25.0.0-b0 (YugabyteDB)".to_owned(), 15)
        );
        assert_eq!(read("", ""), (Family::Postgres, String::new(), 0));
    }

    #[test]
    fn only_a_server_whose_setting_can_change_is_asked_what_a_backslash_means() {
        assert_eq!(Family::Redshift.escapes(), Some(true));
        assert_eq!(Family::Cockroach.escapes(), Some(false));
        assert_eq!(Family::Postgres.escapes().or(Family::Spread.escapes()), None);
    }

    #[test]
    fn only_postgres_itself_finds_a_row_by_its_place() {
        let placed = |family| {
            let server = Server {
                family,
                ..Server::default()
            };
            server.dialect().row_locator(ObjectKind::Table).is_some()
        };
        assert!(placed(Family::Postgres));
        for family in [Family::Cockroach, Family::Redshift, Family::Spread] {
            assert!(!placed(family), "{family:?}");
        }
    }

    #[test]
    fn the_print_settings_can_end_with_the_transaction() {
        let server = Server::default();
        assert!(
            server
                .print_exactly(false)
                .starts_with("SET extra_float_digits = 1; SET DateStyle")
        );
        let local = server.print_exactly(true);
        assert_eq!(local.matches("SET LOCAL ").count(), 4, "{local}");
        assert_eq!(local.matches("SET ").count(), 4, "{local}");
        let redshift = Server {
            family: Family::Redshift,
            ..Server::default()
        };
        assert!(!redshift.print_exactly(false).contains("IntervalStyle"));
    }
}
