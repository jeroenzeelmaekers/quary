//! The order rows are deleted and updated in, as the [module](super) describes.

use std::collections::HashMap;

use super::staged::{Edited, NewValue};
use super::table::{SelfReference, Table};

/// The indexes of `rows` in the order their statements run. When a row would take the key of one that
/// runs after it, those two instead.
pub(super) fn sequence(table: &Table, rows: &[&Edited]) -> Result<Vec<usize>, (usize, usize)> {
    let mut before = vec![Vec::new(); rows.len()];
    for reference in table.self_references.iter().filter(|reference| reference.is_complete) {
        for (parent, child) in releases(rows, reference, !table.deletes_spread) {
            before[parent].push(child);
        }
    }
    for columns in &table.unique {
        for (taker, holder) in handovers(rows, columns, *columns == table.key) {
            before[taker].push(holder);
        }
    }
    let mut start: Vec<usize> = (0..rows.len()).collect();
    start.sort_by_key(|at| match rows[*at] {
        row if row.deleted => 0,
        row if !row.writes(&table.key) => 1,
        _ => 2,
    });
    let order = sequenced(&start, &before);
    let mut turn = vec![0; rows.len()];
    for (nth, row) in order.iter().enumerate() {
        turn[*row] = nth;
    }
    let traded = handovers(rows, &table.key, true)
        .into_iter()
        .find(|(taker, holder)| turn[*taker] < turn[*holder]);
    match traded {
        Some(pair) => Err(pair),
        None => Ok(order),
    }
}

/// A row that starts to reference another of the table and one whose key changes, which may be the
/// same row, when the server clears references to a changed key. It would do so without a word. Their
/// values are not compared, since only the server knows which of them are equal. A key with columns
/// the table does not have counts by the ones it has.
pub(super) fn cleared(table: &Table, rows: &[&Edited]) -> Option<(usize, usize)> {
    let mut clearing = table.self_references.iter().filter(|reference| reference.clears);
    clearing.find_map(|reference| {
        let moved = rows.iter().position(|row| row.references_anew(&reference.columns))?;
        let renamed = rows.iter().position(|row| row.writes(&reference.referenced))?;
        Some((moved, renamed))
    })
}

/// Each deleted row with a row that references it now and is deleted or, with `moved`, updated to
/// reference another. A moved row may only come first when the server refuses a delete that would
/// still reach it: nothing would notice that the delete took it along.
fn releases(rows: &[&Edited], reference: &SelfReference, moved: bool) -> Vec<(usize, usize)> {
    let parents: HashMap<Vec<&str>, usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.deleted)
        .filter_map(|(at, row)| Some((held(row, &reference.referenced)?, at)))
        .collect();
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.deleted || (moved && row.writes(&reference.columns)))
        .filter_map(|(child, row)| {
            let parent = *parents.get(&held(row, &reference.columns)?)?;
            (parent != child).then_some((parent, child))
        })
        .collect()
}

/// The rows that take the values another row holds in `columns`, each with that other row, which
/// gives them up unless `any_holder` asks for the ones that keep them too.
fn handovers(rows: &[&Edited], columns: &[usize], any_holder: bool) -> Vec<(usize, usize)> {
    let holders: HashMap<Vec<&str>, usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| any_holder || row.deleted || row.writes(columns))
        .filter_map(|(at, row)| Some((held(row, columns)?, at)))
        .collect();
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.writes(columns))
        .filter_map(|(taker, row)| {
            let holder = *holders.get(&written(row, columns)?)?;
            (holder != taker).then_some((taker, holder))
        })
        .collect()
}

/// The values the row was read with, `None` when one is `NULL` or was not read.
fn held<'a>(row: &'a Edited, columns: &[usize]) -> Option<Vec<&'a str>> {
    columns.iter().map(|at| row.held(*at)?.as_deref()).collect()
}

/// The values the row will have, `None` when one is `NULL` or only the server knows it.
fn written<'a>(row: &'a Edited, columns: &[usize]) -> Option<Vec<&'a str>> {
    columns
        .iter()
        .map(|at| match row.edits.get(at).map(|edit| &edit.new) {
            Some(NewValue::Value(text)) => Some(&**text),
            Some(_) => None,
            None => row.held(*at)?.as_deref(),
        })
        .collect()
}

/// `start` with every item moved behind the ones `before` lists for it, as far as they do not
/// wait for each other.
fn sequenced(start: &[usize], before: &[Vec<usize>]) -> Vec<usize> {
    let mut seen = vec![false; before.len()];
    let mut order = Vec::with_capacity(start.len());
    let mut stack: Vec<(usize, bool)> = Vec::new();
    for first in start {
        stack.push((*first, false));
        while let Some((item, ready)) = stack.pop() {
            if ready {
                order.push(item);
            } else if !seen[item] {
                seen[item] = true;
                stack.push((item, true));
                stack.extend(before[item].iter().rev().map(|other| (*other, false)));
            }
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_keep_their_order_when_none_waits_for_another() {
        assert_eq!(sequenced(&[2, 0, 1], &[vec![], vec![], vec![]]), [2, 0, 1]);
    }

    #[test]
    fn an_item_moves_behind_all_the_ones_it_waits_for() {
        assert_eq!(
            sequenced(&[0, 1, 2, 3], &[vec![2, 3], vec![], vec![3], vec![]]),
            [3, 2, 0, 1]
        );
    }

    #[test]
    fn a_cycle_still_names_every_item_once() {
        assert_eq!(sequenced(&[0, 1, 2], &[vec![1], vec![2], vec![0]]), [2, 1, 0]);
    }

    #[test]
    fn a_long_chain_does_not_overflow_the_stack() {
        let count = 200_000;
        let before: Vec<Vec<usize>> = (0..count).map(|at| (at + 1..count).take(1).collect()).collect();
        let start: Vec<usize> = (0..count).collect();
        let order = sequenced(&start, &before);
        assert_eq!(order.len(), count);
        assert_eq!((order[0], order[count - 1]), (count - 1, 0));
    }
}
