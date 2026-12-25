use std::ops::Range;

use super::delimiter::{self, Delimiter};
use super::draft::Draft;
use super::rules::Rules;
use super::scan;
use super::token::{Escapes, Lexeme, TokenKind, lex};
use super::word::{Word, classify};
use super::{Statement, Syntax};

const LOOKAHEAD: usize = 16;

pub(super) enum Step {
    Statement(Statement),
    CopyData(Range<usize>),
    NeedsMore,
    Finished,
}

pub(super) struct Splitter {
    rules: Rules,
    draft: Draft,
    delimiter: Option<Delimiter>,
    at: usize,
    escapes: Escapes,
    in_copy_data: bool,
}

impl Splitter {
    pub fn new(syntax: Syntax) -> Splitter {
        Splitter {
            rules: Rules::of(syntax),
            draft: Draft::new(),
            delimiter: None,
            at: 0,
            escapes: Escapes::default(),
            in_copy_data: false,
        }
    }

    pub fn set_syntax(&mut self, syntax: Syntax) {
        self.rules = Rules::of(syntax);
    }

    pub fn forget_consumed(&mut self) -> usize {
        let consumed = self.draft.start.unwrap_or(self.at);
        self.draft.shift_back(consumed);
        self.at -= consumed;
        consumed
    }

    pub fn step(&mut self, bytes: &[u8], is_whole: bool) -> Step {
        if self.in_copy_data {
            return self.copy_data(bytes, is_whole);
        }
        loop {
            let at = scan::skip_space(bytes, self.at);
            self.escapes.skip(&bytes[self.at..at]);
            self.at = at;
            if !is_whole && bytes.len() - at <= LOOKAHEAD {
                return Step::NeedsMore;
            }
            let Some(&byte) = bytes.get(at) else {
                let draft = std::mem::replace(&mut self.draft, Draft::new());
                let last = draft.finish_at_end_of_script(&self.rules);
                return last.map_or(Step::Finished, Step::Statement);
            };
            if let Some(delimiter) = &self.delimiter
                && delimiter.matches(bytes, at, self.draft.start.unwrap_or(at))
            {
                self.at += delimiter.len();
                if let Some(statement) = self.finish() {
                    return Step::Statement(statement);
                }
                continue;
            }
            if byte == b';' && self.delimiter.is_none() {
                self.escapes = Escapes::default();
                match self.terminator(bytes, is_whole) {
                    Some(step) => return step,
                    None => continue,
                }
            }
            if byte == b'\\' && self.rules.psql_restrict && self.draft.is_empty() && is_restrict_command(&bytes[at..]) {
                let end = scan::line_end(bytes, at);
                if !is_whole && end == bytes.len() {
                    return Step::NeedsMore;
                }
                self.at = end;
                continue;
            }
            let lexeme = lex(bytes, at, byte, &self.rules, self.delimiter.as_ref(), self.escapes);
            if !is_whole && lexeme.end.max(lexeme.read) + LOOKAHEAD > bytes.len() {
                return Step::NeedsMore;
            }
            if !self.token(bytes, &lexeme, is_whole) {
                return Step::NeedsMore;
            }
            self.escapes.pass(byte, lexeme.kind);
        }
    }

    fn finish(&mut self) -> Option<Statement> {
        std::mem::replace(&mut self.draft, Draft::new()).finish(&self.rules)
    }

    fn terminator(&mut self, bytes: &[u8], is_whole: bool) -> Option<Step> {
        let after = self.at + 1;
        let mut next = after;
        if self.draft.copies_from_stdin() {
            let line_end = scan::line_end(bytes, after);
            if !is_whole && line_end == bytes.len() {
                return Some(Step::NeedsMore);
            }
            if line_end < bytes.len() && holds_only_comments(&bytes[after..line_end]) {
                self.in_copy_data = true;
                next = line_end + 1;
            }
        }
        let ends = self.draft.terminator(self.at, after, &self.rules);
        self.at = next;
        if ends { self.finish().map(Step::Statement) } else { None }
    }

    fn token(&mut self, bytes: &[u8], lexeme: &Lexeme, is_whole: bool) -> bool {
        let (start, end) = (self.at, lexeme.end);
        let text = &bytes[start..end];
        match lexeme.kind {
            TokenKind::Comment if lexeme.closed => {}
            TokenKind::Comment | TokenKind::ExecutableComment => {
                self.draft.opaque_comment(start, end, text, lexeme.closed, &self.rules);
            }
            TokenKind::Word => {
                let word = classify(text);
                if word == Word::Delimiter && self.is_delimiter_line(bytes, end) {
                    return self.delimiter_line(bytes, end, is_whole);
                }
                self.draft.word(start, end, word, &self.rules);
            }
            TokenKind::Symbol => self.draft.symbol(start, end, text, &self.rules),
            TokenKind::Number => self.draft.number(start, end, text, &self.rules),
            TokenKind::QuotedIdentifier => self.draft.quoted_name(start, end, lexeme.closed, &self.rules),
            TokenKind::String | TokenKind::Parameter => {
                self.draft.operand(start, end, lexeme.closed, &self.rules);
            }
        }
        self.at = end;
        true
    }

    fn is_delimiter_line(&self, bytes: &[u8], word_end: usize) -> bool {
        self.rules.delimiter_directive && self.draft.is_empty() && matches!(bytes.get(word_end), Some(b' ' | b'\t'))
    }

    fn delimiter_line(&mut self, bytes: &[u8], word_end: usize, is_whole: bool) -> bool {
        let line_end = scan::line_end(bytes, word_end);
        if !is_whole && line_end == bytes.len() {
            return false;
        }
        let (from, to) = delimiter::argument(bytes, word_end);
        match &bytes[from..to] {
            b"" => {}
            b";" => self.delimiter = None,
            argument => match Delimiter::new(argument) {
                Some(delimiter) => self.delimiter = Some(delimiter),
                None => {
                    self.draft.word(self.at, word_end, Word::Delimiter, &self.rules);
                    self.at = word_end;
                    return true;
                }
            },
        }
        self.at = scan::line_end(bytes, to);
        true
    }

    fn copy_data(&mut self, bytes: &[u8], is_whole: bool) -> Step {
        let from = self.at;
        while let Some(rest) = bytes.get(self.at..).filter(|rest| !rest.is_empty()) {
            let newline = rest.iter().position(|&byte| byte == b'\n');
            if newline.is_none() && !is_whole {
                break;
            }
            let line = &rest[..newline.unwrap_or(rest.len())];
            let data_end = self.at;
            self.at += newline.map_or(rest.len(), |newline| newline + 1);
            if line.strip_suffix(b"\r").unwrap_or(line) == b"\\." {
                self.in_copy_data = false;
                return Step::CopyData(from..data_end);
            }
        }
        if is_whole {
            self.in_copy_data = false;
        } else if self.at == from {
            return Step::NeedsMore;
        }
        Step::CopyData(from..self.at)
    }
}

/// Whether nothing on `line` is SQL. A comment that goes on after the line, or that has another one
/// inside, is taken for SQL.
fn holds_only_comments(line: &[u8]) -> bool {
    let mut rest = line.trim_ascii();
    while let Some(comment) = rest.strip_prefix(b"/*") {
        let Some(end) = comment.windows(2).position(|pair| pair == b"*/") else {
            return false;
        };
        if comment[..end].windows(2).any(|pair| pair == b"/*") {
            return false;
        }
        rest = comment[end + 2..].trim_ascii_start();
    }
    rest.is_empty() || rest.starts_with(b"--")
}

fn is_restrict_command(line: &[u8]) -> bool {
    let name = line
        .strip_prefix(b"\\restrict")
        .or_else(|| line.strip_prefix(b"\\unrestrict"));
    name.is_some_and(|rest| rest.first().is_none_or(|&byte| scan::is_space(byte)))
}

pub(super) fn split(sql: &str, syntax: Syntax) -> Vec<Statement> {
    split_in_turns(sql, syntax, &[])
}

pub(super) fn split_in_turns(sql: &str, first: Syntax, turns: &[(usize, Syntax)]) -> Vec<Statement> {
    let bytes = sql.as_bytes();
    let mut splitter = Splitter::new(first);
    let mut statements: Vec<Statement> = Vec::new();
    let mut turns = turns.iter().peekable();
    loop {
        while let Some((_, syntax)) = turns.next_if(|(from, _)| *from <= statements.len()) {
            splitter.set_syntax(*syntax);
        }
        match splitter.step(bytes, true) {
            Step::Statement(statement) => statements.push(statement),
            Step::CopyData(data) => {
                if let Some(copy) = statements.last_mut() {
                    copy.copy_data = Some(data);
                }
            }
            Step::NeedsMore | Step::Finished => return statements,
        }
    }
}
