use std::time::{Duration, Instant};

use super::*;

/// How long one key press may take: the limit in an optimized build, and in a debug build a loose
/// one that still catches work that grows with the square of the names.
const KEY_PRESS: Duration = Duration::from_millis(if cfg!(debug_assertions) { 500 } else { 10 });

fn assert_fast(sql: &str, catalog: &SchemaCache) {
    let request = request(sql, sql.len(), false, catalog).expect("the statement is short");
    let started = Instant::now();
    let found = complete(&request).expect("a name stands here");
    let elapsed = started.elapsed();
    let end = &sql[sql.len().saturating_sub(40)..];
    println!("{end:?}: {elapsed:?}");
    assert!(!found.items.is_empty() && found.items.len() <= MOST, "{end:?}");
    assert!(elapsed < KEY_PRESS, "{end:?} took {elapsed:?}");
}

#[test]
fn five_thousand_tables_are_searched_within_a_key_press() {
    let mut cache = SchemaCache::default();
    schemas(&mut cache, &["public"]);
    let tables = (0..5_000).map(|n| object(Some("public"), &format!("table_{n:05}"), ObjectKind::Table));
    objects(&mut cache, Some("public"), tables.collect());
    for sql in [
        "SELECT * FROM t",
        "SELECT * FROM t0499",
        "SELECT * FROM table_00001 a JOIN tab",
    ] {
        assert_fast(sql, &cache);
    }
}

#[test]
fn the_widest_table_is_searched_within_a_key_press() {
    let names: Vec<String> = (0..1_600).map(|n| format!("column_{n:04}")).collect();
    let columns: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut cache = SchemaCache::default();
    schemas(&mut cache, &["public"]);
    objects(
        &mut cache,
        Some("public"),
        vec![object(Some("public"), "wide", ObjectKind::Table)],
    );
    describe(&mut cache, "public", "wide", structure(&columns, &[]));
    let list = names.join(", ");
    for sql in [
        "SELECT * FROM wide WHERE c".to_owned(),
        "SELECT * FROM wide a JOIN wide b ON true WHERE col".to_owned(),
        format!("WITH w AS (SELECT {list} FROM wide) SELECT * FROM w WHERE c"),
        format!("WITH w AS (SELECT {list} FROM wide) SELECT * FROM w a JOIN w b ON a.co"),
    ] {
        assert_fast(&sql, &cache);
    }
}
