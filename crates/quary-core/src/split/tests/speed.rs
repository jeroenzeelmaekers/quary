use std::time::{Duration, Instant};

use crate::split::{Flavor, StatementFinder, TYPING_BUDGET, split};

const TEN_MEGABYTES: usize = 10 * 1024 * 1024;

fn script(block: &str) -> String {
    block.repeat(TEN_MEGABYTES / block.len() + 1)
}

fn assert_splits_fast(flavor: Flavor, block: &str, statements_per_block: usize) {
    let sql = script(block);
    assert!(sql.len() >= TEN_MEGABYTES);
    let started = Instant::now();
    let statements = split(&sql, flavor);
    let elapsed = started.elapsed();
    println!(
        "{flavor:?}: {} bytes, {} statements, {elapsed:?}",
        sql.len(),
        statements.len()
    );
    assert_eq!(statements.len(), (sql.len() / block.len()) * statements_per_block);
    assert!(statements.iter().all(|statement| !statement.unterminated));
    if !cfg!(debug_assertions) {
        assert!(elapsed < Duration::from_millis(500), "{flavor:?} took {elapsed:?}");
    }
}

const COMMON: &str = "-- load the day's orders\n\
    INSERT INTO orders (id, customer, note, total) VALUES (1042, 'O''Brien; & sons', \"x\", 19.99);\n\
    UPDATE orders SET total = total * 1.21 /* vat; */ WHERE id IN (SELECT id FROM staged WHERE ready = 1);\n\
    SELECT o.id, c.name, CASE WHEN o.total > 100 THEN 'large' ELSE 'small' END AS size\n\
    \x20 FROM orders o JOIN customers c ON c.id = o.customer WHERE c.name LIKE '%é%' ORDER BY 1;\n\n";

#[test]
fn ten_megabytes_of_generic_sql_split_in_well_under_a_second() {
    assert_splits_fast(Flavor::Generic, COMMON, 3);
}

#[test]
fn ten_megabytes_of_postgres_split_in_well_under_a_second() {
    let block = format!(
        "{COMMON}CREATE FUNCTION bump(n int) RETURNS int AS $body$ BEGIN RETURN n + 1; END; $body$ LANGUAGE plpgsql;\n\
         SELECT E'tab\\t\\'quoted\\'', $1::text, '{{1,2}}'::int[] /* outer /* inner; */ */;\n"
    );
    assert_splits_fast(Flavor::Postgres, &block, 5);
}

#[test]
fn ten_megabytes_of_mysql_split_in_well_under_a_second() {
    let block = format!(
        "{COMMON}DELIMITER $$\nCREATE PROCEDURE bump() BEGIN IF 1 THEN UPDATE `t` SET a = 'it\\'s'; END IF; END$$\nDELIMITER ;\n\
         CREATE TRIGGER trg BEFORE INSERT ON t FOR EACH ROW BEGIN SET NEW.a = 1; END; # done;\n"
    );
    assert_splits_fast(Flavor::MySql, &block, 5);
}

#[test]
fn ten_megabytes_of_sqlite_split_in_well_under_a_second() {
    let block = format!(
        "{COMMON}CREATE TRIGGER trg AFTER INSERT ON t BEGIN UPDATE [u] SET a = CASE WHEN new.a THEN 1 ELSE 0 END; DELETE FROM v; END;\n\
         PRAGMA table_info(`t`);\n"
    );
    assert_splits_fast(Flavor::Sqlite, &block, 5);
}

#[test]
fn ten_megabytes_of_copied_rows_split_in_well_under_a_second() {
    let sql = format!(
        "COPY t FROM stdin;\n{}\\.\nSELECT 1;\n",
        script("1042\tO'Brien; & sons\t\\N\t19.99\n")
    );
    let started = Instant::now();
    let statements = split(&sql, Flavor::Postgres);
    let elapsed = started.elapsed();
    assert_eq!(statements.len(), 2);
    if !cfg!(debug_assertions) {
        assert!(elapsed < Duration::from_millis(500), "took {elapsed:?}");
    }
}

fn assert_one_delimiter_line_splits_fast(delimiter: &str, filler: &str, expected: usize) {
    let sql = format!("DELIMITER {delimiter}\n{}", script(filler));
    let started = Instant::now();
    let statements = split(&sql, Flavor::MySql);
    let elapsed = started.elapsed();
    println!(
        "delimiter of {} bytes: {} bytes, {} statements, {elapsed:?}",
        delimiter.len(),
        sql.len(),
        statements.len()
    );
    assert_eq!(statements.len(), expected);
    if !cfg!(debug_assertions) {
        assert!(elapsed < Duration::from_millis(500), "took {elapsed:?}");
    }
}

#[test]
fn a_huge_delimiter_line_does_not_slow_ten_megabytes_down() {
    assert_one_delimiter_line_splits_fast(&"a".repeat(64 * 1024), "a", 1);
    assert_one_delimiter_line_splits_fast(&"a".repeat(64 * 1024), "aaaaaaaa ", 1);
}

#[test]
fn the_longest_delimiter_nearly_matching_everywhere_stays_fast() {
    assert_one_delimiter_line_splits_fast("aaaaaaaaaaaaaab", "a", 1);
    assert_one_delimiter_line_splits_fast("aaaaaaaaaaaaaab", "aaaaaaaaaaaaaa ", 1);
}

#[test]
fn typing_in_a_script_of_megabytes_reads_only_the_text_near_the_caret() {
    let line = "INSERT INTO orders (id, note) VALUES (1042, 'O''Brien; & sons');\n";
    let mut sql = line.repeat(8 * 1024 * 1024 / line.len());
    let mut finder = StatementFinder::default();
    let half = (sql.len() / 2 / line.len()) * line.len();
    for caret in [sql.len(), half] {
        assert!(finder.around(&sql, Flavor::Postgres, caret, usize::MAX).is_some());
        let mut caret = caret;
        let mut slowest = Duration::ZERO;
        for typed in "SELECT * FROM ord".chars() {
            sql.insert(caret, typed);
            caret += 1;
            let started = Instant::now();
            assert!(finder.around(&sql, Flavor::Postgres, caret, TYPING_BUDGET).is_some());
            slowest = slowest.max(started.elapsed());
            assert!(finder.read < 160 * 1024, "read {} bytes", finder.read);
        }
        println!("slowest key press {slowest:?}");
        let key_press = Duration::from_millis(if cfg!(debug_assertions) { 500 } else { 10 });
        assert!(slowest < key_press, "took {slowest:?}");
    }
}
