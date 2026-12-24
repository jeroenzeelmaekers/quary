use std::collections::HashSet;
use std::ops::Range;
use std::time::{Duration, Instant};

use quary_core::capabilities::ExplainFormat;
use quary_core::driver::{Event, Finish, RunOptions, Session};
use quary_core::error::DbError;
use quary_core::grid::{Row, Value};
use quary_core::script::{OnError, error_offset, run_script, script_error_offset};
use quary_core::split::split;
use quary_core::type_class::TypeClass;

use super::bench::{Bench, text};
use crate::BIG_TABLE_ROWS;

const MISSING: &str = "quary_no_such_table";
const CANCELLED_WITHIN: Duration = Duration::from_secs(1);

pub(super) fn statement_results(bench: &mut Bench<'_>) {
    let table = bench.create("results", "id integer, label varchar(20)");
    let name = bench.dialect().qualified(&table);
    let insert = format!("INSERT INTO {name} VALUES (1, 'a'), (2, 'b'), (3, NULL)");
    assert_eq!(bench.changed(&insert), 3, "{insert}");
    let update = format!("UPDATE {name} SET label = 'c' WHERE id > 1");
    assert_eq!(bench.changed(&update), 2, "{update}");
    let delete = format!("DELETE FROM {name} WHERE id > 3");
    assert_eq!(bench.changed(&delete), 0, "{delete}");
    let select = format!("SELECT id, label AS renamed FROM {name} WHERE id = 3;");
    let ran = bench.run(&select);
    assert!(matches!(ran.finish, Some(Finish::Done(_))), "{:?}", ran.finish);
    let expected: Row = Box::from([text("3"), text("c")]);
    assert_eq!(ran.rows, [expected]);
    let columns: Vec<_> = ran
        .columns
        .iter()
        .flatten()
        .map(|c| (c.name.as_str(), c.class))
        .collect();
    assert_eq!(columns, [("id", TypeClass::Number), ("renamed", TypeClass::Text)]);
    let none = bench.run(&format!("SELECT id FROM {name} WHERE id = 4"));
    assert!(none.rows.is_empty() && matches!(none.finish, Some(Finish::Done(_))));
    let columns = none.columns.map(|columns| columns.len());
    assert_eq!(columns, Some(1), "an empty result set still has its column");
}

pub(super) fn large_results(bench: &mut Bench<'_>) {
    let sql = bench.dialect().select_all(&bench.fixture_table("big_table"));
    let options = RunOptions {
        first_batch: 10,
        batch: 1_000,
        ..RunOptions::default()
    };
    let ran = match bench.attempt(&sql, &options) {
        Ok(ran) => ran,
        Err(err) => panic!("{sql} failed: {err}"),
    };
    assert!(matches!(ran.finish, Some(Finish::Done(_))), "{:?}", ran.finish);
    assert_eq!(ran.rows.len(), BIG_TABLE_ROWS);
    let ids: HashSet<Value> = ran.firsts().into_iter().collect();
    assert_eq!(ids.len(), BIG_TABLE_ROWS, "every row arrives once");
    let first = ran.batches.first().copied().unwrap_or_default();
    assert!(
        (1..=10).contains(&first),
        "the first batch has {first} rows instead of 10"
    );
    let largest = ran.batches.iter().max().copied().unwrap_or_default();
    assert!(largest <= 1_000, "a batch has {largest} rows instead of 1000");
}

pub(super) fn row_cap(bench: &mut Bench<'_>) {
    let sql = bench.dialect().select_all(&bench.fixture_table("order_lines"));
    for (cap, rows, capped) in [(3, 3, true), (4, 4, false), (5, 4, false)] {
        let options = RunOptions {
            first_batch: 2,
            batch: 2,
            row_cap: Some(cap),
            ..RunOptions::default()
        };
        let ran = match bench.attempt(&sql, &options) {
            Ok(ran) => ran,
            Err(err) => panic!("{sql} failed: {err}"),
        };
        assert_eq!(ran.rows.len(), rows, "the rows with a cap of {cap}");
        let said = matches!(ran.finish, Some(Finish::Capped(_)));
        assert_eq!(said, capped, "a cap of {cap} on 4 rows finished as {:?}", ran.finish);
    }
    assert_eq!(bench.run(&sql).rows.len(), 4, "the session goes on after a capped run");
}

pub(super) fn errors(bench: &mut Bench<'_>) {
    let missing = bench.refused(&format!("SELECT * FROM {MISSING}"));
    assert!(missing.message.contains(MISSING), "{missing:?}");
    let table = bench.create("errors", "id integer NOT NULL PRIMARY KEY");
    bench.insert(&table, &[(TypeClass::Number, Some("1"))]);
    let again = format!("INSERT INTO {} VALUES (1)", bench.dialect().qualified(&table));
    let taken = bench.refused(&again);
    for err in [&missing, &taken] {
        assert!(!err.message.trim().is_empty(), "{err:?}");
        let odd = err.sqlstate.as_ref().is_some_and(|code| code.len() != 5);
        assert!(!odd, "an SQLSTATE has five characters: {err:?}");
    }
    assert!(!bench.session.is_closed(), "a failed run closes the session");
    assert_eq!(bench.count(&table), 1, "the session goes on after a failed run");
}

pub(super) fn error_positions(bench: &mut Bench<'_>) {
    let log = bench.dialect().qualified(&bench.fixture_table("event_log"));
    let sql = format!("  \n SELECT 'ü', nope FROM {log}");
    let err = bench.refused(&sql);
    if !bench.fixture.error_positions {
        assert_eq!(err.position, None, "the fixture says the server gives no positions");
        bench.leave_out("the server does not say where in a statement an error is");
        return;
    }
    let Some(at) = error_offset(&sql, &err) else {
        panic!("the error has no position: {err:?}");
    };
    assert!(sql[at..].starts_with("nope"), "the error points at {:?}", &sql[at..]);
    let alone = bench.refused("  \n SELECT nope");
    let Some(at) = error_offset("  \n SELECT nope", &alone) else {
        panic!("the error has no position: {alone:?}");
    };
    assert_eq!(&"  \n SELECT nope"[at..], "nope");
}

/// What one statement of a script sent.
#[derive(Debug, Default)]
struct Played {
    first: Option<Value>,
    rows: usize,
    finish: Option<Finish>,
    failure: Option<DbError>,
}

fn play(session: &mut dyn Session, script: &str, statements: &[Range<usize>], on_error: OnError) -> Vec<Played> {
    let mut played: Vec<Played> = Vec::new();
    let options = RunOptions::default();
    let ended = run_script(
        session,
        script,
        statements,
        &options,
        on_error,
        &|| false,
        &mut |event| {
            if let Event::Statement(index) = event {
                assert_eq!(index, played.len(), "the statements run in order");
                played.push(Played::default());
                return;
            }
            let Some(last) = played.last_mut() else {
                panic!("{event:?} belongs to no statement");
            };
            match event {
                Event::Rows(rows) => {
                    if last.first.is_none() {
                        last.first = rows.first().map(|row| row.first().cloned().flatten());
                    }
                    last.rows += rows.len();
                }
                Event::Finished(finish) => last.finish = Some(finish),
                Event::Failed(err) => last.failure = Some(err),
                _ => {}
            }
        },
    );
    if let Err(err) = ended {
        panic!("the script lost its connection: {err}");
    }
    played
}

fn ranges(bench: &Bench<'_>, script: &str) -> Vec<Range<usize>> {
    split(script, bench.dialect().flavor())
        .into_iter()
        .map(|statement| statement.range)
        .collect()
}

pub(super) fn scripts(bench: &mut Bench<'_>) {
    let table = bench.free_name("TABLE", "script");
    let name = bench.dialect().qualified(&table);
    let script = format!(
        "CREATE TABLE {name} (id integer, label varchar(20));\n\
         INSERT INTO {name} VALUES (1, 'één; a'), (2, 'b');\n\
         SELECT label FROM {name} ORDER BY id;\n\
         SELECT 'ü', nope FROM {name};\n\
         SELECT COUNT(*) FROM {name};"
    );
    let statements = ranges(bench, &script);
    assert_eq!(statements.len(), 5);
    let played = play(&mut *bench.session, &script, &statements, OnError::Stop);
    assert_eq!(played.len(), 4, "the script stops at the failure: {played:?}");
    assert!(matches!(played[0].finish, Some(Finish::Changed(..))), "{played:?}");
    assert!(matches!(played[1].finish, Some(Finish::Changed(2, _))), "{played:?}");
    assert_eq!((played[2].rows, &played[2].first), (2, &Some(text("één; a"))));
    let Some(failure) = &played[3].failure else {
        panic!("the fourth statement fails: {played:?}");
    };
    if bench.fixture.error_positions {
        let at = script_error_offset(&script, statements[3].clone(), failure);
        let points_at = at.and_then(|at| script.get(at..)).unwrap_or_default();
        assert!(points_at.starts_with("nope"), "the error points at {points_at:?}");
    }

    let played = play(&mut *bench.session, &script, &statements, OnError::Continue);
    let failed: Vec<bool> = played.iter().map(|statement| statement.failure.is_some()).collect();
    assert_eq!(failed, [true, false, false, true, false], "{played:?}");
    assert_eq!(played[4].first, Some(text("4")), "the script goes on after a failure");
}

pub(super) fn script_quirks(bench: &mut Bench<'_>) {
    if bench.fixture.scripts.is_empty() {
        bench.leave_out("the fixture has no script of its dialect");
    }
    for quirk in bench.fixture.scripts {
        let script = bench.written(quirk.sql);
        let statements = ranges(bench, &script);
        let read: Vec<&str> = statements.iter().map(|range| &script[range.clone()]).collect();
        assert_eq!(read.len(), quirk.results.len(), "{}: {read:#?}", quirk.name);
        let played = play(&mut *bench.session, &script, &statements, OnError::Stop);
        for ((statement, expected), sql) in played.iter().zip(quirk.results).zip(&read) {
            if let Some(err) = &statement.failure {
                panic!("{}: {sql} failed: {err}", quirk.name);
            }
            let first = statement.first.clone().flatten();
            assert_eq!(first.as_deref(), *expected, "{}: {sql}", quirk.name);
        }
        assert_eq!(played.len(), read.len(), "{}", quirk.name);
    }
}

pub(super) fn explain(bench: &mut Bench<'_>) {
    let claimed = bench.fixture.driver.capabilities().explain;
    if claimed.is_empty() {
        bench.leave_out("the driver does not claim explain");
    }
    for format in claimed {
        let spelled = bench.fixture.explain.iter().find(|(known, _)| known == format);
        let Some((_, sql)) = spelled else {
            panic!("the driver claims to explain as {format:?}, but the fixture has no statement for it");
        };
        let plan: Vec<String> = bench
            .run(sql)
            .rows
            .iter()
            .flat_map(|row| row.iter().flatten().map(|value| value.to_string()))
            .collect();
        let plan = plan.join("\n");
        assert!(!plan.trim().is_empty(), "{sql} gives no plan");
        if *format == ExplainFormat::Json {
            assert!(plan.trim_start().starts_with(['[', '{']), "{sql} is not JSON: {plan}");
        }
    }
}

pub(super) fn cancel_a_long_query(bench: &mut Bench<'_>) {
    let sql = bench.fixture.slow_query;
    let canceller = bench.session.canceller();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        canceller.cancel();
        Instant::now()
    });
    let ran = bench.attempt(sql, &RunOptions::default());
    let returned = Instant::now();
    let Ok(cancelled) = stopper.join() else {
        panic!("the canceller panicked");
    };
    let finish = match ran {
        Ok(ran) => ran.finish,
        Err(err) => panic!("a cancelled run is not a failure: {err}"),
    };
    assert_eq!(finish, Some(Finish::Cancelled), "{sql} was not cancelled");
    let took = returned.saturating_duration_since(cancelled);
    assert!(took < CANCELLED_WITHIN, "{sql} stopped {took:?} after the cancel");
    let after = bench.run("SELECT 'still open'").firsts();
    assert_eq!(after, [text("still open")], "the session goes on after a cancel");
}

pub(super) fn cancel_while_streaming(bench: &mut Bench<'_>) {
    let big = bench.fixture_table("big_table");
    let sql = bench.dialect().select_all(&big);
    let options = RunOptions {
        first_batch: 10,
        batch: 10,
        ..RunOptions::default()
    };
    let canceller = bench.session.canceller();
    let mut rows = 0;
    let mut finish = None;
    let ran = bench.session.run(&sql, &options, &mut |event| match event {
        Event::Rows(batch) => {
            rows += batch.len();
            canceller.cancel();
        }
        Event::Finished(finished) => finish = Some(finished),
        _ => {}
    });
    assert_eq!(ran, Ok(()), "a cancelled run is not a failure");
    assert_eq!(finish, Some(Finish::Cancelled), "after {rows} rows");
    assert!(rows < BIG_TABLE_ROWS / 2, "{rows} rows arrived after the cancel");
    assert_eq!(bench.count(&big), BIG_TABLE_ROWS, "the session goes on after a cancel");
}

pub(super) fn cancel_while_idle(bench: &mut Bench<'_>) {
    bench.session.canceller().cancel();
    std::thread::sleep(Duration::from_millis(200));
    let sql = bench.dialect().select_all(&bench.fixture_table("big_table"));
    let ran = bench.run(&sql);
    assert!(
        matches!(ran.finish, Some(Finish::Done(_))),
        "a cancel while idle reached the next run: {:?}",
        ran.finish
    );
    assert_eq!(ran.rows.len(), BIG_TABLE_ROWS);
}
