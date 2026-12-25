use std::cell::Cell;
use std::time::Duration;

use super::*;
use crate::capabilities::Capabilities;
use crate::changes::ApplyError;
use crate::driver::{
    Cancel, ConnectionTarget, Driver, DriverKind, Event, Finish, RunOptions, ServerInfo, ServerProfile, Session,
    Transaction,
};
use crate::error::DbError;
use crate::object::DbObject;

/// A database that takes changes to a structure back, or commits each on its own.
pub(super) struct Fake {
    dialect: &'static dyn Dialect,
    transactional: bool,
}

pub(super) static TRANSACTIONAL: Fake = Fake {
    dialect: &HELD,
    transactional: true,
};
pub(super) static ONE_BY_ONE: Fake = Fake {
    dialect: &WHOLE_COLUMNS,
    transactional: false,
};

impl Driver for Fake {
    fn kind(&self) -> DriverKind {
        DriverKind::Demo
    }

    fn dialect(&self) -> &'static dyn Dialect {
        self.dialect
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            schemas: true,
            databases: false,
            cancel: true,
            transactions: true,
            transactional_ddl: self.transactional,
            explain: &[],
            column_origin: false,
            structure: &StructureChange::ALL,
        }
    }

    fn connect(&self, _target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Err(DbError::new("there is no server"))
    }
}

/// Keeps what ran, `read` for a read of the structure. The statement that holds `fails` is refused
/// with `sqlstate`, and closes the connection with `closes`.
pub(super) struct Scripted {
    pub(super) ran: Vec<String>,
    pub(super) now: Option<TableStructure>,
    pub(super) fails: &'static str,
    pub(super) sqlstate: Option<&'static str>,
    closes: bool,
    closed: bool,
    transaction: Transaction,
    pub(super) info: ServerInfo,
}

impl Scripted {
    pub(super) fn new() -> Scripted {
        Scripted {
            ran: Vec::new(),
            now: Some(items()),
            fails: "nothing fails",
            sqlstate: None,
            closes: false,
            closed: false,
            transaction: Transaction::Idle,
            info: ServerInfo::default(),
        }
    }

    fn commit(&mut self, driver: &Fake, changes: Vec<Alter>) -> Result<(), CommitError> {
        commit(self, driver, &staged(changes), &|| false, &mut |_| {})
    }
}

impl Session for Scripted {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(self.info.clone())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn table_structure(&mut self, _table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.ran.push(text("read"));
        self.now.clone().ok_or_else(|| DbError::new("no such table"))
    }

    fn run(&mut self, sql: &str, _: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        self.ran.push(sql.replace("ALTER TABLE \"shop\".\"items\" ", ""));
        if sql.contains(self.fails) {
            self.closed = self.closes;
            return Err(DbError {
                sqlstate: self.sqlstate.map(str::to_owned),
                ..DbError::new("refused")
            });
        }
        match sql {
            "BEGIN" => self.transaction = Transaction::Open,
            "COMMIT" | "ROLLBACK" => self.transaction = Transaction::Idle,
            _ => {}
        }
        sink(Event::Finished(Finish::Changed(0, Duration::ZERO)));
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        struct Nothing;
        impl Cancel for Nothing {
            fn cancel(&self) {}
        }
        Box::new(Nothing)
    }

    fn transaction_state(&self) -> Transaction {
        self.transaction
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

fn two() -> Vec<Alter> {
    vec![set_default("note", None), set_nullable("sku", true)]
}

/// Two statements also where all changes to columns are one, first about `sku` and then about `note`.
fn apart() -> Vec<Alter> {
    vec![set_default("note", None), rename("sku", "code")]
}

const DROP_NOT_NULL: &str = "ALTER COLUMN \"sku\" DROP NOT NULL";
const DROP_DEFAULT: &str = "ALTER COLUMN \"note\" DROP DEFAULT";

#[test]
fn the_table_is_held_and_read_again_before_the_first_change() {
    let mut session = Scripted::new();
    session.now = Some(TableStructure {
        estimated_rows: Some(99),
        size_bytes: Some(1),
        parts: vec![ObjectRef::new(None, "new_part")],
        ..items()
    });
    assert_eq!(session.commit(&TRANSACTIONAL, two()), Ok(()), "more rows are no change");
    assert_eq!(
        session.ran,
        [
            "BEGIN",
            "LIMIT WAITS",
            "HOLD items",
            "read",
            DROP_NOT_NULL,
            DROP_DEFAULT,
            "COMMIT"
        ]
    );
}

#[test]
fn a_structure_that_changed_meanwhile_is_left_alone_and_handed_back() {
    for driver in [&TRANSACTIONAL, &ONE_BY_ONE] {
        let mut now = items();
        now.columns.pop();
        let mut session = Scripted::new();
        session.now = Some(now.clone());
        assert_eq!(session.commit(driver, two()), Err(CommitError::Changed(Box::new(now))));
        assert!(
            !session.ran.iter().any(|sql| sql.contains("COLUMN")),
            "{:?}",
            session.ran
        );
        assert_eq!(session.transaction, Transaction::Idle);
    }
    let mut session = Scripted::new();
    session.now = None;
    let error = session.commit(&TRANSACTIONAL, two());
    assert!(matches!(error, Err(CommitError::Unread(_))), "{error:?}");
    assert_eq!(session.ran, ["BEGIN", "LIMIT WAITS", "HOLD items", "read", "ROLLBACK"]);
}

#[test]
fn a_table_created_again_or_with_a_new_child_is_another_one() {
    let child = |name: &str| vec![ObjectRef::new(Some("shop"), name)];
    let read = TableStructure {
        id: Some(7),
        has_inheriting_tables: true,
        parts: child("old"),
        ..items()
    };
    for (now, same) in [
        (read.clone(), true),
        (
            TableStructure {
                id: Some(8),
                ..read.clone()
            },
            false,
        ),
        (
            TableStructure {
                parts: child("new"),
                ..read.clone()
            },
            false,
        ),
        (
            TableStructure {
                has_inheriting_tables: false,
                parts: Vec::new(),
                ..read.clone()
            },
            false,
        ),
    ] {
        let mut edits = TableEdits::new(table(), read.clone());
        edits.stage(drop_column("note"));
        let mut session = Scripted::new();
        session.now = Some(now.clone());
        let result = commit(&mut session, &TRANSACTIONAL, &edits, &|| false, &mut |_| {});
        let expected = if same {
            Ok(())
        } else {
            Err(CommitError::Changed(Box::new(now)))
        };
        assert_eq!(result, expected);
    }
}

#[test]
fn a_lock_that_is_not_had_in_time_changes_nothing_and_says_who_is_in_the_way() {
    for fails in ["HOLD", "DROP DEFAULT", "COMMIT"] {
        let mut session = Scripted::new();
        (session.fails, session.sqlstate) = (fails, Some("55P03"));
        let error = session.commit(&TRANSACTIONAL, two()).expect_err("someone holds a lock");
        assert!(matches!(error, CommitError::Busy(_)), "{fails}: {error:?}");
        assert!(error.to_string().contains("nothing was changed"), "{error}");
        assert_eq!(session.ran.last().map(String::as_str), Some("ROLLBACK"));
        assert_eq!(session.transaction, Transaction::Idle);
    }
    for (fails, done) in [("\"sku\"", None), ("\"note\"", Some(1))] {
        let mut session = Scripted::new();
        (session.fails, session.sqlstate) = (fails, Some("55P03"));
        let stays = match session.commit(&ONE_BY_ONE, apart()) {
            Err(CommitError::Busy(_)) => None,
            Err(CommitError::Failed { done, .. }) => Some(done),
            other => panic!("it went ahead: {other:?}"),
        };
        assert_eq!(stays, done, "{fails}");
    }
}

#[test]
fn a_table_that_cannot_be_held_is_not_read_or_changed() {
    let mut session = Scripted::new();
    session.fails = "HOLD";
    let error = session.commit(&TRANSACTIONAL, two()).expect_err("the lock is refused");
    assert!(matches!(error, CommitError::Unheld(_)), "{error:?}");
    assert_eq!(session.ran, ["BEGIN", "LIMIT WAITS", "HOLD items", "ROLLBACK"]);
}

#[test]
fn a_connection_lost_at_the_commit_leaves_open_what_became_of_it() {
    let mut session = Scripted::new();
    (session.fails, session.closes) = ("COMMIT", true);
    let error = session.commit(&TRANSACTIONAL, two()).expect_err("no answer came");
    assert!(
        matches!(
            error,
            CommitError::Failed {
                done: 0,
                error: ApplyError::Unconfirmed(_)
            }
        ),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("check whether the changes were saved"),
        "{error}"
    );
    assert_eq!(session.ran.last().map(String::as_str), Some("COMMIT"));
}

#[test]
fn a_table_without_a_schema_is_not_changed_where_there_are_schemas() {
    let bare = |name: &str| ObjectRef::new(None, name);
    let mut session = Scripted::new();
    let mut edits = TableEdits::new(bare("items"), items());
    edits.stage(drop_column("note"));
    let refused = |name: &str| Err(CommitError::Unwritten(AlterError::NoSchema(text(name))));
    assert_eq!(
        commit(&mut session, &TRANSACTIONAL, &edits, &|| false, &mut |_| {}),
        refused("items")
    );
    let foreign = Alter::AddForeignKey(NewForeignKey {
        referenced_table: bare("notes"),
        ..foreign_key(&["note"], "notes", &[])
    });
    assert_eq!(session.commit(&TRANSACTIONAL, vec![foreign]), refused("notes"));
    let draft = TableDraft {
        columns: vec![new_column("a", "text")],
        ..TableDraft::new(bare("t"))
    };
    assert_eq!(
        commit_new(&mut session, &TRANSACTIONAL, &draft, &|| false, &mut |_| {}),
        refused("t")
    );
    assert!(session.ran.is_empty());
}

#[test]
fn a_refused_statement_takes_everything_back_where_the_database_can() {
    let mut session = Scripted::new();
    session.fails = "DROP DEFAULT";
    let error = session
        .commit(&TRANSACTIONAL, two())
        .expect_err("the second is refused");
    assert_eq!(error.to_string(), "refused");
    let CommitError::Failed { done, error } = error else {
        panic!("a statement was refused");
    };
    assert_eq!((done, error.statement()), (0, Some(1)), "nothing stays");
    assert_eq!(session.ran.last().map(String::as_str), Some("ROLLBACK"));
}

#[test]
fn a_database_that_commits_every_statement_says_how_many_stay() {
    let mut session = Scripted::new();
    session.fails = "\"note\"";
    let error = session.commit(&ONE_BY_ONE, apart()).expect_err("the second is refused");
    assert_eq!(error.to_string(), "refused; the statement before it is done and stays");
    assert!(matches!(
        error,
        CommitError::Failed {
            done: 1,
            error: ApplyError::Refused { index: 1, .. }
        }
    ));
    assert_eq!(session.ran.len(), 3, "a read and two statements: {:?}", session.ran);
    assert_eq!(session.ran[0], "read");

    let mut session = Scripted::new();
    (session.fails, session.closes) = ("\"note\"", true);
    let error = session.commit(&ONE_BY_ONE, apart());
    assert!(
        matches!(
            error,
            Err(CommitError::Failed {
                done: 1,
                error: ApplyError::Unconfirmed(_)
            })
        ),
        "{error:?}"
    );
}

#[test]
fn a_stop_between_two_statements_keeps_the_first_only_without_a_transaction() {
    for (driver, done) in [(&TRANSACTIONAL, 0), (&ONE_BY_ONE, 1)] {
        let mut session = Scripted::new();
        let begun = Cell::new(false);
        let mut started = Vec::new();
        let stopped = || begun.get();
        let result = commit(&mut session, driver, &staged(apart()), &stopped, &mut |event| {
            if let Event::Statement(index) = event {
                begun.set(true);
                started.push(index);
            }
        });
        let error = ApplyError::Cancelled;
        assert_eq!(result, Err(CommitError::Failed { done, error }));
        assert_eq!(started, [0]);
        assert_eq!(session.transaction, Transaction::Idle);
    }
}

#[test]
fn a_stop_before_the_first_change_is_told_as_one() {
    let stop = |session: &mut Scripted, stopped: &dyn Fn() -> bool| {
        commit(session, &TRANSACTIONAL, &staged(two()), stopped, &mut |_| {})
    };
    let cancelled = Err(CommitError::from(ApplyError::Cancelled));
    let mut session = Scripted::new();
    assert_eq!(stop(&mut session, &|| true), cancelled);
    assert_eq!(
        session.ran,
        ["BEGIN", "LIMIT WAITS", "ROLLBACK"],
        "no lock is waited for"
    );

    let mut session = Scripted::new();
    session.now = None;
    let asked = Cell::new(0);
    let while_it_reads = || {
        asked.set(asked.get() + 1);
        asked.get() > 1
    };
    assert_eq!(stop(&mut session, &while_it_reads), cancelled);
    assert_eq!(session.ran.last().map(String::as_str), Some("ROLLBACK"));
}

#[test]
fn nothing_runs_without_changes_or_inside_the_user_s_transaction() {
    let mut session = Scripted::new();
    assert_eq!(session.commit(&TRANSACTIONAL, Vec::new()), Ok(()));
    let error = session.commit(&TRANSACTIONAL, vec![drop_column("gone")]);
    assert!(matches!(error, Err(CommitError::Unwritten(_))), "{error:?}");
    session.transaction = Transaction::Open;
    assert_eq!(
        session.commit(&TRANSACTIONAL, two()),
        Err(CommitError::from(ApplyError::TransactionOpen))
    );
    assert!(session.ran.is_empty());
}

#[test]
fn a_new_table_is_created_with_its_index_in_one_transaction() {
    let draft = TableDraft {
        columns: vec![new_column("a", "text")],
        indexes: vec![NewIndex {
            parts: vec![IndexPart::column("a")],
            ..NewIndex::default()
        }],
        ..TableDraft::new(ObjectRef::new(Some("shop"), "t"))
    };
    let mut session = Scripted::new();
    assert_eq!(
        commit_new(&mut session, &TRANSACTIONAL, &draft, &|| false, &mut |_| {}),
        Ok(())
    );
    assert_eq!(
        session.ran,
        [
            "BEGIN",
            "LIMIT WAITS",
            "CREATE TABLE \"shop\".\"t\" (\n  \"a\" text\n)",
            "CREATE INDEX ON \"shop\".\"t\" (\"a\")",
            "COMMIT",
        ]
    );
}

#[test]
fn the_connected_server_says_how_a_change_is_written_and_whether_it_can_be_taken_back() {
    let mut session = Scripted::new();
    session.info.profile = Some(ServerProfile {
        capabilities: ONE_BY_ONE.capabilities(),
        dialect: ONE_BY_ONE.dialect(),
        note: None,
    });
    assert_eq!(session.commit(&TRANSACTIONAL, two()), Ok(()));
    assert!(!session.ran.iter().any(|sql| sql == "BEGIN"), "{:?}", session.ran);
    assert!(
        session.ran.iter().any(|sql| sql.contains("MODIFY COLUMN")),
        "{:?}",
        session.ran
    );
}

#[test]
fn a_wait_that_ends_after_a_saved_statement_says_to_try_the_rest_again() {
    let mut session = Scripted::new();
    session.fails = "\"note\"";
    session.sqlstate = Some("55P03");
    let error = session
        .commit(&ONE_BY_ONE, apart())
        .expect_err("the second waits too long");
    assert!(matches!(error, CommitError::Failed { done: 1, .. }));
    assert_eq!(
        error.to_string(),
        "Someone else is using this table or one it is linked to, so a statement was given up. The one before it is \
         done and stays. Try the rest again when they are done."
    );
}
