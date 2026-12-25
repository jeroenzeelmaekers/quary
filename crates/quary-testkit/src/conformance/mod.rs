//! One suite every driver has to pass, against the servers in `docker-compose.yml` or a file made from
//! `fixtures/`. `docs/drivers.md` says how a driver runs it.
//!
//! [`run`] goes through [`CASES`] and returns a [`Report`]. What a database cannot do is read from the
//! [`Capabilities`] of its server, or of its driver when the server gives none, never from its kind: a
//! case for something they do not claim is skipped and the report says so, and one for something they
//! claim has to pass. A [`Fixture`] holds what only the driver's own SQL can say, such as a query that
//! runs long.
//!
//! A case panics to fail, on a session of its own, and the cases after it still run.

mod bench;
mod browsing;
mod connecting;
mod editing;
mod fixture;
mod introspection;
mod queries;
mod report;
mod structure;
#[cfg(test)]
mod tests;
mod transactions;
mod values;

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use quary_core::capabilities::Capabilities;
use quary_core::driver::ServerInfo;

use bench::Bench;

pub use fixture::{Fixture, HOSTILE_TEXT, Refused, Running, SECRET, ScriptCase, TypeCase};
pub use report::{Report, Reported, Verdict};

/// What a case needs the driver to claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Needs {
    Nothing,
    Schemas,
    Databases,
    Cancel,
    Transactions,
    TransactionalDdl,
    Explain,
    StructureChanges,
}

impl Needs {
    /// The name of the capability the driver does not claim, `None` when the case can run.
    fn missing(self, capabilities: &Capabilities) -> Option<&'static str> {
        let (claimed, name) = match self {
            Needs::Nothing => return None,
            Needs::Schemas => (capabilities.schemas, "schemas"),
            Needs::Databases => (capabilities.databases, "databases"),
            Needs::Cancel => (capabilities.cancel, "cancel"),
            Needs::Transactions => (capabilities.transactions, "transactions"),
            Needs::TransactionalDdl => (capabilities.transactional_ddl, "transactional_ddl"),
            Needs::Explain => (!capabilities.explain.is_empty(), "explain"),
            Needs::StructureChanges => (!capabilities.structure.is_empty(), "structure"),
        };
        (!claimed).then_some(name)
    }
}

struct Case {
    name: &'static str,
    needs: Needs,
    check: fn(&mut Bench<'_>),
}

const fn case(name: &'static str, needs: Needs, check: fn(&mut Bench<'_>)) -> Case {
    Case { name, needs, check }
}

const CASES: &[Case] = &[
    case("refused connections", Needs::Nothing, connecting::refused_connections),
    case("server info", Needs::Nothing, connecting::server_info),
    case("databases", Needs::Databases, connecting::databases),
    case(
        "every claim is checked",
        Needs::Nothing,
        connecting::every_claim_is_checked,
    ),
    case("schemas", Needs::Schemas, introspection::schemas),
    case("quoted names", Needs::Nothing, introspection::quoted_names),
    case("objects", Needs::Nothing, introspection::objects),
    case("table structure", Needs::Nothing, introspection::table_structure),
    case("replaced objects", Needs::Nothing, introspection::replaced_objects),
    case("definitions", Needs::Nothing, introspection::definitions),
    case("statement results", Needs::Nothing, queries::statement_results),
    case("large results", Needs::Nothing, queries::large_results),
    case("row cap", Needs::Nothing, queries::row_cap),
    case("errors", Needs::Nothing, queries::errors),
    case("error positions", Needs::Nothing, queries::error_positions),
    case("scripts", Needs::Nothing, queries::scripts),
    case("script quirks", Needs::Nothing, queries::script_quirks),
    case("explain", Needs::Explain, queries::explain),
    case("cancel a long query", Needs::Cancel, queries::cancel_a_long_query),
    case("cancel while streaming", Needs::Cancel, queries::cancel_while_streaming),
    case("cancel while idle", Needs::Cancel, queries::cancel_while_idle),
    case("type classes", Needs::Nothing, values::type_classes),
    case("hostile text", Needs::Nothing, values::hostile_text),
    case("null and empty text", Needs::Nothing, values::null_and_empty_text),
    case("filters", Needs::Nothing, browsing::filters),
    case("sort and combine", Needs::Nothing, browsing::sort_and_combine),
    case("paging by key", Needs::Nothing, browsing::paging_by_key),
    case("paging without a key", Needs::Nothing, browsing::paging_without_a_key),
    case(
        "commit and rollback",
        Needs::Transactions,
        transactions::commit_and_rollback,
    ),
    case(
        "queries inside a transaction",
        Needs::Transactions,
        transactions::queries_inside,
    ),
    case(
        "failure inside a transaction",
        Needs::Transactions,
        transactions::failure_inside,
    ),
    case(
        "transactional ddl",
        Needs::TransactionalDdl,
        transactions::transactional_ddl,
    ),
    case("change set commit", Needs::Transactions, editing::commit_together),
    case("change set rollback", Needs::Transactions, editing::rollback),
    case("change set conflicts", Needs::Transactions, editing::conflicts),
    case("change set stopped", Needs::Transactions, editing::stopped),
    case("composite keys", Needs::Transactions, editing::composite_keys),
    case("rows without a key", Needs::Transactions, editing::rows_without_a_key),
    case("structure changes", Needs::StructureChanges, structure::changes),
];

/// The names of the cases, in the order they run.
pub fn case_names() -> impl Iterator<Item = &'static str> {
    CASES.iter().map(|case| case.name)
}

/// Runs the whole suite.
pub fn run(fixture: &Fixture<'_>) -> Report {
    run_where(fixture, |_| true)
}

/// Runs the cases of these names only.
///
/// # Panics
/// When there is no case of a name.
pub fn run_only(fixture: &Fixture<'_>, names: &[&str]) -> Report {
    for name in names {
        assert!(case_names().any(|known| known == *name), "there is no case \"{name}\"");
    }
    run_where(fixture, |name| names.contains(&name))
}

fn run_where(fixture: &Fixture<'_>, wanted: impl Fn(&str) -> bool) -> Report {
    let mut cases: Vec<Reported> = Vec::new();
    let server = server_info(fixture);
    cases.extend(set_up("prepare", fixture, &fixture.prepare));
    if cases.is_empty() {
        cases.extend(
            CASES
                .iter()
                .filter(|case| wanted(case.name))
                .map(|case| check(case, fixture, &server)),
        );
    }
    cases.extend(set_up("cleanup", fixture, &fixture.cleanup));
    Report {
        driver: format!("{:?}", fixture.driver.kind()),
        server: server.version,
        cases,
    }
}

fn server_info(fixture: &Fixture<'_>) -> ServerInfo {
    let session = fixture.driver.connect(&fixture.target);
    session
        .and_then(|mut session| session.server_info())
        .unwrap_or_default()
}

/// Runs the fixture's own statements, and reports them only when one fails.
fn set_up(name: &'static str, fixture: &Fixture<'_>, statements: &[String]) -> Option<Reported> {
    let failure = attempt(|| {
        let mut session = bench::connect(fixture);
        for sql in statements {
            bench::run(&mut *session, sql);
        }
    });
    failure.err().map(|why| Reported {
        name,
        verdict: Verdict::Failed(why),
        notes: Vec::new(),
    })
}

fn check(case: &Case, fixture: &Fixture<'_>, server: &ServerInfo) -> Reported {
    let reported = |verdict, notes| Reported {
        name: case.name,
        verdict,
        notes,
    };
    if let Some(capability) = case.needs.missing(&server.capabilities(fixture.driver)) {
        let why = format!("the driver does not claim {capability}");
        return reported(Verdict::Skipped(why), Vec::new());
    }
    let mut bench = match attempt(|| Bench::open(fixture, server)) {
        Ok(bench) => bench,
        Err(why) => return reported(Verdict::Failed(why), Vec::new()),
    };
    let checked = attempt(|| (case.check)(&mut bench));
    let (notes, made) = bench.close();
    let cleaned = attempt(|| bench::drop_made(fixture, server, &made));
    let verdict = match (checked, cleaned) {
        (Err(why), _) => Verdict::Failed(why),
        (Ok(()), Err(why)) => Verdict::Failed(format!("its tables could not be dropped: {why}")),
        (Ok(()), Ok(())) => Verdict::Passed,
    };
    reported(verdict, notes)
}

/// What `work` returns, or the message it panicked with.
fn attempt<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|payload| message(&*payload))
}

fn message(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    match payload.downcast_ref::<&str>() {
        Some(text) => (*text).to_owned(),
        None => "it panicked without a message".to_owned(),
    }
}
