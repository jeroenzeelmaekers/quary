use quary_core::capabilities::StructureChange;
use quary_core::driver::{Finish, RunOptions, Transaction};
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
    }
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

/// Some servers fail the whole transaction with a statement and some only the statement. Either way
/// the driver has to say which, since a `COMMIT` then does the opposite.
pub(super) fn failure_inside(bench: &mut Bench<'_>) {
    let table = bench.create("transaction", "id integer");
    step(bench, "BEGIN", Transaction::Open);
    bench.insert(&table, &[(TypeClass::Number, Some("1"))]);
    bench.refused("SELECT * FROM quary_no_such_table");
    let state = bench.session.transaction_state();
    let committed = step(bench, "COMMIT", Transaction::Idle);
    let rolled_back = matches!(committed.finish, Some(Finish::RolledBack(_)));
    let kept = bench.count(&table);
    match state {
        Transaction::Failed => assert!(
            rolled_back && kept == 0,
            "a COMMIT of a failed transaction finished as {:?} and kept {kept} rows",
            committed.finish
        ),
        Transaction::Open => assert!(
            !rolled_back && kept == 1,
            "a COMMIT of an open transaction finished as {:?} and kept {kept} rows",
            committed.finish
        ),
        Transaction::Idle => panic!("the driver says a failed statement ended the transaction"),
    }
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
