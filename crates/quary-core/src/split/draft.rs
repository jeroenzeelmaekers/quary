use super::Statement;
use super::rows::{Shape, modifies_data, returns_rows};
use super::rules::Rules;
use super::word::Word;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Begin,
    Case,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EndPlace {
    AtStatementStart,
    InsideStatement,
}

#[derive(Default)]
struct RowFilter {
    unfiltered_write_depth: Option<u32>,
    writes_every_row: bool,
}

impl RowFilter {
    fn verb(&mut self, word: Word, depth: u32) {
        if matches!(word, Word::Update | Word::Delete) {
            self.unfiltered_write_depth = Some(depth);
        }
    }

    fn condition(&mut self, depth: u32) {
        if self.unfiltered_write_depth == Some(depth) {
            self.unfiltered_write_depth = None;
        }
    }

    fn leave_depth(&mut self, depth: u32) {
        if self.unfiltered_write_depth == Some(depth) {
            self.finish();
        }
    }

    fn finish(&mut self) {
        self.writes_every_row |= self.unfiltered_write_depth.take().is_some();
    }
}

pub(super) struct Draft {
    pub start: Option<usize>,
    pub end: usize,
    pub keyword: (usize, usize),
    awaiting_keyword: bool,
    parens: u32,
    after_open_paren: bool,
    after_operator: bool,
    in_create_modifiers: bool,
    has_body: bool,
    blocks: Vec<Block>,
    pending_end: Option<EndPlace>,
    at_body_statement_start: bool,
    previous: Word,
    copies_from_stdin: bool,
    unterminated: bool,
    shape: Shape,
    filter: RowFilter,
}

impl Draft {
    pub fn new() -> Draft {
        Draft {
            start: None,
            end: 0,
            keyword: (0, 0),
            awaiting_keyword: true,
            parens: 0,
            after_open_paren: false,
            after_operator: false,
            in_create_modifiers: false,
            has_body: false,
            blocks: Vec::new(),
            pending_end: None,
            at_body_statement_start: false,
            previous: Word::Other,
            copies_from_stdin: false,
            unterminated: false,
            shape: Shape {
                first: Word::Other,
                main_verb: Word::Other,
                returning: false,
                into: false,
                assigns: false,
                writes_in_with: false,
                reads: false,
                recovers: false,
                analyzes: false,
            },
            filter: RowFilter::default(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.start.is_none()
    }

    pub fn copies_from_stdin(&self) -> bool {
        self.copies_from_stdin
    }

    pub fn shift_back(&mut self, bytes: usize) {
        self.start = self.start.map(|start| start.saturating_sub(bytes));
        self.end = self.end.saturating_sub(bytes);
        self.keyword.0 = self.keyword.0.saturating_sub(bytes);
        self.keyword.1 = self.keyword.1.saturating_sub(bytes);
    }

    pub fn operand(&mut self, start: usize, end: usize, closed: bool, rules: &Rules) {
        self.token(start, end, rules);
        self.unterminated |= !closed;
    }

    pub fn opaque_comment(&mut self, start: usize, end: usize, closed: bool, rules: &Rules) {
        let at_body_statement_start = self.at_body_statement_start;
        self.operand(start, end, closed, rules);
        self.at_body_statement_start = at_body_statement_start;
    }

    pub fn symbol(&mut self, start: usize, end: usize, symbol: &[u8], rules: &Rules) {
        match symbol {
            b"(" => {
                self.resolve_end(Word::Other, rules);
                self.extend(start, end);
                self.parens += 1;
                self.after_open_paren = true;
                self.after_operator = true;
                self.at_body_statement_start = false;
            }
            b")" => {
                self.token(start, end, rules);
                self.filter.leave_depth(self.parens);
                self.parens = self.parens.saturating_sub(1);
            }
            _ => {
                self.token(start, end, rules);
                self.shape.assigns |= symbol.ends_with(b"=");
                self.after_operator = !matches!(symbol, b"]" | b"?" | b":" | b";");
            }
        }
    }

    pub fn word(&mut self, start: usize, end: usize, word: Word, rules: &Rules) {
        let closes_case = self.resolve_end(word, rules);
        self.extend(start, end);
        if self.awaiting_keyword {
            self.awaiting_keyword = false;
            self.keyword = (start, end);
            self.shape.first = word;
            self.in_create_modifiers = word == Word::Create;
            self.filter.verb(word, self.parens);
        } else if self.parens == 0 {
            self.top_level_word(word, rules);
        } else if self.after_open_paren && matches!(self.shape.first, Word::With | Word::Explain | Word::Copy) {
            self.filter.verb(word, self.parens);
        }
        match (self.shape.first, word) {
            (Word::With, Word::Insert | Word::Update | Word::Delete | Word::Merge) => self.shape.writes_in_with = true,
            (Word::Explain, Word::Analyze) if self.shape.main_verb == Word::Other => self.shape.analyzes = true,
            _ => {}
        }
        if word == Word::Where {
            self.filter.condition(self.parens);
        }
        let opens_body = self.has_body && self.body_word(word, closes_case, rules);
        self.at_body_statement_start = opens_body;
        self.after_open_paren = false;
        self.after_operator = false;
        self.previous = word;
    }

    pub fn terminator(&mut self, start: usize, end: usize, rules: &Rules) -> bool {
        self.resolve_end(Word::Other, rules);
        if self.blocks.is_empty() {
            return true;
        }
        self.token(start, end, rules);
        self.at_body_statement_start = true;
        false
    }

    pub fn finish(mut self, rules: &Rules) -> Option<Statement> {
        let start = self.start?;
        self.filter.finish();
        let explained_only = self.shape.first == Word::Explain && !self.shape.analyzes;
        Some(Statement {
            range: start..self.end,
            keyword: self.keyword.0..self.keyword.1,
            returns_rows: returns_rows(&self.shape, rules.flavor),
            modifies_data: modifies_data(&self.shape, rules.flavor),
            writes_every_row: self.filter.writes_every_row && !explained_only,
            copy_data: self.copies_from_stdin.then_some(self.end..self.end),
            unterminated: self.unterminated,
        })
    }

    pub fn finish_at_end_of_script(mut self, rules: &Rules) -> Option<Statement> {
        self.resolve_end(Word::Other, rules);
        self.unterminated |= !self.blocks.is_empty();
        self.finish(rules)
    }

    fn extend(&mut self, start: usize, end: usize) {
        self.start.get_or_insert(start);
        self.end = end;
    }

    fn token(&mut self, start: usize, end: usize, rules: &Rules) {
        self.resolve_end(Word::Other, rules);
        self.extend(start, end);
        self.awaiting_keyword = false;
        self.after_open_paren = false;
        self.after_operator = false;
        self.at_body_statement_start = false;
        self.previous = Word::Other;
    }

    fn resolve_end(&mut self, next: Word, rules: &Rules) -> bool {
        let Some(place) = self.pending_end.take() else {
            return false;
        };
        let closes_compound = rules.compound_ends
            && match next {
                Word::If | Word::Loop | Word::While | Word::Repeat => true,
                Word::For => place == EndPlace::AtStatementStart,
                _ => false,
            };
        if !closes_compound {
            self.blocks.pop();
        }
        rules.compound_ends && next == Word::Case
    }

    fn body_word(&mut self, word: Word, closes_case: bool, rules: &Rules) -> bool {
        let opens_body = self.parens == 0
            && match word {
                Word::Begin => !rules.begin_needs_atomic && !self.after_operator,
                Word::Atomic => rules.begin_needs_atomic && self.previous == Word::Begin,
                _ => false,
            };
        if opens_body {
            self.blocks.push(Block::Begin);
        } else if word == Word::Case && !self.blocks.is_empty() && !closes_case {
            self.blocks.push(Block::Case);
        } else if word == Word::End && !self.after_operator && self.previous != Word::As {
            self.pending_end = self.end_place(rules);
        }
        opens_body
    }

    fn end_place(&self, rules: &Rules) -> Option<EndPlace> {
        let innermost = self.blocks.last()?;
        if self.at_body_statement_start {
            Some(EndPlace::AtStatementStart)
        } else if *innermost == Block::Case || !rules.bodies_end_after_terminator {
            Some(EndPlace::InsideStatement)
        } else {
            None
        }
    }

    fn top_level_word(&mut self, word: Word, rules: &Rules) {
        match word {
            Word::Returning => self.shape.returning = true,
            Word::Into => self.shape.into = true,
            Word::Read => self.shape.reads = true,
            Word::Recover => self.shape.recovers = true,
            Word::Stdin => {
                self.copies_from_stdin |=
                    rules.inline_copy_data && self.shape.first == Word::Copy && self.previous == Word::From;
            }
            _ => {}
        }
        if self.in_create_modifiers && !self.after_operator {
            let modifier = matches!(
                word,
                Word::Or | Word::Replace | Word::Temp | Word::Temporary | Word::Definer | Word::Aggregate
            );
            self.in_create_modifiers = modifier;
            self.has_body = !modifier && rules.has_body(word);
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
        if is_verb && matches!(self.shape.first, Word::With | Word::Explain) && self.shape.main_verb == Word::Other {
            self.shape.main_verb = word;
            self.filter.verb(word, self.parens);
        }
    }
}
