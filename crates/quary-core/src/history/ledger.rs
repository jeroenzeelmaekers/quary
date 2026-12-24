//! A history and what its file still has to be told, so the file can be written elsewhere.

use super::{Entry, History, Limits, Stored};

/// What brings the file up to date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Write {
    /// Lines to add at the end.
    Append(Vec<u8>),
    /// The whole file.
    Replace(Vec<u8>),
    /// Nothing is left to keep, so neither is the file.
    Remove,
}

/// A [`History`] and the changes its file does not hold yet.
#[derive(Debug, Default)]
pub struct Ledger {
    history: History,
    limits: Limits,
    /// How many of the newest entries the file does not hold yet.
    unsaved: usize,
    /// The file's lines this version cannot read, which only clearing the history deletes.
    unread: Vec<u8>,
    /// The file's last line was cut short, so the next one starts on a line of its own.
    torn: bool,
    /// Adding lines is not enough, so the file is written again whole.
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

    /// Whether clearing would delete nothing: no entries, and no lines that cannot be read.
    pub fn is_empty(&self) -> bool {
        self.history.is_empty() && self.unread.is_empty()
    }

    /// Adds the newest entry; `false` for one too long to keep.
    pub fn push(&mut self, entry: Entry) -> bool {
        if self.history.push(entry).is_none() {
            return false;
        }
        self.unsaved = (self.unsaved + 1).min(self.history.len());
        true
    }

    /// Takes in what the file held, as older than everything pushed so far.
    pub fn loaded(&mut self, stored: Stored) {
        self.stored_bytes = stored.bytes;
        self.stored_lines = stored.entries.len();
        self.torn = !stored.intact;
        if !self.forgotten {
            self.history.prepend(stored.entries);
            self.unread = stored.unread;
        }
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let removed = self.history.remove(id);
        self.unsaved = self.unsaved.min(self.history.len());
        self.rewrite |= removed;
        removed
    }

    /// Forgets every entry and every line that cannot be read, those the file holds and were not
    /// read yet with them.
    pub fn clear(&mut self) {
        self.history.clear();
        self.unread = Vec::new();
        self.unsaved = 0;
        self.rewrite = true;
        self.forgotten = true;
    }

    /// The last write failed and may have left part of it behind.
    pub fn write_failed(&mut self) {
        self.rewrite = true;
    }

    /// What to write now; `None` when nothing changed, so reading a file never changes it.
    /// Entries the limits dropped stay in the file until they are a tenth of it, so most writes
    /// only add lines.
    pub fn take_write(&mut self) -> Option<Write> {
        let unsaved = std::mem::take(&mut self.unsaved);
        if unsaved == 0 && !self.rewrite {
            return None;
        }
        let lines = self.history.lines(self.history.len() - unsaved);
        let (bytes, count) = (self.stored_bytes + lines.len(), self.stored_lines + unsaved);
        let over = bytes > self.limits.bytes + self.limits.bytes / 10
            || count > self.limits.entries + self.limits.entries / 10;
        let torn = std::mem::take(&mut self.torn);
        if self.rewrite || over {
            self.rewrite = false;
            self.stored_bytes = self.history.bytes;
            self.stored_lines = self.history.len();
            let mut whole = self.unread.clone();
            whole.extend_from_slice(self.history.lines(0).as_bytes());
            return Some(match whole.is_empty() {
                true => Write::Remove,
                false => Write::Replace(whole),
            });
        }
        self.stored_bytes = bytes;
        self.stored_lines = count;
        let mut added = Vec::with_capacity(lines.len() + 1);
        if torn {
            added.push(b'\n');
        }
        added.extend_from_slice(lines.as_bytes());
        Some(Write::Append(added))
    }
}
