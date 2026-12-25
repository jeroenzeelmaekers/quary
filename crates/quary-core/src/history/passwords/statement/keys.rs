//! What a statement stores under a secret's name that is itself a value, as in a table of settings:
//! `VALUES ('smtp_password', '…')` and `SET value = '…' WHERE key = 'smtp_password'`. Only what is
//! written counts, so a query that looks for a column called `password` stays whole.

use std::ops::Range;

use super::super::is_secret;
use super::Statement;
use super::columns::Pairs;

impl Statement<'_> {
    /// Adds what a row or an assignment stores under the name of a secret. A name that `found`
    /// already holds is the value of a secret, and names nothing.
    pub(super) fn under_secret_keys(&self, pairs: &Pairs, found: &mut Vec<Range<usize>>) {
        let hidden = self.covered(found);
        let keys: Vec<usize> = (0..self.pieces.len())
            .filter(|at| !hidden[*at] && self.names_secret(*at))
            .collect();
        self.in_rows(pairs, &keys, found);
        self.in_assignments(pairs, &keys, found);
    }

    /// Whether the literal at `at`, with those that go on where it ends, is a secret's name. A bare
    /// `pass` more often says how a test went.
    fn names_secret(&self, at: usize) -> bool {
        let is_name = |said: &str| {
            said.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '$'))
        };
        self.is_literal(at)
            && !self.is_secret_key(at)
            && self
                .said(at)
                .is_some_and(|said| is_name(&said) && is_secret(&said) && !said.eq_ignore_ascii_case("pass"))
    }

    /// Adds the other items of every row of `VALUES` with an item that is one of `keys`.
    fn in_rows(&self, pairs: &Pairs, keys: &[usize], found: &mut Vec<Range<usize>>) {
        if keys.is_empty() {
            return;
        }
        let end = self.pieces.len();
        let mut has_unclosed = false;
        for at in (0..end).filter(|at| self.word(*at, &["VALUES", "VALUE"])) {
            for row in self.rows(at + 1, end, pairs, &mut has_unclosed).items {
                self.beside_keys(&row, |item| is_one(keys, item.start) && self.is_whole(item), found);
            }
        }
    }

    /// Adds all of `items` when one of them `is_key`, but for that one when it is alone.
    fn beside_keys(
        &self,
        items: &[Range<usize>],
        is_key: impl Fn(&Range<usize>) -> bool,
        found: &mut Vec<Range<usize>>,
    ) {
        let places: Vec<usize> = (0..items.len()).filter(|place| is_key(&items[*place])).collect();
        let Some(first) = places.first() else { return };
        let others = items.iter().enumerate();
        found.extend(
            others
                .filter(|(place, _)| places.len() > 1 || place != first)
                .map(|(_, item)| item.clone()),
        );
    }

    /// Whether `item` is one literal, also with a cast after it.
    fn is_whole(&self, item: &Range<usize>) -> bool {
        let next = self.joined(item.start);
        next == item.end || (self.symbol(next, ":") && self.symbol(next + 1, ":"))
    }

    /// Adds the assignments of every `SET`, and of `ON DUPLICATE KEY UPDATE`, when one of `keys`
    /// stands elsewhere in what they are part of; and the value of a column in single quotes with
    /// a secret's name, which SQLite reads as one.
    fn in_assignments(&self, pairs: &Pairs, keys: &[usize], found: &mut Vec<Range<usize>>) {
        let end = self.pieces.len();
        let mut open = Vec::new();
        for at in 0..end {
            if self.symbol(at, "(") {
                open.push(at);
            } else if self.symbol(at, ")") {
                open.pop();
            }
            let is_update = self.word(at, &["UPDATE"]) && self.word_before(at, 2, &["DUPLICATE"]);
            if !is_update && !self.word(at, &["SET"]) {
                continue;
            }
            let items = self.assignments(at + 1, pairs);
            for item in &items {
                found.extend(self.value_of_quoted_secret(item, pairs));
            }
            let part = open
                .last()
                .map_or(0..end, |open| *open..pairs.close(*open).unwrap_or(end));
            let assigned = at..items.last().map_or(at, |item| item.end);
            let among = |range: Range<usize>| {
                keys.partition_point(|key| *key < range.end) > keys.partition_point(|key| *key < range.start)
            };
            if among(part.start..assigned.start) || among(assigned.end..part.end) {
                found.push(assigned);
            } else if self.is_insert(at, pairs) {
                let is_key = |item: &Range<usize>| {
                    self.given(item, pairs)
                        .is_some_and(|value| is_one(keys, value) && self.is_whole(&(value..item.end)))
                };
                self.beside_keys(&items, is_key, found);
            }
        }
    }

    /// The assignments from `at` on, up to the clause after them.
    fn assignments(&self, mut at: usize, pairs: &Pairs) -> Vec<Range<usize>> {
        let mut items = Vec::new();
        let mut start = at;
        let mut brackets = 0_usize;
        while at < self.pieces.len() && !self.ends_assignments(at) {
            if self.symbol(at, "[") {
                brackets += 1;
            } else if self.symbol(at, "]") {
                brackets = brackets.saturating_sub(1);
            } else if brackets == 0 && self.symbol(at, ",") {
                items.push(start..at);
                start = at + 1;
            }
            at = pairs.close(at).unwrap_or(at) + 1;
        }
        items.push(start..at);
        items
    }

    fn ends_assignments(&self, at: usize) -> bool {
        self.symbol(at, ")")
            || self.word(at, &["WHERE", "RETURNING", "SET", "DUPLICATE"])
            || (self.word(at, &["FROM"]) && !self.word_before(at, 1, &["DISTINCT"]))
            || (self.word(at, &["ON"]) && self.word(at + 1, &["DUPLICATE", "CONFLICT"]))
            || (self.word(at, &["WHEN"]) && self.word(at + 1, &["MATCHED"]))
            || (self.word(at, &["WHEN"]) && self.word(at + 1, &["NOT"]) && self.word(at + 2, &["MATCHED"]))
    }

    /// Where the value starts in the assignment `item`.
    fn given(&self, item: &Range<usize>, pairs: &Pairs) -> Option<usize> {
        let mut at = item.start;
        while at < item.end {
            if self.symbol(at, "=") {
                return Some(at + 1);
            }
            at = pairs.close(at).unwrap_or(at) + 1;
        }
        None
    }

    /// The value in the assignment `item` when what it is given to has a secret's name in single
    /// quotes, alone or in a list.
    fn value_of_quoted_secret(&self, item: &Range<usize>, pairs: &Pairs) -> Option<Range<usize>> {
        let start = if self.symbol(item.start, "(") {
            item.start + 1
        } else {
            item.start
        };
        let value = self.given(item, pairs)?;
        (start..value)
            .take_while(|at| !self.symbol(*at, "("))
            .any(|at| self.is_literal(at) && is_secret(&self.content(at)))
            .then_some(value..item.end)
    }
}

fn is_one(keys: &[usize], at: usize) -> bool {
    keys.binary_search(&at).is_ok()
}
