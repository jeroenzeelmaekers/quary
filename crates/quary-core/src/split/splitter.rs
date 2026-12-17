use super::rows::{Shape, returns_rows};
use super::rules::Rules;
use super::scan::{self, Scan};
use super::word::{Word, classify};
use super::{Flavor, Statement};

struct Draft {
    start: Option<usize>,
    end: usize,
    keyword: (usize, usize),
    awaiting_keyword: bool,
    parens: u32,
    has_body: bool,
    blocks: u32,
    previous: Word,
    unterminated: bool,
    shape: Shape,
}

impl Draft {
    fn new() -> Draft {
        Draft {
            start: None,
            end: 0,
            keyword: (0, 0),
            awaiting_keyword: true,
            parens: 0,
            has_body: false,
            blocks: 0,
            previous: Word::Other,
            unterminated: false,
            shape: Shape {
                first: Word::Other,
                verb_after_with: Word::Other,
                returning: false,
                into: false,
                assigns: false,
            },
        }
    }

    fn is_empty(&self) -> bool {
        self.start.is_none()
    }

    fn close_block_after_end(&mut self, word: Word, rules: &Rules) -> bool {
        if self.previous != Word::End {
            return false;
        }
        self.previous = Word::Other;
        let compound = rules.compound_ends && matches!(word, Word::If | Word::Loop | Word::While | Word::Repeat);
        if !compound {
            self.blocks = self.blocks.saturating_sub(1);
        }
        rules.compound_ends && word == Word::Case
    }

    fn extend(&mut self, start: usize, end: usize) {
        self.start.get_or_insert(start);
        self.end = end;
    }

    fn symbol(&mut self, start: usize, end: usize, rules: &Rules) {
        self.close_block_after_end(Word::Other, rules);
        self.extend(start, end);
        self.awaiting_keyword = false;
        self.previous = Word::Other;
    }

    fn quoted(&mut self, start: usize, scan: Scan, rules: &Rules) {
        self.symbol(start, scan.end, rules);
        self.unterminated |= !scan.closed;
    }

    fn open_paren(&mut self, at: usize, rules: &Rules) {
        self.close_block_after_end(Word::Other, rules);
        self.extend(at, at + 1);
        self.parens += 1;
    }

    fn word(&mut self, start: usize, end: usize, word: Word, rules: &Rules) {
        let closes_case = self.close_block_after_end(word, rules);
        self.extend(start, end);
        if self.awaiting_keyword {
            self.awaiting_keyword = false;
            self.keyword = (start, end);
            self.shape.first = word;
        } else if self.parens == 0 {
            self.top_level_word(word, rules);
        }
        if self.has_body {
            let opens = match word {
                Word::Begin => !rules.begin_needs_atomic,
                Word::Atomic => rules.begin_needs_atomic && self.previous == Word::Begin,
                Word::Case => self.blocks > 0 && !closes_case,
                _ => false,
            };
            self.blocks += u32::from(opens);
        }
        self.previous = word;
    }

    fn top_level_word(&mut self, word: Word, rules: &Rules) {
        match word {
            Word::Returning => self.shape.returning = true,
            Word::Into => self.shape.into = true,
            _ => {}
        }
        if self.shape.first == Word::Create && rules.has_body(word) {
            self.has_body = true;
        }
        let is_verb = matches!(
            word,
            Word::Select
                | Word::Values
                | Word::Table
                | Word::Insert
                | Word::Update
                | Word::Delete
                | Word::Replace
                | Word::Merge
        );
        if self.shape.first == Word::With && self.shape.verb_after_with == Word::Other && is_verb {
            self.shape.verb_after_with = word;
        }
    }

    fn finish(&mut self, flavor: Flavor, statements: &mut Vec<Statement>) {
        let draft = std::mem::replace(self, Draft::new());
        if let Some(start) = draft.start {
            statements.push(Statement {
                range: start..draft.end,
                keyword: draft.keyword.0..draft.keyword.1,
                returns_rows: returns_rows(&draft.shape, flavor),
                unterminated: draft.unterminated,
            });
        }
    }
}

fn delimiter_argument(bytes: &[u8], start: usize) -> (usize, usize) {
    let mut from = start;
    while matches!(bytes.get(from), Some(b' ' | b'\t')) {
        from += 1;
    }
    let mut to = from;
    while bytes.get(to).is_some_and(|&byte| !scan::is_space(byte)) {
        to += 1;
    }
    (from, to)
}

fn is_executable_comment(bytes: &[u8], start: usize) -> bool {
    let body = &bytes[start + 2..];
    body.starts_with(b"!") || body.starts_with(b"M!")
}

pub(super) fn split(sql: &str, flavor: Flavor) -> Vec<Statement> {
    let bytes = sql.as_bytes();
    let rules = Rules::of(flavor);
    let mut statements = Vec::new();
    let mut draft = Draft::new();
    let mut custom_delimiter: Option<&[u8]> = None;
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        if let Some(delimiter) = custom_delimiter
            && bytes[at..].starts_with(delimiter)
        {
            draft.finish(flavor, &mut statements);
            at += delimiter.len();
            continue;
        }
        let next = bytes.get(at + 1).copied();
        match byte {
            _ if scan::is_space(byte) => at += 1,
            b';' if custom_delimiter.is_none() => {
                draft.close_block_after_end(Word::Other, &rules);
                if draft.blocks == 0 {
                    draft.finish(flavor, &mut statements);
                } else {
                    draft.extend(at, at + 1);
                }
                at += 1;
            }
            b'\'' => {
                let string = scan::quoted(bytes, at, b'\'', rules.backslash_escapes);
                at = advance(&mut draft, at, string, &rules);
            }
            b'"' => {
                let quoted = scan::quoted(bytes, at, b'"', rules.backslash_escapes);
                at = advance(&mut draft, at, quoted, &rules);
            }
            b'`' if rules.backticks => {
                let identifier = scan::quoted(bytes, at, b'`', false);
                at = advance(&mut draft, at, identifier, &rules);
            }
            b'[' if rules.brackets => {
                let identifier = scan::bracketed(bytes, at);
                at = advance(&mut draft, at, identifier, &rules);
            }
            b'$' if rules.dollar_quotes => match scan::dollar_quote(bytes, at) {
                Some(body) => at = advance(&mut draft, at, body, &rules),
                None => {
                    draft.symbol(at, at + 1, &rules);
                    at += 1;
                }
            },
            b'-' if next == Some(b'-')
                && (!rules.dashes_need_space || bytes.get(at + 2).is_none_or(|&after| after <= b' ')) =>
            {
                at = scan::line_end(bytes, at);
            }
            b'#' if rules.hash_comments => at = scan::line_end(bytes, at),
            b'/' if next == Some(b'*') => {
                let comment = scan::block_comment(bytes, at, rules.nested_comments);
                if !comment.closed || (rules.executable_comments && is_executable_comment(bytes, at)) {
                    at = advance(&mut draft, at, comment, &rules);
                } else {
                    at = comment.end;
                }
            }
            b'(' => {
                draft.open_paren(at, &rules);
                at += 1;
            }
            b')' => {
                draft.symbol(at, at + 1, &rules);
                draft.parens = draft.parens.saturating_sub(1);
                at += 1;
            }
            b'=' => {
                draft.symbol(at, at + 1, &rules);
                draft.shape.assigns = true;
                at += 1;
            }
            _ if scan::starts_word(byte) => {
                let end = scan::word_end(bytes, at, custom_delimiter);
                let word = classify(&bytes[at..end]);
                let follower = bytes.get(end).copied();
                if rules.escape_prefix && follower == Some(b'\'') && matches!(&bytes[at..end], b"e" | b"E") {
                    let string = scan::quoted(bytes, end, b'\'', true);
                    at = advance(&mut draft, at, string, &rules);
                } else if rules.delimiter_directive
                    && word == Word::Delimiter
                    && draft.is_empty()
                    && matches!(follower, Some(b' ' | b'\t'))
                {
                    let (from, to) = delimiter_argument(bytes, end);
                    match &bytes[from..to] {
                        b"" => {}
                        b";" => custom_delimiter = None,
                        delimiter => custom_delimiter = Some(delimiter),
                    }
                    at = scan::line_end(bytes, to);
                } else {
                    draft.word(at, end, word, &rules);
                    at = end;
                }
            }
            _ if byte.is_ascii_digit() => {
                let end = scan::word_end(bytes, at, custom_delimiter);
                draft.symbol(at, end, &rules);
                at = end;
            }
            _ => {
                draft.symbol(at, at + 1, &rules);
                at += 1;
            }
        }
    }
    draft.finish(flavor, &mut statements);
    statements
}

fn advance(draft: &mut Draft, start: usize, scan: Scan, rules: &Rules) -> usize {
    let end = scan.end;
    draft.quoted(start, scan, rules);
    end
}
