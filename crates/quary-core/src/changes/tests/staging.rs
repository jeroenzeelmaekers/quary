use super::*;
use crate::query::{QueryError, RawWhereError};

fn ada() -> ReadRow {
    row(
        "1",
        &[
            ("name", Some("Ada")),
            ("place", None),
            ("active", Some("t")),
            ("twice", None),
            ("serial", Some("9")),
        ],
    )
}

fn refused(new: NewValue, column: &str) -> ChangeError {
    let mut changes = changes();
    let result = changes.step("Edit Cell", |staged| staged.update(&ada(), column, new));
    assert!(changes.is_empty());
    assert_eq!(changes.next_undo(), None);
    result.expect_err("the edit is refused")
}

#[test]
fn nothing_is_staged_at_first() {
    let changes = changes();
    assert!(changes.is_empty());
    assert_eq!(changes.counts(), Counts::default());
    assert_eq!(changes.row_state(&RowRef::Read(key("1"))), RowState::Unchanged);
    assert_eq!(changes.cell(&RowRef::Read(key("1")), "name"), None);
    assert!(written(&changes).is_empty());
}

#[test]
fn an_edited_cell_shows_its_new_and_its_old_value() {
    let mut changes = changes();
    edit(&mut changes, &ada(), "name", text("Bob"));
    let at = RowRef::Read(key("1"));
    assert_eq!(changes.row_state(&at), RowState::Modified);
    assert_eq!(changes.cell(&at, "name"), Some(&text("Bob")));
    assert_eq!(changes.cell(&at, "active"), None);
    assert_eq!(changes.cell(&at, "nope"), None);
    assert_eq!(changes.original(&key("1"), "name"), Some(&Some("Ada".into())));
    assert_eq!(changes.original(&key("2"), "name"), None);
    assert_eq!(changes.counts().total(), 1);
}

#[test]
fn a_cell_set_back_to_the_value_it_was_read_with_is_no_change() {
    let mut changes = changes();
    edit(&mut changes, &ada(), "name", text("Bob"));
    edit(&mut changes, &ada(), "place", text("4"));
    edit(&mut changes, &ada(), "name", text("Ada"));
    assert_eq!(changes.cell(&RowRef::Read(key("1")), "name"), None);
    assert_eq!(changes.counts().updated, 1);
    edit(&mut changes, &ada(), "place", NewValue::Null);
    assert!(changes.is_empty());
    assert_eq!(changes.row_state(&RowRef::Read(key("1"))), RowState::Unchanged);
}

#[test]
fn only_the_same_value_is_no_change() {
    let mut changes = changes();
    for new in [text(""), text("ada"), text("Ada "), NewValue::Null, NewValue::Default] {
        edit(&mut changes, &ada(), "name", new.clone());
        assert_eq!(changes.cell(&RowRef::Read(key("1")), "name"), Some(&new));
    }
    edit(&mut changes, &ada(), "place", text(""));
    assert_eq!(changes.cell(&RowRef::Read(key("1")), "place"), Some(&text("")));
}

#[test]
fn a_boolean_is_compared_whatever_its_spelling() {
    let mut changes = changes();
    edit(&mut changes, &ada(), "active", text("true"));
    assert!(changes.is_empty());
    edit(&mut changes, &ada(), "active", text("false"));
    assert_eq!(changes.counts().updated, 1);
}

#[test]
fn an_edited_cell_is_checked_against_the_value_it_was_first_edited_from() {
    let mut changes = changes();
    edit(&mut changes, &ada(), "name", text("Bob"));
    let reread = row("1", &[("name", Some("Eve")), ("place", Some("3"))]);
    edit(&mut changes, &reread, "name", text("Zoe"));
    assert_eq!(changes.original(&key("1"), "name"), Some(&Some("Ada".into())));
    assert_eq!(changes.original(&key("1"), "place"), Some(&Some("3".into())));
    edit(&mut changes, &reread, "name", text("Ada"));
    assert_eq!(changes.cell(&RowRef::Read(key("1")), "name"), Some(&text("Ada")));
    edit(&mut changes, &reread, "name", text("Eve"));
    assert!(changes.is_empty());
}

#[test]
fn a_cell_without_an_edit_takes_the_value_it_was_last_read_with() {
    let mut changes = changes();
    let reread = row("1", &[("name", Some("Eve")), ("active", Some("t")), ("place", None)]);
    let at = RowRef::Read(key("1"));
    edit(&mut changes, &ada(), "place", text("4"));
    edit(&mut changes, &reread, "name", text("Ada"));
    assert_eq!(changes.cell(&at, "name"), Some(&text("Ada")));
    assert_eq!(changes.original(&key("1"), "name"), Some(&Some("Eve".into())));
    changes.undo();
    delete(&mut changes, &reread);
    assert!(written(&changes)[0].contains("\"name\" = 'Eve'"));
}

#[test]
fn columns_the_server_writes_are_refused() {
    assert_eq!(refused(text("1"), "twice"), ChangeError::Generated("twice".to_owned()));
    assert_eq!(
        refused(text("1"), "serial"),
        ChangeError::AlwaysIdentity("serial".to_owned())
    );
    let changes = changes();
    assert!(changes.check_writable("twice").is_err());
    assert_eq!(changes.check_writable("number"), Ok(()));
    assert_eq!(
        changes.check_writable("twice").expect_err("refused").to_string(),
        "\"twice\" is computed by the server and cannot be edited"
    );
}

#[test]
fn unknown_and_unread_columns_are_refused() {
    let unknown = ChangeError::Query(QueryError::UnknownColumn("nope".to_owned()));
    assert_eq!(refused(text("1"), "nope"), unknown);
    assert_eq!(refused(text("1"), "parent"), ChangeError::NotRead("parent".to_owned()));
}

#[test]
fn a_value_sql_cannot_carry_is_refused() {
    let nul = QueryError::NulInValue {
        column: "name".to_owned(),
    };
    assert_eq!(refused(text("a\0b"), "name"), ChangeError::Query(nul));
}

#[test]
fn an_expression_has_to_stay_one_expression() {
    assert_eq!(
        refused(NewValue::expr("  "), "name"),
        ChangeError::EmptyExpression("name".to_owned())
    );
    for (sql, error) in [
        ("1); DROP TABLE items; --", RawWhereError::UnbalancedBracket),
        ("1; DELETE FROM items", RawWhereError::Semicolon),
        ("1 -- ", RawWhereError::Comment),
        ("'open", RawWhereError::UnterminatedQuote),
    ] {
        let expected = ChangeError::Expression {
            column: "name".to_owned(),
            error,
        };
        assert_eq!(refused(NewValue::expr(sql), "name"), expected, "{sql}");
    }
}

#[test]
fn a_deleted_row_keeps_its_edits_for_when_it_is_restored() {
    let mut changes = changes();
    let at = RowRef::Read(key("1"));
    edit(&mut changes, &ada(), "name", text("Bob"));
    delete(&mut changes, &ada());
    assert_eq!(changes.row_state(&at), RowState::Deleted);
    let counts = changes.counts();
    assert_eq!((counts.updated, counts.deleted, counts.total()), (0, 1, 1));
    let refused = changes.step("Edit Cell", |staged| staged.update(&ada(), "name", text("Eve")));
    assert_eq!(refused, Err(ChangeError::RowDeleted));
    changes
        .step("Restore Row", |staged| {
            staged.restore(&key("1"));
            Ok(())
        })
        .expect("restored");
    assert_eq!(changes.row_state(&at), RowState::Modified);
    assert_eq!(changes.cell(&at, "name"), Some(&text("Bob")));
}

#[test]
fn restoring_a_row_without_edits_leaves_nothing_staged() {
    let mut changes = changes();
    delete(&mut changes, &ada());
    changes
        .step("Restore Row", |staged| {
            staged.restore(&key("1"));
            staged.restore(&key("2"));
            Ok(())
        })
        .expect("restored");
    assert!(changes.is_empty());
}

#[test]
fn an_inserted_row_starts_with_defaults_and_is_edited_in_place() {
    let mut changes = changes();
    let id = insert(&mut changes, &[("name", text(""))]);
    let at = RowRef::Inserted(id);
    assert_eq!(changes.row_state(&at), RowState::Inserted);
    assert_eq!(changes.cell(&at, "name"), Some(&text("")));
    assert_eq!(changes.cell(&at, "place"), Some(&NewValue::Default));
    assert_eq!(changes.cell(&at, "serial"), Some(&NewValue::Default));
    changes
        .step("Edit Cell", |staged| {
            staged.update_inserted(id, "place", NewValue::Null)?;
            staged.update_inserted(id, "name", NewValue::Default)
        })
        .expect("a new row can be edited");
    assert_eq!(changes.cell(&at, "place"), Some(&NewValue::Null));
    assert_eq!(changes.cell(&at, "name"), Some(&NewValue::Default));
    assert_eq!(changes.counts().inserted, 1);
    assert_eq!(changes.counts().updated, 0);
}

#[test]
fn an_inserted_row_only_takes_a_default_where_the_server_writes() {
    let mut changes = changes();
    insert(
        &mut changes,
        &[("serial", NewValue::Default), ("twice", NewValue::Default)],
    );
    for column in ["serial", "twice"] {
        let result = changes.step("Add Row", |staged| staged.insert([(column, text("1"))]));
        assert!(result.is_err(), "{column}");
    }
    assert_eq!(changes.counts().inserted, 1);
}

#[test]
fn deleting_an_inserted_row_removes_it() {
    let mut changes = changes();
    let first = insert(&mut changes, &[]);
    let second = insert(&mut changes, &[]);
    changes
        .step("Delete Row", |staged| staged.remove_inserted(first))
        .expect("removed");
    assert_eq!(changes.inserted().collect::<Vec<_>>(), [second]);
    assert_eq!(changes.row_state(&RowRef::Inserted(first)), RowState::Unchanged);
    assert_eq!(changes.cell(&RowRef::Inserted(first), "name"), None);
    let gone = changes.step("Edit Cell", |staged| {
        staged.update_inserted(first, "name", NewValue::Null)
    });
    assert_eq!(gone, Err(ChangeError::NoSuchInsert));
}

#[test]
fn a_cell_and_a_row_can_be_reverted() {
    let mut changes = changes();
    let at = RowRef::Read(key("1"));
    let id = insert(&mut changes, &[("name", text("new"))]);
    edit(&mut changes, &ada(), "name", text("Bob"));
    edit(&mut changes, &ada(), "active", NewValue::Null);
    changes
        .step("Revert Cell", |staged| {
            staged.revert_cell(&at, "name")?;
            staged.revert_cell(&RowRef::Inserted(id), "name")
        })
        .expect("reverted");
    assert_eq!(changes.cell(&at, "name"), None);
    assert_eq!(changes.cell(&at, "active"), Some(&NewValue::Null));
    assert_eq!(changes.cell(&RowRef::Inserted(id), "name"), Some(&NewValue::Default));
    changes
        .step("Revert Rows", |staged| {
            staged.revert_row(&at)?;
            staged.revert_row(&RowRef::Inserted(id))
        })
        .expect("reverted");
    assert!(changes.is_empty());
}

#[test]
fn a_key_of_another_identity_is_refused() {
    let other = key_of(&identity(&["id", "place"]), &["1", "2"]);
    let refused = changes().read_row(other, []).expect_err("the key does not fit");
    assert_eq!(refused, ChangeError::Query(QueryError::WrongRowKey));
}

#[test]
fn the_counts_follow_every_kind_of_change() {
    let mut changes = changes();
    let counted = |changes: &ChangeSet| {
        let counts = changes.counts();
        (counts.updated, counts.inserted, counts.deleted)
    };
    edit(&mut changes, &ada(), "name", text("Bob"));
    delete(&mut changes, &row("2", &[]));
    delete(&mut changes, &row("2", &[]));
    let id = insert(&mut changes, &[]);
    assert_eq!(counted(&changes), (1, 1, 1));
    delete(&mut changes, &ada());
    assert_eq!(counted(&changes), (0, 1, 2));
    changes.undo();
    assert_eq!(counted(&changes), (1, 1, 1));
    changes
        .step("Revert Rows", |staged| {
            staged.revert_row(&RowRef::Read(key("2")))?;
            staged.revert_row(&RowRef::Inserted(id))
        })
        .expect("reverted");
    assert_eq!(counted(&changes), (1, 0, 0));
    changes.undo();
    assert_eq!(counted(&changes), (1, 1, 1));
    changes.clear();
    assert_eq!(counted(&changes), (0, 0, 0));
}
