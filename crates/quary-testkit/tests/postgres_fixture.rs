//! The Postgres fixture holds every object the driver tests rely on, on both supported majors.
//! Ignored by default: `docker compose up -d --wait && cargo test -p quary-testkit -- --ignored`.

use quary_core::driver::{Driver, Session};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_pg::PgDriver;
use quary_testkit::{BIG_TABLE_ROWS, pg, pg_oldest, rows, scalar};

fn count(session: &mut dyn Session, sql: &str) -> usize {
    scalar(session, sql)
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{sql} did not return a count"))
}

fn the_fixture_is_complete(mut session: Box<dyn Session>) {
    let d = PgDriver.dialect();
    let session = &mut *session;
    assert_eq!(count(session, "SELECT count(*) FROM big_table"), BIG_TABLE_ROWS);
    assert_eq!(count(session, "SELECT count(*) FROM every_type"), 3);
    assert_eq!(
        count(
            session,
            "SELECT count(*) FROM every_type WHERE xml_col IS NULL AND domain_col IS NULL"
        ),
        1
    );
    assert_eq!(
        count(
            session,
            "SELECT count(*) FROM information_schema.table_constraints \
             WHERE table_name = 'event_log' AND constraint_type = 'PRIMARY KEY'"
        ),
        0
    );
    assert_eq!(
        count(
            session,
            "SELECT count(*) FROM information_schema.key_column_usage \
             WHERE table_name = 'order_lines' AND constraint_name = 'order_lines_pkey'"
        ),
        2
    );
    assert_eq!(
        count(
            session,
            "SELECT count(*) FROM information_schema.table_constraints \
             WHERE constraint_type = 'FOREIGN KEY' AND table_name IN ('orders', 'order_lines')"
        ),
        2
    );
    assert_eq!(scalar(session, "SELECT order_total(1)").as_deref(), Some("9.50"));
    assert_eq!(count(session, "SELECT count(*) FROM order_totals"), 3);
    assert_eq!(count(session, "SELECT count(*) FROM customer_orders"), 3);
    assert_eq!(
        count(
            session,
            "SELECT count(*) FROM pg_trigger WHERE tgname = 'orders_touch_updated_at' AND NOT tgisinternal"
        ),
        1
    );

    let quoted = ObjectRef::new(Some("public"), "Mixed Case \"Quoted\" Table");
    let unicode = ObjectRef::new(Some("public"), "café_menü");
    assert_eq!(rows(session, &d.select_all(&quoted)).len(), 1);
    let menu = rows(
        session,
        &format!("SELECT {} FROM {}", d.quote_ident("🦀 crab"), d.qualified(&unicode)),
    );
    assert_eq!(menu[0][0].as_deref(), Some("ferris"));

    let objects = match session.objects() {
        Ok(objects) => objects,
        Err(err) => panic!("objects: {err}"),
    };
    let kind = |name: &str| {
        objects
            .iter()
            .find(|o| o.object.name == name && o.object.schema.as_deref() == Some("public"))
            .map(|o| o.kind)
    };
    assert_eq!(kind("big_table"), Some(ObjectKind::Table));
    assert_eq!(kind("café_menü"), Some(ObjectKind::Table));
    assert_eq!(kind("customer_orders"), Some(ObjectKind::View));
}

#[test]
#[ignore = "needs the Postgres fixture server"]
fn the_newest_postgres_fixture_is_complete() {
    let Some(session) = pg() else { return };
    the_fixture_is_complete(session);
}

#[test]
#[ignore = "needs the Postgres fixture server"]
fn the_oldest_postgres_fixture_is_complete() {
    let Some(session) = pg_oldest() else { return };
    the_fixture_is_complete(session);
}
