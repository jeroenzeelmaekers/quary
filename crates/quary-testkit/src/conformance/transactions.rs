use quary_core::capabilities::StructureChange;
use quary_core::driver::{Finish, RunOptions, Transaction};
use quary_core::object::ObjectRef;
use quary_core::type_class::TypeClass;

use super::bench::{Bench, Ran};

fn step(bench: &mut Bench<'_>, sql: &str, expected: Transaction) -> Ran {
    let ran = bench.run(sql);
    bench.assert_transaction(sql, &ran, expected);
    ran
}

pub(super) fn commit_and_rollback(bench: &mut Bench<'_>) {
    let table = bench.create("transaction", "id integer");
    assert_eq!(bench.session.transaction_state(), Transaction::Idle);
    for (end, kept) in [("ROLLBACK", 0), ("COMMIT", 1)] {
        step(bench, "BEGIN", Transaction::Open);
        bench.insert(&table, &[(TypeClass::Number, Some("1"))]);
        assert_eq!(bench.session.transaction_state(), Transaction::Open);
        step(bench, end, Transaction::Idle);
        assert_eq!(bench.count(&table), kept, "the rows after {end}");
        assert_eq!(
            bench.committed(&table),
            kept,
            "the rows another connection sees after {end}"
        );
    }
    bench.insert(&table, &[(TypeClass::Number, Some("2"))]);
    assert_eq!(
        bench.committed(&table),
        2,
        "the rows another connection sees after an insert outside a transaction"
    );
}

pub(super) fn queries_inside(bench: &mut Bench<'_>) {
    let table = bench.create("transaction", "id integer");
    let select = bench.dialect().select_all(&table);
    step(bench, "BEGIN", Transaction::Open);
    for id in ["1", "2", "3"] {
        bench.insert(&table, &[(TypeClass::Number, Some(id))]);
    }
    for (row_cap, rows) in [(None, 3), (Some(2), 2)] {
        let options = RunOptions {
            row_cap,
            ..RunOptions::default()
        };
        let ran = match bench.attempt(&select, &options) {
            Ok(ran) => ran,
            Err(err) => panic!("{select} failed inside a transaction: {err}"),
        };
        assert_eq!(ran.rows.len(), rows, "the rows with a cap of {row_cap:?}");
        bench.assert_transaction(&select, &ran, Transaction::Open);
    }
    step(bench, "ROLLBACK", Transaction::Idle);
    assert_eq!(bench.count(&table), 0, "the query committed the transaction it ran in");
}

/// Some servers fail the whole transaction with a statement, some only the statement, and some one or
/// the other by what went wrong. The driver has to say which, since a `COMMIT` then does the opposite.
pub(super) fn failure_inside(bench: &mut Bench<'_>) {
    let missing = "SELECT * FROM quary_no_such_table".to_owned();
    fail_inside(bench, "a missing table", |_, _| missing);
    fail_inside(bench, "a duplicate key", |bench, table| {
        format!("INSERT INTO {} VALUES (1)", bench.dialect().qualified(table))
    });
}

fn fail_inside(bench: &mut Bench<'_>, why: &str, failing: impl FnOnce(&Bench<'_>, &ObjectRef) -> String) {
    let table = bench.create("transaction", "id integer NOT NULL PRIMARY KEY");
    let failing = failing(bench, &table);
    step(bench, "BEGIN", Transaction::Open);
    bench.insert(&table, &[(TypeClass::Number, Some("1"))]);
    bench.refused(&failing);
    let kept = match bench.session.transaction_state() {
        Transaction::Open => {
            let committed = step(bench, "COMMIT", Transaction::Idle);
            assert!(
                matches!(committed.finish, Some(Finish::Changed(..))),
                "after {why} a COMMIT of a transaction said to be open finished as {:?}",
                committed.finish
            );
            1
        }
        Transaction::Failed => {
            match bench.attempt("COMMIT", &RunOptions::default()) {
                Ok(ran) => assert!(
                    matches!(ran.finish, Some(Finish::RolledBack(_))),
                    "after {why} a COMMIT of a failed transaction finished as {:?}",
                    ran.finish
                ),
                Err(_) => {
                    step(bench, "ROLLBACK", Transaction::Idle);
                }
            }
            0
        }
        Transaction::Idle => 0,
    };
    assert_eq!(
        bench.session.transaction_state(),
        Transaction::Idle,
        "the transaction after {why} is over"
    );
    assert_eq!(bench.count(&table), kept, "the rows after {why}");
    assert_eq!(
        bench.committed(&table),
        kept,
        "the rows another connection sees after {why}"
    );
}

pub(super) fn transactional_ddl(bench: &mut Bench<'_>) {
    let dialect = bench.dialect();
    let altered = bench.create("altered", "id integer");
    let dropped = bench.create("dropped", "id integer");
    let created = bench.free_name("TABLE", "created");
    let before = bench.structure(&altered).columns;
    step(bench, "BEGIN", Transaction::Open);
    let mut changes = vec![
        format!("CREATE TABLE {} (id integer)", dialect.qualified(&created)),
        format!("DROP TABLE {}", dialect.qualified(&dropped)),
    ];
    if bench
        .fixture
        .driver
        .capabilities()
        .can_change(StructureChange::AddColumn)
    {
        changes.push(format!(
            "ALTER TABLE {} ADD COLUMN added integer",
            dialect.qualified(&altered)
        ));
    }
    for sql in &changes {
        step(bench, sql, Transaction::Open);
    }
    step(bench, "ROLLBACK", Transaction::Idle);
    assert!(
        bench.session.table_structure(&created).is_err(),
        "the rollback left the created table"
    );
    assert_eq!(bench.count(&dropped), 0, "the dropped table is back");
    assert_eq!(
        bench.structure(&altered).columns,
        before,
        "the rollback left the added column"
    );
}
