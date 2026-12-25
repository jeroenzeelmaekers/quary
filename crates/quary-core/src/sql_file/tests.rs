mod speed;

use std::cell::Cell;

use super::*;
use crate::driver::{Cancel, CopyFeed, Event, RunOptions, ServerInfo};
use crate::object::DbObject;
use crate::split::Flavor;

/// Answers each statement by its text: `fail…` fails, `drop…` fails and closes, `refused…` fails as
/// a failed transaction does, `undo…` is refused and closes, `stop…` is cancelled, and anything else
/// runs. A `COPY` takes its rows a line at a time, and fails on one that starts with `bad`, which
/// closes the connection as it does on Postgres.
#[derive(Default)]
struct Scripted {
    ran: Vec<String>,
    copied: Vec<u8>,
    is_closed: bool,
    has_escapes: bool,
    forgets: bool,
    /// The connection drops at a `COMMIT`.
    drops_at_commit: bool,
    /// A `COMMIT` takes the settings back, as the one of a failed transaction does.
    restores_at_commit: bool,
    /// Refuses everything after a statement that failed until a `COMMIT`.
    fails_transactions: bool,
    has_failed: bool,
    /// It can no longer say how it reads quotes, after a statement with `mute`.
    is_mute: bool,
}

impl Scripted {
    fn answer(&mut self, sql: &str) -> Result<Finish, DbError> {
        if !self.forgets {
            self.ran.push(sql.to_owned());
        }
        self.is_mute |= sql.contains("mute");
        if sql.contains("standard_conforming_strings") {
            self.has_escapes = sql.contains("off");
        }
        let is_commit = sql.eq_ignore_ascii_case("commit");
        if is_commit && self.drops_at_commit {
            self.is_closed = true;
            return Err(DbError::new("connection closed"));
        }
        if is_commit && self.restores_at_commit {
            self.has_escapes = false;
        }
        if is_commit {
            self.has_failed = false;
        }
        let verb = sql.split_whitespace().next().unwrap_or_default();
        let is_refused = self.has_failed;
        self.has_failed |= self.fails_transactions && verb == "fail";
        match if is_refused { "refused" } else { verb } {
            "fail" => Err(DbError {
                position: sql.find("here").and_then(|at| u32::try_from(at + 1).ok()),
                ..DbError::new("it failed")
            }),
            "refused" => Err(DbError {
                sqlstate: Some(IN_FAILED_TRANSACTION.into()),
                ..DbError::new("current transaction is aborted")
            }),
            "drop" => {
                self.is_closed = true;
                Err(DbError::new("connection closed"))
            }
            "undo" => {
                self.is_closed = true;
                Err(DbError {
                    sqlstate: Some("40001".into()),
                    ..DbError::new("could not serialize access")
                })
            }
            "long" => Err(DbError::new("é".repeat(ERROR_CHARS * 3))),
            "stop" => Ok(Finish::Cancelled),
            _ => Ok(Finish::Changed(1, std::time::Duration::ZERO)),
        }
    }
}

impl Session for Scripted {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo::default())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn run(&mut self, _: &str, _: &RunOptions, _: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        Err(DbError::new("a file never runs for its rows"))
    }

    fn run_discarding(&mut self, sql: &str) -> Result<Finish, DbError> {
        self.answer(sql)
    }

    fn copy_in(&mut self, sql: &str, feed: &mut CopyFeed<'_>) -> Result<Finish, DbError> {
        self.answer(sql)?;
        let mut rows = Vec::new();
        let fed = if self.forgets {
            feed(&mut io::sink())
        } else {
            feed(&mut rows)
        };
        if let Err(err) = fed {
            self.is_closed = true;
            return Err(DbError::new(err.to_string()));
        }
        let lines: Vec<&[u8]> = rows.split_inclusive(|byte| *byte == b'\n').collect();
        if let Some(at) = lines.iter().position(|line| line.starts_with(b"bad")) {
            self.is_closed = true;
            return Err(DbError {
                copy_line: u32::try_from(at + 1).ok(),
                sqlstate: Some("22P02".into()),
                ..DbError::new("invalid input syntax")
            });
        }
        self.copied.extend_from_slice(&rows);
        Ok(Finish::Changed(lines.len() as u64, std::time::Duration::ZERO))
    }

    fn syntax(&mut self, known: Syntax) -> Result<Syntax, DbError> {
        if self.is_mute {
            return Err(DbError::new("no answer"));
        }
        if self.has_failed {
            return Err(DbError {
                sqlstate: Some(IN_FAILED_TRANSACTION.into()),
                ..DbError::new("current transaction is aborted")
            });
        }
        Ok(Syntax {
            backslash_escapes: self.has_escapes,
            ..known
        })
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        struct Nothing;
        impl Cancel for Nothing {
            fn cancel(&self) {}
        }
        Box::new(Nothing)
    }

    fn is_closed(&self) -> bool {
        self.is_closed
    }
}

fn run_bytes(sql: &[u8], mode: Mode) -> (Scripted, Report) {
    let mut session = Scripted::default();
    let postgres = Flavor::Postgres.into();
    let report = run_file(&mut session, sql, postgres, mode, &|| false, &|| Ok(()), &mut |_| {});
    (session, report)
}

fn run(sql: &str, mode: Mode) -> (Scripted, Report) {
    run_bytes(sql.as_bytes(), mode)
}

fn fault(report: &Report) -> &FileError {
    match &report.end {
        End::Stopped(fault) | End::Lost(fault) => fault,
        end => panic!("no error ended the run: {end:?}"),
    }
}

#[test]
fn every_statement_runs_on_its_own_in_order() {
    let (session, report) = run("one; two\n;\n-- a note\nthree", Mode::StopOnError);
    assert_eq!(session.ran, ["one", "two", "three"]);
    assert_eq!((&report.end, report.changes), (&End::Completed, Changes::Kept));
    assert_eq!((report.statements, report.failed), (3, 0));
}

#[test]
fn an_empty_file_does_nothing() {
    for sql in ["", "\n\n", "-- nothing here\n"] {
        let (session, report) = run(sql, Mode::StopOnError);
        assert!(session.ran.is_empty());
        assert_eq!((report.end, report.statements), (End::Completed, 0));
    }
}

#[test]
fn an_error_stops_the_run_at_its_line_and_statement() {
    let (session, report) = run("one;\ntwo;\n\nfail\n  é at\n  here;\nfour", Mode::StopOnError);
    assert_eq!(session.ran.len(), 3);
    let fault = fault(&report);
    assert_eq!((fault.statement, fault.line), (3, 6));
    assert_eq!(fault.text, "fail é at here");
    assert_eq!((report.statements, report.changes), (2, Changes::Kept));
    assert!(matches!(report.end, End::Stopped(_)));
}

#[test]
fn a_run_that_goes_on_counts_every_error_and_lists_the_first() {
    let sql = "fail;\nfine;\n".repeat(LISTED_ERRORS + 20);
    let (_, report) = run(&sql, Mode::ContinueOnError);
    assert_eq!(report.end, End::Completed);
    assert_eq!(report.statements, 120);
    assert_eq!((report.failed, report.errors.len()), (120, LISTED_ERRORS));
    let second = &report.errors[1];
    assert_eq!((second.statement, second.line), (3, 3));
}

#[test]
fn rows_are_sent_with_their_copy_and_an_error_in_them_names_their_line() {
    let sql = "copy t from stdin; -- rows\n1\n2\n\\.\nselect 1;\ncopy t from stdin\n;\n3\nbad\n\\.\nlast";
    let (session, report) = run(sql, Mode::ContinueOnError);
    assert_eq!(session.copied, b"1\n2\n");
    assert_eq!(session.ran.len(), 3, "nothing is sent after a COPY that failed");
    assert_eq!((report.rows, report.statements, report.failed), (2, 2, 0));
    let End::CopyFailed(fault) = &report.end else {
        panic!("the failed COPY did not end the run: {report:?}");
    };
    assert_eq!((fault.line, fault.statement), (9, 3));
    assert_eq!(report.changes, Changes::Kept);
    let (_, report) = run(sql, Mode::StopOnError);
    assert!(matches!(report.end, End::Stopped(fault) if fault.line == 9));
}

#[test]
fn a_copy_that_fails_leaves_the_file_s_own_transaction_rolled_back() {
    let sql = "begin;\ncopy t from stdin;\nbad\n\\.\ncommit";
    let (session, report) = run(sql, Mode::ContinueOnError);
    assert_eq!(session.ran.len(), 2);
    assert!(matches!(report.end, End::CopyFailed(_)));
    assert_eq!(report.changes, Changes::OpenRolledBack);
}

#[test]
fn a_copy_in_a_transaction_that_failed_is_not_sent_and_the_run_goes_on() {
    let mut session = Scripted {
        fails_transactions: true,
        ..Scripted::default()
    };
    let sql = "begin;\nfail;\ncopy t from stdin;\n1\n2\n\\.\ncommit;\ncopy t from stdin;\n3\n\\.\ntwo";
    let postgres = Flavor::Postgres.into();
    let report = run_file(
        &mut session,
        sql.as_bytes(),
        postgres,
        Mode::ContinueOnError,
        &|| false,
        &|| Ok(()),
        &mut |_| {},
    );
    assert_eq!(
        session.ran,
        ["begin", "fail", HARMLESS, "commit", "copy t from stdin", "two"]
    );
    assert_eq!(session.copied, b"3\n");
    assert_eq!((&report.end, report.changes), (&End::Completed, Changes::Kept));
    assert_eq!((report.statements, report.failed, report.rows), (3, 3, 1));
    let lines: Vec<u64> = report.errors.iter().map(|err| err.line).collect();
    assert_eq!(
        lines,
        [2, 7],
        "the COPY was refused only because of the error before it"
    );
}

#[test]
fn a_cancel_ends_the_passing_over_of_rows() {
    let mut session = Refusing::default();
    let sql = format!("copy t from stdin;\n{}\\.\ntwo", "1\n".repeat(200_000));
    let passed = Cell::new(0);
    let report = run_file(
        &mut session,
        sql.as_bytes(),
        Flavor::Postgres.into(),
        Mode::ContinueOnError,
        &|| passed.get() > 100,
        &|| Ok(()),
        &mut |progress| passed.set(progress.bytes),
    );
    assert!(session.0.ran.is_empty());
    assert_eq!(report.end, End::Cancelled);
}

#[test]
fn the_rows_of_a_copy_that_could_not_start_are_passed_over() {
    let mut session = Refusing::default();
    let sql = "copy t from stdin;\n1; drop\n2\n\\.\nselect 1";
    let postgres = Flavor::Postgres.into();
    let report = run_file(
        &mut session,
        sql.as_bytes(),
        postgres,
        Mode::ContinueOnError,
        &|| false,
        &|| Ok(()),
        &mut |_| {},
    );
    assert_eq!(session.0.ran, ["select 1"]);
    assert_eq!((report.failed, report.statements, report.rows), (1, 1, 0));
    assert_eq!(report.errors[0].line, 1);
}

/// A session whose driver has no `COPY`.
#[derive(Default)]
struct Refusing(Scripted);

impl Session for Refusing {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        self.0.server_info()
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        self.0.databases()
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        self.0.objects()
    }

    /// What `run_discarding` falls back on.
    fn run(&mut self, sql: &str, _: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        let finish = self.0.answer(sql)?;
        sink(Event::Rows(vec![Box::from([None])]));
        sink(Event::Finished(finish));
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        self.0.canceller()
    }
}

#[test]
fn a_single_transaction_wraps_the_file_and_commits_at_its_end() {
    let (session, report) = run("one; savepoint a; rollback to a; two", Mode::SingleTransaction);
    assert_eq!(
        session.ran,
        ["BEGIN", "one", "savepoint a", "rollback to a", "two", "COMMIT"]
    );
    assert_eq!((&report.end, report.changes), (&End::Completed, Changes::Kept));
    assert_eq!(report.statements, 4);
}

#[test]
fn a_single_transaction_never_commits_after_an_error_or_a_cancel() {
    let (session, report) = run("one; fail; two", Mode::SingleTransaction);
    assert_eq!(session.ran, ["BEGIN", "one", "fail"]);
    assert_eq!(report.changes, Changes::RolledBack);
    let (session, report) = run("one; stop; two", Mode::SingleTransaction);
    assert_eq!(session.ran, ["BEGIN", "one", "stop"]);
    assert_eq!((report.end, report.changes), (End::Cancelled, Changes::RolledBack));
}

#[test]
fn a_cancel_during_the_last_statement_leaves_the_single_transaction_uncommitted() {
    let mut session = Scripted::default();
    let calls = Cell::new(0);
    let stopped = || {
        calls.set(calls.get() + 1);
        calls.get() > 2
    };
    let postgres = Flavor::Postgres.into();
    let report = run_file(
        &mut session,
        &b"one"[..],
        postgres,
        Mode::SingleTransaction,
        &stopped,
        &|| Ok(()),
        &mut |_| {},
    );
    assert_eq!(session.ran, ["BEGIN", "one"]);
    assert_eq!((report.end, report.changes), (End::Cancelled, Changes::RolledBack));
}

#[test]
fn a_file_with_transactions_of_its_own_is_refused_in_a_single_one() {
    for sql in ["one;\nBEGIN;\ntwo; COMMIT", "one;\ncommit; two"] {
        let (session, report) = run(sql, Mode::SingleTransaction);
        assert_eq!(session.ran, ["BEGIN", "one"], "{sql}");
        assert_eq!(report.changes, Changes::RolledBack);
        let fault = fault(&report);
        assert_eq!((fault.line, fault.statement), (2, 2));
        assert!(fault.error.message.contains("transactions of its own"), "{fault:?}");
    }
}

#[test]
fn a_file_s_own_transaction_runs_as_written_and_is_told_when_left_open() {
    let (session, report) = run("begin; one; commit; two", Mode::StopOnError);
    assert_eq!(session.ran, ["begin", "one", "commit", "two"]);
    assert_eq!(report.changes, Changes::Kept);
    for sql in ["begin; one", "begin; fail", "begin; stop"] {
        let (_, report) = run(sql, Mode::StopOnError);
        assert_eq!(report.changes, Changes::OpenRolledBack, "{sql}");
    }
}

#[test]
fn a_commit_the_server_turns_into_a_rollback_is_an_error() {
    let sql = "begin;\nfail;\nrefused;\nrefused;\ncommit;\ntwo";
    let (session, report) = run(sql, Mode::ContinueOnError);
    assert_eq!(session.ran.len(), 6);
    assert_eq!((report.statements, report.failed), (2, 4));
    let lines: Vec<u64> = report.errors.iter().map(|err| err.line).collect();
    assert_eq!(lines, [2, 5], "the statements only refused are counted, not listed");
    assert!(report.errors[1].error.message.contains("rolled it back"));
    assert_eq!(report.changes, Changes::Kept);
}

#[test]
fn a_lost_connection_ends_the_run_and_nothing_is_sent_again() {
    for mode in [Mode::StopOnError, Mode::ContinueOnError, Mode::SingleTransaction] {
        let (session, report) = run("one;\ndrop;\ntwo", mode);
        assert_eq!(session.ran.last().map(String::as_str), Some("drop"));
        assert!(matches!(report.end, End::Lost(_)), "{mode:?}");
        assert_eq!(fault(&report).line, 2);
        let changes = match mode {
            Mode::SingleTransaction => Changes::RolledBack,
            _ => Changes::Kept,
        };
        assert_eq!(report.changes, changes);
    }
}

#[test]
fn a_connection_lost_during_a_commit_leaves_the_changes_unknown() {
    for (sql, mode) in [
        ("one", Mode::SingleTransaction),
        ("begin; one; commit; two", Mode::ContinueOnError),
    ] {
        let mut session = Scripted {
            drops_at_commit: true,
            ..Scripted::default()
        };
        let postgres = Flavor::Postgres.into();
        let report = run_file(
            &mut session,
            sql.as_bytes(),
            postgres,
            mode,
            &|| false,
            &|| Ok(()),
            &mut |_| {},
        );
        assert!(matches!(report.end, End::Lost(_)), "{report:?}");
        assert_eq!(report.changes, Changes::Unknown);
    }
}

#[test]
fn a_cancel_is_only_believed_when_the_server_answered() {
    let cancelled_at_the_third = |sql: &str, mut session: Scripted| {
        let calls = Cell::new(0);
        let stopped = || {
            calls.set(calls.get() + 1);
            calls.get() > 3
        };
        let postgres = Flavor::Postgres.into();
        let mode = Mode::StopOnError;
        run_file(
            &mut session,
            sql.as_bytes(),
            postgres,
            mode,
            &stopped,
            &|| Ok(()),
            &mut |_| {},
        )
    };
    let dropping = Scripted {
        drops_at_commit: true,
        ..Scripted::default()
    };
    let report = cancelled_at_the_third("begin; one; commit", dropping);
    assert!(matches!(report.end, End::Lost(_)), "{report:?}");
    assert_eq!(report.changes, Changes::Unknown);
    let report = cancelled_at_the_third("one; two; drop", Scripted::default());
    assert!(matches!(report.end, End::Lost(_)), "{report:?}");
    let report = cancelled_at_the_third("begin; one; undo", Scripted::default());
    assert_eq!((report.end, report.changes), (End::Cancelled, Changes::OpenRolledBack));
}

#[test]
fn a_file_that_changed_is_not_run_to_its_end_nor_committed_and_told_apart_once_all_of_it_ran() {
    let run_changed = |sql: &str, mode: Mode, asked_before: usize| {
        let mut session = Scripted::default();
        let asked = Cell::new(0);
        let intact = || {
            asked.set(asked.get() + 1);
            if asked.get() > asked_before {
                Err(DbError::new("the file changed"))
            } else {
                Ok(())
            }
        };
        let postgres = Flavor::Postgres.into();
        let report = run_file(
            &mut session,
            sql.as_bytes(),
            postgres,
            mode,
            &|| false,
            &intact,
            &mut |_| {},
        );
        (session, report)
    };
    let (session, report) = run_changed("delete from t", Mode::StopOnError, 0);
    assert!(session.ran.is_empty(), "the last statement can be cut off");
    assert_eq!(fault(&report).error.message, "the file changed");
    assert_eq!(report.changes, Changes::Kept);
    let (session, report) = run_changed("copy t from stdin;\n1\n2", Mode::StopOnError, 1);
    assert!(session.copied.is_empty(), "the last row can be cut off");
    assert_eq!(fault(&report).error.message, "the file changed");

    let (session, report) = run_changed("one; two", Mode::StopOnError, 1);
    assert_eq!(session.ran, ["one", "two"]);
    assert_eq!((&report.end, report.changes), (&End::Changed, Changes::Kept));
    assert_eq!(report.statements, 2, "all that was read ran");
    let (session, report) = run_changed("copy t from stdin;\n1\n2", Mode::ContinueOnError, 2);
    assert_eq!(session.copied, b"1\n2");
    assert_eq!((&report.end, report.changes), (&End::Changed, Changes::Kept));
    let (_, report) = run_changed("begin; one", Mode::ContinueOnError, 1);
    assert_eq!((report.end, report.changes), (End::Changed, Changes::OpenRolledBack));
    let (session, report) = run_changed("one", Mode::SingleTransaction, 1);
    assert_eq!(session.ran, ["BEGIN", "one"], "it is not committed");
    assert_eq!((report.end, report.changes), (End::Changed, Changes::RolledBack));
}

#[test]
fn a_stop_between_statements_or_rows_sends_nothing_after_it() {
    let (session, report) = run("one; stop; two", Mode::ContinueOnError);
    assert_eq!(session.ran, ["one", "stop"]);
    assert_eq!((report.end, report.changes), (End::Cancelled, Changes::Kept));

    let mut session = Scripted::default();
    let seen = Cell::new(0);
    let sql = format!("copy t from stdin;\n{}\\.\ntwo", "1\n".repeat(200_000));
    let report = run_file(
        &mut session,
        sql.as_bytes(),
        Flavor::Postgres.into(),
        Mode::ContinueOnError,
        &|| seen.get() > 0,
        &|| Ok(()),
        &mut |progress| seen.set(progress.rows),
    );
    assert_eq!(session.ran, ["copy t from stdin"]);
    assert!(session.copied.is_empty());
    assert_eq!((report.end, report.rows), (End::Cancelled, 0));
}

#[test]
fn a_psql_command_ends_the_run_in_every_mode() {
    for mode in [Mode::StopOnError, Mode::ContinueOnError] {
        let (session, report) = run("\\restrict abc\none;\n\\connect shop\n\ntwo;", mode);
        assert_eq!(session.ran, ["one"]);
        let fault = fault(&report);
        assert_eq!(fault.line, 3);
        assert!(
            fault.error.message.starts_with("\\connect is a command of psql"),
            "{fault:?}"
        );
    }
}

#[test]
fn text_that_is_not_utf_8_ends_the_run_at_its_line() {
    let (session, report) = run_bytes(b"one;\ntwo '\n caf\xE9'; three", Mode::ContinueOnError);
    assert_eq!(session.ran, ["one"]);
    assert_eq!(fault(&report).line, 3);
    assert!(fault(&report).error.message.contains("0xE9"));

    let (session, report) = run_bytes(b"copy t from stdin;\nok\ncaf\xE9\n\\.\ntwo", Mode::ContinueOnError);
    assert_eq!(session.ran, ["copy t from stdin"]);
    assert!(session.copied.is_empty(), "no part of the rows is kept");
    assert_eq!((fault(&report).line, report.rows), (3, 0));
    let (_, report) = run_bytes(b"\xEF\xBB\xBFone", Mode::StopOnError);
    assert_eq!(report.end, End::Completed);
}

#[test]
fn a_setting_that_changes_quotes_is_followed() {
    let sql = r"one 'a\'; set standard_conforming_strings = off; two 'a\'; b'; three";
    let (session, report) = run(sql, Mode::StopOnError);
    assert_eq!(session.ran[0], r"one 'a\'");
    assert_eq!(session.ran[2..], [r"two 'a\'; b'", "three"]);
    assert_eq!(report.end, End::Completed);
}

#[test]
fn a_file_ends_once_the_session_cannot_say_how_it_reads() {
    let sql = "one; set standard_conforming_strings = mute; three";
    for mode in [Mode::StopOnError, Mode::ContinueOnError] {
        let (session, report) = run(sql, mode);
        assert_eq!(session.ran.len(), 2, "{:?}", session.ran);
        let fault = fault(&report);
        assert_eq!((fault.statement, report.statements), (2, 2));
        assert!(fault.error.message.ends_with("no answer"), "{}", fault.error.message);
    }
}

#[test]
fn a_failed_transaction_leaves_the_reading_until_it_ends() {
    let mut session = Scripted {
        fails_transactions: true,
        restores_at_commit: true,
        ..Scripted::default()
    };
    let sql = r"begin; set standard_conforming_strings = off; fail; savepoint x; commit; one 'a\'; two";
    let report = run_file(
        &mut session,
        sql.as_bytes(),
        Flavor::Postgres.into(),
        Mode::ContinueOnError,
        &|| false,
        &|| Ok(()),
        &mut |_| {},
    );
    assert_eq!(session.ran[3..], ["savepoint x", "commit", r"one 'a\'", "two"]);
    assert_eq!(report.end, End::Completed);
    assert_eq!((report.statements, report.failed), (4, 3));
}

#[test]
fn a_mysql_session_is_asked_after_every_statement() {
    let mut session = Scripted {
        has_escapes: true,
        ..Scripted::default()
    };
    let report = run_file(
        &mut session,
        "execute mute; two".as_bytes(),
        Flavor::MySql.into(),
        Mode::StopOnError,
        &|| false,
        &|| Ok(()),
        &mut |_| {},
    );
    assert_eq!(session.ran, ["execute mute"]);
    assert_eq!(report.statements, 1);
}

#[test]
fn quotes_are_read_again_as_the_server_does_after_a_commit_that_rolled_back() {
    let mut session = Scripted {
        restores_at_commit: true,
        ..Scripted::default()
    };
    let sql = r"begin; set standard_conforming_strings = off; fail; commit; one 'a\'; two";
    let report = run_file(
        &mut session,
        sql.as_bytes(),
        Flavor::Postgres.into(),
        Mode::ContinueOnError,
        &|| false,
        &|| Ok(()),
        &mut |_| {},
    );
    assert_eq!(session.ran[4..], [r"one 'a\'", "two"]);
    assert_eq!((report.statements, report.failed), (4, 2));
}

#[test]
fn a_file_that_says_it_is_in_another_encoding_ends_the_run_in_every_mode() {
    for mode in [Mode::StopOnError, Mode::ContinueOnError] {
        let (session, report) = run("one;\nSET client_encoding = 'LATIN1';\ntwo", mode);
        assert_eq!(session.ran, ["one"]);
        assert_eq!(fault(&report).line, 2);
        let (_, report) = run("SET client_encoding = 'UTF8'; two", mode);
        assert_eq!(report.end, End::Completed);
    }
}

#[test]
fn an_error_that_repeats_a_long_value_is_kept_by_its_start() {
    let (_, report) = run("long", Mode::ContinueOnError);
    assert_eq!(report.errors[0].error.message.chars().count(), ERROR_CHARS + 1);
}

#[test]
fn a_file_that_cannot_be_read_on_ends_the_run() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("the disk is gone"))
        }
    }
    let mut session = Scripted::default();
    let postgres = Flavor::Postgres.into();
    let input = (&b"select 1; "[..]).chain(Broken);
    let report = run_file(
        &mut session,
        input,
        postgres,
        Mode::ContinueOnError,
        &|| false,
        &|| Ok(()),
        &mut |_| {},
    );
    assert!(fault(&report).error.message.contains("the disk is gone"));
}

#[test]
fn progress_tells_the_statement_before_it_runs_and_ends_at_the_end_of_the_file() {
    let sql = "one;\n\ntwo;\ncopy t from stdin;\n1\n2\n\\.\n";
    let mut seen = Vec::new();
    let mut session = Scripted::default();
    let postgres = Flavor::Postgres.into();
    run_file(
        &mut session,
        sql.as_bytes(),
        postgres,
        Mode::StopOnError,
        &|| false,
        &|| Ok(()),
        &mut |p| seen.push(p.clone()),
    );
    let started: Vec<(u64, u64, &str)> = seen
        .iter()
        .map(|p| (p.statements, p.line, p.current.as_str()))
        .collect();
    assert_eq!(
        started,
        [
            (0, 1, "one"),
            (1, 3, "two"),
            (2, 4, "copy t from stdin"),
            (2, 4, "copy t from stdin")
        ]
    );
    let last = seen.last().expect("the run reported");
    assert_eq!((last.rows, last.bytes), (2, sql.len() as u64 - 3));
    assert!(seen.windows(2).all(|pair| pair[0].bytes <= pair[1].bytes));
}

#[test]
fn a_long_statement_is_shown_by_its_start() {
    assert_eq!(shown("insert\n  into t"), "insert into t");
    let long = shown(&"é".repeat(500));
    assert_eq!(long.chars().count(), SHOWN_CHARS + 1);
    assert!(long.ends_with('…'));
}
