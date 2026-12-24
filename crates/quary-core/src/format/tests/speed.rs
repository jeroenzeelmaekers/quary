use std::time::{Duration, Instant};

use super::FORMAT;
use crate::format::rewrite;
use crate::split::Flavor;

const MEGABYTE: usize = 1024 * 1024;
const BLOCK: &str = "insert into orders (id, customer, note) values (1042, 'O''Brien; & sons', 'x');\n\
    select o.id, c.name from orders o join customers c on c.id = o.customer where o.total > 100; -- big ones\n";

fn assert_formats_fast(megabytes: usize, selected: Option<&str>) {
    let sql = BLOCK.repeat(megabytes * MEGABYTE / BLOCK.len() + 1);
    let selection = match selected {
        Some(part) => {
            let start = sql.rfind(part).expect("the block holds the part");
            start..start + part.len()
        }
        None => 0..sql.len(),
    };
    let started = Instant::now();
    let new = rewrite(&sql, Flavor::Postgres, selection.clone(), FORMAT);
    let elapsed = started.elapsed();
    println!("{} of {} bytes: {elapsed:?}", selection.len(), sql.len());
    assert!(new.is_some());
    if !cfg!(debug_assertions) {
        assert!(elapsed < Duration::from_millis(500), "took {elapsed:?}");
    }
}

#[test]
fn one_statement_of_ten_megabytes_is_formatted_in_well_under_a_second() {
    assert_formats_fast(
        10,
        Some("select o.id, c.name from orders o join customers c on c.id = o.customer where o.total > 100"),
    );
}

#[test]
fn a_whole_megabyte_is_formatted_in_well_under_a_second() {
    assert_formats_fast(1, None);
}
