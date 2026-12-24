use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;

const ROWS: usize = 1_000;
const COLUMNS: usize = 100;

#[test]
fn a_hundred_thousand_cells_are_staged_without_copying_their_rows() {
    let names: Vec<String> = (0..COLUMNS).map(|at| format!("column {at}")).collect();
    let mut structure = structure();
    structure
        .columns
        .extend(names.iter().map(|name| column(name, TypeClass::Text)));
    let mut changes = ChangeSet::new(items(), &structure, identity(&["id"]));
    let rows: Vec<ReadRow> = (0..ROWS)
        .map(|id| {
            let values = names.iter().map(|name| (name.as_str(), Some("old".into())));
            changes
                .read_row(key(&id.to_string()), values)
                .expect("the key fits the table")
        })
        .collect();
    let started = Instant::now();
    changes
        .step("Paste", |staged| {
            for row in &rows {
                for name in &names {
                    staged.update(row, name, text("new"))?;
                }
            }
            Ok(())
        })
        .expect("the paste is staged");
    let elapsed = started.elapsed();
    println!("{} cells: {elapsed:?}", ROWS * COLUMNS);
    assert_eq!(changes.counts().updated, ROWS);
    for row in &rows {
        let staged = changes.rows.get(row.key()).expect("the row is staged");
        assert_eq!(staged.edits.len(), COLUMNS);
        assert!(Arc::ptr_eq(&staged.read, row.values()), "the values are shared");
    }
    assert!(elapsed < Duration::from_secs(30), "staging took {elapsed:?}");
}
