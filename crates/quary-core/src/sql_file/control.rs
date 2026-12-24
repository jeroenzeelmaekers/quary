//! What the statements of a file do to its transactions, and the psql commands among them.

use crate::error::DbError;
use crate::split::{Flavor, Syntax, TokenKind, tokens};

/// The words of a statement that say what it does to a transaction: `ROLLBACK WORK TO SAVEPOINT a`.
const WORDS: usize = 5;

/// How a file in another encoding is made to run. Saving it as UTF-8 is not enough: a dump says
/// which encoding it is in, and the server would turn its text into something else without an error.
pub const AS_UTF8: &str =
    "Save the file as UTF-8, change its SET client_encoding line, if it has one, to 'UTF8', and run it again.";

/// A statement that begins or ends a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Begin,
    /// `COMMIT`, `END` or `PREPARE TRANSACTION`, and whether `AND CHAIN` begins another.
    Commit {
        chains: bool,
    },
    Rollback {
        chains: bool,
    },
    /// Goes back to a savepoint, which mends a failed transaction without ending it.
    RollbackTo,
}

impl Control {
    /// What `text`, which starts with `keyword`, does to the transaction.
    pub fn of(keyword: &str, text: &str, syntax: Syntax) -> Option<Control> {
        let verb = ["BEGIN", "START", "COMMIT", "END", "ROLLBACK", "ABORT", "PREPARE"]
            .into_iter()
            .find(|verb| verb.eq_ignore_ascii_case(keyword))?;
        let words: Vec<String> = tokens(text, syntax)
            .filter(|token| token.kind != TokenKind::Comment)
            .take_while(|token| token.kind == TokenKind::Word)
            .take(WORDS)
            .map(|token| token.text(text).to_ascii_uppercase())
            .collect();
        let has = |word: &str| words.iter().skip(1).any(|w| w == word);
        let chains = has("CHAIN") && !has("NO");
        match verb {
            "BEGIN" => Some(Control::Begin),
            "START" => has("TRANSACTION").then_some(Control::Begin),
            "PREPARE" => (words.get(1)? == "TRANSACTION").then_some(Control::Commit { chains: false }),
            _ if has("PREPARED") => None,
            "COMMIT" | "END" => Some(Control::Commit { chains }),
            _ if has("TO") => Some(Control::RollbackTo),
            _ => Some(Control::Rollback { chains }),
        }
    }

    pub fn commits(self) -> bool {
        matches!(self, Control::Commit { .. })
    }

    /// Why the statement cannot run inside the transaction around the whole file: it would end it
    /// halfway. A `BEGIN` is refused as well, so that a file is stopped where its own transaction
    /// starts instead of where it ends, hours later.
    pub fn refused_in_single_transaction(self, keyword: &str) -> Option<DbError> {
        if self == Control::RollbackTo {
            return None;
        }
        let keyword = keyword.to_ascii_uppercase();
        Some(DbError {
            hint: Some("Run it without the single transaction.".into()),
            ..DbError::new(format!("The file has transactions of its own ({keyword})"))
        })
    }
}

/// The transaction the file itself began, followed through its statements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transaction {
    pub is_open: bool,
    /// A statement in it failed, so the server refuses everything until it ends.
    has_failed: bool,
}

impl Transaction {
    pub fn has_failed(self) -> bool {
        self.has_failed
    }

    /// Whether the server answers `control` with a rollback, though it asks for a commit.
    pub fn rolls_back(self, control: Option<Control>) -> bool {
        self.is_open && self.has_failed && control.is_some_and(Control::commits)
    }

    /// Follows a statement that ran, or that failed. Only Postgres lets an error fail the whole
    /// transaction.
    pub fn after(&mut self, control: Option<Control>, flavor: Flavor, ran: bool) {
        match control {
            Some(Control::Commit { chains } | Control::Rollback { chains }) => {
                *self = Transaction {
                    is_open: self.is_open && chains && ran,
                    has_failed: false,
                };
            }
            Some(Control::Begin) if ran => self.is_open = true,
            Some(Control::RollbackTo) if ran => self.has_failed = false,
            _ if !ran => self.has_failed = self.is_open && flavor == Flavor::Postgres,
            _ => {}
        }
    }
}

/// The first psql command in `text`, with its place: SQL has no backslash outside quotes. Only psql
/// runs these, and one such as `\connect` decides where everything after it goes, so none is guessed
/// at or skipped.
pub fn psql_command(text: &str, syntax: Syntax) -> Option<(usize, DbError)> {
    if syntax.flavor != Flavor::Postgres || !text.contains('\\') {
        return None;
    }
    let at = tokens(text, syntax)
        .find(|token| token.kind == TokenKind::Symbol && token.text(text) == "\\")?
        .range
        .start;
    let name = text.get(at..)?.split_whitespace().next()?;
    let name: String = name.chars().take(20).collect();
    let error = DbError {
        hint: Some("Take it out, or run the file with psql.".into()),
        ..DbError::new(format!(
            "{name} is a command of psql, not SQL, so the run stopped there"
        ))
    };
    Some((at, error))
}

/// Why the text after `text` would be stored wrong, when it tells the server that the file is not
/// UTF-8: `SET client_encoding = 'LATIN1'`, `SET NAMES 'LATIN1'`, or a call of `set_config` that
/// does the same, anywhere in the statement.
pub fn foreign_encoding(text: &str, syntax: Syntax) -> Option<DbError> {
    if syntax.flavor != Flavor::Postgres || text.len() > super::SETTING_BYTES {
        return None;
    }
    let encoding = encoding_set(text, syntax).or_else(|| encoding_configured(text, syntax))?;
    let encoding: String = encoding.chars().take(20).collect();
    Some(DbError {
        hint: Some(AS_UTF8.into()),
        ..DbError::new(format!(
            "The file says that its text is {encoding}, and Quary runs only UTF-8"
        ))
    })
}

fn is(word: &str, name: &str) -> bool {
    word.eq_ignore_ascii_case(name)
}

fn words(text: &str, syntax: Syntax) -> impl Iterator<Item = &str> {
    tokens(text, syntax)
        .filter(|token| token.kind != TokenKind::Comment)
        .map(move |token| token.text(text))
}

/// What a string or a name stands for, without its quotes and the `E` before them.
fn unquoted(word: &str) -> &str {
    let string = word.strip_prefix(['e', 'E']).filter(|rest| rest.starts_with('\''));
    string.unwrap_or(word).trim_matches(['\'', '"'])
}

/// The encoding `word` names, unless it is the UTF-8 the file is sent in.
fn unless_utf8(word: &str) -> Option<&str> {
    let encoding = unquoted(word);
    let plain: String = encoding.chars().filter(char::is_ascii_alphanumeric).collect();
    let is_utf8 = ["utf8", "unicode", "default"].iter().any(|name| is(&plain, name));
    (!is_utf8).then_some(encoding)
}

/// The encoding a `SET` changes to.
fn encoding_set(text: &str, syntax: Syntax) -> Option<&str> {
    let mut words = words(text, syntax);
    if !is(words.next()?, "set") {
        return None;
    }
    let mut setting = words.next()?;
    if is(setting, "session") || is(setting, "local") {
        setting = words.next()?;
    }
    if is(unquoted(setting), "client_encoding") {
        words.next()?;
    } else if !is(setting, "names") {
        return None;
    }
    unless_utf8(words.next()?)
}

/// The encoding a `set_config('client_encoding', …)` in the statement changes to.
fn encoding_configured(text: &str, syntax: Syntax) -> Option<&str> {
    const CALL: &str = "set_config";
    let mut parts = text.as_bytes().windows(CALL.len());
    if !parts.any(|part| part.eq_ignore_ascii_case(CALL.as_bytes())) {
        return None;
    }
    let words: Vec<&str> = words(text, syntax).collect();
    words.windows(5).find_map(|part| match part {
        [call, "(", setting, ",", encoding] if is(unquoted(call), CALL) && is(unquoted(setting), "client_encoding") => {
            unless_utf8(encoding)
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::split::split;

    fn control(sql: &str) -> Option<Control> {
        let statement = split(sql, Flavor::Postgres).into_iter().next()?;
        let keyword = statement.first_keyword(sql).unwrap_or_default();
        Control::of(keyword, statement.text(sql), Flavor::Postgres.into())
    }

    #[test]
    fn a_statement_that_begins_or_ends_a_transaction_is_told_from_the_others() {
        let commit = |chains| Some(Control::Commit { chains });
        let rollback = |chains| Some(Control::Rollback { chains });
        for (sql, expected) in [
            ("BEGIN", Some(Control::Begin)),
            ("begin isolation level serializable", Some(Control::Begin)),
            ("START TRANSACTION READ ONLY", Some(Control::Begin)),
            ("COMMIT", commit(false)),
            ("commit work and chain", commit(true)),
            ("COMMIT AND NO CHAIN", commit(false)),
            ("END", commit(false)),
            ("PREPARE TRANSACTION 'a'", commit(false)),
            ("ROLLBACK", rollback(false)),
            ("ABORT", rollback(false)),
            ("ROLLBACK /* all */ AND CHAIN", rollback(true)),
            ("ROLLBACK TO a", Some(Control::RollbackTo)),
            ("rollback work to savepoint a", Some(Control::RollbackTo)),
            ("COMMIT PREPARED 'a'", None),
            ("ROLLBACK PREPARED 'a'", None),
            ("PREPARE q AS SELECT 1", None),
            ("SAVEPOINT a", None),
            ("SELECT 'commit'", None),
        ] {
            assert_eq!(control(sql), expected, "{sql}");
        }
    }

    #[test]
    fn a_failed_transaction_rolls_back_at_its_commit_unless_a_savepoint_mended_it() {
        let postgres = Flavor::Postgres;
        let commit = Some(Control::Commit { chains: false });
        let mut transaction = Transaction::default();
        transaction.after(None, postgres, false);
        assert!(
            !transaction.rolls_back(commit),
            "an error outside a transaction fails none"
        );
        transaction.after(Some(Control::Begin), postgres, true);
        transaction.after(None, postgres, false);
        assert!(transaction.rolls_back(commit));
        transaction.after(Some(Control::RollbackTo), postgres, true);
        assert!(!transaction.rolls_back(commit));
        transaction.after(None, postgres, false);
        transaction.after(commit, postgres, true);
        assert_eq!(transaction, Transaction::default());
        transaction.after(Some(Control::Begin), Flavor::MySql, true);
        transaction.after(None, Flavor::MySql, false);
        assert!(
            !transaction.rolls_back(commit),
            "MySQL keeps the rest of the transaction"
        );
    }

    #[test]
    fn a_chained_transaction_stays_open() {
        let mut transaction = Transaction::default();
        transaction.after(Some(Control::Begin), Flavor::Postgres, true);
        transaction.after(Some(Control::Commit { chains: true }), Flavor::Postgres, true);
        assert!(transaction.is_open);
        transaction.after(Some(Control::Rollback { chains: false }), Flavor::Postgres, true);
        assert!(!transaction.is_open);
    }

    #[test]
    fn a_psql_command_is_found_anywhere_outside_a_string_or_a_comment() {
        let found = |sql: &str| psql_command(sql, Flavor::Postgres.into()).map(|(at, _)| at);
        assert_eq!(found("\\connect shop\n\nSET a = 1"), Some(0));
        assert_eq!(found("SELECT 1\n  \\echo done"), Some(11));
        assert_eq!(found("SELECT 'a\\b' \\gexec\nINSERT INTO t VALUES (1)"), Some(13));
        assert_eq!(found("SELECT 1\\"), Some(8), "what psql's \\; leaves");
        for sql in [
            "SELECT 'a\n\\connect b'",
            "SELECT $$\n\\connect b$$",
            "SELECT 1 /*\n\\connect b\n*/",
            "SELECT 'a\\b'",
        ] {
            assert_eq!(found(sql), None, "{sql}");
        }
        assert_eq!(psql_command("\\connect", Flavor::MySql.into()), None);
    }

    #[test]
    fn a_file_that_says_it_is_not_utf_8_is_refused() {
        let refused = |sql: &str| foreign_encoding(sql, Flavor::Postgres.into());
        for sql in [
            "SET client_encoding = 'LATIN1'",
            "set session client_encoding to win1252",
            "SET LOCAL \"client_encoding\" = \"SQL_ASCII\"",
            "SET /* old */ NAMES 'latin1'",
            "SELECT set_config('client_encoding', 'LATIN1', false)",
            "SELECT 1, pg_catalog.\"set_config\"( 'Client_Encoding' /* old */, E'win1252', true), now()",
            "SELECT set_config('client_encoding', 'UTF8', true), set_config('client_encoding', 'LATIN1', true)",
        ] {
            let hint = refused(sql).and_then(|error| error.hint).unwrap_or_default();
            assert!(hint.contains("client_encoding"), "{sql}");
        }
        let error = refused("SET client_encoding = 'LATIN1'").expect("it is refused");
        assert!(error.message.contains("LATIN1"), "{error}");
        for sql in [
            "SET client_encoding = 'UTF8'",
            "SET client_encoding TO 'utf-8'",
            "SET NAMES 'UNICODE'",
            "SET NAMES",
            "SET client_encoding TO DEFAULT",
            "SET search_path = latin1",
            "SELECT 'SET client_encoding = LATIN1'",
            "SET client_encoding = E'UTF8'",
            "SELECT set_config('client_encoding', 'UTF8', false)",
            "SELECT pg_catalog.set_config('search_path', '', false)",
            "SELECT 'set_config(''client_encoding'', ''LATIN1'', false)'",
        ] {
            assert_eq!(refused(sql), None, "{sql}");
        }
    }
}
