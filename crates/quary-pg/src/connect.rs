//! Opening a connection within a limit, and keeping watch over one that goes silent.

use std::sync::mpsc;
use std::time::Duration;

use postgres::{Client, Config};
use quary_core::connection::TlsSettings;
use quary_core::error::DbError;
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::server::Server;
use crate::session::describe;
use crate::{hint, pooler, tls};

/// How long reaching a host may take, a cancel request's included, unless the target says. TLS and
/// login together get as long again.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// When a silent connection is asked for a sign of life, how often again, and how many silences
/// end it, unless the target says. The system's own two hours would leave a tab waiting after the
/// Mac slept or a VPN closed.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(30);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
const KEEPALIVE_RETRIES: u32 = 3;

/// What the driver library takes `keepalives_idle` to be when the target does not say.
const UNSET_KEEPALIVE_IDLE: Duration = Duration::from_secs(2 * 60 * 60);

/// The first connection, and what it showed of the server.
pub struct Met {
    pub client: Client,
    pub server: Server,
    /// What later connections open with: with the mark where the server took it.
    pub config: Config,
    /// Whether a pooler may give the next transaction another server session.
    pub is_shared: bool,
}

/// Opens the first connection and learns which server answers, and whether through a pooler, unless
/// `keeps_session` says that the pooler keeps one server session for each connection. The connection
/// asks the server to remember a mark, which a pooler refuses or does not pass on. A refused one is
/// opened again without it. Options of the user's own leave no room for the mark, so there a second
/// connection asks.
pub fn meet(
    config: &Config,
    connector: &MakeRustlsConnect,
    tls: &TlsSettings,
    keeps_session: bool,
) -> Result<Met, DbError> {
    let limit = open_limit(config);
    if keeps_session {
        return within_limit(limit, config, connector, tls, |config, connector, tls| {
            greet(log_in(&config, connector, tls)?, config, |_| true)
        });
    }
    if config.get_options().is_some() {
        let limit = limit.saturating_add(pooler::PROBE_LIMIT);
        return within_limit(limit, config, connector, tls, |config, connector, tls| {
            let client = log_in(&config, connector.clone(), tls)?;
            let asked = config.clone();
            greet(client, config, |_| pooler::reaches_server(&asked, &connector))
        });
    }
    let mark = pooler::mark();
    let marked = pooler::marked(config, &mark);
    let met = within_limit(
        limit,
        &marked,
        connector,
        tls,
        move |config, connector, tls| match config.connect(connector) {
            Ok(client) => greet(client, config, |client| pooler::keeps_mark(client, &mark)).map(Some),
            Err(err) if pooler::refuses_options(&err) => Ok(None),
            Err(err) => Err(refused(err, &config, tls)),
        },
    )?;
    match met {
        Some(met) => Ok(met),
        None => within_limit(limit, config, connector, tls, |config, connector, tls| {
            greet(log_in(&config, connector, tls)?, config, |_| false)
        }),
    }
}

/// Learns which server answers on `client`, and by `is_own` whether its session is the connection's own.
fn greet(mut client: Client, config: Config, is_own: impl FnOnce(&mut Client) -> bool) -> Result<Met, DbError> {
    let server = Server::identify(&mut client).map_err(describe)?;
    let is_shared = !is_own(&mut client);
    if is_shared {
        pooler::holds_a_transaction(&mut client)?;
    } else {
        print_exactly(&mut client, &server)?;
    }
    Ok(Met {
        client,
        server,
        config,
        is_shared,
    })
}

/// Opens another connection to `server`. One whose session `is_shared` is left as it is: there each
/// transaction gets the settings for itself.
pub fn open(
    config: &Config,
    connector: &MakeRustlsConnect,
    tls: &TlsSettings,
    server: &Server,
    is_shared: bool,
) -> Result<Client, DbError> {
    let server = server.clone();
    within_limit(
        open_limit(config),
        config,
        connector,
        tls,
        move |config, connector, tls| {
            let mut client = log_in(&config, connector, tls)?;
            if !is_shared {
                print_exactly(&mut client, &server)?;
            }
            Ok(client)
        },
    )
}

/// Makes the server print values that read back as the same value, whatever the role, the database
/// and the connection's `options` set, since a row is found again by the values it was read with.
/// What a script sets later stays.
fn print_exactly(client: &mut Client, server: &Server) -> Result<(), DbError> {
    client.batch_execute(&server.print_exactly(false)).map_err(describe)
}

/// Opens a connection and greets the server on a thread of its own, since the library limits only
/// reaching the host: a server that accepts and then says nothing would hold the caller for ever. The
/// thread it is given up on ends with its connection.
fn within_limit<T: Send + 'static>(
    limit: Duration,
    config: &Config,
    connector: &MakeRustlsConnect,
    tls: &TlsSettings,
    open: impl FnOnce(Config, MakeRustlsConnect, &TlsSettings) -> Result<T, DbError> + Send + 'static,
) -> Result<T, DbError> {
    let (config, connector, tls) = (config.clone(), connector.clone(), tls.clone());
    let (opened, answer) = mpsc::channel();
    std::thread::Builder::new()
        .name("quary.pg.connect".into())
        .spawn(move || {
            let _ = opened.send(open(config, connector, &tls));
        })
        .map_err(|err| DbError::new(format!("could not start a worker thread: {err}")))?;
    answer.recv_timeout(limit).unwrap_or_else(|_| Err(no_answer(limit)))
}

/// Asks for signs of life sooner than the system would, where the target does not say.
pub fn keep_alive(config: &mut Config) {
    if config.get_keepalives_idle() == UNSET_KEEPALIVE_IDLE {
        config.keepalives_idle(KEEPALIVE_IDLE);
    }
    if config.get_keepalives_interval().is_none() {
        config.keepalives_interval(KEEPALIVE_INTERVAL);
    }
    if config.get_keepalives_retries().is_none() {
        config.keepalives_retries(KEEPALIVE_RETRIES);
    }
}

/// How long opening may take from start to end: the time to reach each host, and as long again for
/// TLS and login.
fn open_limit(config: &Config) -> Duration {
    let hosts = u32::try_from(config.get_hosts().len()).unwrap_or(1).max(1);
    let reach = config.get_connect_timeout().copied().unwrap_or(CONNECT_TIMEOUT);
    reach.saturating_mul(hosts).saturating_mul(2)
}

fn log_in(config: &Config, connector: MakeRustlsConnect, tls: &TlsSettings) -> Result<Client, DbError> {
    config.connect(connector).map_err(|err| refused(err, config, tls))
}

/// Why no connection was opened, with what to try.
fn refused(err: postgres::Error, config: &Config, tls: &TlsSettings) -> DbError {
    if is_password_missing(&err) {
        return DbError::password_not_sent();
    }
    let host = config.get_hosts().first().map(host_name).unwrap_or_default();
    tls::explain(&err, tls, &host).unwrap_or_else(|| hint::connect_failure(err, tls.mode))
}

fn no_answer(limit: Duration) -> DbError {
    DbError {
        hint: Some(
            "The server may be paused or overloaded, or something on the way to it accepts connections without \
             passing them on."
                .to_owned(),
        ),
        ..DbError::new(format!(
            "the server did not finish connecting within {} seconds",
            limit.as_secs()
        ))
    }
}

/// Whether the server asked for a password and the config holds none, which the client reports as a
/// configuration error with this cause.
fn is_password_missing(err: &postgres::Error) -> bool {
    std::error::Error::source(err).is_some_and(|cause| cause.to_string() == "password missing")
}

fn host_name(host: &postgres::config::Host) -> String {
    match host {
        postgres::config::Host::Tcp(name) => name.clone(),
        postgres::config::Host::Unix(path) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use quary_core::driver::ConnectionTarget;

    use super::*;
    use crate::session::PgSession;

    #[test]
    fn a_server_that_accepts_and_then_says_nothing_is_given_up_on() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("it listens").port();
        for sslmode in ["disable", "require"] {
            let asked = Instant::now();
            let target = format!("postgresql://quary@127.0.0.1:{port}/quary?connect_timeout=1&sslmode={sslmode}");
            let failed = PgSession::connect(&ConnectionTarget::new(target));
            let err = failed.err().expect("nobody answers");
            assert!(err.message.contains("within 2 seconds"), "{sslmode}: {err}");
            assert!(asked.elapsed() < Duration::from_secs(5), "{sslmode}");
        }
    }

    #[test]
    fn a_silent_connection_is_noticed_within_a_minute_unless_the_target_says_otherwise() {
        let kept = |target: &str| {
            let mut config: Config = target.parse().expect("a valid target");
            keep_alive(&mut config);
            (
                config.get_keepalives_idle(),
                config.get_keepalives_interval(),
                config.get_keepalives_retries(),
            )
        };
        assert_eq!(
            kept("host=localhost"),
            (KEEPALIVE_IDLE, Some(KEEPALIVE_INTERVAL), Some(KEEPALIVE_RETRIES))
        );
        assert_eq!(kept("host=localhost keepalives_idle=300").0, Duration::from_secs(300));
    }
}
