//! The statements that ran on a connection: what is kept of each, the caps that keep the list
//! bounded, searching it, and its file.

mod file;
mod ledger;
mod passwords;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::collections::vec_deque;

use serde::{Deserialize, Serialize};

use crate::connection::{Timestamp, UnknownFields};
use crate::split::Flavor;

pub use file::{HistoryFile, Stored};
pub use ledger::{Ledger, Write};
pub use passwords::{Cleaned, LEFT_OUT, MESSAGE_LEFT_OUT, hide_passwords, is_secret};

/// How much of a server's message an entry keeps, in characters.
const MESSAGE: usize = 2_000;

/// One statement that ran. Its results are never part of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// When it started.
    pub at: Timestamp,
    pub sql: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
    /// How long it ran, in milliseconds.
    pub took_ms: u64,
    /// How many rows it returned or changed, for a statement that counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u64>,
    /// The server's message, for a statement that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The query a function ran when the statement failed in it, which says what of the message is a
    /// password. It is never kept.
    #[serde(skip)]
    pub internal: Option<String>,
    /// Whether it was stopped before it ended.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    /// Whether it was a `COMMIT` the server turned into a rollback.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rolled_back: bool,
    /// Whether the row cap stopped its result short, so it had more rows than `rows` says.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub capped: bool,
    /// What a newer version wrote beside these, kept as it is.
    #[serde(flatten)]
    pub unknown: UnknownFields,
}

impl Entry {
    /// `sql`, started at `at`, with nothing known yet of how it ended.
    pub fn new(at: Timestamp, sql: impl Into<String>) -> Entry {
        Entry {
            at,
            sql: sql.into(),
            database: None,
            took_ms: 0,
            rows: None,
            error: None,
            internal: None,
            cancelled: false,
            rolled_back: false,
            capped: false,
            unknown: UnknownFields::new(),
        }
    }

    /// The entry as a history may keep it: without the passwords in its SQL and its error, and
    /// with the start of a long error. `None` for SQL too long for any history.
    pub fn without_passwords(self, flavor: Flavor) -> Option<Entry> {
        let clean = hide_passwords(&self.sql, flavor)?;
        let internal = self.internal.as_deref();
        let error = self.error.map(|error| clean.message(&error, internal));
        Some(Entry {
            error: error.map(|error| error.chars().take(MESSAGE).collect()),
            internal: None,
            sql: clean.sql,
            ..self
        })
    }

    /// The entry as one line of the history file, with its line feed.
    fn line(&self) -> Option<String> {
        let mut line = serde_json::to_string(self).ok()?;
        line.push('\n');
        Some(line)
    }
}

/// How much a history keeps. The oldest entries go first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub entries: usize,
    /// The size of the entries as lines of the file.
    pub bytes: usize,
    /// The longest line kept: a larger statement is left out whole, since half of one is of no
    /// use in an editor.
    pub line: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            entries: 5_000,
            bytes: 4 * 1024 * 1024,
            line: passwords::LONGEST,
        }
    }
}

/// An entry and the id it goes by while the app runs, which no other entry of its history gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub id: u64,
    pub entry: Entry,
    bytes: usize,
}

/// The entries of one connection, oldest first, within their [`Limits`].
#[derive(Debug, Default)]
pub struct History {
    limits: Limits,
    records: VecDeque<Record>,
    bytes: usize,
    next_id: u64,
}

impl History {
    pub fn new(limits: Limits) -> History {
        History {
            limits,
            ..History::default()
        }
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn get(&self, id: u64) -> Option<&Record> {
        self.records.iter().find(|record| record.id == id)
    }

    /// Adds the newest entry, dropping the oldest ones over the limits, and returns its line of
    /// the file; `None` for one too long to keep.
    pub fn push(&mut self, entry: Entry) -> Option<String> {
        let line = entry.line().filter(|line| line.len() <= self.limits.line)?;
        let record = self.record(entry, line.len());
        self.bytes += record.bytes;
        self.records.push_back(record);
        while self.records.len() > self.limits.entries || self.bytes > self.limits.bytes {
            let Some(oldest) = self.records.pop_front() else { break };
            self.bytes -= oldest.bytes;
        }
        Some(line)
    }

    /// Puts entries older than the ones it holds, themselves oldest first, before them: as many
    /// of the newest as the limits leave room for.
    fn prepend(&mut self, entries: Vec<Entry>) {
        for entry in entries.into_iter().rev() {
            let Some(bytes) = entry.line().map(|line| line.len()) else {
                continue;
            };
            if bytes > self.limits.line {
                continue;
            }
            if self.records.len() >= self.limits.entries || self.bytes + bytes > self.limits.bytes {
                return;
            }
            let record = self.record(entry, bytes);
            self.bytes += bytes;
            self.records.push_front(record);
        }
    }

    fn record(&mut self, entry: Entry, bytes: usize) -> Record {
        let id = self.next_id;
        self.next_id += 1;
        Record { id, entry, bytes }
    }

    fn remove(&mut self, id: u64) -> bool {
        let Some(index) = self.records.iter().position(|record| record.id == id) else {
            return false;
        };
        if let Some(record) = self.records.remove(index) {
            self.bytes -= record.bytes;
        }
        true
    }

    fn clear(&mut self) {
        self.records.clear();
        self.bytes = 0;
    }

    /// The entries after the `skipped` oldest as the file holds them, oldest first.
    fn lines(&self, skipped: usize) -> String {
        let records = self.records.iter().skip(skipped);
        records.filter_map(|record| record.entry.line()).collect()
    }

    /// The entries whose SQL holds every word of `query`, in any order and case, newest first;
    /// all of them for an empty one.
    pub fn search<'a>(&'a self, query: &str) -> Matches<'a> {
        Matches {
            records: self.records.iter().rev(),
            words: query.split_whitespace().map(str::to_lowercase).collect(),
        }
    }
}

/// What [`History::search`] found.
pub struct Matches<'a> {
    records: std::iter::Rev<vec_deque::Iter<'a, Record>>,
    words: Vec<String>,
}

impl<'a> Iterator for Matches<'a> {
    type Item = &'a Record;

    fn next(&mut self) -> Option<&'a Record> {
        let words = &self.words;
        self.records
            .find(|record| words.iter().all(|word| holds(&record.entry.sql, word)))
    }
}

/// Whether `text` holds the lowercase `word` in any case.
fn holds(text: &str, word: &str) -> bool {
    if !word.is_ascii() {
        return text.to_lowercase().contains(word);
    }
    let (text, word) = (text.as_bytes(), word.as_bytes());
    text.windows(word.len().max(1))
        .any(|window| window.eq_ignore_ascii_case(word))
}
