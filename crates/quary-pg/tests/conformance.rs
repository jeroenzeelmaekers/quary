//! The driver conformance suite against Postgres, and proof that it notices a driver method that does
//! nothing. Ignored by default and skipped when the fixture server is absent:
//! `docker compose up -d --wait && cargo test -p quary-pg --test conformance -- --ignored`.

mod support;

use quary_core::capabilities::Capabilities;
use quary_core::dialect::Dialect;
use quary_core::driver::{
    Cancel, ConnectionTarget, Driver, DriverKind, Event, RunOptions, ServerInfo, Session, Transaction,
};
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_pg::PgDriver;
use quary_testkit::conformance::{Fixture, case_names, run, run_only};

use support::fixture;

#[test]
#[ignore = "needs a Postgres server"]
fn the_postgres_driver_passes_every_case() {
    let Some(url) = quary_testkit::pg_url() else { return };
    let report = run(&fixture(&PgDriver, &url, "quary \"it\" conformance"));
    report.assert_passed();
    assert_eq!(
        report.unchecked(),
        ["structure changes: the driver does not claim [ColumnOrder]"],
        "Postgres claims all else there is:\n{report}"
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    ServerInfo,
    Databases,
    Objects,
    Schemas,
    SchemaObjects,
    TableStructure,
    Definition,
    Run,
    Canceller,
    TransactionState,
    IsClosed,
}

/// Postgres, but for one method that does nothing and answers as if all were well.
struct Stubbed(Method);

struct StubbedSession {
    postgres: Box<dyn Session>,
    stubbed: Method,
}

struct NoCancel;

impl Cancel for NoCancel {
    fn cancel(&self) {}
}

impl Driver for Stubbed {
    fn kind(&self) -> DriverKind {
        PgDriver.kind()
    }

    fn dialect(&self) -> &'static dyn Dialect {
        PgDriver.dialect()
    }

    fn capabilities(&self) -> Capabilities {
        PgDriver.capabilities()
    }

    fn connect(&self, target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(StubbedSession {
            postgres: PgDriver.connect(target)?,
            stubbed: self.0,
        }))
    }
}

impl StubbedSession {
    fn or_nothing<T: Default>(
        &mut self,
        method: Method,
        ask: impl FnOnce(&mut dyn Session) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        if self.stubbed == method {
            return Ok(T::default());
        }
        ask(&mut *self.postgres)
    }
}

impl Session for StubbedSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        self.or_nothing(Method::ServerInfo, |postgres| postgres.server_info())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        self.or_nothing(Method::Databases, |postgres| postgres.databases())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        self.or_nothing(Method::Objects, |postgres| postgres.objects())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        self.or_nothing(Method::Schemas, |postgres| postgres.schemas())
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        self.or_nothing(Method::SchemaObjects, |postgres| postgres.schema_objects(schema))
    }

    fn table_structure(&mut self, table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.or_nothing(Method::TableStructure, |postgres| postgres.table_structure(table))
    }

    fn definition(&mut self, object: &SchemaObject) -> Result<String, DbError> {
        self.or_nothing(Method::Definition, |postgres| postgres.definition(object))
    }

    fn run(&mut self, sql: &str, options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        self.or_nothing(Method::Run, |postgres| postgres.run(sql, options, sink))
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        if self.stubbed == Method::Canceller {
            return Box::new(NoCancel);
        }
        self.postgres.canceller()
    }

    fn transaction_state(&self) -> Transaction {
        if self.stubbed == Method::TransactionState {
            return Transaction::Idle;
        }
        self.postgres.transaction_state()
    }

    fn is_closed(&self) -> bool {
        self.stubbed == Method::IsClosed || self.postgres.is_closed()
    }
}

#[test]
#[ignore = "needs a Postgres server"]
fn a_method_that_does_nothing_fails_a_case_that_says_so() {
    let Some(url) = quary_testkit::pg_url() else { return };
    let expected = [
        (Method::ServerInfo, "server info", "server_info names no database"),
        (Method::Databases, "databases", "databases lists the connected"),
        (Method::Objects, "objects", "what objects says of big_table"),
        (Method::Schemas, "schemas", "schemas lists \"public\" once"),
        (
            Method::SchemaObjects,
            "objects",
            "schema_objects lists big_table 0 times",
        ),
        (Method::TableStructure, "table structure", "the columns of customers"),
        (Method::Definition, "definitions", "the definition of customer_orders"),
        (Method::Run, "prepare", "ended without saying how it finished"),
        (Method::Canceller, "cancel a long query", "was not cancelled"),
        (
            Method::TransactionState,
            "commit and rollback",
            "the state of the transaction after BEGIN",
        ),
        (Method::IsClosed, "server info", "a new session says it is closed"),
    ];
    for (method, case, message) in expected {
        let driver = Stubbed(method);
        let stubbed = Fixture {
            slow_query: "SELECT pg_sleep(1)",
            ..fixture(&driver, &url, "quary conformance stubbed")
        };
        let cases: Vec<&str> = case_names().filter(|name| *name == case).collect();
        let report = run_only(&stubbed, &cases);
        let why = report.failures().find(|(name, _)| *name == case);
        assert!(
            why.is_some_and(|(_, why)| why.contains(message)),
            "with {method:?} stubbed, {case} should fail with \"{message}\":\n{report}"
        );
    }
}
