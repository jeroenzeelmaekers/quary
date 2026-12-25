//! The one piece of a table query that is the user's own SQL: a predicate typed into the filter
//! bar, placed in the `WHERE` clause as it is.
//!
//! # What is guaranteed
//!
//! A predicate that [`contained`] accepts is written between parentheses on lines of its own.
//! On every database Quary plans to speak (Postgres, MySQL, MariaDB, SQLite), and under either
//! setting of Postgres's `standard_conforming_strings`, the statement then either keeps its
//! shape, with the predicate as one parenthesised operand of the `WHERE` clause, or fails to
//! parse. The predicate cannot close the parenthesis it is wrapped in and carry on outside it,
//! cannot comment out the `ORDER BY` and `LIMIT` that follow, and cannot start a second
//! statement. Where the databases read the same text differently the check refuses the text
//! rather than guess, so it also refuses some SQL that one database would accept:
//!
//! - comments (`--`, `/* */`) and semicolons outside quotes;
//! - a quote after a backslash inside a string (`'it\'s'`; write `'it''s'`);
//! - Postgres dollar-quoted strings (`$$…$$`, `$tag$…$tag$`);
//! - a `#` with a line break after it (a comment in MySQL, an operator in Postgres); on the
//!   last line all it can hide is the rest of the predicate, never the wrapper's own line;
//! - nested square brackets, and round brackets that open inside `[…]` and close outside it;
//! - backticks or square brackets around text that only balances when they are read as quotes
//!   (MySQL and SQLite names), or only when they are not (Postgres operators and arrays).
//!
//! # What is not guaranteed
//!
//! The predicate is still SQL the user wrote, run with the connection's rights. It may hold
//! subqueries, read other tables, call functions with side effects, be slow, or be invalid and fail
//! on the server. A table tab runs it read-only and undoes the settings it changes, but no
//! transaction holds back a function that acts outside it, such as one that ends another session,
//! writes a file on the server or connects to another database. The check is lexical: it knows the
//! quoting and comment forms listed above and no others, so a database with a further form needs
//! the check extended first.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawWhereError {
    Nul,
    Comment,
    Semicolon,
    UnbalancedBracket,
    UnterminatedQuote,
    BackslashBeforeQuote,
    DollarQuote,
    HashBeforeLineBreak,
    NestedSquareBracket,
}

impl fmt::Display for RawWhereError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RawWhereError::Nul => "holds a NUL character",
            RawWhereError::Comment => "holds a comment",
            RawWhereError::Semicolon => "holds a semicolon outside quotes",
            RawWhereError::UnbalancedBracket => "has brackets that do not match",
            RawWhereError::UnterminatedQuote => "has a quote that is never closed",
            RawWhereError::BackslashBeforeQuote => "has a backslash before a quote; double the quote instead",
            RawWhereError::DollarQuote => "holds a dollar-quoted string; use single quotes",
            RawWhereError::HashBeforeLineBreak => "has a # followed by a line break; keep it on one line",
            RawWhereError::NestedSquareBracket => "has square brackets inside square brackets",
        })
    }
}

/// The predicate with the space around it removed, `None` when nothing is left, or why it
/// cannot be placed in a query. See the [module](self) for what acceptance means.
pub fn contained(raw: &str) -> Result<Option<&str>, RawWhereError> {
    let predicate = raw.trim();
    if predicate.is_empty() {
        return Ok(None);
    }
    for backticks in [Backticks::Quote, Backticks::Plain] {
        for brackets in [Brackets::Nest, Brackets::Quote] {
            scan(predicate.as_bytes(), backticks, brackets)?;
        }
    }
    Ok(Some(predicate))
}

/// The predicate as the operand it is guaranteed to stay.
pub fn wrapped(predicate: &str) -> String {
    format!("(\n{predicate}\n)")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Backticks {
    Quote,
    Plain,
}

/// Whether `[…]` is read as array syntax, as Postgres does, or as a quoted name that ends at
/// the next `]`, as SQLite does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Brackets {
    Nest,
    Quote,
}

fn scan(text: &[u8], backticks: Backticks, brackets: Brackets) -> Result<(), RawWhereError> {
    let mut open: Vec<u8> = Vec::new();
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        let next = text.get(at + 1).copied();
        match byte {
            0 => return Err(RawWhereError::Nul),
            b'\'' | b'"' => at = quote_end(text, at)?,
            b'`' if backticks == Backticks::Quote => at = quote_end(text, at)?,
            b'-' if next == Some(b'-') => return Err(RawWhereError::Comment),
            b'/' if next == Some(b'*') => return Err(RawWhereError::Comment),
            b';' => return Err(RawWhereError::Semicolon),
            b'$' if opens_dollar_quote(&text[at + 1..]) => return Err(RawWhereError::DollarQuote),
            b'#' if text[at..].iter().any(|b| matches!(b, b'\n' | b'\r')) => {
                return Err(RawWhereError::HashBeforeLineBreak);
            }
            b'[' if brackets == Brackets::Quote => {
                let length = text[at..].iter().position(|b| *b == b']');
                at += length.ok_or(RawWhereError::UnterminatedQuote)?;
            }
            b'[' if open.contains(&b'[') => return Err(RawWhereError::NestedSquareBracket),
            b'(' | b'[' => open.push(byte),
            b')' if open.pop() != Some(b'(') => return Err(RawWhereError::UnbalancedBracket),
            b']' if open.pop() != Some(b'[') => return Err(RawWhereError::UnbalancedBracket),
            _ => {}
        }
        at += 1;
    }
    if open.is_empty() {
        Ok(())
    } else {
        Err(RawWhereError::UnbalancedBracket)
    }
}

/// The index of the quote that closes the one at `start`. A quote written twice stands for
/// itself; one after a backslash closes the text on some databases and not on others.
fn quote_end(text: &[u8], start: usize) -> Result<usize, RawWhereError> {
    let quote = text[start];
    let mut at = start + 1;
    loop {
        match text.get(at) {
            None => return Err(RawWhereError::UnterminatedQuote),
            Some(0) => return Err(RawWhereError::Nul),
            Some(&byte) if byte == quote => {
                let backslashes = text[start + 1..at].iter().rev().take_while(|b| **b == b'\\').count();
                if quote != b'`' && backslashes % 2 == 1 {
                    return Err(RawWhereError::BackslashBeforeQuote);
                }
                if text.get(at + 1) != Some(&quote) {
                    return Ok(at);
                }
                at += 2;
            }
            Some(_) => at += 1,
        }
    }
}

fn opens_dollar_quote(after: &[u8]) -> bool {
    let tag = after
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || !b.is_ascii())
        .count();
    after.get(tag) == Some(&b'$')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_predicates_are_accepted_and_trimmed() {
        for predicate in [
            "id > 5",
            "name = 'O''Brien' AND (age BETWEEN 1 AND 9 OR age IS NULL)",
            "\"Order Lines\".\"qty\" <> -1",
            "note LIKE '%--%' OR note LIKE '%/*%' OR note = ';' OR note = ')' OR note = '$$'",
            "\"semi;colon\" = 1 AND \"dash--dash\" = 2 AND \"paren)\" = 3",
            "path LIKE 'C:\\\\temp\\\\%' OR path = 'a\\b'",
            "doc #>> '{a,b}' = 'x'",
            "(doc #> '{a}') IS NOT NULL",
            "tags[1] = 'a' AND grid[(1 + 1)] = 2 AND tags = ARRAY['a', 'b']",
            "id = $1 OR price > 10 - 2 OR a / b > 1",
            "`order` = 1 AND `we``ird` = 2",
            "name = 'multi\nline' AND\n  id IN (SELECT id FROM other WHERE x = 1)",
            "naïve = '日本語 ✓'",
            "EXISTS (SELECT 1 FROM t WHERE (a = 1) AND (b IN (1, 2)))",
            "doc['k'] = '1' AND [Order Lines] = 2 AND [a(b)] = 3",
            "x = '[' OR y = ']'",
        ] {
            assert_eq!(contained(predicate), Ok(Some(predicate)), "{predicate}");
        }
        assert_eq!(contained("  id > 5\n"), Ok(Some("id > 5")));
    }

    #[test]
    fn nothing_but_space_is_no_predicate() {
        for blank in ["", " ", "\n\t  \r\n"] {
            assert_eq!(contained(blank), Ok(None));
        }
    }

    #[test]
    fn text_that_could_leave_its_parentheses_is_refused() {
        use RawWhereError::*;
        let refused = [
            ("1=1) OR (1=1", UnbalancedBracket),
            ("1=1)", UnbalancedBracket),
            (")", UnbalancedBracket),
            ("(1=1", UnbalancedBracket),
            ("((1=1)", UnbalancedBracket),
            ("a IN (1, 2", UnbalancedBracket),
            ("tags[1) = 1", UnbalancedBracket),
            ("tags[(1] ) = 1", UnbalancedBracket),
            ("x = [ ( ] ) OR ( [ ) ]", UnbalancedBracket),
            ("a = ARRAY[[1, 2], [3, 4]]", NestedSquareBracket),
            ("[a'] = 1) OR (x = [b']", UnbalancedBracket),
            ("[a\"] = 1) OR (x = [b\"]", UnbalancedBracket),
            ("[a`] = 1) OR (x = [b`]", UnbalancedBracket),
            ("1=1 OR '[' = x) OR (y = ']'", UnbalancedBracket),
            ("x = [a(] OR y = [b)]", UnbalancedBracket),
            ("x = [a'] OR y = 1", UnterminatedQuote),
            ("tags = ARRAY['a]', 'b']", UnterminatedQuote),
            ("x = [open", UnbalancedBracket),
            ("1=1 -- the rest", Comment),
            ("1=1 --", Comment),
            ("1=1--", Comment),
            ("a--1 = 2", Comment),
            ("1=1 /* open", Comment),
            ("1=1 /* closed */", Comment),
            ("1=1 /*! ) OR ( */", Comment),
            ("1=1; DROP TABLE x", Semicolon),
            ("1=1;", Semicolon),
            ("name = 'open", UnterminatedQuote),
            ("name = 'it''s", UnterminatedQuote),
            ("\"open = 1", UnterminatedQuote),
            ("name = 'a' OR name = '", UnterminatedQuote),
            ("name = 'it\\'s'", BackslashBeforeQuote),
            ("name = '\\' ) OR ( name = '\\'", BackslashBeforeQuote),
            ("name = E'\\\\\\' OR 1=1 ) OR ( '", BackslashBeforeQuote),
            ("name = 'a\\''", BackslashBeforeQuote),
            ("name = \"a\\\" ) OR ( \\\"\"", BackslashBeforeQuote),
            ("a = $$'$$ ) OR ( $$'$$", DollarQuote),
            ("a = $$ ) OR ( $$", DollarQuote),
            ("a = $tag$ x $tag$", DollarQuote),
            ("a = $ü$ x $ü$", DollarQuote),
            ("a$$ = 1", DollarQuote),
            ("1=1 # (\n ) OR ( # )\n 1=1", HashBeforeLineBreak),
            ("doc #>> '{a}' = 'x'\nAND id = 1", HashBeforeLineBreak),
            ("1=1 #\r 2=2", HashBeforeLineBreak),
            ("a = 1 OR b = '\u{0}'", Nul),
            ("a = 1\u{0}", Nul),
        ];
        for (predicate, why) in refused {
            assert_eq!(contained(predicate), Err(why), "{predicate}");
        }
    }

    #[test]
    fn backticks_must_balance_both_as_quotes_and_as_plain_characters() {
        use RawWhereError::*;
        assert_eq!(contained("`a` = 1"), Ok(Some("`a` = 1")));
        assert_eq!(contained("`a(b)` = 1"), Ok(Some("`a(b)` = 1")));
        assert_eq!(contained("1=1 OR ` ) OR ( ` = 1"), Err(UnbalancedBracket));
        assert_eq!(contained("`a(` = 1"), Err(UnbalancedBracket));
        assert_eq!(contained("`a'` = 1"), Err(UnterminatedQuote));
        assert_eq!(contained("' ` ' = `b"), Err(UnterminatedQuote));
        assert_eq!(contained("`a;` = 1"), Err(Semicolon));
        assert_eq!(contained("`a--` = 1"), Err(Comment));
    }

    #[test]
    fn a_backslash_only_matters_right_before_a_quote() {
        assert!(contained("a = '\\\\'").is_ok());
        assert!(contained("a = '\\\\\\\\' AND b = 'x\\y'").is_ok());
        assert!(contained("a LIKE '%\\_%'").is_ok());
        assert_eq!(contained("a = '\\\\\\'"), Err(RawWhereError::BackslashBeforeQuote));
        assert_eq!(contained("a = \\'b\\'"), Err(RawWhereError::BackslashBeforeQuote));
    }

    #[test]
    fn a_hash_on_the_last_line_cannot_hide_what_follows_the_predicate() {
        assert!(contained("a = 1 # trailing words").is_ok());
        assert!(contained("a = 1\nAND b # c").is_ok());
        assert_eq!(wrapped("a = 1 # )"), "(\na = 1 # )\n)");
    }

    #[test]
    fn the_wrapper_puts_the_predicate_on_lines_of_its_own() {
        assert_eq!(wrapped("id > 5"), "(\nid > 5\n)");
    }

    #[test]
    fn very_long_predicates_are_scanned_without_trouble() {
        let long = format!("id IN ({}1)", "1, ".repeat(200_000));
        assert!(contained(&long).is_ok());
        let deep = format!("{}1{}", "(".repeat(50_000), ")".repeat(50_000));
        assert!(contained(&deep).is_ok());
        let long_text = format!("a = '{}'", "\\".repeat(100_001));
        assert_eq!(contained(&long_text), Err(RawWhereError::BackslashBeforeQuote));
    }
}
