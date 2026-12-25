//! The step that puts columns in another order.

use std::cmp::Reverse;

use super::super::{Alter, AlterError, Move, NewColumn, Place, Step, TableEdits, Warning};
use super::{Column, Writer, after};

impl TableEdits {
    /// Moves the fewest columns that give the staged order, each behind the one it follows, from the first
    /// to the last. The `columns` are those that stay, as they stand now.
    pub(super) fn order_columns(&self, writer: &mut Writer<'_>, columns: &[Column<'_>]) -> Result<(), AlterError> {
        let is_order = |change: &Alter| matches!(change, Alter::OrderColumns(_));
        let Some(change) = self.changes.iter().position(is_order) else {
            return Ok(());
        };
        let place = |name: &str| columns.iter().position(|column| column.read.name == name);
        let wanted: Vec<usize> = self.order()?.into_iter().filter_map(place).collect();
        let mut moves = Vec::new();
        let mut to = Place::First;
        for (place, stays) in wanted.iter().zip(longest_rise(&wanted)) {
            let column = &columns[*place];
            if !stays {
                moves.push(Move {
                    column: NewColumn {
                        comment: column.read.comment.clone(),
                        ..after(column)
                    },
                    to,
                });
            }
            to = Place::After(column.name().to_owned());
        }
        if moves.is_empty() {
            return Ok(());
        }
        writer.step(change, Step::MoveColumns(moves))?;
        writer.warn(change, Warning::ChangesOrder);
        Ok(())
    }
}

/// Which of `places` are in the longest run that only rises, so that the others can move around them.
fn longest_rise(places: &[usize]) -> Vec<bool> {
    let mut runs: Vec<(usize, Option<usize>)> = Vec::new();
    for (at, place) in places.iter().enumerate() {
        let lower = (0..at).filter(|before| places[*before] < *place);
        let before = lower.max_by_key(|before| (runs[*before].0, Reverse(*before)));
        runs.push((before.map_or(1, |before| runs[before].0 + 1), before));
    }
    let mut rises = vec![false; places.len()];
    let mut next = (0..runs.len()).max_by_key(|at| (runs[*at].0, Reverse(*at)));
    while let Some(at) = next {
        rises[at] = true;
        next = runs[at].1;
    }
    rises
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_order(of: &[usize]) -> Vec<Vec<usize>> {
        if of.is_empty() {
            return vec![Vec::new()];
        }
        let starts = of.iter().map(|first| {
            let rest: Vec<usize> = of.iter().copied().filter(|other| other != first).collect();
            let orders = every_order(&rest).into_iter();
            orders.map(|rest| [vec![*first], rest].concat()).collect::<Vec<_>>()
        });
        starts.flatten().collect()
    }

    #[test]
    fn moving_the_others_one_by_one_gives_every_order() {
        for wanted in every_order(&[0, 1, 2, 3, 4, 5]) {
            let mut now = vec![0, 1, 2, 3, 4, 5];
            let mut before = None;
            for (place, stays) in wanted.iter().zip(longest_rise(&wanted)) {
                if !stays {
                    now.retain(|other| other != place);
                    let at = before.and_then(|before| now.iter().position(|other| *other == before));
                    now.insert(at.map_or(0, |at| at + 1), *place);
                }
                before = Some(*place);
            }
            assert_eq!(now, wanted);
        }
    }

    #[test]
    fn as_many_columns_stay_as_can() {
        let staying = |places: &[usize]| longest_rise(places).into_iter().filter(|stays| *stays).count();
        assert_eq!(staying(&[]), 0);
        assert_eq!(staying(&[1, 2, 3, 0]), 3);
        assert_eq!(staying(&[3, 0, 1, 2]), 3);
        assert_eq!(staying(&[2, 0, 3, 1, 4]), 3);
        assert_eq!(staying(&[3, 2, 1, 0]), 1);
    }
}
