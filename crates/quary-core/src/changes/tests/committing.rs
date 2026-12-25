use std::cell::Cell;

use super::applying::{Commit as Answer, Scripted, TIMED_OUT, updating};
use super::*;
use crate::dialect::{Dialect, RowLock};
use crate::driver::Transaction;
use crate::error::DbError;

fn sending(sql: &[&str]) -> Commit {
    Commit {
        table: items(),
        structure: structure(),
        statements: updating(sql),
    }
}

fn unchanged() -> Scripted {
    Scripted {
        structure: Some(structure()),
        ..Scripted::default()
    }
}

fn run(session: &mut Scripted, sql: &[&str]) -> Result<(), CommitError> {
    commit(session, &sending(sql), &|| false, &mut |_| {})
}

#[test]
fn a_table_that_is_as_it_was_is_committed() {
    let mut session = unchanged();
    assert_eq!(run(&mut session, &["one", "other"]), Ok(()));
    assert_eq!(session.ran, ["BEGIN", "one", "other", "COMMIT"]);
}

#[test]
fn nothing_is_sent_to_a_table_that_was_altered_or_cannot_be_read() {
    let mut now = structure();
    now.columns.remove(1);
    now.primary_key = None;
    let mut session = Scripted {
        structure: Some(now),
        ..Scripted::default()
    };
    let changes = vec![
        "column \"name\" is gone".to_owned(),
        "the primary key is another".to_owned(),
    ];
    assert_eq!(run(&mut session, &["one"]), Err(CommitError::Altered(changes)));
    assert!(session.ran.is_empty());
    let mut session = Scripted::default();
    assert!(matches!(run(&mut session, &["one"]), Err(CommitError::Unread(_))));
    assert!(session.ran.is_empty());
}

#[test]
fn a_transaction_that_is_open_or_failed_is_left_alone() {
    for transaction in [Transaction::Open, Transaction::Failed] {
        let mut session = Scripted {
            transaction,
            ..unchanged()
        };
        let refused = Err(CommitError::Failed(ApplyError::TransactionOpen));
        assert_eq!(run(&mut session, &["one"]), refused);
        assert!(session.ran.is_empty());
        assert_eq!(session.transaction, transaction);
    }
}

#[test]
fn a_commit_that_was_stopped_first_sends_nothing() {
    let mut session = unchanged();
    let stopped = commit(&mut session, &sending(&["one"]), &|| true, &mut |_| {});
    assert_eq!(stopped, Err(CommitError::Failed(ApplyError::Cancelled)));
    assert!(session.ran.is_empty());
}

#[test]
fn a_stop_while_the_structure_is_read_is_no_failure() {
    let mut session = Scripted::default();
    let asked = Cell::new(0);
    let stopped = || asked.replace(asked.get() + 1) > 0;
    let result = commit(&mut session, &sending(&["one"]), &stopped, &mut |_| {});
    assert_eq!(result, Err(CommitError::Failed(ApplyError::Cancelled)));
    assert!(session.ran.is_empty());
}

#[test]
fn a_row_that_is_gone_rolls_everything_back() {
    let mut session = unchanged();
    let missed = run(&mut session, &["one", "none", "other"]);
    let Err(CommitError::Failed(error)) = missed else {
        panic!("{missed:?}")
    };
    assert_eq!(error.statement(), Some(1));
    assert_eq!(session.ran, ["BEGIN", "one", "none", "ROLLBACK"]);
}

#[test]
fn a_connection_that_drops_during_the_commit_leaves_it_unconfirmed() {
    let mut session = Scripted {
        commit: Answer::Dropped,
        ..unchanged()
    };
    let lost = run(&mut session, &["one"]);
    assert!(
        matches!(lost, Err(CommitError::Failed(ApplyError::Unconfirmed(_)))),
        "{lost:?}"
    );
}

#[test]
fn equal_columns_that_traded_names_are_told_by_their_order_where_they_have_no_number() {
    let table = |names: [&str; 2], numbers: [Option<i32>; 2]| TableStructure {
        columns: names
            .into_iter()
            .zip(numbers)
            .map(|(name, number)| ColumnInfo {
                number,
                ..column(name, TypeClass::Text)
            })
            .collect(),
        ..TableStructure::default()
    };
    let none = [None, None];
    assert_eq!(
        altered(&table(["a", "b"], none), &table(["b", "a"], none)),
        ["the columns are in another order"]
    );
    let mut wider = table(["a", "b"], none);
    wider.columns.insert(1, column("new", TypeClass::Text));
    assert_eq!(altered(&table(["a", "b"], none), &wider), ["column \"new\" is new"]);
    let moved = altered(
        &table(["a", "b"], [Some(1), Some(2)]),
        &table(["b", "a"], [Some(2), Some(1)]),
    );
    assert!(moved.is_empty(), "the numbers tell which is which: {moved:?}");
}

#[test]
fn every_change_an_edit_depends_on_is_told() {
    let told = |change: fn(&mut TableStructure)| {
        let mut now = structure();
        change(&mut now);
        altered(&structure(), &now)
    };
    assert!(told(|_| {}).is_empty());
    assert!(told(|now| now.columns[1].comment = Some("a comment".to_owned())).is_empty());
    assert_eq!(
        told(|now| now.columns.push(column("note", TypeClass::Text))),
        ["column \"note\" is new"]
    );
    assert_eq!(
        told(|now| now.columns[1].type_name = "text".to_owned()),
        ["column \"name\" is text instead of "]
    );
    assert_eq!(
        told(|now| now.columns[1].nullable = false),
        ["column \"name\" no longer takes NULL"]
    );
    assert_eq!(
        told(|now| now.columns[1].default = Some("'x'".to_owned())),
        ["column \"name\" has another default"]
    );
    let numbered = |first, second| {
        let mut table = structure();
        table.columns[0].number = first;
        table.columns[1].number = second;
        table
    };
    assert_eq!(
        altered(&numbered(Some(1), Some(2)), &numbered(Some(1), Some(3))),
        ["another column is called \"name\" now"]
    );
    assert!(altered(&numbered(Some(1), None), &numbered(Some(1), Some(3))).is_empty());
    assert_eq!(told(|now| now.unique_keys.clear()), ["the unique keys are others"]);
    assert_eq!(told(|now| now.foreign_keys.clear()), ["the foreign keys are others"]);
}

/// `queries` about a commit that adds no rows.
fn only(queries: Vec<Check>) -> Checks {
    Checks {
        queries,
        has_new_rows: false,
    }
}

#[test]
fn the_count_of_rows_as_they_were_read_says_how_a_commit_stands() {
    let check = |rows| Check {
        unheld: None,
        sql: "SELECT COUNT(*)".to_owned(),
        rows,
        deleted: false,
    };
    for (counts, checks, standing) in [
        (vec![2, 1], vec![check(2), check(1)], Standing::AsRead),
        (vec![0], vec![check(2)], Standing::Changed),
        (vec![1], vec![check(2)], Standing::Mixed { as_read: 1, rows: 2 }),
        (vec![], vec![], Standing::Unknown),
    ] {
        let mut session = Scripted {
            counts,
            ..Scripted::default()
        };
        assert_eq!(compare(&mut session, &only(checks), &AnsiDialect), Ok(standing));
    }
    let silent = compare(&mut Scripted::default(), &only(vec![check(1)]), &AnsiDialect);
    assert!(silent.is_err(), "no answer is no count");
}

#[test]
fn a_check_asks_for_the_values_that_were_read() {
    let mut changes = changes();
    let first = row("1", &[("name", Some("ada")), ("place", Some("5"))]);
    edit(&mut changes, &first, "name", text("grace"));
    delete(&mut changes, &row("2", &[("name", None)]));
    let checks = changes.to_checks(&AnsiDialect).expect("the edits can be written");
    let [edited, deleted] = checks.queries.as_slice() else {
        panic!("one query for each kind: {checks:?}")
    };
    assert_eq!((edited.rows, edited.deleted), (1, false));
    assert_eq!((deleted.rows, deleted.deleted), (1, true));
    let sql = &edited.sql;
    assert!(sql.starts_with("SELECT COUNT(*) FROM \"shop\".\"items\""), "{sql}");
    assert!(sql.contains("'ada'") && !sql.contains("grace"), "{sql}");
}

#[test]
fn an_error_is_about_the_column_it_names_or_quotes() {
    let mut changes = changes();
    let first = row("1", &[("name", Some("ada")), ("place", Some("5"))]);
    edit(&mut changes, &first, "name", text("grace"));
    edit(&mut changes, &first, "place", text("many"));
    let of = RowRef::Read(key("1"));
    let blamed = |error: DbError| changes.blamed(&of, &error, &structure());
    let named = DbError {
        column: Some("name".to_owned()),
        ..DbError::new("null value")
    };
    assert_eq!(blamed(named), ["name"]);
    let constraint = DbError {
        constraint: Some("k".to_owned()),
        ..DbError::new("duplicate key")
    };
    assert_eq!(blamed(constraint.clone()), ["place"]);
    let quoting = |code: &str| DbError {
        sqlstate: Some(code.to_owned()),
        ..DbError::new("this is about \"many\"")
    };
    assert_eq!(blamed(quoting("22P02")), ["place"]);
    assert!(blamed(quoting("23503")).is_empty(), "it can be the name of a table");
    let of_table = |name: &str| DbError {
        table: Some(ObjectRef::new(Some("shop"), name)),
        ..constraint.clone()
    };
    assert_eq!(blamed(of_table("items")), ["place"]);
    assert!(blamed(of_table("audit")).is_empty(), "a trigger wrote to that one");
    assert!(blamed(DbError::new("deadlock detected")).is_empty());
    let mut one = super::changes();
    edit(&mut one, &first, "name", text("grace"));
    let coded = |code: &str| DbError {
        sqlstate: Some(code.to_owned()),
        ..DbError::new("refused")
    };
    assert_eq!(one.blamed(&of, &coded("22001"), &structure()), ["name"]);
    let elsewhere = DbError {
        table: Some(ObjectRef::new(Some("shop"), "audit")),
        ..coded("23502")
    };
    assert!(one.blamed(&of, &elsewhere, &structure()).is_empty());
    assert!(
        one.blamed(&of, &coded("40P01"), &structure()).is_empty(),
        "a deadlock is about no value"
    );
    assert_eq!(changes.name_of(&key("1")).as_deref(), Some("id 1"));
}

#[test]
fn the_staged_rows_are_listed_as_they_were_first_edited() {
    let mut changes = changes();
    for id in ["3", "1", "2"] {
        edit(&mut changes, &row(id, &[("name", None)]), "name", text("ada"));
    }
    let added = insert(&mut changes, &[("name", text("new"))]);
    let listed = changes.staged_rows();
    let read = ["3", "1", "2"].map(|id| RowRef::Read(key(id)));
    assert_eq!(listed[..3], read);
    assert_eq!(listed[3], RowRef::Inserted(added));
}

const DENIED: &str = "42501";

/// [`AnsiDialect`] with a way to hold rows.
struct Locking;

impl Dialect for Locking {
    fn quote_ident(&self, name: &str) -> String {
        AnsiDialect.quote_ident(name)
    }

    fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
        AnsiDialect.literal(value, class)
    }

    fn limit_offset(&self, limit: u64, offset: u64) -> String {
        AnsiDialect.limit_offset(limit, offset)
    }

    fn placeholder(&self, position: usize) -> String {
        AnsiDialect.placeholder(position)
    }

    fn as_text(&self, expr: &str, class: TypeClass) -> String {
        AnsiDialect.as_text(expr, class)
    }

    fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
        AnsiDialect.comparable(expr, class, type_name)
    }

    fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
        AnsiDialect.like_ignoring_case(text, pattern)
    }

    fn row_lock(&self) -> Option<RowLock> {
        Some(RowLock {
            clause: "HOLD",
            limit_wait: "SHORT",
            timed_out: TIMED_OUT,
            denied: DENIED,
        })
    }
}

#[test]
fn rows_are_compared_while_they_are_held_and_let_go_of_again() {
    let mut changes = changes();
    edit(&mut changes, &row("1", &[("name", None)]), "name", text("grace"));
    let checks = changes.to_checks(&Locking).expect("the edits can be written");
    assert!(
        checks.queries[0].sql.ends_with("\nHOLD) AS held"),
        "{}",
        checks.queries[0].sql
    );
    let mut session = Scripted {
        counts: vec![1, 1],
        ..Scripted::default()
    };
    assert_eq!(compare(&mut session, &checks, &Locking), Ok(Standing::AsRead));
    let unheld = checks.queries[0].unheld.as_deref().expect("it is counted both ways");
    assert!(!unheld.contains("HOLD"), "{unheld}");
    let held = checks.queries[0].sql.as_str();
    assert_eq!(session.ran, ["BEGIN", "SHORT", held, unheld, "ROLLBACK"]);
    let mut session = Scripted {
        counts: vec![0, 1],
        ..Scripted::default()
    };
    assert_eq!(
        compare(&mut session, &checks, &Locking),
        Ok(Standing::Mixed { as_read: 1, rows: 1 }),
        "a row the lock does not find is not gone"
    );
    let mut session = Scripted {
        refuses_to_count: Some(TIMED_OUT),
        ..Scripted::default()
    };
    assert_eq!(compare(&mut session, &checks, &Locking), Ok(Standing::Busy));
    assert_eq!(session.transaction, Transaction::Idle);
    let mut session = Scripted {
        refuses_to_count: Some(DENIED),
        ..Scripted::default()
    };
    let refused = compare(&mut session, &checks, &Locking)
        .err()
        .map(|error| error.message);
    assert_eq!(
        refused.as_deref(),
        Some("it takes the right to update the rows, refused"),
        "it says why nothing tells"
    );
    assert_eq!(session.transaction, Transaction::Idle);
}

#[test]
fn a_comparison_leaves_an_open_transaction_alone() {
    let mut session = Scripted {
        transaction: Transaction::Open,
        ..Scripted::default()
    };
    let check = Check {
        unheld: None,
        sql: "SELECT COUNT(*)".to_owned(),
        rows: 1,
        deleted: false,
    };
    assert!(compare(&mut session, &only(vec![check]), &Locking).is_err());
    assert!(session.ran.is_empty() && session.transaction == Transaction::Open);
}

#[test]
fn a_row_that_took_the_key_of_another_is_told_apart_in_a_check() {
    let mut changes = changes();
    let first = row("1", &[("id", Some("1")), ("name", Some("ada"))]);
    edit(&mut changes, &first, "id", text("2"));
    let second = row("2", &[("id", Some("2")), ("name", Some("alan"))]);
    edit(&mut changes, &second, "id", text("3"));
    let checks = changes.to_checks(&AnsiDialect).expect("the edits can be written");
    let sql = &checks.queries[0].sql;
    assert!(sql.contains("'ada'") && sql.contains("'alan'"), "{sql}");
}

#[test]
fn an_edited_row_that_reads_as_before_does_not_say_that_new_rows_were_lost() {
    let standing = |change: fn(&mut ChangeSet), counts: Vec<u64>| {
        let mut changes = changes();
        edit(
            &mut changes,
            &row("1", &[("place", Some("2.50"))]),
            "place",
            text("2.501"),
        );
        change(&mut changes);
        let checks = changes.to_checks(&AnsiDialect).expect("the edits can be written");
        let mut session = Scripted {
            counts,
            ..Scripted::default()
        };
        compare(&mut session, &checks, &AnsiDialect)
    };
    let adding = |changes: &mut ChangeSet| {
        insert(changes, &[("name", text("new"))]);
    };
    let replacing = |changes: &mut ChangeSet| {
        insert(changes, &[("name", text("new"))]);
        delete(changes, &row("2", &[("name", None)]));
    };
    assert_eq!(standing(|_| {}, vec![1]), Ok(Standing::AsRead));
    assert_eq!(standing(adding, vec![1]), Ok(Standing::Unknown));
    assert_eq!(standing(adding, vec![0]), Ok(Standing::Changed));
    assert_eq!(
        standing(replacing, vec![1, 1]),
        Ok(Standing::AsRead),
        "the deleted row is there"
    );
    assert_eq!(standing(replacing, vec![1, 0]), Ok(Standing::Unknown));
    for (key, stands) in [
        ("2", Standing::Unknown),
        ("2.0", Standing::Unknown),
        ("3", Standing::AsRead),
    ] {
        let mut changes = changes();
        delete(&mut changes, &row("2", &[("id", Some("2")), ("name", None)]));
        insert(&mut changes, &[("id", text(key))]);
        let checks = changes.to_checks(&AnsiDialect).expect("the edits can be written");
        let mut session = Scripted {
            counts: vec![1],
            ..Scripted::default()
        };
        assert_eq!(
            compare(&mut session, &checks, &AnsiDialect),
            Ok(stands),
            "a new row {key} beside the deleted 2"
        );
    }
}

#[test]
fn another_spelling_of_a_key_can_be_the_same_key() {
    let can_be = |new: &str, read: &str, class| text(new).may_equal(Some(read), class);
    assert!(can_be("01/02/2024", "2024-02-01", TypeClass::DateTime));
    assert!(can_be("1", "t", TypeClass::Bool));
    let uuid = "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11";
    assert!(can_be("{A0EEBC999C0B4EF8BB6D6BB9BD380A11}", uuid, TypeClass::Uuid));
    assert!(!can_be("b0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", uuid, TypeClass::Uuid));
    assert!(can_be("Ada", "ada", TypeClass::Text) && !can_be("grace", "ada", TypeClass::Text));
    assert!(!text("1").may_equal(None, TypeClass::Number));
}
