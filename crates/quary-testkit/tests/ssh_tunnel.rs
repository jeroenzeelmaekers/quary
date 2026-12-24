//! The Postgres driver through an SSH tunnel to the compose fixture. Ignored by default, and skipped
//! unless an sshd is named: put an sshd on the compose network, then
//! `QUARY_TEST_SSH_CONFIG=<ssh config> QUARY_TEST_SSH_HOST=<host alias in it> QUARY_TEST_SSH_DB=postgres:5432
//! cargo test -p quary-testkit --test ssh_tunnel -- --ignored`.

use quary_core::driver::{ConnectionTarget, Driver};
use quary_core::ssh::Tunnel;
use quary_pg::PgDriver;
use quary_testkit::ssh::ssh_server;
use quary_testkit::{BIG_TABLE_ROWS, scalar};

#[test]
#[ignore = "needs an sshd on the fixture network"]
fn the_postgres_driver_connects_through_a_tunnel() {
    let Some(server) = ssh_server() else { return };
    let tunnel = Tunnel::open_with(&server.settings(), &server.db_host, server.db_port, server.options()).unwrap();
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
