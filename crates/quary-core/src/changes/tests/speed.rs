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
                let mut place = None;
                for name in &names {
                    staged.update(row, name, text("new"))?;
                    let now = staged.rows.get(row.key()).map(Arc::as_ptr);
                    assert!(place.is_none() || place == now, "the row is changed in place");
                    place = now;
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
    let limit = if cfg!(debug_assertions) {
        Duration::from_secs(30)
    } else {
        Duration::from_millis(500)
    };
    assert!(elapsed < limit, "staging took {elapsed:?}");
}

#[test]
fn a_later_step_shares_the_other_edits_of_the_row() {
    let mut changes = changes();
    let row = row("1", &[("name", Some("a")), ("place", Some("1"))]);
    edit(&mut changes, &row, "name", text("a long text"));
    let first = |changes: &ChangeSet| {
        let staged = changes.rows.get(row.key()).expect("the row is staged");
        staged.edits.values().next().expect("the name is edited").clone()
    };
    let name = first(&changes);
    edit(&mut changes, &row, "place", text("2"));
    assert!(Arc::ptr_eq(&name, &first(&changes)));
}
