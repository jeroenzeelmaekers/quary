//! Changes a database only makes by making the table again.

use crate::dialect::single_quoted;

use super::Caution;

/// The statements that take the place of a table by a changed copy of it, for the changes a database
/// has no statement for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rebuild {
    /// What the statements need and a transaction cannot change.
    pub settings: Vec<Setting>,
    /// They run before those of the changes that are not in `done`, and leave the table under the name
    /// it has.
    pub statements: Vec<String>,
    /// The staged changes, by their index, that the statements make.
    pub done: Vec<usize>,
    pub checks: Vec<Proof>,
    pub cautions: Vec<Caution>,
    /// Names the statements use for the table for a while, each with the name the user knows it by,
    /// which takes its place in an error.
    pub names: Vec<(String, String)>,
}

/// A setting of the session that a commit changes before its transaction and puts back after it,
/// whatever happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    /// What the user knows it by.
    pub name: String,
    /// The statement that returns its value.
    pub read: String,
    /// What stands before ` = value` in the statement that changes it.
    pub write: String,
    /// As the server prints it.
    pub value: String,
    /// Whether the value is written between quotes.
    pub is_text: bool,
    /// For a value that is a list of words with commas between them, in any order: the words that stay when
    /// the session has them. Empty for any other value.
    pub keeps: &'static [&'static str],
}

impl Setting {
    /// One whose name alone is the statement that reads it, as SQLite's `PRAGMA foreign_keys` is.
    pub fn named(name: &str, value: &str) -> Setting {
        Setting {
            name: name.to_owned(),
            read: name.to_owned(),
            write: name.to_owned(),
            value: value.to_owned(),
            is_text: false,
            keeps: &[],
        }
    }

    /// What a commit sets where the setting `was` this.
    pub(super) fn wanted(&self, was: &str) -> String {
        let kept = was.split(',').filter(|word| self.keeps.contains(word));
        let words: Vec<&str> = std::iter::once(self.value.as_str()).chain(kept).collect();
        words.join(",")
    }

    /// Whether both values say the same.
    pub(super) fn is_same(&self, one: &str, other: &str) -> bool {
        let sorted = |value: &str| {
            let mut words: Vec<String> = value.split(',').map(str::to_owned).collect();
            words.sort_unstable();
            words
        };
        one == other || (!self.keeps.is_empty() && sorted(one) == sorted(other))
    }

    pub(super) fn to(&self, value: &str) -> String {
        if self.is_text {
            format!("{} = {}", self.write, single_quoted(value))
        } else {
            format!("{} = {value}", self.write)
        }
    }
}

/// A statement that proves nothing is lost or left broken. One that finds something wrong stops the
/// commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof {
    /// How many statements run before it, `None` for all of them.
    pub after: Option<usize>,
    pub sql: String,
    /// Whether a row says what is wrong, in its first value. Otherwise it only has to run, whatever it
    /// returns.
    pub rows_tell: bool,
    /// What it means when the database does not understand it (an SQLSTATE of class 42), `None` to give
    /// only the database's own words. Any other error is not about the change and stays as it is.
    pub refused: Option<String>,
}
