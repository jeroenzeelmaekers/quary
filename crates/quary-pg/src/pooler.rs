//! Poolers, which sit between Quary and the server and lend server sessions out: finding out whether
//! the server itself answers, and what may not be left in a session that others get next.
//!
//! A pooler cannot be told from a server for sure, nor what it does with its sessions, so everything
//! that does not prove to be the server counts as a pooler that shares them. The user can say that it
//! keeps one session for each connection, with [`KEEPS_SESSION`] in the URL.
//!
//! [`left_behind`] reads the text of a statement. It cannot see what runs inside a function, a
//! procedure or a `DO` block, such as a `SET` in its body, `setseed` or `dblink_connect`; nor a name
//! written with the escapes of `U&"…"`. A `set_config` whose last argument is not a plain `true` counts
//! as one that stays.

use std::hash::{BuildHasher, RandomState};
use std::sync::mpsc;
use std::time::Duration;

use postgres::error::SqlState;
use postgres::{Client, Config, SimpleQueryMessage};
use quary_core::error::DbError;
use quary_core::split::{Flavor, TokenKind, split, tokens};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::session::describe;

/// What the user is told about a connection whose server sessions may be shared.
pub const POOLER_NOTE: &str = "A pooler may share this connection, so settings and temporary tables can be lost after \
    each transaction. Quary stops statements that depend on them.";

/// [`POOLER_NOTE`] for a server that Quary can only ask through prepared statements.
pub const POOLER_NOTE_PREPARED: &str = "A pooler may share this connection, so settings and temporary tables can be \
    lost after each transaction. Quary stops statements that depend on them. Queries work only when the pooler keeps \
    prepared statements.";

/// The option of a target that says what its pooler does, and the one value it takes.
pub(crate) const OPTION: &str = "pooler";
pub(crate) const KEEPS_SESSION: &str = "session";

const STATEMENT_POOLING: &str = "This pooler hands out the server session after every statement, so nothing can run \
    in a transaction. Quary needs a pooler in session or transaction mode, or a direct connection.";

/// The setting that a server keeps from the connection's own options and most poolers do not pass on.
const MARK: &str = "quary.session";
const SHOW_MARK: &str = "SELECT current_setting('quary.session', true)";

/// How the setting sent beside the mark got its value. PgDog keeps the options of each client and sets
/// them on whatever server session the client gets, so there every client finds its own mark, but the
/// server says `session` instead of `client`. It says nothing of that kind about a setting it does not
/// know, such as the mark.
const SHOW_SOURCE: &str = "SELECT source FROM pg_settings WHERE name = 'extra_float_digits'";

/// How long a connection made only to ask for the mark may take: a pooler without a session to spare
/// lets it wait.
pub(crate) const PROBE_LIMIT: Duration = Duration::from_secs(3);

/// A value no other connection has, so one a pooler kept from an earlier client is not taken for it.
pub(crate) fn mark() -> String {
    format!("{:016x}", RandomState::new().hash_one(MARK))
}

/// `config` with nothing in its options but `mark` and a setting whose source the server tells.
pub(crate) fn marked(config: &Config, mark: &str) -> Config {
    let mut marked = config.clone();
    marked.options(&format!("-c {MARK}={mark} -c extra_float_digits=1"));
    marked
}

/// Whether a connection was refused for what it asked for at the start rather than for who asked:
/// PgBouncer reports a protocol violation, others that they do not support or know the option.
pub(crate) fn refuses_options(err: &postgres::Error) -> bool {
    let codes = [
        SqlState::PROTOCOL_VIOLATION,
        SqlState::FEATURE_NOT_SUPPORTED,
        SqlState::UNDEFINED_OBJECT,
        SqlState::INVALID_PARAMETER_VALUE,
        SqlState::CANT_CHANGE_RUNTIME_PARAM,
    ];
    err.code().is_some_and(|code| codes.contains(code))
}

/// Whether the server itself was opened with the options of [`marked`]. Ask before anything else sets
/// `extra_float_digits`.
pub(crate) fn keeps_mark(client: &mut Client, mark: &str) -> bool {
    let mut ask = |sql: &str| {
        let messages = client.simple_query(sql).ok()?;
        let row = messages.into_iter().find_map(|message| match message {
            SimpleQueryMessage::Row(row) => Some(row),
            _ => None,
        });
        Some(row.map(|row| row.get(0).unwrap_or_default().to_owned()))
    };
    let version = ask("SELECT version()").flatten().unwrap_or_default();
    is_own(
        ask(SHOW_MARK).flatten().as_deref() == Some(mark),
        ask(SHOW_SOURCE),
        &version,
    )
}

/// Whether the answers prove a server session of the connection's own. `source` is `None` when the
/// question failed and `Some(None)` when the server lists no such setting, which only CockroachDB may.
fn is_own(has_mark: bool, source: Option<Option<String>>, version: &str) -> bool {
    has_mark
        && match source {
            Some(Some(source)) => source == "client",
            Some(None) => version.starts_with("CockroachDB"),
            None => false,
        }
}

/// Whether the server itself answers at `config`, by a connection of its own that carries the mark in
/// place of the options the user gave, which are never changed. One that fails or takes too long proves
/// nothing.
pub(crate) fn reaches_server(config: &Config, connector: &MakeRustlsConnect) -> bool {
    let mark = mark();
    let config = marked(config, &mark);
    let connector = connector.clone();
    let (told, heard) = mpsc::channel();
    crate::cancel::in_background(move || {
        if let Ok(mut client) = config.connect(connector) {
            let _ = told.send(keeps_mark(&mut client, &mark));
        }
    });
    heard.recv_timeout(PROBE_LIMIT).unwrap_or(false)
}

/// Fails for a pooler that hands a session out for each statement: it ends the connection at `BEGIN`.
pub(crate) fn holds_a_transaction(client: &mut Client) -> Result<(), DbError> {
    let began = client
        .batch_execute("BEGIN")
        .and_then(|()| client.batch_execute("COMMIT"));
    began.map_err(|err| {
        if err.code() == Some(&SqlState::PROTOCOL_VIOLATION) {
            DbError {
                sqlstate: Some(SqlState::PROTOCOL_VIOLATION.code().to_owned()),
                ..DbError::new(STATEMENT_POOLING)
            }
        } else {
            describe(err)
        }
    })
}

/// Why `sql` cannot run on a server session that may be shared: what it would leave behind for whoever
/// gets the session next, and what to write instead.
pub(crate) fn left_behind(sql: &str) -> Option<DbError> {
    let statements = split(sql, Flavor::Postgres);
    let (what, instead) = statements.iter().find_map(|statement| leaves(statement.text(sql)))?;
    Some(DbError {
        hint: Some(format!(
            "{instead} If the pooler keeps one server session for each connection, add \
             {OPTION}={KEEPS_SESSION} to the connection's URL."
        )),
        sqlstate: Some(SqlState::FEATURE_NOT_SUPPORTED.code().to_owned()),
        ..DbError::new(format!(
            "This connection may go through a pooler that shares its server sessions, so {what} would stay behind \
             for someone else and not last for you. Quary did not run the statement."
        ))
    })
}

type Leftover = (&'static str, &'static str);

const DIRECT: &str = "Connect to the server without the pooler to use it.";
const SETTING: Leftover = (
    "the setting",
    "Use SET LOCAL inside a transaction, or connect without the pooler.",
);
const TEMPORARY: Leftover = (
    "the temporary object",
    "Create a temporary table inside a transaction with ON COMMIT DROP, or connect without the pooler.",
);

/// What can stand between `CREATE` and the kind of the object.
const CREATE_WORDS: [&str; 7] = ["or", "replace", "global", "local", "temp", "temporary", "unlogged"];

/// What `CREATE` stores without running the queries in it.
const STORED: [&str; 7] = [
    "function",
    "procedure",
    "view",
    "recursive",
    "rule",
    "trigger",
    "policy",
];

/// What is followed by the name of the new object in a `CREATE`.
const BEFORE_NAME: [&str; 11] = [
    "aggregate",
    "collation",
    "domain",
    "exists",
    "function",
    "operator",
    "procedure",
    "sequence",
    "table",
    "type",
    "view",
];

/// The functions that take a lock for the session.
const SESSION_LOCKS: [&str; 4] = [
    "pg_advisory_lock",
    "pg_advisory_lock_shared",
    "pg_try_advisory_lock",
    "pg_try_advisory_lock_shared",
];

/// A token as the server reads it.
#[derive(Debug, PartialEq, Eq)]
enum Piece {
    /// A keyword or a bare name, in lower case.
    Word(String),
    /// The name between double quotes.
    Quoted(String),
    /// What stands between the quotes of a string.
    Text(String),
    Other(String),
}

impl Piece {
    fn is_word(&self, word: &str) -> bool {
        matches!(self, Piece::Word(text) if text == word)
    }

    fn is_symbol(&self, symbol: &str) -> bool {
        matches!(self, Piece::Other(text) if text == symbol)
    }

    /// The object a bare or quoted name stands for.
    fn name(&self) -> Option<&str> {
        match self {
            Piece::Word(name) | Piece::Quoted(name) => Some(name),
            Piece::Text(_) | Piece::Other(_) => None,
        }
    }

    fn is_true(&self) -> bool {
        match self {
            Piece::Word(word) => word == "true",
            Piece::Text(text) => {
                let text = text.trim().to_ascii_lowercase();
                ["t", "tr", "tru", "true", "y", "ye", "yes", "on", "1"].contains(&text.as_str())
            }
            Piece::Quoted(_) | Piece::Other(_) => false,
        }
    }
}

fn pieces(sql: &str) -> Vec<Piece> {
    let inside = |text: &str| {
        let text = text.get(1..text.len().saturating_sub(1)).unwrap_or_default();
        text.to_owned()
    };
    tokens(sql, Flavor::Postgres)
        .filter(|token| token.kind != TokenKind::Comment)
        .map(|token| {
            let text = token.text(sql);
            match token.kind {
                TokenKind::Word => Piece::Word(text.to_lowercase()),
                TokenKind::QuotedIdentifier => Piece::Quoted(inside(text).replace("\"\"", "\"")),
                TokenKind::String if text.starts_with('\'') => Piece::Text(inside(text)),
                _ => Piece::Other(text.to_owned()),
            }
        })
        .collect()
}

fn leaves(sql: &str) -> Option<Leftover> {
    let pieces = pieces(sql);
    let run = what_runs(&pieces);
    let words: Vec<&str> = run
        .iter()
        .map(|piece| match piece {
            Piece::Word(word) => word.as_str(),
            _ => "",
        })
        .collect();
    let has = |phrase: &[&str]| words.windows(phrase.len()).any(|window| window == phrase);
    match words.as_slice() {
        ["set", "local" | "transaction" | "constraints", ..]
        | ["set" | "reset", "cluster", "setting", ..]
        | ["prepare", "transaction", ..] => return None,
        ["set" | "reset" | "discard" | "use", ..] => return Some(SETTING),
        ["listen" | "unlisten", ..] => return Some(("the subscription", DIRECT)),
        ["load", ..] => return Some(("the library", DIRECT)),
        ["prepare", ..] => return Some(("the prepared statement", DIRECT)),
        ["declare", ..] if has(&["with", "hold"]) => {
            return Some((
                "the cursor",
                "Leave out WITH HOLD and read it inside the transaction, or connect without the pooler.",
            ));
        }
        _ => {}
    }
    let created = match words.as_slice() {
        ["create", rest @ ..] => {
            let before_kind = rest.iter().take_while(|word| CREATE_WORDS.contains(word));
            Some(rest.split_at(before_kind.count()))
        }
        _ => None,
    };
    let is_temporary = created.is_some_and(|(before, _)| before.iter().any(|word| word.starts_with("temp")))
        || (0..run.len()).any(|at| selects_into_temporary(run, at))
        || creates_in_temporary_schema(run, created.is_some());
    if is_temporary && !has(&["on", "commit", "drop"]) {
        return Some(TEMPORARY);
    }
    if created.is_some_and(|(_, kind)| kind.first().is_some_and(|kind| STORED.contains(kind))) {
        return None;
    }
    if updates_settings(run) || calls(run, "set_config").any(|arguments| !is_local(arguments)) {
        return Some(SETTING);
    }
    let locks = SESSION_LOCKS.iter().any(|name| calls(run, name).next().is_some());
    locks.then_some((
        "the lock",
        "Use pg_advisory_xact_lock inside a transaction, or connect without the pooler.",
    ))
}

/// The statement an `EXPLAIN ANALYZE` runs, nothing for an `EXPLAIN` that only plans, and any other
/// statement as it is.
fn what_runs(pieces: &[Piece]) -> &[Piece] {
    let [first, rest @ ..] = pieces else { return pieces };
    if !first.is_word("explain") {
        return pieces;
    }
    let analyzes = |piece: &Piece| piece.is_word("analyze") || piece.is_word("analyse");
    let is_query = |piece: &Piece| {
        ["select", "with", "values", "table"]
            .iter()
            .any(|word| piece.is_word(word))
    };
    if let [open, option, ..] = rest
        && open.is_symbol("(")
        && !is_query(option)
    {
        let end = closing(rest);
        let runs = rest[..end].iter().any(analyzes);
        return if runs {
            rest.get(end + 1..).unwrap_or_default()
        } else {
            &[]
        };
    }
    let mut rest = rest;
    let mut runs = false;
    while let [next, after @ ..] = rest
        && (analyzes(next) || next.is_word("verbose"))
    {
        runs |= analyzes(next);
        rest = after;
    }
    if runs { rest } else { &[] }
}

/// Where the parenthesis that `pieces` starts with is closed, or their end.
fn closing(pieces: &[Piece]) -> usize {
    let mut depth = 0_usize;
    for (at, piece) in pieces.iter().enumerate() {
        if piece.is_symbol("(") {
            depth += 1;
        } else if piece.is_symbol(")") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return at;
            }
        }
    }
    pieces.len()
}

/// Whether an `INTO` at `at` names a new table, as in `SELECT … INTO t`, and not one that has to exist.
fn makes_a_table(pieces: &[Piece], at: usize) -> bool {
    let before = at.checked_sub(1).and_then(|before| pieces.get(before));
    let fills = before.is_some_and(|piece| piece.is_word("insert") || piece.is_word("merge"));
    pieces.get(at).is_some_and(|piece| piece.is_word("into")) && !fills
}

fn selects_into_temporary(pieces: &[Piece], at: usize) -> bool {
    let mut after = pieces[at + 1..]
        .iter()
        .skip_while(|piece| piece.is_word("local") || piece.is_word("global"));
    let is_temporary = after
        .next()
        .is_some_and(|piece| piece.is_word("temp") || piece.is_word("temporary"));
    is_temporary && makes_a_table(pieces, at)
}

/// Whether something new goes into the session's own schema: `CREATE TABLE pg_temp.t`. What only reads or
/// fills a table there needs one that an earlier statement made.
fn creates_in_temporary_schema(pieces: &[Piece], is_create: bool) -> bool {
    pieces.windows(3).enumerate().any(|(at, three)| {
        let Piece::Word(before) = &three[0] else { return false };
        let is_new = makes_a_table(pieces, at)
            || (before == "table" && at > 0 && makes_a_table(pieces, at - 1))
            || (is_create && BEFORE_NAME.contains(&before.as_str()));
        is_new && three[1].name().is_some_and(is_temporary_schema) && three[2].is_symbol(".")
    })
}

fn is_temporary_schema(name: &str) -> bool {
    let number = name.strip_prefix("pg_temp_").unwrap_or_default();
    name == "pg_temp" || (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

/// An `UPDATE` of `pg_settings` is a `SET`.
fn updates_settings(pieces: &[Piece]) -> bool {
    pieces.iter().enumerate().any(|(at, piece)| {
        let target: Vec<&str> = pieces[at + 1..]
            .iter()
            .take(4)
            .filter(|piece| !piece.is_word("only") && !piece.is_symbol("."))
            .filter_map(Piece::name)
            .collect();
        piece.is_word("update")
            && matches!(
                target.as_slice(),
                ["pg_settings", ..] | ["pg_catalog", "pg_settings", ..]
            )
    })
}

/// What stands between the parentheses of each call of the function `name`.
fn calls<'a>(pieces: &'a [Piece], name: &str) -> impl Iterator<Item = &'a [Piece]> {
    pieces.windows(2).enumerate().filter_map(move |(at, pair)| {
        let is_call = pair[0].name() == Some(name) && pair[1].is_symbol("(");
        let open = &pieces[at + 1..];
        is_call.then(|| &open[1..closing(open).max(1)])
    })
}

/// Whether the arguments of a `set_config` plainly say that the setting ends with the transaction.
fn is_local(arguments: &[Piece]) -> bool {
    let mut depth = 0_usize;
    let mut each: Vec<Vec<&Piece>> = vec![Vec::new()];
    for piece in arguments {
        if piece.is_symbol("(") {
            depth += 1;
        } else if piece.is_symbol(")") {
            depth = depth.saturating_sub(1);
        }
        if depth == 0 && piece.is_symbol(",") {
            each.push(Vec::new());
        } else if let Some(argument) = each.last_mut() {
            argument.push(piece);
        }
    }
    let Some(last) = each.get(2) else { return false };
    match last.as_slice() {
        [value] => value.is_true(),
        [value, cast, ty] => value.is_true() && cast.is_symbol("::") && matches!(ty.name(), Some("bool" | "boolean")),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_would_stay_in_a_shared_session_is_refused_and_says_what_to_do() {
        for sql in [
            "SET search_path = shop",
            "set session characteristics as transaction read only",
            "-- mine\nSET ROLE app",
            "RESET ALL",
            "DISCARD ALL",
            "LISTEN orders",
            "LOAD 'auto_explain'",
            "PREPARE q AS SELECT 1",
            "DECLARE c CURSOR WITH HOLD FOR SELECT 1",
            "CREATE TEMP TABLE t (id int)",
            "CREATE LOCAL TEMPORARY TABLE t (id int) ON COMMIT DELETE ROWS",
            "CREATE OR REPLACE TEMP VIEW v AS SELECT 1",
            "CREATE TABLE pg_temp.t1 (a int)",
            "CREATE TABLE \"pg_temp\".t1 (a int)",
            "CREATE FUNCTION pg_temp.f() RETURNS int LANGUAGE sql AS 'SELECT 1'",
            "SELECT 1 AS id INTO TEMP t",
            "SELECT 1 AS id INTO LOCAL TEMP t",
            "SELECT 1 AS a INTO pg_temp.t3",
            "SELECT 1 AS a INTO TABLE pg_temp_12.t3",
            "CREATE TABLE IF NOT EXISTS pg_temp.t1 (a int)",
            "WITH x AS (SELECT 1) SELECT * INTO TEMPORARY TABLE t FROM x",
            "EXPLAIN ANALYZE CREATE TEMP TABLE t AS SELECT 1",
            "EXPLAIN (ANALYZE, VERBOSE) CREATE TEMP TABLE t AS SELECT 1",
            "EXPLAIN ANALYZE (SELECT pg_advisory_lock(1))",
            "EXPLAIN ANALYZE ((SELECT pg_advisory_lock(1)))",
            "EXPLAIN (ANALYZE) ((SELECT pg_advisory_lock(1)))",
            "EXPLAIN ANALYZE VERBOSE SELECT pg_advisory_lock(1)",
            "SELECT set_config('search_path', 'shop', false)",
            "SELECT set_config('work_mem', '99MB', false) WHERE true",
            "SELECT set_config('work_mem', '99MB', 1 = 1), true",
            "SELECT \"set_config\"('work_mem', '98MB', false)",
            "SELECT pg_catalog.set_config(lower('A, b'), (SELECT 'x, true'), false)",
            "CREATE TABLE t AS SELECT set_config('work_mem', '99MB', false)",
            "UPDATE pg_settings SET setting = 'shop' WHERE name = 'search_path'",
            "UPDATE ONLY pg_catalog.pg_settings SET setting = 'shop'",
            "SELECT pg_advisory_lock(1)",
            "SELECT pg_try_advisory_lock_shared(1)",
            "SELECT 1; SET search_path = shop",
        ] {
            let refused = left_behind(sql).unwrap_or_else(|| panic!("{sql} is let through"));
            assert!(refused.message.contains("pooler"), "{sql}: {refused}");
            let hint = refused.hint.unwrap_or_default();
            assert!(hint.contains("add pooler=session"), "{sql}: {hint}");
            assert!(refused.sqlstate.is_some(), "{sql}");
        }
    }

    #[test]
    fn what_ends_with_its_transaction_runs() {
        for sql in [
            "SET LOCAL search_path = shop",
            "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            "SET CONSTRAINTS ALL DEFERRED",
            "SET CLUSTER SETTING kv.rangefeed.enabled = true",
            "PREPARE TRANSACTION 'orders'",
            "DECLARE c CURSOR WITHOUT HOLD FOR SELECT 1",
            "CREATE TEMP TABLE t (id int) ON COMMIT DROP",
            "CREATE TABLE pg_temp.t (id int) ON COMMIT DROP",
            "DROP TABLE pg_temp.t",
            "SELECT * FROM pg_temp.t",
            "INSERT INTO pg_temp.t VALUES (1)",
            "CREATE TABLE kept AS SELECT * FROM pg_temp.t",
            "CREATE TABLE temp_orders (temp int, note text)",
            "CREATE FUNCTION f(temp int) RETURNS int LANGUAGE sql AS 'SELECT 1'",
            "CREATE FUNCTION f() RETURNS text LANGUAGE sql RETURN set_config('a.b', 'c', false)",
            "INSERT INTO temp VALUES (1)",
            "WITH x AS (SELECT 1) INSERT INTO temp SELECT * FROM x",
            "EXPLAIN CREATE TEMP TABLE t AS SELECT 1",
            "EXPLAIN (FORMAT JSON) SELECT pg_advisory_lock(1)",
            "EXPLAIN (SELECT pg_advisory_lock(1))",
            "EXPLAIN VERBOSE SELECT pg_advisory_lock(1)",
            "UPDATE t SET a = 1",
            "SELECT * FROM pg_settings FOR UPDATE",
            "SELECT set_config('search_path', 'shop', true)",
            "SELECT set_config('search_path', 'shop', 't')",
            "SELECT set_config('search_path', 'shop', 'on'::bool)",
            "SELECT pg_advisory_xact_lock(1)",
            "SELECT * FROM pg_advisory_locks",
            "SELECT 'SET search_path', 'pg_temp.t'",
            "BEGIN",
            "",
        ] {
            assert!(left_behind(sql).is_none(), "{sql}");
        }
    }

    #[test]
    fn a_mark_is_never_the_same_and_the_only_option_of_the_connection_that_has_it() {
        let mut config = Config::new();
        config.options("-c geqo=off");
        assert_eq!(
            marked(&config, "a").get_options(),
            Some("-c quary.session=a -c extra_float_digits=1")
        );
        assert_eq!(config.get_options(), Some("-c geqo=off"));
        assert_ne!(mark(), mark());
    }

    #[test]
    fn only_a_mark_the_server_itself_took_proves_a_session_of_one_s_own() {
        let postgres = "PostgreSQL 17.2 on aarch64";
        let cockroach = "CockroachDB CCL v26.2.15";
        let source = |name: &str| Some(Some(name.to_owned()));
        for (has_mark, source, version, own) in [
            (true, source("client"), postgres, true),
            (true, source("session"), postgres, false),
            (true, source("user"), postgres, false),
            (true, source(""), postgres, false),
            (true, Some(None), postgres, false),
            (true, None, postgres, false),
            (false, source("client"), postgres, false),
            (true, Some(None), cockroach, true),
            (true, None, cockroach, false),
            (true, source("session"), cockroach, false),
            (false, Some(None), cockroach, false),
            (true, Some(None), "", false),
        ] {
            assert_eq!(
                is_own(has_mark, source.clone(), version),
                own,
                "{has_mark} {source:?} {version}"
            );
        }
    }

    #[test]
    fn both_notes_start_the_same() {
        assert!(POOLER_NOTE_PREPARED.starts_with(POOLER_NOTE));
    }
}
