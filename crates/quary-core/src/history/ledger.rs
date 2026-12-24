//! A history and what its file still has to be told, so the file can be written elsewhere.

use super::{Entry, History, Limits, Stored};

/// What brings the file up to date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Write {
    /// Lines to add at the end.
    Append(String),
    /// The whole file.
    Replace(String),
    /// Nothing is left to keep, so neither is the file.
    Remove,
}

/// A [`History`] and the changes its file does not hold yet.
#[derive(Debug, Default)]
pub struct Ledger {
    history: History,
    limits: Limits,
    /// Lines pushed since the last write.
    pending: String,
    pending_lines: usize,
    /// The file holds more than its last lines wrong, so it is written again whole.
    rewrite: bool,
    /// What the file held before was cleared before it was read.
    forgotten: bool,
    stored_bytes: usize,
    stored_lines: usize,
}

impl Ledger {
    pub fn new(limits: Limits) -> Ledger {
        Ledger {
            history: History::new(limits),
            limits,
            ..Ledger::default()
        }
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    /// Adds the newest entry; `false` for one too long to keep.
    pub fn push(&mut self, entry: Entry) -> bool {
        let Some(line) = self.history.push(entry) else {
            return false;
        };
        self.pending.push_str(&line);
        self.pending_lines += 1;
        true
    }

    /// Takes in what the file held, as older than everything pushed so far.
    pub fn loaded(&mut self, stored: Stored) {
        self.stored_bytes = stored.bytes;
        self.stored_lines = stored.lines;
        self.rewrite |= !stored.intact;
        if !self.forgotten {
            self.history.prepend(stored.entries);
        }
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let removed = self.history.remove(id);
        self.rewrite |= removed;
        removed
    }

    /// Forgets every entry, those the file holds and were not read yet with them.
    pub fn clear(&mut self) {
        self.history.clear();
        self.rewrite = true;
        self.forgotten = true;
    }

    /// The last write failed and may have left part of it behind.
    pub fn write_failed(&mut self) {
        self.rewrite = true;
    }

    /// What to write now; `None` when the file is up to date. Entries the limits dropped stay in
    /// the file until they are a tenth of it, so most writes only add lines.
    pub fn take_write(&mut self) -> Option<Write> {
        let pending = std::mem::take(&mut self.pending);
        let lines = std::mem::take(&mut self.pending_lines);
        let (bytes, count) = (self.stored_bytes + pending.len(), self.stored_lines + lines);
        let over = bytes > self.limits.bytes + self.limits.bytes / 10
            || count > self.limits.entries + self.limits.entries / 10;
        if self.rewrite || over {
            self.rewrite = false;
            self.stored_bytes = self.history.bytes;
            self.stored_lines = self.history.len();
            return Some(match self.history.is_empty() {
                true => Write::Remove,
                false => Write::Replace(self.history.lines()),
            });
        }
        if pending.is_empty() {
            return None;
        }
        self.stored_bytes = bytes;
        self.stored_lines = count;
        Some(Write::Append(pending))
    }
}
