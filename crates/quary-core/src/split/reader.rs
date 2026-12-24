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
    /// The statement's details, with its ranges counted in `bytes`. Its `copy_data` is empty, or
    /// `None` when it takes none; the rows follow as [`Piece::CopyData`].
    pub statement: Statement,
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
        }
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

    /// The next statement or rows, or `None` at the end of the script. The statements are those
    /// [`split`](super::split) finds in the whole script.
    pub fn next_piece(&mut self) -> io::Result<Option<Piece<'_>>> {
        let step = loop {
            match self.splitter.step(&self.buffer, self.is_whole) {
                Step::NeedsMore => self.fill()?,
                Step::CopyData(rows) if rows.is_empty() => {}
                step => break step,
            }
        };
        Ok(match step {
            Step::Statement(statement) => Some(Piece::Statement(self.located(statement))),
            Step::CopyData(rows) => Some(Piece::CopyData(&self.buffer[rows])),
            Step::NeedsMore | Step::Finished => None,
        })
    }

    fn located(&self, statement: Statement) -> ScriptStatement<'_> {
        let start = statement.range.start;
        let bytes = &self.buffer[statement.range.clone()];
        let keyword = statement.keyword.start.saturating_sub(start)..statement.keyword.end.saturating_sub(start);
        ScriptStatement {
            bytes,
            offset: self.offset + start as u64,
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
        self.buffer.drain(..consumed);
        self.offset += consumed as u64;
        let wanted = self.buffer.len().max(self.chunk) as u64;
        let read = self.input.by_ref().take(wanted).read_to_end(&mut self.buffer)?;
        self.is_whole = (read as u64) < wanted;
        Ok(())
    }
}
