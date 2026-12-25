use std::io::{self, Read};
use std::str::Utf8Error;

use super::splitter::{Splitter, Step};
use super::{Statement, Syntax};

const CHUNK: usize = 64 * 1024;

/// Splits a script as it is read, for one too large to hold in memory. Its buffer grows only with
/// the longest statement, comment or `COPY` row.
pub struct StatementReader<R> {
    input: R,
    chunk: usize,
    buffer: Vec<u8>,
    offset: u64,
    is_whole: bool,
    splitter: Splitter,
    /// What the splitter found while looking for more rows, for [`StatementReader::next_piece`].
    ahead: Option<Step>,
    lines: Lines,
    limit: usize,
}

/// How many lines of the script come before a byte of the buffer. It only moves forward, so each
/// byte is counted once.
#[derive(Default)]
struct Lines {
    counted: usize,
    before: u64,
}

impl Lines {
    fn move_to(&mut self, buffer: &[u8], at: usize) {
        if let Some(passed) = buffer.get(self.counted..at) {
            self.before += newlines(passed);
            self.counted = at;
        }
    }

    fn number(&self) -> u64 {
        self.before + 1
    }
}

/// The line breaks in `bytes`.
pub(crate) fn newlines(bytes: &[u8]) -> u64 {
    bytes.iter().filter(|byte| **byte == b'\n').count() as u64
}

/// What comes next in a streamed script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    Statement(ScriptStatement<'a>),
    /// Whole rows for the `COPY … FROM stdin` before it, without the `\.` line that ends them. A
    /// table's rows come in as many pieces as they need.
    CopyData(&'a [u8]),
}

/// A statement of a streamed script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptStatement<'a> {
    /// The statement as the file holds it. A `mysqldump` writes binary values raw, so it need not
    /// be UTF-8.
    pub bytes: &'a [u8],
    /// The byte of the script the statement starts at.
    pub offset: u64,
    /// The line of the script the statement starts on, counted from 1.
    pub line: u64,
    /// The statement's details, with its ranges counted in `bytes`. Its `copy_data` is empty, or
    /// `None` when it takes none; the rows follow as [`Piece::CopyData`].
    pub statement: Statement,
}

/// Whole rows of a streamed `COPY … FROM stdin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyRows<'a> {
    pub bytes: &'a [u8],
    /// The byte of the script the rows start at.
    pub offset: u64,
    /// The line of the script the rows start on, counted from 1.
    pub line: u64,
}

impl<'a> ScriptStatement<'a> {
    pub fn text(&self) -> Result<&'a str, Utf8Error> {
        std::str::from_utf8(self.bytes)
    }
}

impl<R: Read> StatementReader<R> {
    pub fn new(input: R, syntax: impl Into<Syntax>) -> StatementReader<R> {
        StatementReader::with_chunk_size(input, syntax, CHUNK)
    }

    /// A reader that asks `input` for at least `chunk` bytes at a time.
    pub fn with_chunk_size(input: R, syntax: impl Into<Syntax>, chunk: usize) -> StatementReader<R> {
        StatementReader {
            input,
            chunk: chunk.max(1),
            buffer: Vec::new(),
            offset: 0,
            is_whole: false,
            splitter: Splitter::new(syntax.into()),
            ahead: None,
            lines: Lines::default(),
            limit: usize::MAX,
        }
    }

    /// Gives up with an error once a statement or row runs past `bytes`, as everything after a
    /// quote left open does.
    pub fn with_limit(mut self, bytes: usize) -> StatementReader<R> {
        self.limit = bytes;
        self
    }

    /// Reads the statements after the last one returned as `syntax`, for a script that changed
    /// the session's settings.
    pub fn set_syntax(&mut self, syntax: impl Into<Syntax>) {
        self.splitter.set_syntax(syntax.into());
    }

    /// The bytes of memory the script's text takes at this moment.
    pub fn buffered(&self) -> usize {
        self.buffer.capacity()
    }

    /// Whether the end of the script was read. The statement it cuts off, if there is one, is only
    /// returned after this holds.
    pub fn is_whole(&self) -> bool {
        self.is_whole
    }

    /// The next statement or rows, or `None` at the end of the script. The statements are those
    /// [`split`](super::split) finds in the whole script.
    pub fn next_piece(&mut self) -> io::Result<Option<Piece<'_>>> {
        let step = match self.ahead.take() {
            Some(step) => step,
            None => self.step()?,
        };
        Ok(match step {
            Step::Statement(statement) => Some(Piece::Statement(self.located(statement))),
            Step::CopyData(rows) => Some(Piece::CopyData(&self.buffer[rows])),
            Step::NeedsMore | Step::Finished => None,
        })
    }

    /// The next rows of the `COPY … FROM stdin` that [`next_piece`](Self::next_piece) returned
    /// last, or `None` after the last of them, which leaves the next statement for `next_piece`.
    pub fn next_rows(&mut self) -> io::Result<Option<CopyRows<'_>>> {
        let step = match self.ahead.take() {
            Some(step) => step,
            None => self.step()?,
        };
        let Step::CopyData(rows) = step else {
            self.ahead = Some(step);
            return Ok(None);
        };
        self.lines.move_to(&self.buffer, rows.start);
        Ok(Some(CopyRows {
            offset: self.offset + rows.start as u64,
            line: self.lines.number(),
            bytes: &self.buffer[rows],
        }))
    }

    fn step(&mut self) -> io::Result<Step> {
        loop {
            match self.splitter.step(&self.buffer, self.is_whole) {
                Step::NeedsMore => self.fill()?,
                Step::CopyData(rows) if rows.is_empty() => {}
                step => return Ok(step),
            }
        }
    }

    fn located(&mut self, statement: Statement) -> ScriptStatement<'_> {
        let start = statement.range.start;
        self.lines.move_to(&self.buffer, start);
        let bytes = &self.buffer[statement.range.clone()];
        let keyword = statement.keyword.start.saturating_sub(start)..statement.keyword.end.saturating_sub(start);
        ScriptStatement {
            bytes,
            offset: self.offset + start as u64,
            line: self.lines.number(),
            statement: Statement {
                range: 0..bytes.len(),
                keyword,
                copy_data: statement.copy_data.as_ref().map(|_| bytes.len()..bytes.len()),
                ..statement
            },
        }
    }

    fn fill(&mut self) -> io::Result<()> {
        let consumed = self.splitter.forget_consumed();
        self.lines.move_to(&self.buffer, consumed);
        self.lines.counted = self.lines.counted.saturating_sub(consumed);
        self.buffer.drain(..consumed);
        self.offset += consumed as u64;
        if self.buffer.len() >= self.limit {
            if self.input.by_ref().take(1).read_to_end(&mut Vec::new())? == 0 {
                self.is_whole = true;
                return Ok(());
            }
            let message = format!(
                "the statement at line {} is longer than {} MB; a quote may be left open",
                self.lines.number(),
                self.limit / (1024 * 1024)
            );
            return Err(io::Error::new(io::ErrorKind::InvalidData, message));
        }
        let wanted = self.buffer.len().max(self.chunk).min(self.limit - self.buffer.len());
        self.buffer
            .try_reserve_exact(wanted)
            .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        let wanted = wanted as u64;
        let read = self.input.by_ref().take(wanted).read_to_end(&mut self.buffer)?;
        self.is_whole = (read as u64) < wanted;
        Ok(())
    }
}
