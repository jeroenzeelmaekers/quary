use quary_core::capabilities::{Capabilities, StructureChange};
use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{
    Cancel, ConnectionTarget, Driver, DriverKind, Event, Finish, RunOptions, ServerInfo, Session,
};
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectRef};
use quary_core::query::FilterOp;
use quary_core::type_class::TypeClass;

use super::{Fixture, Report, Verdict, browsing, case_names, run, run_only, structure, values};

/// A database that holds nothing and takes every statement, and connects unless told not to.
struct Hollow {
    connects: bool,
    cancel: bool,
}

struct HollowSession;

struct NoCancel;

impl Cancel for NoCancel {
    fn cancel(&self) {}
}

impl Driver for Hollow {
    fn kind(&self) -> DriverKind {
        DriverKind::Demo
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &AnsiDialect
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            schemas: false,
            databases: false,
            cancel: self.cancel,
            transactions: false,
            transactional_ddl: false,
            explain: &[],
            column_origin: false,
            structure: &[],
        }
    }

    fn connect(&self, _: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        if self.connects {
            Ok(Box::new(HollowSession))
        } else {
            Err(DbError::new("nobody is home"))
        }
    }
}

impl Session for HollowSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo {
            database: "hollow".to_owned(),
            version: "1.0".to_owned(),
            profile: None,
        })
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn run(&mut self, _: &str, _: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        sink(Event::Finished(Finish::Changed(0, std::time::Duration::ZERO)));
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(NoCancel)
    }
}

fn fixture(driver: &Hollow) -> Fixture<'_> {
    Fixture {
        driver,
        target: ConnectionTarget::default(),
        schema: None,
        scratch: None,
        prepare: vec!["PREPARE".to_owned()],
        cleanup: Vec::new(),
        refused: Vec::new(),
        types: &[],
        missing_classes: &[],
        slow_query: "SLOW",
        running: None,
        error_positions: false,
        cascades: false,
        triggers: false,
        scripts: &[],
        create_trigger: &[],
        explain: &[],
    }
}

fn verdict<'a>(report: &'a Report, name: &str) -> &'a Verdict {
    match report.cases.iter().find(|case| case.name == name) {
        Some(case) => &case.verdict,
        None => panic!("{name} is not in the report:\n{report}"),
    }
}

#[test]
fn a_report_tells_what_passed_from_what_was_skipped_and_what_failed() {
    let driver = Hollow {
        connects: true,
        cancel: false,
    };
    let names = ["server info", "objects", "cancel a long query", "explain"];
    let report = run_only(&fixture(&driver), &names);
    assert_eq!(*verdict(&report, "server info"), Verdict::Passed);
    let shown = report.to_string();
    let expected = [
        "conformance of the Demo driver on 1.0: 1 passed, 2 skipped, 1 failed",
        "  FAILED   objects: schema_objects(None) failed: this database does not describe its schema",
        "  skipped  explain: the driver does not claim explain",
        "  skipped  cancel a long query: the driver does not claim cancel",
    ];
    assert_eq!(shown.lines().collect::<Vec<_>>(), expected);
    assert_eq!(
        report.unchecked(),
        [
            "explain: the driver does not claim explain",
            "cancel a long query: the driver does not claim cancel",
        ]
    );
}

#[test]
fn a_driver_that_claims_what_it_lacks_fails() {
    let driver = Hollow {
        connects: true,
        cancel: true,
    };
    let report = run_only(&fixture(&driver), &["cancel a long query"]);
    let Verdict::Failed(why) = verdict(&report, "cancel a long query") else {
        panic!("{report}");
    };
    assert!(why.contains("SLOW was not cancelled"), "{why}");
}

#[test]
fn a_case_that_fails_does_not_stop_the_ones_after_it() {
    let driver = Hollow {
        connects: true,
        cancel: true,
    };
    let report = run(&fixture(&driver));
    let reported: Vec<&str> = report.cases.iter().map(|case| case.name).collect();
    assert_eq!(reported, case_names().collect::<Vec<_>>());
    assert!(report.failures().count() > 10, "{report}");
}

#[test]
fn a_fixture_that_does_not_connect_fails_before_any_case() {
    let driver = Hollow {
        connects: false,
        cancel: true,
    };
    let report = run(&fixture(&driver));
    let failures: Vec<_> = report.failures().collect();
    let why = "the driver does not connect to its fixture: nobody is home";
    assert_eq!(failures, [("prepare", why), ("cleanup", why)]);
}

#[test]
#[should_panic(expected = "the driver does not conform")]
fn asserting_on_a_report_with_a_failure_panics() {
    let driver = Hollow {
        connects: true,
        cancel: false,
    };
    run_only(&fixture(&driver), &["objects"]).assert_passed();
}

#[test]
#[should_panic(expected = "there is no case \"typo\"")]
fn a_case_that_does_not_exist_cannot_be_asked_for() {
    let driver = Hollow {
        connects: true,
        cancel: false,
    };
    run_only(&fixture(&driver), &["typo"]);
}

#[test]
fn every_case_has_its_own_name() {
    let mut names: Vec<&str> = case_names().collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), case_names().count());
}

#[test]
fn every_filter_operator_has_a_case() {
    let cases = browsing::operator_cases();
    for op in FilterOp::ALL {
        assert!(cases.iter().any(|(filter, _)| filter.op == op), "{op:?} has no case");
    }
}

#[test]
fn every_type_class_is_checked() {
    let place = |class| match class {
        TypeClass::Number => 0,
        TypeClass::Text => 1,
        TypeClass::Bool => 2,
        TypeClass::DateTime => 3,
        TypeClass::Json => 4,
        TypeClass::Binary => 5,
        TypeClass::Uuid => 6,
        TypeClass::Enum => 7,
        TypeClass::Array => 8,
        TypeClass::Other => 9,
    };
    let places: Vec<usize> = values::CLASSES.into_iter().map(place).collect();
    assert_eq!(places, (0..10).collect::<Vec<_>>());
}

#[test]
fn every_change_but_a_trigger_is_made_through_the_dialect() {
    let parent = ObjectRef::new(None, "parent");
    for change in StructureChange::ALL {
        let made = structure::asked_for(change, &parent, "renamed");
        assert_eq!(made.is_empty(), change == StructureChange::Trigger, "{change:?}");
        assert!(made.iter().all(|alter| alter.kind() == change), "{change:?}");
    }
}
