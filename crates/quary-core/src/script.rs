//! A script run one statement at a time on one session, and where a server's error points in it.

use std::ops::Range;

use crate::driver::{Event, Finish, RunOptions, Session};
use crate::error::DbError;
use crate::split::{Flavor, RunScope, Statement, Syntax, run_statements};

/// The code of what a transaction refuses once a statement in it failed: everything, until it ends.
pub(crate) const IN_FAILED_TRANSACTION: &str = "25P02";

const CONNECTION_GONE: &str = "The script ended here, because its connection was closed after the statement before this \
    one. On a new connection, the rest could run in another database or outside its transaction.";

const CUT_OTHERWISE: &str = "Nothing ran, because this session's settings read quotes or backslashes differently \
    than Quary did, so the statements would have been cut in the wrong place.";
const UNSURE: &str = "Nothing ran, because the text before the caret changes how quotes or backslashes are read, and \
    read otherwise there is another statement at the caret. Select the statement to run, and run it again.";
const PAST_THE_END: &str = "Nothing from here on ran, because this session's settings now read quotes or backslashes \
    differently, and the next statement goes on past the end of what was to run.";
/// The settings that change what a quote or a backslash means.
const SETTINGS: [&str; 2] = ["standard_conforming_strings", "sql_mode"];
const NOT_READ: &str = "Nothing from here on ran, because Quary could not ask how this session's settings read quotes \
    and backslashes";

/// What a script does when one of its statements fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnError {
    /// The statements after it do not run.
    #[default]
    Stop,
    /// The statements after it run as if it had not been there.
    Continue,
}

/// A script and its statements, to run with [`run_script`].
#[derive(Clone, Copy, Debug)]
pub struct Script<'a> {
    pub sql: &'a str,
    /// The byte ranges of its statements in `sql`.
    pub statements: &'a [Range<usize>],
    /// How it was cut from what somebody wrote. `None` for a statement Quary made, which is run as it is.
    pub cut: Option<&'a Cut>,
}

/// A script as it was cut from a text, which only holds for a session that reads quotes and backslashes
/// the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cut {
    text: String,
    scope: RunScope,
    selection: Range<usize>,
    syntax: Syntax,
    range: Range<usize>,
    statements: Vec<Statement>,
}

impl Cut {
    /// What `scope` takes from `text`, where `selection` is selected. `None` when that is nothing.
    pub fn new(text: &str, syntax: impl Into<Syntax>, scope: RunScope, selection: Range<usize>) -> Option<Cut> {
        let syntax = syntax.into();
        let (range, statements) = run_statements(text, syntax, &[], scope, selection.clone())?;
        Some(Cut {
            text: text.to_owned(),
            scope,
            selection,
            syntax,
            range,
            statements,
        })
    }

    /// The bytes of the text it takes.
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    pub fn sql(&self) -> &str {
        self.text.get(self.range.clone()).unwrap_or_default()
    }

    pub fn syntax(&self) -> Syntax {
        self.syntax
    }

    /// Its statements, with their ranges counted in [`Cut::sql`].
    pub fn statements(&self) -> &[Statement] {
        &self.statements
    }

    /// The same part of the text as a session finds it that starts out reading as `first` and changes that
    /// in `turns`.
    fn as_read(&self, first: Syntax, turns: &[(usize, Syntax)]) -> Option<(Range<usize>, Vec<Range<usize>>)> {
        let (range, statements) = run_statements(&self.text, first, turns, self.scope, self.selection.clone())?;
        Some((range, ranges(&statements)))
    }

    /// Whether a session that reads as `syntax` finds the same statements in the same place.
    fn holds_for(&self, syntax: Syntax) -> bool {
        self.as_read(syntax, &[]) == Some((self.range(), ranges(&self.statements)))
    }

    /// Why it does not run in a session that reads as `syntax`, `None` when it does.
    fn refused(&self, syntax: Syntax) -> Option<DbError> {
        if !self.holds_for(syntax) {
            let now = self.as_read(syntax, &[]).map_or(0, |(_, statements)| statements.len());
            let counts = match (self.scope, self.statements.len()) {
                (RunScope::All, before) if before != now => format!(" ({before} before, {now} now)"),
                _ => String::new(),
            };
            return Some(DbError::new(format!(
                "{CUT_OTHERWISE} Quary now finds the statements as the session does{counts}: check what will run, and \
                 run it again."
            )));
        }
        self.is_unsure().then(|| DbError::new(UNSURE))
    }

    /// Whether the statement at the caret is another one once a setting named before it says how to read:
    /// what is there can be a piece of a quoted text. A selection says itself where the statement starts.
    fn is_unsure(&self) -> bool {
        if self.scope != RunScope::Current || !self.selection.is_empty() {
            return false;
        }
        let before = self.text.get(..self.selection.end).unwrap_or_default();
        let readings = [(false, false), (false, true), (true, false), (true, true)];
        names_quoting(before)
            && !readings.into_iter().all(|(backslash_escapes, ansi_quotes)| {
                self.holds_for(Syntax {
                    backslash_escapes,
                    ansi_quotes: match self.syntax.flavor {
                        Flavor::MySql => ansi_quotes,
                        _ => self.syntax.ansi_quotes,
                    },
                    ..self.syntax
                })
            })
    }
}

/// Whether `text` names a setting that changes what a quote or a backslash means.
pub(crate) fn names_quoting(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    SETTINGS.iter().any(|setting| text.contains(setting))
}

fn ranges(statements: &[Statement]) -> Vec<Range<usize>> {
    statements.iter().map(|statement| statement.range.clone()).collect()
}

/// How a session reads the script it is running, and where that puts the statements.
struct Reading<'a> {
    cut: &'a Cut,
    first: Syntax,
    /// From which statement on the session read otherwise, and how.
    turns: Vec<(usize, Syntax)>,
}

impl Reading<'_> {
    fn syntax(&self) -> Syntax {
        self.turns.last().map_or(self.first, |(_, syntax)| *syntax)
    }

    /// The statements when the session reads as `syntax` from the one at `index` on, `None` when it did so
    /// already.
    fn turn(&mut self, index: usize, syntax: Syntax) -> Option<Vec<Range<usize>>> {
        if syntax == self.syntax() {
            return None;
        }
        self.turns.push((index, syntax));
        self.cut
            .as_read(self.first, &self.turns)
            .map(|(_, statements)| statements)
    }
}

/// Runs the statements of `script`, in order, on `session`.
///
/// One that was cut from a text is only run when `session` finds the same statements in it, so that no
/// piece of a quoted text ever runs as a statement; otherwise its first statement fails and nothing runs.
/// The same goes for the statement at the caret when a setting named before it could make it another one.
/// After each statement `session` says how it reads now, and what is left is cut again when that changed,
/// which an [`Event::Recut`] tells. A session that cannot say so ends the script, except in a transaction
/// that failed: that refuses the question as it does every statement, and is asked again after the next.
///
/// Each statement's events follow an [`Event::Statement`] with its index, and a statement that
/// fails sends [`Event::Failed`]. The script ends after the last statement, after a failure when
/// `on_error` is [`OnError::Stop`], after a cancelled statement, or before the next statement once
/// `stopped` says so. It also ends, with an [`Event::Failed`] for the next statement whatever `on_error`
/// says, once `session` closed its connection: the next one would not have what the script set up. It
/// returns an error only when the connection is gone, so nothing after it could run.
pub fn run_script(
    session: &mut dyn Session,
    script: &Script<'_>,
    options: &RunOptions,
    on_error: OnError,
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), DbError> {
    session.begin_script();
    let mut statements = script.statements.to_vec();
    let mut reading = None;
    if let Some(cut) = script.cut {
        let syntax = match session.syntax(cut.syntax) {
            Ok(syntax) => syntax,
            Err(err) if is_refused(&err) => cut.syntax,
            Err(_) if stopped() => return Ok(()),
            Err(err) if session.is_closed() => return Err(err),
            Err(err) => {
                sink(Event::Statement(0));
                sink(Event::Failed(not_read(&err)));
                return Ok(());
            }
        };
        if syntax != cut.syntax {
            sink(Event::Recut {
                syntax,
                statements: statements.clone(),
            });
        }
        if let Some(why) = cut.refused(syntax) {
            sink(Event::Statement(0));
            sink(Event::Failed(why));
            return Ok(());
        }
        reading = Some(Reading {
            cut,
            first: syntax,
            turns: Vec::new(),
        });
    }
    let mut index = 0;
    while let Some(range) = statements.get(index).cloned() {
        if stopped() {
            break;
        }
        sink(Event::Statement(index));
        if index > 0 && session.is_closed() {
            sink(Event::Failed(DbError::new(CONNECTION_GONE)));
            break;
        }
        let Some(text) = script.sql.get(range) else {
            sink(Event::Failed(DbError::new(PAST_THE_END)));
            break;
        };
        let mut cancelled = false;
        let ran = session.run(text, options, &mut |event| {
            cancelled |= event == Event::Finished(Finish::Cancelled);
            sink(event);
        });
        match ran {
            Ok(()) if cancelled => break,
            Ok(()) => {}
            Err(err) if session.is_closed() => return Err(err),
            Err(err) => {
                sink(Event::Failed(err));
                if on_error == OnError::Stop {
                    break;
                }
            }
        }
        index += 1;
        let Some(reading) = reading.as_mut().filter(|_| !session.is_closed()) else {
            continue;
        };
        match session.syntax(reading.syntax()) {
            Ok(syntax) => {
                if let Some(anew) = reading.turn(index, syntax) {
                    statements.clone_from(&anew);
                    sink(Event::Recut {
                        syntax,
                        statements: anew,
                    });
                }
            }
            Err(_) if session.is_closed() => {}
            Err(err) if is_refused(&err) => {}
            Err(err) => {
                if index < statements.len() && !stopped() {
                    sink(Event::Statement(index));
                    sink(Event::Failed(not_read(&err)));
                }
                break;
            }
        }
    }
    Ok(())
}

fn is_refused(err: &DbError) -> bool {
    err.sqlstate.as_deref() == Some(IN_FAILED_TRANSACTION)
}

fn not_read(err: &DbError) -> DbError {
    DbError::new(format!("{NOT_READ}: {}", err.message))
}

/// The byte of `statement` that `err` points at, from the server's 1-based character position in
/// the statement, or in a query it ran on the statement's behalf when that query is part of the
/// statement's text. A position past the end points at the end.
pub fn error_offset(statement: &str, err: &DbError) -> Option<usize> {
    if let Some(position) = err.position {
        return char_offset(statement, position);
    }
    let internal = err.internal.as_deref().filter(|internal| !internal.query.is_empty())?;
    let base = statement.find(&internal.query)?;
    Some(base + char_offset(&internal.query, internal.position)?)
}

/// [`error_offset`] for the statement at bytes `statement` of `script`, as a byte of `script`.
pub fn script_error_offset(script: &str, statement: Range<usize>, err: &DbError) -> Option<usize> {
    let start = statement.start;
    Some(start + error_offset(script.get(statement)?, err)?)
}

fn char_offset(text: &str, position: u32) -> Option<usize> {
    let index = usize::try_from(position.checked_sub(1)?).ok()?;
    Some(text.char_indices().nth(index).map_or(text.len(), |(at, _)| at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{Cancel, ServerInfo};
    use crate::error::InternalPosition;
    use crate::grid::Column;
    use crate::object::DbObject;
    use crate::split::{Flavor, split};
    use crate::type_class::TypeClass;
    use std::cell::Cell;
    use std::time::Duration;

    /// Answers each statement by its text: `fail…` fails, `drop…` fails and closes, `stop…` is
    /// cancelled, `notice…` sends a notice, and anything else returns one row, after which `last…` closes.
    /// `set escapes…` has the session read a backslash as an escape, `set none…` no longer, and after
    /// `mute…` it cannot say how it reads.
    #[derive(Default)]
    struct Scripted {
        /// How many statements had run at each start of a script.
        begun: Vec<usize>,
        ran: Vec<String>,
        closed: bool,
        has_escapes: bool,
        is_mute: bool,
        /// Its transaction failed, after `break…` and until `end…`.
        has_failed: bool,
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

        fn begin_script(&mut self) {
            self.begun.push(self.ran.len());
        }

        fn run(&mut self, sql: &str, _: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
            self.ran.push(sql.to_owned());
            if sql.starts_with("fail") {
                return Err(DbError::new(sql));
            }
            if sql.starts_with("drop") {
                self.closed = true;
                return Err(DbError::new("connection closed"));
            }
            if sql.starts_with("stop") {
                sink(Event::Finished(Finish::Cancelled));
                return Ok(());
            }
            if sql.starts_with("notice") {
                sink(Event::Notice(sql.to_owned()));
                sink(Event::Finished(Finish::Changed(0, Duration::ZERO)));
                return Ok(());
            }
            sink(Event::Begin(vec![Column::new(0, "a", "text", TypeClass::Text)]));
            sink(Event::Rows(vec![Box::from([Some(Box::from(sql))])]));
            sink(Event::Finished(Finish::Done(Duration::ZERO)));
            self.closed = sql.starts_with("last");
            self.is_mute |= sql.starts_with("mute");
            self.has_failed = sql.starts_with("break") || (self.has_failed && !sql.starts_with("end"));
            self.has_escapes = sql.starts_with("set escapes") || (self.has_escapes && !sql.starts_with("set none"));
            Ok(())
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
            self.closed
        }
    }

    fn ranges(sql: &str) -> Vec<Range<usize>> {
        super::ranges(&split(sql, Flavor::Postgres))
    }

    fn run(sql: &str, on_error: OnError) -> (Scripted, Vec<Event>, Result<(), DbError>) {
        let cut = Cut::new(sql, Flavor::Postgres, RunScope::All, 0..0).expect("the script has a statement");
        run_cut(Scripted::default(), &cut, on_error)
    }

    fn run_cut(mut session: Scripted, cut: &Cut, on_error: OnError) -> (Scripted, Vec<Event>, Result<(), DbError>) {
        let mut events = Vec::new();
        let statements = super::ranges(cut.statements());
        let script = Script {
            sql: cut.sql(),
            statements: &statements,
            cut: Some(cut),
        };
        let result = run_script(
            &mut session,
            &script,
            &RunOptions::default(),
            on_error,
            &|| false,
            &mut |event| events.push(event),
        );
        (session, events, result)
    }

    fn recuts(events: &[Event]) -> Vec<(bool, usize)> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Recut { syntax, statements } => Some((syntax.backslash_escapes, statements.len())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_script_that_changes_its_quoting_is_cut_as_the_session_reads_it() {
        let sql = r"set escapes; log 'a\'; drop t; '; set none; log 'C:\'; two";
        let (session, events, _) = run(sql, OnError::Continue);
        assert_eq!(
            session.ran,
            ["set escapes", r"log 'a\'; drop t; '", "set none", r"log 'C:\'", "two"]
        );
        assert_eq!(statements(&events), [0, 1, 2, 3, 4]);
        assert_eq!(recuts(&events), [(true, 4), (false, 5)]);
    }

    #[test]
    fn a_delimiter_before_the_first_statement_still_ends_them() {
        let sql = "DELIMITER $$\none; and more$$\ntwo$$\nDELIMITER ;\nthree;";
        let cut = Cut::new(sql, Flavor::MySql, RunScope::All, 0..0).expect("the script has a statement");
        assert_eq!(cut.range().start, 13);
        let session = Scripted {
            has_escapes: true,
            ..Scripted::default()
        };
        let (session, events, _) = run_cut(session, &cut, OnError::Stop);
        assert_eq!(session.ran, ["one; and more", "two", "three"]);
        assert!(recuts(&events).is_empty());
    }

    #[test]
    fn a_statement_that_a_session_would_cut_otherwise_never_runs() {
        let text = r"log ('a\'); drop t; ')";
        let caret = text.find("drop").expect("it is there");
        let cut = Cut::new(text, Flavor::Postgres, RunScope::Current, caret..caret).expect("a statement");
        assert_eq!(cut.sql(), "drop t");
        let escaping = || Scripted {
            has_escapes: true,
            ..Scripted::default()
        };
        for on_error in [OnError::Stop, OnError::Continue] {
            let (session, events, result) = run_cut(escaping(), &cut, on_error);
            assert_eq!(result, Ok(()));
            assert!(session.ran.is_empty(), "{:?}", session.ran);
            assert!(
                failures(&events)[0].starts_with(CUT_OTHERWISE),
                "{:?}",
                failures(&events)
            );
            assert_eq!(recuts(&events), [(true, 1)], "the editor learns how to cut it");
        }
        let plain = Cut::new("one; two", Flavor::Postgres, RunScope::All, 0..0).expect("a script");
        let (session, events, _) = run_cut(escaping(), &plain, OnError::Stop);
        assert_eq!(session.ran, ["one", "two"], "the same statements either way");
        assert_eq!(recuts(&events), [(true, 2)]);
    }

    #[test]
    fn a_refused_script_says_how_many_statements_it_has_now() {
        let cut = Cut::new(r"log ('a\'); drop t; ')", Flavor::Postgres, RunScope::All, 0..0).expect("a script");
        let session = Scripted {
            has_escapes: true,
            ..Scripted::default()
        };
        let (session, events, _) = run_cut(session, &cut, OnError::Stop);
        assert!(session.ran.is_empty());
        assert!(
            failures(&events)[0].contains("(3 before, 1 now)"),
            "{:?}",
            failures(&events)
        );
    }

    #[test]
    fn a_statement_at_the_caret_that_a_setting_before_it_makes_another_one_never_runs() {
        let text = r"set sql_mode = 'NO_BACKSLASH_ESCAPES'; log ('C:\'); set sql_mode = ''; log ('a; drop t; b')";
        let caret = text.find("drop").expect("it is there");
        let cut = Cut::new(text, Flavor::MySql, RunScope::Current, caret..caret).expect("a statement");
        assert_eq!(cut.sql(), "drop t");
        let escaping = || Scripted {
            has_escapes: true,
            ..Scripted::default()
        };
        let (session, events, _) = run_cut(escaping(), &cut, OnError::Continue);
        assert!(session.ran.is_empty(), "{:?}", session.ran);
        assert_eq!(failures(&events), [UNSURE]);

        let selected = Cut::new(text, Flavor::MySql, RunScope::Current, caret..caret + 6).expect("a statement");
        assert_eq!(run_cut(escaping(), &selected, OnError::Stop).0.ran, ["drop t"]);
        let first = Cut::new(text, Flavor::MySql, RunScope::Current, 20..20).expect("a statement");
        let (session, events, _) = run_cut(escaping(), &first, OnError::Stop);
        assert_eq!(session.ran.len(), 1, "every reading finds it: {:?}", failures(&events));
        let unnamed = text.replace("sql_mode", "mode");
        let caret = unnamed.find("drop").expect("it is there");
        let unnamed = Cut::new(&unnamed, Flavor::MySql, RunScope::Current, caret..caret).expect("a statement");
        assert_eq!(run_cut(escaping(), &unnamed, OnError::Stop).0.ran, ["drop t"]);
    }

    #[test]
    fn a_statement_that_goes_on_past_what_was_to_run_says_why() {
        let text = r"set none; log '\'' -- '";
        let escaping = Syntax {
            backslash_escapes: true,
            ..Flavor::Postgres.into()
        };
        let cut = Cut::new(text, escaping, RunScope::All, 0..0).expect("a script");
        assert!(cut.range().end < text.len());
        let session = Scripted {
            has_escapes: true,
            ..Scripted::default()
        };
        let (session, events, _) = run_cut(session, &cut, OnError::Stop);
        assert_eq!(session.ran, ["set none"]);
        assert_eq!(failures(&events), [PAST_THE_END]);
    }

    #[test]
    fn a_failed_transaction_leaves_the_reading_until_it_ends() {
        let sql = r"set escapes; break; two; end; log 'a\'; drop t; '";
        let (session, events, _) = run(sql, OnError::Continue);
        assert_eq!(
            session.ran,
            ["set escapes", "break", "two", "end", r"log 'a\'; drop t; '"]
        );
        assert!(failures(&events).is_empty(), "{:?}", failures(&events));
        let cut = Cut::new("end; one", Flavor::Postgres, RunScope::All, 0..0).expect("a script");
        let failed = Scripted {
            has_failed: true,
            ..Scripted::default()
        };
        let (session, events, _) = run_cut(failed, &cut, OnError::Stop);
        assert_eq!(session.ran, ["end", "one"]);
        assert!(failures(&events).is_empty(), "{:?}", failures(&events));
    }

    #[test]
    fn a_session_that_cannot_say_how_it_reads_ends_the_script() {
        let (session, events, result) = run("one; mute; three; four", OnError::Continue);
        assert_eq!(result, Ok(()));
        assert_eq!(session.ran, ["one", "mute"]);
        assert_eq!(statements(&events), [0, 1, 2]);
        assert!(failures(&events)[0].ends_with("no answer"), "{:?}", failures(&events));
        let (_, events, _) = run("one; mute", OnError::Stop);
        assert!(failures(&events).is_empty(), "nothing was left to run");
        let cut = Cut::new("one", Flavor::Postgres, RunScope::All, 0..0).expect("a statement");
        let mute = Scripted {
            is_mute: true,
            ..Scripted::default()
        };
        let (session, events, _) = run_cut(mute, &cut, OnError::Stop);
        assert!(session.ran.is_empty() && failures(&events).len() == 1);
    }

    #[test]
    fn a_statement_quary_made_runs_as_it_is() {
        let mut session = Scripted {
            is_mute: true,
            ..Scripted::default()
        };
        let sql = r"select 'a\'; b'";
        let whole = 0..sql.len();
        let script = Script {
            sql,
            statements: std::slice::from_ref(&whole),
            cut: None,
        };
        let options = RunOptions::default();
        let result = run_script(&mut session, &script, &options, OnError::Stop, &|| false, &mut |_| {});
        assert_eq!(result, Ok(()));
        assert_eq!(session.ran, [sql]);
    }

    fn statements(events: &[Event]) -> Vec<usize> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Statement(index) => Some(*index),
                _ => None,
            })
            .collect()
    }

    fn failures(events: &[Event]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Failed(err) => Some(err.message.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn each_statement_runs_on_its_own_after_its_boundary() {
        let (session, events, result) = run("one;\n notice two ;\nthree", OnError::Stop);
        assert_eq!(result, Ok(()));
        assert_eq!(session.ran, ["one", "notice two", "three"]);
        assert_eq!(session.begun, [0], "the session hears of the script once, before it");
        assert_eq!(statements(&events), [0, 1, 2]);
        assert_eq!(events[0], Event::Statement(0));
        assert!(events.contains(&Event::Notice("notice two".into())));
        let notice = events.iter().position(|e| *e == Event::Notice("notice two".into()));
        let second = events.iter().position(|e| *e == Event::Statement(1));
        assert!(second < notice);
    }

    #[test]
    fn a_failure_stops_the_script_by_default() {
        let (session, events, result) = run("one; fail two; three", OnError::Stop);
        assert_eq!(result, Ok(()));
        assert_eq!(session.ran, ["one", "fail two"]);
        assert_eq!(failures(&events), ["fail two"]);
        assert_eq!(events.last(), Some(&Event::Failed(DbError::new("fail two"))));
    }

    #[test]
    fn a_script_asked_to_continue_runs_past_every_failure() {
        let (session, events, _) = run("fail one; two; fail three; four", OnError::Continue);
        assert_eq!(session.ran.len(), 4);
        assert_eq!(statements(&events), [0, 1, 2, 3]);
        assert_eq!(failures(&events), ["fail one", "fail three"]);
    }

    #[test]
    fn a_lost_connection_ends_the_script_with_its_error() {
        let (session, events, result) = run("one; drop two; three", OnError::Continue);
        assert_eq!(result, Err(DbError::new("connection closed")));
        assert_eq!(session.ran, ["one", "drop two"]);
        assert!(failures(&events).is_empty());
    }

    #[test]
    fn a_script_never_goes_on_to_another_connection() {
        for on_error in [OnError::Stop, OnError::Continue] {
            let (session, events, result) = run("one; last two; three; four", on_error);
            assert_eq!(result, Ok(()));
            assert_eq!(session.ran, ["one", "last two"], "{on_error:?}");
            assert_eq!(statements(&events), [0, 1, 2]);
            assert_eq!(failures(&events), [CONNECTION_GONE]);
        }
        let (_, events, _) = run("one; last two", OnError::Stop);
        assert!(failures(&events).is_empty(), "nothing was left to run");
    }

    #[test]
    fn a_cancelled_statement_ends_the_script() {
        let (session, _, result) = run("one; stop two; three", OnError::Continue);
        assert_eq!(result, Ok(()));
        assert_eq!(session.ran, ["one", "stop two"]);
    }

    #[test]
    fn a_stop_between_statements_runs_none_after_it() {
        let sql = "one; two; three";
        let mut session = Scripted::default();
        let calls = Cell::new(0);
        let stopped = || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        };
        let mut events = Vec::new();
        let script = Script {
            sql,
            statements: &ranges(sql),
            cut: None,
        };
        let result = run_script(
            &mut session,
            &script,
            &RunOptions::default(),
            OnError::Stop,
            &stopped,
            &mut |event| events.push(event),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(session.ran, ["one", "two"]);
    }

    fn at(position: u32) -> DbError {
        DbError {
            position: Some(position),
            ..DbError::new("syntax error")
        }
    }

    #[test]
    fn a_position_counts_characters_from_one() {
        assert_eq!(error_offset("SELECT * FROM nope", &at(15)), Some(14));
        assert_eq!(error_offset("SELECT 1", &at(1)), Some(0));
        assert_eq!(error_offset("SELECT 1", &at(0)), None);
        assert_eq!(error_offset("SELECT 1", &DbError::new("no position")), None);
    }

    #[test]
    fn a_position_after_multibyte_characters_lands_on_the_same_character() {
        let sql = "SELECT 'héllo 🦀', nope";
        let offset = error_offset(sql, &at(19)).expect("the position is in the text");
        assert_eq!(&sql[offset..], "nope");
        assert_eq!(offset, 22);
    }

    #[test]
    fn a_crlf_counts_as_two_characters() {
        let sql = "SELECT 1,\r\n  nope";
        let offset = error_offset(sql, &at(14)).expect("the position is in the text");
        assert_eq!(&sql[offset..], "nope");
    }

    #[test]
    fn a_position_at_the_end_of_input_points_after_the_last_character() {
        assert_eq!(error_offset("SELECT (1", &at(10)), Some(9));
        assert_eq!(error_offset("SELECT é", &at(40)), Some(9));
    }

    #[test]
    fn an_internal_position_points_into_the_statement_holding_its_query() {
        let sql = "DO $$ BEGIN PERFORM nope(); END $$";
        let err = DbError {
            internal: Some(Box::new(InternalPosition {
                position: 8,
                query: "SELECT nope()".into(),
            })),
            ..DbError::new("function nope() does not exist")
        };
        assert_eq!(error_offset(sql, &err), None);
        let body = "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $$ SELECT nope() $$";
        let offset = error_offset(body, &err).expect("the query is in the statement");
        assert_eq!(&body[offset..offset + 4], "nope");
    }

    #[test]
    fn an_error_in_a_later_statement_maps_into_the_script() {
        let script = "SELECT 1;\r\n-- ünïcode\r\nSELECT 'ü', nope FROM t;\r\nSELECT 3";
        let statements = ranges(script);
        let second = statements[1].clone();
        let offset = script_error_offset(script, second, &at(13)).expect("the statement has the position");
        assert_eq!(&script[offset..offset + 4], "nope");
    }

    #[test]
    fn a_selection_in_the_middle_of_a_script_maps_from_where_it_starts() {
        let script = "SELECT 1;\nSELECT 'é' || x, broken;\nSELECT 3;";
        let selection = 10..script.len();
        let selected = &script[selection.clone()];
        let first = ranges(selected)[0].clone();
        let statement = selection.start + first.start..selection.start + first.end;
        let offset = script_error_offset(script, statement, &at(18)).expect("the position is in the statement");
        assert_eq!(&script[offset..offset + 6], "broken");
        assert_eq!(script_error_offset(script, 90..95, &at(1)), None);
    }
}
