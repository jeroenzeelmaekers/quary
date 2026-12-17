//! The Postgres driver through an SSH tunnel to the compose fixture. Ignored by default, and skipped
//! unless an sshd is named: put an sshd on the compose network, then
//! `QUARY_TEST_SSH_CONFIG=<ssh config> QUARY_TEST_SSH_HOST=<host alias in it> QUARY_TEST_SSH_DB=postgres:5432
//! cargo test -p quary-testkit --test ssh_tunnel -- --ignored`.

use std::path::PathBuf;

use quary_core::connection::SshSettings;
use quary_core::driver::{ConnectionTarget, Driver};
use quary_core::ssh::{Tunnel, TunnelOptions};
use quary_pg::PgDriver;
use quary_testkit::{BIG_TABLE_ROWS, scalar};

#[test]
#[ignore = "needs an sshd on the fixture network"]
fn the_postgres_driver_connects_through_a_tunnel() {
    let (Ok(config), Ok(host), Ok(db)) = (
        std::env::var("QUARY_TEST_SSH_CONFIG"),
        std::env::var("QUARY_TEST_SSH_HOST"),
        std::env::var("QUARY_TEST_SSH_DB"),
    ) else {
        eprintln!("QUARY_TEST_SSH_CONFIG, QUARY_TEST_SSH_HOST or QUARY_TEST_SSH_DB is not set: skipped");
        return;
    };
    let Some((db_host, db_port)) = db.rsplit_once(':') else {
        panic!("QUARY_TEST_SSH_DB is not host:port: {db}");
    };
    let settings = SshSettings {
        host,
        ..SshSettings::default()
    };
    let options = TunnelOptions {
        config_file: Some(PathBuf::from(config)),
        ..TunnelOptions::default()
    };
    let tunnel = Tunnel::open_with(&settings, db_host, db_port.parse().unwrap(), options).unwrap();
    let endpoint = tunnel.endpoint();
    let target = ConnectionTarget::new(format!(
        "host={} port={} user=quary password=quary dbname=quary",
        endpoint.socket_dir.display(),
        endpoint.port
    ));
    let mut session = PgDriver.connect(&target).unwrap();
    assert_eq!(
        scalar(&mut *session, "SELECT count(*) FROM big_table"),
        Some(BIG_TABLE_ROWS.to_string())
    );
}
