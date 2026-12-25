use std::ops::Range;

use super::splitter::{LOOKAHEAD, Splitter, Step};
use super::{Flavor, Syntax};

/// The bytes a [`StatementFinder`] may read for one key press.
pub const TYPING_BUDGET: usize = 1024 * 1024;

const CHECKPOINT_EVERY: usize = 64 * 1024;
const LONGEST_STATEMENT: usize = 256 * 1024;

/// Finds the text around a caret in a script that is being edited, without reading the whole
/// script again after every key press: it keeps the splitter's place every 64 KB and starts from
/// the last one the edit left valid.
pub struct StatementFinder {
    syntax: Syntax,
    known: Vec<u8>,
    checkpoints: Vec<Splitter>,
    ran_short: bool,
    #[cfg(test)]
    pub(super) read: usize,
}

impl Default for StatementFinder {
    fn default() -> StatementFinder {
        StatementFinder::new(Flavor::default())
    }
}

impl StatementFinder {
    pub fn new(syntax: impl Into<Syntax>) -> StatementFinder {
        let syntax = syntax.into();
        StatementFinder {
            syntax,
            known: Vec::new(),
            checkpoints: vec![Splitter::new(syntax)],
            ran_short: false,
            #[cfg(test)]
            read: 0,
        }
    }

    /// Whether the last call found nothing because it read all of its budget before the end of the
    /// caret's statement.
    pub fn ran_short(&self) -> bool {
        self.ran_short
    }

    /// The bytes between the end of the statement before `caret` and the end of the caret's own,
    /// comments and a terminator included. A caret right behind a terminator belongs to what
    /// follows it. Both ends are char boundaries.
    ///
    /// `None` when the caret is in the rows of a `COPY … FROM stdin`, when its statement starts
    /// more than 256 KB before it, or when finding it takes reading more than `budget` bytes. The
    /// statements read count for the next call, so asking again gets further; behind one statement
    /// longer than `budget` it does not.
    pub fn around(
        &mut self,
        sql: &str,
        syntax: impl Into<Syntax>,
        caret: usize,
        budget: usize,
    ) -> Option<Range<usize>> {
        let syntax = syntax.into();
        if syntax != self.syntax {
            *self = StatementFinder::new(syntax);
        }
        self.ran_short = false;
        let bytes = sql.as_bytes();
        let caret = caret.min(bytes.len());
        self.forget_after(common_prefix(&self.known, bytes));
        let from = self.checkpoints.partition_point(|kept| kept.at() <= caret);
        let mut splitter = self.checkpoints.get(from.checked_sub(1)?)?.clone();
        let limit = splitter.at().saturating_add(budget).min(bytes.len());
        let (seen, is_whole) = (&bytes[..limit], limit == bytes.len());
        self.ran_short = !is_whole && caret >= limit;
        let mut start = splitter.at();
        #[cfg(test)]
        let began = start;
        let end = loop {
            match splitter.step(seen, is_whole) {
                Step::Statement(statement) => {
                    let at = splitter.at();
                    if caret < at || splitter.has_ended() {
                        break at;
                    }
                    start = at;
                    let line_decided = statement.copy_data.is_some() && !splitter.in_copy_data();
                    if !line_decided {
                        self.keep(&splitter, bytes);
                    }
                }
                Step::CopyData(_) => {
                    let at = splitter.at();
                    if caret < at || at == bytes.len() {
                        return None;
                    }
                    start = at;
                    self.keep(&splitter, bytes);
                }
                Step::NeedsMore if splitter.in_copy_data() => return None,
                Step::NeedsMore | Step::Finished => break limit,
            }
        };
        #[cfg(test)]
        {
            self.read = splitter.at() - began;
        }
        if caret > end || caret - start > LONGEST_STATEMENT || (caret == end && !is_whole) {
            return None;
        }
        Some(start..floor(sql, end.min(start + 2 * LONGEST_STATEMENT)))
    }

    fn forget_after(&mut self, common: usize) {
        self.known.truncate(common);
        let valid = self
            .checkpoints
            .partition_point(|kept| kept.at() == 0 || kept.at() + LOOKAHEAD <= common);
        self.checkpoints.truncate(valid);
    }

    fn keep(&mut self, splitter: &Splitter, bytes: &[u8]) {
        let at = splitter.at();
        let last = self.checkpoints.last().map_or(0, Splitter::at);
        let end = at + LOOKAHEAD;
        if at < last + CHECKPOINT_EVERY || end > bytes.len() {
            return;
        }
        if let Some(more) = bytes.get(self.known.len()..end) {
            self.known.extend_from_slice(more);
        }
        self.checkpoints.push(splitter.clone());
    }
}

fn floor(sql: &str, at: usize) -> usize {
    (0..=at).rev().find(|&at| sql.is_char_boundary(at)).unwrap_or(0)
}

fn common_prefix(known: &[u8], bytes: &[u8]) -> usize {
    const BLOCK: usize = 4096;
    let same_blocks = known
        .chunks(BLOCK)
        .zip(bytes.chunks(BLOCK))
        .take_while(|(a, b)| a == b)
        .count();
    let at = (same_blocks * BLOCK).min(known.len()).min(bytes.len());
    let rest = known[at..].iter().zip(&bytes[at..]).take_while(|(a, b)| a == b);
    at + rest.count()
}
