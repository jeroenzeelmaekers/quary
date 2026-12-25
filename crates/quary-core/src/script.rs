//! A script run one statement at a time on one session, and where a server's error points in it.

use std::ops::Range;

use crate::driver::{Event, Finish, RunOptions, Session};
use crate::error::DbError;

/// What a script does when one of its statements fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnError {
    /// The statements after it do not run.
    #[default]
    Stop,
    /// The statements after it run as if it had not been there.
    Continue,
}

/// Runs the statements of `sql` at the byte ranges `statements`, in order, on `session`.
///
/// Each statement's events follow an [`Event::Statement`] with its index, and a statement that
/// fails sends [`Event::Failed`]. The script ends after the last statement, after a failure when
/// `on_error` is [`OnError::Stop`], after a cancelled statement, or before the next statement once
/// `stopped` says so. It returns an error only when the connection is gone, so nothing after it
/// could run.
pub fn run_script(
    session: &mut dyn Session,
    sql: &str,
    statements: &[Range<usize>],
    options: &RunOptions,
    on_error: OnError,
    stopped: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(Event),
) -> Result<(), DbError> {
    session.begin_script();
    for (index, range) in statements.iter().enumerate() {
        if stopped() {
            break;
        }
        sink(Event::Statement(index));
        let Some(text) = sql.get(range.clone()) else {
            sink(Event::Failed(DbError::new("the statement is not part of the script")));
            if on_error == OnError::Stop {
                break;
            }
            continue;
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
    }
    Ok(())
}

/// The byte of `statement` that `err` points at, from the server's 1-based character position in
/// the statement, or in a query it ran on the statement's behalf when that query is part of the
/// statement's text. A position past the end points at the end.
pub fn error_offset(statement: &str, err: &DbError) -> Option<usize> {
    if let Some(position) = err.position {
        return char_offset(statement, position);
    }
    let internal = err.internal().filter(|internal| !internal.query.is_empty())?;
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
    use crate::error::{ErrorPlace, InternalPosition};
    use crate::grid::Column;
    use crate::object::DbObject;
    use crate::split::{Flavor, split};
    use crate::type_class::TypeClass;
    use std::cell::Cell;
    use std::time::Duration;

    /// Answers each statement by its text: `fail…` fails, `drop…` fails and closes, `stop…` is
    /// cancelled, `notice…` sends a notice, and anything else returns one row.
    #[derive(Default)]
    struct Scripted {
        /// How many statements had run at each start of a script.
        begun: Vec<usize>,
        ran: Vec<String>,
        closed: bool,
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
            Ok(())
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
        split(sql, Flavor::Postgres).into_iter().map(|s| s.range).collect()
    }

    fn run(sql: &str, on_error: OnError) -> (Scripted, Vec<Event>, Result<(), DbError>) {
        let mut session = Scripted::default();
        let mut events = Vec::new();
        let result = run_script(
            &mut session,
            sql,
            &ranges(sql),
            &RunOptions::default(),
            on_error,
            &|| false,
            &mut |event| events.push(event),
        );
        (session, events, result)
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
        let result = run_script(
            &mut session,
            sql,
            &ranges(sql),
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
        let err = DbError::new("function nope() does not exist").with_place(ErrorPlace {
            internal: Some(InternalPosition {
                position: 8,
                query: "SELECT nope()".into(),
            }),
            ..ErrorPlace::default()
        });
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
