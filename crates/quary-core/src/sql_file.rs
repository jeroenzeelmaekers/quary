//! Runs a SQL file of any size on a session of its own: read in chunks, sent one statement at a
//! time, and nothing kept but counts and the first errors.
//!
//! [`FileRun::send`] is the only way a statement of the file reaches the server, so a check that
//! has to see each of them belongs there.

mod control;
mod input;
mod watched;

use std::io::{self, Read, Write};

use crate::driver::{Finish, Session};
use crate::error::DbError;
use crate::script::{IN_FAILED_TRANSACTION, error_offset, names_quoting};
use crate::split::{Flavor, Piece, StatementReader, Syntax, newlines};

use control::{Control, Transaction};

pub use watched::Watched;

/// The most errors a run keeps; the ones after them are only counted.
pub const LISTED_ERRORS: usize = 100;

/// The longest statement or row a run reads. It is copied to be sent, so for a moment it takes
/// about four times its length. Postgres takes no message over 1 GB, and a
/// quote left open would otherwise read the rest of the file into one statement.
const LONGEST_STATEMENT: usize = 256 * 1024 * 1024;

/// The characters of a statement kept to tell the user which one it is.
const SHOWN_CHARS: usize = 120;

/// The bytes of a statement looked at for a setting it changes; the ones that do are short.
const SETTING_BYTES: usize = 4096;

/// The characters kept of each part of an error, which can quote a whole value back.
const ERROR_CHARS: usize = 2_000;

/// A statement that changes nothing, sent to hear whether the transaction takes any.
const HARMLESS: &str = "SELECT 1";

const NOT_READ: &str = "The file ended here, because Quary could not ask how this session's settings read quotes and \
    backslashes";

/// What a failing statement does to the rest of the file. Going on is not offered inside a single
/// transaction: it would take a savepoint per statement, which the server keeps until the end, and
/// would save half of a file that was asked for whole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// The first error ends the run; the statements before it stay.
    #[default]
    StopOnError,
    /// Every statement is tried.
    ContinueOnError,
    /// One transaction around the file: all of it is saved, or nothing.
    SingleTransaction,
}

/// How far a run is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// The bytes of the file behind it.
    pub bytes: u64,
    /// The statements that ran.
    pub statements: u64,
    pub failed: u64,
    /// The rows sent with `COPY`.
    pub rows: u64,
    /// The line of the statement in flight, 0 before the first.
    pub line: u64,
    /// The start of the statement in flight.
    pub current: String,
}

/// A statement of the file that failed, or the place where the file could not be read on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    /// The statement's place in the file, counted from 1.
    pub statement: u64,
    /// The line the server points at, else the one the statement starts on, counted from 1.
    pub line: u64,
    /// The start of the statement; empty when the file could not be read.
    pub text: String,
    pub error: DbError,
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// The whole file was tried.
    Completed,
    /// An error ended it.
    Stopped(Box<FileError>),
    /// A `COPY` failed in a run that goes on after errors. Its connection cannot be used after it,
    /// so nothing after it ran.
    CopyFailed(Box<FileError>),
    Cancelled,
    /// Everything that was read ran, and then the file turned out to have changed. It can hold more,
    /// or something else, than what ran.
    Changed,
    /// The connection dropped. Nothing is sent again, since what was in flight can have been done.
    Lost(Box<FileError>),
}

/// What the database kept of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changes {
    /// Everything that ran without an error, and was not rolled back by the file itself.
    Kept,
    /// The file left a transaction of its own open, so the server took back what it did in it.
    OpenRolledBack,
    /// The single transaction was rolled back.
    RolledBack,
    /// The run broke off where a `COMMIT` can have been in flight, so only the server knows.
    Unknown,
}

/// What a run did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub end: End,
    pub changes: Changes,
    pub statements: u64,
    /// The statements that failed while the run went on.
    pub failed: u64,
    pub rows: u64,
    /// The first [`LISTED_ERRORS`] of the failed statements. The ones the server refused only
    /// because an error before them had broken the file's transaction are left out.
    pub errors: Vec<FileError>,
    /// The most memory the file's text took at one time, in bytes.
    pub held: usize,
}

impl Report {
    /// The report of a run that could not start.
    pub fn not_started(error: DbError) -> Report {
        Report {
            end: End::Stopped(Box::new(FileError {
                statement: 0,
                line: 0,
                text: String::new(),
                error,
            })),
            changes: Changes::Kept,
            statements: 0,
            failed: 0,
            rows: 0,
            errors: Vec::new(),
            held: 0,
        }
    }
}

/// Runs the SQL in `input`, reading it as `syntax` says, on `session`, which must have been opened
/// for it and be closed after it: that is what keeps a `SET` of the file out of every tab, and
/// rolls back what a run left open. `progress` hears of every statement and every chunk of rows.
/// Once `stopped` says so nothing more is sent. `intact` is asked at the end of `input`, before the
/// last of it is sent, and its error ends the run: see [`Watched::check`]. It is asked again once
/// all of it ran, before a `COMMIT` around it, where its error is [`End::Changed`].
pub fn run_file(
    session: &mut dyn Session,
    input: impl Read,
    syntax: Syntax,
    mode: Mode,
    stopped: &dyn Fn() -> bool,
    intact: &dyn Fn() -> Result<(), DbError>,
    progress: &mut dyn FnMut(&Progress),
) -> Report {
    let input = match input::text(input) {
        Ok(input) => input,
        Err(error) => return Report::not_started(error),
    };
    let mut run = FileRun {
        session,
        reader: StatementReader::new(input, syntax).with_limit(LONGEST_STATEMENT),
        syntax,
        mode,
        stopped,
        intact,
        is_checked: false,
        progress,
        done: Progress::default(),
        transaction: Transaction::default(),
        is_committing: false,
        has_set_syntax: false,
        errors: Vec::new(),
        held: 0,
    };
    let (end, changes) = run.run();
    Report {
        end,
        changes,
        statements: run.done.statements,
        failed: run.done.failed,
        rows: run.done.rows,
        errors: run.errors,
        held: run.held,
    }
}

/// A statement taken from the reader, which reads on while its rows are sent.
struct Taken {
    text: String,
    line: u64,
    has_rows: bool,
    /// The line its first row stands on, once it was sent.
    rows_from: Option<u64>,
    control: Option<Control>,
}

struct FileRun<'a, R> {
    session: &'a mut dyn Session,
    reader: StatementReader<R>,
    syntax: Syntax,
    mode: Mode,
    stopped: &'a dyn Fn() -> bool,
    intact: &'a dyn Fn() -> Result<(), DbError>,
    /// The end of the file was read, and the file was intact then.
    is_checked: bool,
    progress: &'a mut dyn FnMut(&Progress),
    done: Progress,
    /// The transaction the file itself began.
    transaction: Transaction,
    /// The statement in flight, or the one that ended the run, commits the file's transaction.
    is_committing: bool,
    /// The file changed how quotes are read, which the end of a transaction can take back.
    has_set_syntax: bool,
    errors: Vec<FileError>,
    held: usize,
}

impl<R: Read> FileRun<'_, R> {
    fn run(&mut self) -> (End, Changes) {
        if let Some(fault) = self.read_syntax(1, "") {
            return (self.over(fault), Changes::Kept);
        }
        if self.mode != Mode::SingleTransaction {
            let end = self.statements();
            let changes = match &end {
                End::Lost(_) if self.is_committing => Changes::Unknown,
                End::Stopped(_) if self.is_committing => Changes::OpenRolledBack,
                _ if self.transaction.is_open => Changes::OpenRolledBack,
                _ => Changes::Kept,
            };
            return (end, changes);
        }
        if let Err(error) = self.session.run_discarding("BEGIN") {
            return (self.over(self.fault(0, "BEGIN", error)), Changes::RolledBack);
        }
        match self.statements() {
            End::Completed if (self.stopped)() => (End::Cancelled, Changes::RolledBack),
            End::Completed => self.commit(),
            end => (end, Changes::RolledBack),
        }
    }

    fn commit(&mut self) -> (End, Changes) {
        match self.session.run_discarding("COMMIT") {
            Ok(Finish::Cancelled) => (End::Cancelled, Changes::RolledBack),
            Ok(_) => (End::Completed, Changes::Kept),
            Err(error) => {
                let end = self.over(self.fault(self.done.line, "COMMIT", error));
                let changes = match end {
                    End::Lost(_) => Changes::Unknown,
                    _ => Changes::RolledBack,
                };
                (end, changes)
            }
        }
    }

    /// How an error that nothing can come after ends the run.
    fn over(&self, fault: FileError) -> End {
        let fault = Box::new(fault);
        if self.session.is_closed() && !is_answer(&fault.error) {
            End::Lost(fault)
        } else {
            End::Stopped(fault)
        }
    }

    fn fault(&self, line: u64, text: &str, error: DbError) -> FileError {
        FileError {
            statement: self.done.statements + self.done.failed + 1,
            line,
            text: shown(text),
            error: shortened(error),
        }
    }

    fn statements(&mut self) -> End {
        loop {
            if (self.stopped)() {
                return End::Cancelled;
            }
            let mut taken = match self.next() {
                Ok(Some(taken)) => taken,
                Ok(None) if (self.intact)().is_err() => return End::Changed,
                Ok(None) => return End::Completed,
                Err(end) => return end,
            };
            if self.reader.is_whole() && !self.is_checked {
                if let Err(error) = (self.intact)() {
                    return End::Stopped(Box::new(self.fault(self.done.line, "", error)));
                }
                self.is_checked = true;
            }
            self.held = self.held.max(self.reader.buffered() + taken.text.capacity());
            (self.progress)(&self.done);
            if let Some(end) = self.statement(&mut taken) {
                return end;
            }
        }
    }

    /// The next statement of the file, once it is one that may be sent, or the end of the run. The
    /// rows of a `COPY` that was not sent are passed over.
    fn next(&mut self) -> Result<Option<Taken>, End> {
        let number = self.done.statements + self.done.failed + 1;
        let refused = |line, text: &str, error| {
            End::Stopped(Box::new(FileError {
                statement: number,
                line,
                text: shown(text),
                error,
            }))
        };
        let found = loop {
            match self.reader.next_piece() {
                Ok(Some(Piece::Statement(found))) => break found,
                Ok(Some(Piece::CopyData(rows))) => {
                    self.done.bytes += rows.len() as u64;
                    (self.progress)(&self.done);
                    if (self.stopped)() {
                        return Err(End::Cancelled);
                    }
                }
                Ok(None) => return Ok(None),
                Err(err) => return Err(refused(self.done.line, "", unreadable(&err))),
            }
        };
        let text = found.text().map_err(|_| {
            let (line, error) = not_utf8(found.bytes, found.line);
            refused(line, "", error)
        })?;
        if let Some((at, error)) = control::psql_command(text, self.syntax) {
            return Err(refused(
                found.line + newlines(&text.as_bytes()[..at]),
                &text[at..],
                error,
            ));
        }
        if let Some(error) = control::foreign_encoding(text, self.syntax) {
            return Err(refused(found.line, text, error));
        }
        let keyword = found.statement.first_keyword(text).unwrap_or_default();
        let control = Control::of(keyword, text, self.syntax);
        if let Some(control) = control.filter(|_| self.mode == Mode::SingleTransaction)
            && let Some(error) = control.refused_in_single_transaction(keyword)
        {
            return Err(refused(found.line, text, error));
        }
        self.done.bytes = found.offset + found.bytes.len() as u64;
        self.done.line = found.line;
        self.done.current = shown(text);
        Ok(Some(Taken {
            text: text.to_owned(),
            line: found.line,
            has_rows: found.statement.copy_data.is_some(),
            rows_from: None,
            control,
        }))
    }

    /// Runs one statement and counts it. `Some` when the run is over.
    fn statement(&mut self, taken: &mut Taken) -> Option<End> {
        self.is_committing = self.transaction.is_open && taken.control.is_some_and(Control::commits);
        let error = match self.send(taken) {
            Ok(Finish::Cancelled) => return Some(End::Cancelled),
            Ok(_) if self.transaction.rolls_back(taken.control) => {
                self.transaction.after(taken.control, self.syntax.flavor, true);
                DbError::new("the transaction had failed before this, so the server rolled it back")
            }
            Ok(_) => {
                self.transaction.after(taken.control, self.syntax.flavor, true);
                self.is_committing = false;
                self.done.statements += 1;
                let sets_syntax = self.can_change_syntax(&taken.text);
                self.has_set_syntax |= sets_syntax;
                if sets_syntax || (self.has_set_syntax && taken.control.is_some()) {
                    let read = self.read_syntax(taken.line, &taken.text);
                    return read.map(|fault| {
                        self.over(FileError {
                            statement: fault.statement - 1,
                            ..fault
                        })
                    });
                }
                return None;
            }
            Err(Unsent::Stopped) => return Some(End::Cancelled),
            Err(Unsent::File(line, error)) => {
                return Some(End::Stopped(Box::new(self.fault(line, &taken.text, *error))));
            }
            Err(Unsent::Failed(error)) if self.session.is_closed() => {
                let is_answer = is_answer(&error);
                if is_answer && (self.stopped)() {
                    return Some(End::Cancelled);
                }
                let line = error_line(taken, &error);
                let fault = Box::new(self.fault(line, &taken.text, *error));
                return Some(match self.mode {
                    _ if !(is_answer && taken.has_rows) => End::Lost(fault),
                    Mode::ContinueOnError => End::CopyFailed(fault),
                    Mode::StopOnError | Mode::SingleTransaction => End::Stopped(fault),
                });
            }
            Err(Unsent::Failed(error)) => {
                self.transaction.after(taken.control, self.syntax.flavor, false);
                *error
            }
        };
        let fault = self.fault(error_line(taken, &error), &taken.text, error);
        if self.mode != Mode::ContinueOnError {
            return Some(End::Stopped(Box::new(fault)));
        }
        if self.has_set_syntax
            && taken.control.is_some()
            && let Some(fault) = self.read_syntax(taken.line, &taken.text)
        {
            return Some(self.over(fault));
        }
        self.done.failed += 1;
        let refused = fault.error.sqlstate.as_deref() == Some(IN_FAILED_TRANSACTION);
        if !refused && self.errors.len() < LISTED_ERRORS {
            self.errors.push(fault);
        }
        None
    }

    /// Sends one statement to the server, with the rows that follow it. A `COPY` in a transaction
    /// that failed is not sent: the server refuses it like everything else there, but a refused
    /// `COPY` costs the connection. What it answers to [`HARMLESS`] is its answer to that one too.
    fn send(&mut self, taken: &mut Taken) -> Result<Finish, Unsent> {
        if !taken.has_rows {
            return self.session.run_discarding(&taken.text).map_err(Unsent::failed);
        }
        if self.transaction.has_failed() {
            let asked = self.session.run_discarding(HARMLESS).map_err(Unsent::failed)?;
            if asked == Finish::Cancelled {
                return Ok(asked);
            }
        }
        let (reader, done, progress) = (&mut self.reader, &mut self.done, &mut *self.progress);
        let (stopped, intact) = (self.stopped, self.intact);
        let rows_before = done.rows;
        let mut unsent = None;
        let held = &mut self.held;
        let mut feed = |server: &mut dyn Write| -> io::Result<()> {
            loop {
                if stopped() {
                    unsent = Some(Unsent::Stopped);
                    return Err(io::Error::other("the run was cancelled"));
                }
                *held = (*held).max(reader.buffered());
                let rows = match reader.next_rows() {
                    Ok(Some(rows)) => rows,
                    Ok(None) => {
                        let checked = if reader.is_whole() { intact() } else { Ok(()) };
                        return checked.map_err(|error| {
                            unsent = Some(Unsent::File(done.line, Box::new(error)));
                            io::Error::other("the file changed")
                        });
                    }
                    Err(err) => {
                        unsent = Some(Unsent::File(done.line, Box::new(unreadable(&err))));
                        return Err(err);
                    }
                };
                if std::str::from_utf8(rows.bytes).is_err() {
                    let (line, error) = not_utf8(rows.bytes, rows.line);
                    unsent = Some(Unsent::File(line, Box::new(error)));
                    return Err(io::Error::other("the rows are not UTF-8"));
                }
                taken.rows_from.get_or_insert(rows.line);
                server.write_all(rows.bytes)?;
                done.bytes = rows.offset + rows.bytes.len() as u64;
                done.rows += newlines(rows.bytes);
                progress(done);
            }
        };
        let sent = self.session.copy_in(&taken.text, &mut feed);
        if let Some(unsent) = unsent {
            self.done.rows = rows_before;
            return Err(unsent);
        }
        self.done.rows = match &sent {
            Ok(Finish::Changed(count, _)) => rows_before + count,
            _ => rows_before,
        };
        sent.map_err(Unsent::failed)
    }

    /// Reads the file on as the session's settings now say. `Some` when it cannot tell, after the
    /// statement `text` on `line`: that ends the run, since the rest could be cut in the wrong place. When
    /// its connection dropped, the statement after it says so. A transaction that failed refuses the
    /// question too, so the reading stays until the statement that ends it.
    fn read_syntax(&mut self, line: u64, text: &str) -> Option<FileError> {
        if self.session.is_closed() {
            return None;
        }
        match self.session.syntax(self.syntax) {
            Ok(syntax) if syntax != self.syntax => {
                self.syntax = syntax;
                self.reader.set_syntax(syntax);
                None
            }
            Ok(_) => None,
            Err(_) if self.session.is_closed() => None,
            Err(err) if err.sqlstate.as_deref() == Some(IN_FAILED_TRANSACTION) => None,
            Err(err) => Some(self.fault(line, text, DbError::new(format!("{NOT_READ}: {}", err.message)))),
        }
    }

    /// Whether the statement `text` can change how the text after it is quoted. A driver of MySQL asks its
    /// server only when it has to, so there that is every statement: an `EXECUTE` does not say what it sets.
    fn can_change_syntax(&self, text: &str) -> bool {
        self.syntax.flavor == Flavor::MySql || changes_syntax(text)
    }
}

/// Why a statement did not run.
enum Unsent {
    Stopped,
    /// The file could not be read on at this line.
    File(u64, Box<DbError>),
    /// The server refused it, or the connection dropped.
    Failed(Box<DbError>),
}

impl Unsent {
    fn failed(error: DbError) -> Unsent {
        Unsent::Failed(Box::new(error))
    }
}

/// Whether the server itself refused the statement, rather than the connection ending under it. The
/// codes are those of a connection that failed (08) and of a server that went away (57P).
fn is_answer(error: &DbError) -> bool {
    let code = error.sqlstate.as_deref();
    code.is_some_and(|code| !code.starts_with("08") && !code.starts_with("57P"))
}

/// `error` without what would fill the report: the end of a long text, and the query inside.
fn shortened(error: DbError) -> DbError {
    let cut = |mut text: String| {
        if let Some((end, _)) = text.char_indices().nth(ERROR_CHARS) {
            text.truncate(end);
            text.push('…');
            text.shrink_to_fit();
        }
        text
    };
    DbError {
        message: cut(error.message),
        detail: error.detail.map(cut),
        hint: error.hint.map(cut),
        internal: None,
        ..error
    }
}

fn unreadable(err: &io::Error) -> DbError {
    DbError::new(format!("The file could not be read: {err}"))
}

/// The line and the error of the first byte of `bytes` that is not UTF-8, when they start on
/// `line`.
fn not_utf8(bytes: &[u8], line: u64) -> (u64, DbError) {
    let at = match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(err) => err.valid_up_to(),
    };
    let byte = bytes.get(at).copied().unwrap_or_default();
    let error = DbError {
        hint: Some(control::AS_UTF8.into()),
        ..DbError::new(format!("The file is not UTF-8: it holds the byte 0x{byte:02X}"))
    };
    (line + newlines(&bytes[..at]), error)
}

/// The line the server points at, in the rows or in the statement, else where the statement starts.
fn error_line(taken: &Taken, error: &DbError) -> u64 {
    if let (Some(from), Some(row)) = (taken.rows_from, error.copy_line) {
        return from + u64::from(row.saturating_sub(1));
    }
    let before = error_offset(&taken.text, error).and_then(|at| taken.text.as_bytes().get(..at));
    taken.line + before.map_or(0, newlines)
}

/// The start of a statement on one line, with its whitespace run together.
fn shown(text: &str) -> String {
    let mut line = String::new();
    let mut left = SHOWN_CHARS;
    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        for c in word.chars() {
            if left == 0 {
                line.push('…');
                return line;
            }
            line.push(c);
            left -= 1;
        }
    }
    line
}

/// Whether `text` can change how the text after it is quoted.
fn changes_syntax(text: &str) -> bool {
    if text.len() > SETTING_BYTES {
        return false;
    }
    let text = text.to_ascii_lowercase();
    ["reset", "discard"].iter().any(|verb| text.starts_with(verb)) || names_quoting(&text)
}

#[cfg(test)]
mod tests;
