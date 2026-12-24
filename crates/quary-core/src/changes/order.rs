//! The order rows are deleted and updated in, as the [module](super) describes.

use std::collections::HashMap;

use super::ChangeError;
use super::staged::{Edited, NewValue, Table};

/// The indexes of `rows` with each row before the one it references.
pub(super) fn deletes(table: &Table, rows: &[&Edited]) -> Vec<usize> {
    let mut before = vec![Vec::new(); rows.len()];
    for (referencing, referenced) in &table.self_references {
        let parents: HashMap<Vec<&str>, usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(at, row)| Some((read(row, referenced)?, at)))
            .collect();
        for (at, row) in rows.iter().enumerate() {
            if let Some(parent) = read(row, referencing).and_then(|key| parents.get(&key))
                && *parent != at
            {
                before[*parent].push(at);
            }
        }
    }
    let start: Vec<usize> = (0..rows.len()).collect();
    sequenced(&start, &before)
}

/// The indexes of `rows` with each row that gives up a unique value before the one that takes it,
/// and otherwise the rows that change their key last.
pub(super) fn updates(table: &Table, rows: &[&Edited]) -> Result<Vec<usize>, ChangeError> {
    let mut before = vec![Vec::new(); rows.len()];
    for columns in &table.unique {
        for (taker, giver) in handovers(rows, columns) {
            before[taker].push(giver);
        }
    }
    let mut start: Vec<usize> = (0..rows.len()).collect();
    start.sort_by_key(|at| writes_any(rows[*at], &table.key));
    let order = sequenced(&start, &before);
    let mut turn = vec![0; rows.len()];
    for (nth, row) in order.iter().enumerate() {
        turn[*row] = nth;
    }
    let traded = handovers(rows, &table.key)
        .into_iter()
        .any(|(taker, giver)| turn[taker] < turn[giver]);
    if traded {
        Err(ChangeError::KeysTraded)
    } else {
        Ok(order)
    }
}

/// The rows that take the values another row gives up in `columns`, each with that other row.
fn handovers(rows: &[&Edited], columns: &[usize]) -> Vec<(usize, usize)> {
    let writing = || rows.iter().enumerate().filter(move |(_, row)| writes_any(row, columns));
    let givers: HashMap<Vec<&str>, usize> = writing()
        .filter_map(|(at, row)| Some((read(row, columns)?, at)))
        .collect();
    writing()
        .filter_map(|(taker, row)| {
            let giver = *givers.get(&written(row, columns)?)?;
            (giver != taker).then_some((taker, giver))
        })
        .collect()
}

fn writes_any(row: &Edited, columns: &[usize]) -> bool {
    columns.iter().any(|at| row.edits.contains_key(at))
}

/// The values the row was read with, `None` when one is `NULL` or was not read.
fn read<'a>(row: &'a Edited, columns: &[usize]) -> Option<Vec<&'a str>> {
    columns.iter().map(|at| row.read.get(at)?.as_deref()).collect()
}

/// The values the row will have, `None` when one is `NULL` or only the server knows it.
fn written<'a>(row: &'a Edited, columns: &[usize]) -> Option<Vec<&'a str>> {
    columns
        .iter()
        .map(|at| match row.edits.get(at) {
            Some(NewValue::Value(text)) => Some(&**text),
            Some(_) => None,
            None => row.read.get(at)?.as_deref(),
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
