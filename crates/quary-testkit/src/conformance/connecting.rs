use std::time::{Duration, Instant};

use quary_core::capabilities::Capabilities;

use super::SECRET;
use super::bench::Bench;

const REFUSED_WITHIN: Duration = Duration::from_secs(15);

pub(super) fn refused_connections(bench: &mut Bench<'_>) {
    let fixture = bench.fixture;
    assert!(!fixture.refused.is_empty(), "the fixture has no target that is refused");
    let named = fixture.refused.iter().any(|refused| !refused.names.is_empty());
    assert!(named, "the fixture never says what an error has to name");
    for refused in &fixture.refused {
        let why = refused.why;
        let started = Instant::now();
        let err = match fixture.driver.connect(&refused.target) {
            Ok(_) => panic!("{why}: the driver connected"),
            Err(err) => err,
        };
        let message = &err.message;
        assert!(
            started.elapsed() < REFUSED_WITHIN,
            "{why}: it took {:?}",
            started.elapsed()
        );
        assert!(!message.trim().is_empty(), "{why}: the error says nothing");
        assert!(
            !format!("{err:?}").contains(SECRET),
            "{why}: the error repeats the password"
        );
        assert!(
            message.contains(&refused.names),
            "{why}: the error does not name {}: {message}",
            refused.names
        );
    }
}

pub(super) fn server_info(bench: &mut Bench<'_>) {
    assert!(!bench.session.is_closed(), "a new session says it is closed");
    let info = match bench.session.server_info() {
        Ok(info) => info,
        Err(err) => panic!("server_info failed: {err}"),
    };
    assert!(!info.database.is_empty(), "server_info names no database");
    assert!(
        info.version.starts_with(|c: char| c.is_ascii_digit()),
        "the version does not start with a number: {:?}",
        info.version
    );
}

pub(super) fn databases(bench: &mut Bench<'_>) {
    let (info, databases) = match (bench.session.server_info(), bench.session.databases()) {
        (Ok(info), Ok(databases)) => (info, databases),
        (info, databases) => panic!("server_info gave {info:?} and databases {databases:?}"),
    };
    let listed = databases.iter().filter(|name| **name == info.database).count();
    assert_eq!(
        listed, 1,
        "databases lists the connected {:?} once: {databases:?}",
        info.database
    );
}

/// Takes the capabilities apart, so a new one does not compile until it has a case.
pub(super) fn every_claim_is_checked(bench: &mut Bench<'_>) {
    let Capabilities {
        schemas: _,
        databases: _,
        cancel: _,
        transactions,
        transactional_ddl,
        explain: _,
        column_origin,
        structure: _,
    } = bench.fixture.driver.capabilities();
    assert!(
        transactions || !transactional_ddl,
        "the driver claims transactional_ddl without transactions"
    );
    assert!(
        !column_origin,
        "the driver claims column_origin, but no result column can carry its origin yet"
    );
}
