use std::cell::Cell;

use quary_core::changes::{ApplyError, Change, NewValue, apply};
use quary_core::driver::Transaction;
use quary_core::grid::Value;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::{ReadOnly, RowIdentity};
use quary_core::type_class::TypeClass;

use super::bench::{Bench, text};
use crate::editing::staged;

fn new(value: &str) -> NewValue {
    NewValue::value(value)
}

fn people(bench: &mut Bench<'_>) -> ObjectRef {
    let table = bench.create(
        "people",
        "id integer NOT NULL PRIMARY KEY, name varchar(40) DEFAULT 'nobody', age integer",
    );
    for (id, name, age) in [("1", "Ada", "36"), ("2", "Alan", "41"), ("3", "Grace", "85")] {
        bench.insert(
            &table,
            &[
                (TypeClass::Number, Some(id)),
                (TypeClass::Text, Some(name)),
                (TypeClass::Number, Some(age)),
            ],
        );
    }
    table
}

fn untouched() -> Vec<Vec<Value>> {
    [["1", "Ada", "36"], ["2", "Alan", "41"], ["3", "Grace", "85"]]
        .map(|row| row.map(text).to_vec())
        .to_vec()
}

pub(super) fn commit_together(bench: &mut Bench<'_>) {
    let table = people(bench);
    let mut people = bench.edit(&table);
    assert_eq!(people.values, untouched());
    people.update(0, "name", new("O'Brien \\ \"x\"\n"));
    people.update(0, "age", NewValue::expr("age + 1"));
    people.delete(1);
    people.update(2, "name", NewValue::Null);
    people.insert(&[("id", new("4")), ("name", new(""))]);
    people.insert(&[("id", new("5")), ("name", NewValue::Null), ("age", new("7"))]);
    people.insert(&[("id", new("6"))]);
    assert_eq!(bench.commit(&people.changes), Ok(()));
    assert_eq!(bench.session.transaction_state(), Transaction::Idle);
    let expected = [
        [text("1"), text("O'Brien \\ \"x\"\n"), text("37")],
        [text("3"), None, text("85")],
        [text("4"), text(""), None],
        [text("5"), None, text("7")],
        [text("6"), text("nobody"), None],
    ];
    assert_eq!(bench.edit(&table).values, expected);
    assert_eq!(
        bench.committed(&table),
        expected.len(),
        "the rows another connection sees"
    );
}

pub(super) fn rollback(bench: &mut Bench<'_>) {
    let table = people(bench);
    let mut people = bench.edit(&table);
    people.delete(0);
    people.update(1, "name", new("mine"));
    people.insert(&[("id", new("3"))]);
    let result = bench.commit(&people.changes);
    assert!(
        matches!(result, Err(ApplyError::Refused { index: 2, .. })),
        "the third statement takes a key that is there: {result:?}"
    );
    assert_eq!(bench.session.transaction_state(), Transaction::Idle);
    assert_eq!(bench.edit(&table).values, untouched(), "nothing changed");
}

pub(super) fn conflicts(bench: &mut Bench<'_>) {
    let table = people(bench);
    let name = bench.dialect().qualified(&table);
    let mut updated = bench.edit(&table);
    updated.update(0, "name", new("mine"));
    updated.update(1, "name", new("mine"));
    let mut deleted = bench.edit(&table);
    deleted.delete(1);
    let theirs = format!("UPDATE {name} SET name = 'theirs' WHERE id = 2");
    assert_eq!(bench.changed_elsewhere(&theirs), 1);
    let key = updated.rows[1].key().clone();
    for (changes, index, change) in [
        (&updated.changes, 1, Change::Update(key.clone())),
        (&deleted.changes, 0, Change::Delete(key)),
    ] {
        let missed = ApplyError::WrongRowCount {
            index,
            change,
            rows: 0,
            expected: 1,
        };
        assert_eq!(bench.commit(changes), Err(missed));
        assert_eq!(bench.session.transaction_state(), Transaction::Idle);
        let names: Vec<Value> = bench.edit(&table).values.iter().map(|row| row[1].clone()).collect();
        assert_eq!(names, ["Ada", "theirs", "Grace"].map(text));
    }
}

pub(super) fn stopped(bench: &mut Bench<'_>) {
    let table = people(bench);
    let mut people = bench.edit(&table);
    people.update(0, "name", new("mine"));
    people.update(1, "name", new("mine"));
    let statements = staged(people.changes.to_statements(bench.dialect()));
    let asked = Cell::new(0);
    let stopped = || asked.replace(asked.get() + 1) > 0;
    let result = apply(&mut *bench.session, &statements, &stopped, &mut |_| {});
    assert_eq!(result, Err(ApplyError::Cancelled));
    assert_eq!(bench.session.transaction_state(), Transaction::Idle);
    assert_eq!(bench.edit(&table).values, untouched(), "nothing changed");
}

pub(super) fn composite_keys(bench: &mut Bench<'_>) {
    let table = bench.create(
        "pairs",
        "a integer NOT NULL, b varchar(10) NOT NULL, note varchar(10), PRIMARY KEY (b, a)",
    );
    for (a, b) in [("1", "x"), ("1", "y"), ("2", "x")] {
        bench.insert(
            &table,
            &[
                (TypeClass::Number, Some(a)),
                (TypeClass::Text, Some(b)),
                (TypeClass::Text, Some("old")),
            ],
        );
    }
    let mut pairs = bench.edit(&table);
    let before: Vec<Vec<Value>> = [["1", "x", "old"], ["2", "x", "old"], ["1", "y", "old"]]
        .map(|row| row.map(text).to_vec())
        .to_vec();
    assert_eq!(pairs.values, before, "the rows in the order of the key");
    pairs.update(0, "note", new("new"));
    pairs.delete(2);
    assert_eq!(bench.commit(&pairs.changes), Ok(()));
    let after = [["1", "x", "new"], ["2", "x", "old"]].map(|row| row.map(text));
    assert_eq!(bench.edit(&table).values, after);
}

/// A database that keeps no row id leaves a table without a key read-only.
pub(super) fn rows_without_a_key(bench: &mut Bench<'_>) {
    let dialect = bench.dialect();
    let table = bench.create("log", "message varchar(20)");
    for _ in 0..3 {
        bench.insert(&table, &[(TypeClass::Text, Some("same"))]);
    }
    let structure = bench.structure(&table);
    if dialect.row_locator(ObjectKind::Table).is_none() {
        let identity = RowIdentity::resolve(&structure, ObjectKind::Table, dialect);
        assert_eq!(identity, Err(ReadOnly::NoIdentity));
        bench.leave_out("the dialect has no row locator, so a table without a key is read-only");
        return;
    }
    let mut log = bench.edit(&table);
    assert_eq!(log.rows.len(), 3);
    log.update(0, "message", new("edited"));
    log.delete(1);
    assert_eq!(bench.commit(&log.changes), Ok(()));
    let left = ["edited", "same"].map(text);
    assert_eq!(sorted_messages(bench, &table), left);
    let again = bench.commit(&log.changes);
    assert!(
        matches!(again, Err(ApplyError::WrongRowCount { index: 0, rows: 0, .. })),
        "the same commit finds its rows a second time: {again:?}"
    );
    assert_eq!(sorted_messages(bench, &table), left);
}

fn sorted_messages(bench: &mut Bench<'_>, table: &ObjectRef) -> Vec<Value> {
    let mut messages = bench.run(&bench.dialect().select_all(table)).firsts();
    messages.sort();
    messages
}
