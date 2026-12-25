use std::time::Duration;

use super::*;
use crate::capabilities::Capabilities;
use crate::changes::{ApplyError, Standing};
use crate::driver::{
    Cancel, ConnectionTarget, Driver, DriverKind, Event, Finish, RunOptions, ServerInfo, Session, Transaction,
};
use crate::error::DbError;
use crate::object::DbObject;

struct Fake {
    dialect: &'static dyn Dialect,
    transactional: bool,
}

static FAKE: Fake = Fake {
    dialect: &AGAIN,
    transactional: true,
};
static ONE_BY_ONE: Fake = Fake {
    dialect: &SETTLED,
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

/// Keeps what ran. `KEYS` returns the setting, which is not changed to the value that `ignores` says.
struct Scripted {
    ran: Vec<String>,
    keys: String,
    ignores: &'static str,
    fails: &'static str,
    /// Of the error of what `fails`.
    sqlstate: Option<&'static str>,
    /// The check that finds something wrong.
    finds: &'static str,
    transaction: Transaction,
}

impl Scripted {
    fn new() -> Scripted {
        Scripted {
            ran: Vec::new(),
            keys: text("1"),
            ignores: "nothing",
            fails: "nothing",
            sqlstate: None,
            finds: "nothing",
            transaction: Transaction::Idle,
        }
    }

    fn commit(&mut self, stopped: &dyn Fn() -> bool, sink: &mut dyn FnMut(Event)) -> Result<(), CommitError> {
        let changes = vec![rename("note", "remark"), set_nullable("sku", true)];
        commit(self, &FAKE, &staged(changes), stopped, sink)
    }

    fn committed(&mut self) -> Result<(), CommitError> {
        self.commit(&|| false, &mut |_| {})
    }
}

impl Session for Scripted {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo::default())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn table_structure(&mut self, _table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.ran.push(text("read"));
        Ok(items())
    }

    fn run(&mut self, sql: &str, _: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        self.ran.push(sql.replace("ALTER TABLE \"shop\".\"items\" ", ""));
        if sql == self.fails {
            return Err(DbError {
                sqlstate: self.sqlstate.map(text),
                ..DbError::new("new_items is refused")
            });
        }
        let mut answers = |value: &str| sink(Event::Rows(vec![vec![Some(Box::from(value))].into_boxed_slice()]));
        match sql {
            "BEGIN" => self.transaction = Transaction::Open,
            "COMMIT" | "ROLLBACK" => self.transaction = Transaction::Idle,
            "KEYS" => answers(&self.keys),
            "TRY" => answers("a row that says nothing"),
            _ if sql == self.finds => answers("A row is gone"),
            _ => {}
        }
        if let Some(value) = sql.strip_prefix("KEYS = ").filter(|value| *value != self.ignores) {
            self.keys = text(value.trim_matches('\''));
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
}

const PUT_BACK: [&str; 2] = ["KEYS = 1", "KEYS"];

#[test]
fn a_table_is_made_again_before_the_other_changes_and_the_settings_are_put_back() {
    let mut session = Scripted::new();
    let mut started = Vec::new();
    let committed = session.commit(&|| false, &mut |event| {
        if let Event::Statement(index) = event {
            started.push(index);
        }
    });
    assert_eq!(committed, Ok(()));
    assert_eq!(
        session.ran,
        [
            "KEYS",
            "KEYS = 0",
            "KEYS",
            "BEGIN",
            "read",
            "TRY",
            "MAKE",
            "COPY",
            "COUNT",
            "SWAP",
            "RENAME COLUMN \"note\" TO \"remark\"",
            "LOOK",
            "COMMIT",
            "KEYS = 1",
            "KEYS",
        ]
    );
    assert_eq!(started, [0, 1, 2, 3]);
}

#[test]
fn a_setting_that_already_is_as_needed_is_put_back_all_the_same() {
    let mut session = Scripted {
        keys: text("0"),
        ..Scripted::new()
    };
    assert_eq!(session.committed(), Ok(()));
    assert_eq!(session.ran[..2], ["KEYS", "BEGIN"]);
    assert_eq!(session.ran[session.ran.len() - 3..], ["COMMIT", "KEYS = 0", "KEYS"]);
}

#[test]
fn the_settings_are_put_back_wherever_the_commit_fails() {
    for fails in ["BEGIN", "MAKE", "COUNT", "SWAP", "LOOK", "COMMIT"] {
        let mut session = Scripted {
            fails,
            ..Scripted::new()
        };
        assert!(
            matches!(session.committed(), Err(CommitError::Failed { .. })),
            "{fails}"
        );
        assert_eq!(session.ran[session.ran.len() - 2..], PUT_BACK, "{fails}");
        assert_eq!((session.keys.as_str(), session.transaction), ("1", Transaction::Idle));
    }
    let mut session = Scripted {
        fails: "SWAP",
        ..Scripted::new()
    };
    let Err(CommitError::Failed { error, .. }) = session.committed() else {
        panic!("it was committed");
    };
    assert_eq!(error.statement(), Some(2));
    assert!(error.to_string().contains("items is refused") && !error.to_string().contains("new_items"));
}

#[test]
fn a_check_that_only_has_to_run_says_what_it_means_when_it_is_not_understood() {
    let mut session = Scripted {
        fails: "TRY",
        sqlstate: Some("42000"),
        ..Scripted::new()
    };
    assert_eq!(
        session.committed(),
        Err(CommitError::Lost(text("It did not work before (items is refused)")))
    );
    assert!(session.ran.contains(&text("ROLLBACK")) && !session.ran.contains(&text("MAKE")));

    let mut full = Scripted {
        fails: "TRY",
        ..Scripted::new()
    };
    let failed = full.committed().map_err(|error| error.to_string());
    assert!(failed.is_err_and(|error| error.contains("items is refused") && !error.contains("did not work")));
}

#[test]
fn a_check_that_finds_something_takes_everything_back() {
    for (finds, runs_swap) in [("COUNT", false), ("LOOK", true)] {
        let mut session = Scripted {
            finds,
            ..Scripted::new()
        };
        let lost = session.committed();
        assert_eq!(lost, Err(CommitError::Lost(text("A row is gone"))));
        assert_eq!(session.ran.contains(&text("SWAP")), runs_swap);
        assert!(session.ran.contains(&text("ROLLBACK")) && !session.ran.contains(&text("COMMIT")));
        assert_eq!(session.keys, "1");
    }
}

#[test]
fn nothing_starts_when_a_setting_does_not_change() {
    let mut session = Scripted {
        ignores: "0",
        ..Scripted::new()
    };
    let refused = session.committed();
    assert!(matches!(
        refused,
        Err(CommitError::Failed {
            error: ApplyError::NotStarted(_),
            ..
        })
    ));
    assert!(!session.ran.contains(&text("BEGIN")));
}

#[test]
fn a_setting_that_cannot_be_put_back_is_said_with_what_became_of_the_commit() {
    let mut session = Scripted {
        ignores: "1",
        ..Scripted::new()
    };
    let made = session.committed();
    assert!(matches!(&made, Err(CommitError::NotPutBack { error: None, value, .. }) if value == "1"));
    assert!(made.is_err_and(|error| error.to_string().starts_with("the changes were made; connect again")));

    let mut session = Scripted {
        ignores: "1",
        fails: "COPY",
        ..Scripted::new()
    };
    let failed = session.committed();
    assert!(matches!(failed, Err(CommitError::NotPutBack { error: Some(_), .. })));
}

#[test]
fn a_stop_takes_everything_back_and_still_puts_the_settings_back() {
    let mut session = Scripted::new();
    let stopped = session.commit(&|| true, &mut |_| {});
    assert_eq!(stopped, Err(CommitError::from(ApplyError::Cancelled)));
    assert!(session.ran.contains(&text("ROLLBACK")));
    assert_eq!(session.keys, "1");
}

#[test]
fn the_script_shows_everything_that_runs() {
    let changes = vec![set_nullable("sku", true), rename("note", "remark")];
    let plan = match staged(changes).plan(&AGAIN) {
        Ok(plan) => plan,
        Err(error) => panic!("{error}"),
    };
    assert_eq!(
        plan.script(true),
        "KEYS = 0;\nBEGIN;\nTRY;\nMAKE;\nCOPY;\nCOUNT;\nSWAP;\n\
         ALTER TABLE \"shop\".\"items\" RENAME COLUMN \"note\" TO \"remark\";\nLOOK;\nCOMMIT;\n\
         -- KEYS goes back to what it was\n\
         -- Not shown: what locks the table, and what reads its structure and the settings\n"
    );
    let few = match staged(vec![rename("note", "remark")]).plan(&AGAIN) {
        Ok(plan) => plan,
        Err(error) => panic!("{error}"),
    };
    assert_eq!(
        few.script(false),
        "ALTER TABLE \"shop\".\"items\" RENAME COLUMN \"note\" TO \"remark\";\n\
         -- Not shown: what locks the table, and what reads its structure and the settings\n"
    );
}

#[test]
fn a_type_that_the_rebuild_changes_has_only_its_own_warnings() {
    let plan = match staged(vec![retype("price", "text")]).plan(&AGAIN) {
        Ok(plan) => plan,
        Err(error) => panic!("{error}"),
    };
    let warnings: Vec<&Warning> = plan.cautions.iter().map(|caution| &caution.warning).collect();
    assert_eq!(warnings[0], &Warning::Rebuilds);
    assert!(!warnings.contains(&&Warning::Converts));
}

#[test]
fn a_key_without_a_name_is_dropped_by_its_columns() {
    let mut read = items();
    read.unique_keys[0].name.clear();
    let mut edits = TableEdits::new(table(), read);
    edits.stage(Alter::DropUnique(text("(sku)")));
    assert!(edits.plan(&AnsiDialect).is_ok());
    edits.clear();
    edits.stage(Alter::DropUnique(String::new()));
    assert_eq!(edits.plan(&AnsiDialect), Err(AlterError::Unknown(String::new())));
}

#[test]
fn settings_go_back_where_every_statement_commits_too() {
    let commit_to = |session: &mut Scripted| {
        let edits = staged(vec![set_nullable("sku", true)]);
        commit(session, &ONE_BY_ONE, &edits, &|| false, &mut |_| {})
    };
    let changed = "ALTER COLUMN \"sku\" DROP NOT NULL";
    let refused = "ALTER TABLE \"shop\".\"items\" ALTER COLUMN \"sku\" DROP NOT NULL";
    for fails in ["nothing", refused] {
        let mut session = Scripted {
            keys: text("lax"),
            fails,
            ..Scripted::new()
        };
        assert_eq!(commit_to(&mut session).is_ok(), fails == "nothing");
        assert_eq!(
            session.ran,
            [
                "KEYS",
                "KEYS = 'strict'",
                "KEYS",
                "read",
                changed,
                "KEYS = 'lax'",
                "KEYS"
            ]
        );
    }
    let mut session = Scripted {
        ignores: "'strict'",
        ..Scripted::new()
    };
    let error = commit_to(&mut session).err().map(|error| error.to_string());
    assert!(error.is_some_and(|error| error.contains("mode could not be changed")));
    assert!(!session.ran.contains(&text("read")));
}

#[test]
fn a_look_after_a_lost_connection_has_the_settings_of_a_commit_and_puts_them_back() {
    let edits = staged(vec![set_nullable("sku", true)]);
    for fails in ["nothing", "BEGIN"] {
        let mut session = Scripted {
            keys: text("lax"),
            fails,
            ..Scripted::new()
        };
        let compared = compare(&mut session, &ONE_BY_ONE, &edits);
        assert_eq!(compared.ok(), (fails == "nothing").then_some(Standing::Unknown));
        assert_eq!(session.ran[..4], ["KEYS", "KEYS = 'strict'", "KEYS", "BEGIN"]);
        assert_eq!(
            session.ran[session.ran.len() - 3..],
            ["ROLLBACK", "KEYS = 'lax'", "KEYS"]
        );
    }
    let mut session = Scripted {
        ignores: "'1'",
        ..Scripted::new()
    };
    let error = compare(&mut session, &ONE_BY_ONE, &edits)
        .err()
        .map(|error| error.to_string());
    assert!(error.is_some_and(|error| error.starts_with("connect again, since mode")));
}

#[test]
fn a_list_of_words_keeps_those_of_the_session_and_is_the_same_in_any_order() {
    let commit_with = |keys: &str| {
        let mut session = Scripted {
            keys: text(keys),
            ..Scripted::new()
        };
        let edits = staged(vec![set_nullable("sku", true)]);
        assert_eq!(
            commit(&mut session, &ONE_BY_ONE, &edits, &|| false, &mut |_| {}),
            Ok(())
        );
        session.ran
    };
    let ran = commit_with("lax,quoted");
    assert_eq!(ran[..3], ["KEYS", "KEYS = 'strict,quoted'", "KEYS"]);
    assert_eq!(ran[ran.len() - 2..], ["KEYS = 'lax,quoted'", "KEYS"]);
    assert_eq!(commit_with("quoted,strict")[..2], ["KEYS", "read"], "it already is so");
    let plan = staged(vec![set_nullable("sku", true)]).plan(&SETTLED);
    let script = plan.unwrap_or_else(|error| panic!("{error}")).script(false);
    assert!(script.contains("-- mode keeps quoted where the session has them\n-- mode goes back"));
}
