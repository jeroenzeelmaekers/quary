use super::Statement;
use super::rows::{Shape, modifies_data, returns_rows};
use super::rules::Rules;
use super::word::{Word, classify};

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Previous {
    Operand,
    Digits,
    Operator,
    Qualifier,
    Colon,
}

#[derive(Clone, Default)]
struct RowFilter {
    mentions_write: bool,
    unfiltered_write_depth: Option<u32>,
    writes_every_row: bool,
}

impl RowFilter {
    fn write(&mut self, depth: u32) {
        self.finish();
        self.mentions_write = true;
        self.unfiltered_write_depth = Some(depth);
    }

    fn hidden_write(&mut self) {
        self.mentions_write = true;
        self.writes_every_row = true;
    }

    fn condition(&mut self, depth: u32) {
        if self.unfiltered_write_depth == Some(depth) {
            self.unfiltered_write_depth = None;
        }
    }

    fn end_at(&mut self, depth: u32) {
        if self.unfiltered_write_depth == Some(depth) {
            self.finish();
        }
    }

    fn finish(&mut self) {
        self.writes_every_row |= self.unfiltered_write_depth.take().is_some();
    }
}

#[derive(Clone)]
pub(super) struct Draft {
    pub start: Option<usize>,
    pub end: usize,
    pub keyword: (usize, usize),
    awaiting_keyword: bool,
    parens: u32,
    after: Previous,
    in_create_modifiers: bool,
    has_body: bool,
    blocks: Vec<Block>,
    pending_end: Option<EndPlace>,
    at_body_statement_start: bool,
    body_statement: Word,
    previous: Word,
    in_merge: bool,
    in_conflict_action: bool,
    key_names_update: bool,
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
            after: Previous::Operand,
            in_create_modifiers: false,
            has_body: false,
            blocks: Vec::new(),
            pending_end: None,
            at_body_statement_start: false,
            body_statement: Word::Other,
            previous: Word::Other,
            in_merge: false,
            in_conflict_action: false,
            key_names_update: false,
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
                creates: Word::Other,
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

    pub fn number(&mut self, start: usize, end: usize, text: &[u8], rules: &Rules) {
        self.token(start, end, rules);
        if text.iter().all(u8::is_ascii_digit) {
            self.after = Previous::Digits;
        }
    }

    pub fn quoted_name(&mut self, start: usize, end: usize, closed: bool, rules: &Rules) {
        self.operand(start, end, closed, rules);
        let may_be_an_option = self.parens > 0 && self.shape.main_verb == Word::Other;
        self.shape.analyzes |= self.shape.explains() && may_be_an_option;
    }

    pub fn opaque_comment(&mut self, start: usize, end: usize, text: &[u8], closed: bool, rules: &Rules) {
        let at_body_statement_start = self.at_body_statement_start;
        self.operand(start, end, closed, rules);
        self.at_body_statement_start = at_body_statement_start;
        self.shape.analyzes |= self.shape.explains();
        let words = text.split(|&byte| !(byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80));
        for word in words {
            match classify(word) {
                Word::Update | Word::Delete => self.filter.hidden_write(),
                Word::Insert | Word::Merge | Word::Replace => self.filter.mentions_write = true,
                _ => {}
            }
        }
    }

    pub fn symbol(&mut self, start: usize, end: usize, symbol: &[u8], rules: &Rules) {
        match symbol {
            b"(" => {
                self.resolve_end(Word::Other, rules);
                self.extend(start, end);
                self.parens += 1;
                self.after = Previous::Operator;
                self.at_body_statement_start = false;
                self.previous = Word::Other;
            }
            b")" => {
                self.token(start, end, rules);
                self.filter.end_at(self.parens);
                self.parens = self.parens.saturating_sub(1);
            }
            b";" => {
                self.token(start, end, rules);
                self.filter.finish();
                self.at_body_statement_start = true;
                self.in_merge = false;
                self.in_conflict_action = false;
            }
            _ => {
                let ends_number = symbol == b"." && self.after == Previous::Digits;
                self.token(start, end, rules);
                self.shape.assigns |= symbol.ends_with(b"=");
                self.after = match symbol {
                    b"." if ends_number => Previous::Operand,
                    b"." | b"@" => Previous::Qualifier,
                    b":" => Previous::Colon,
                    b"]" | b"}" | b"?" => Previous::Operand,
                    _ => Previous::Operator,
                };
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
        } else if self.parens == 0 {
            self.top_level_word(word, rules);
        }
        match (self.shape.first, word) {
            (Word::With, Word::Insert | Word::Update | Word::Delete | Word::Merge) => self.shape.writes_in_with = true,
            (_, Word::Analyze) => self.shape.analyzes |= self.shape.explains(),
            _ => {}
        }
        self.filter_word(word, rules);
        if self.at_body_statement_start {
            self.body_statement = word;
        }
        let opens_body = self.has_body && self.body_word(word, closes_case, rules);
        self.at_body_statement_start = opens_body;
        self.after = Previous::Operand;
        self.key_names_update = word == Word::Key && matches!(self.previous, Word::Duplicate | Word::No);
        self.previous = word;
    }

    pub fn terminator(&mut self, start: usize, end: usize, rules: &Rules) -> bool {
        self.resolve_end(Word::Other, rules);
        if self.blocks.is_empty() && !self.is_inside_rule(rules) {
            return true;
        }
        self.symbol(start, end, b";", rules);
        false
    }

    pub fn finish(mut self, rules: &Rules) -> Option<Statement> {
        let start = self.start?;
        self.filter.finish();
        Some(Statement {
            range: start..self.end,
            keyword: self.keyword.0..self.keyword.1,
            returns_rows: returns_rows(&self.shape, rules.flavor),
            modifies_data: modifies_data(&self.shape, self.filter.mentions_write, rules.replace_writes),
            writes_every_row: self.filter.writes_every_row && self.shape.runs_its_writes(),
            copy_data: self.copies_from_stdin.then_some(self.end..self.end),
            unterminated: self.unterminated,
        })
    }

    pub fn finish_at_end_of_script(mut self, rules: &Rules) -> Option<Statement> {
        self.resolve_end(Word::Other, rules);
        self.unterminated |= !self.blocks.is_empty() || self.is_inside_rule(rules);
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
        self.after = Previous::Operand;
        self.at_body_statement_start = false;
        self.previous = Word::Other;
    }

    fn is_inside_rule(&self, rules: &Rules) -> bool {
        rules.rules_hold_statements && self.shape.creates == Word::Rule && self.parens > 0
    }

    fn after_operator(&self) -> bool {
        matches!(self.after, Previous::Operator | Previous::Qualifier)
    }

    fn filter_word(&mut self, word: Word, rules: &Rules) {
        let is_name = self.is_name();
        match word {
            Word::Update | Word::Delete if !is_name && !self.belongs_to_another_verb(word) => {
                self.filter.write(self.parens);
            }
            Word::Update if self.previous == Word::Do => self.in_conflict_action = false,
            Word::Where if self.previous != Word::As && !self.after_operator() && self.after != Previous::Colon => {
                self.filter.condition(self.parens);
            }
            Word::Select => self.filter.end_at(self.parens),
            Word::Insert | Word::Merge if !is_name => self.filter.mentions_write = true,
            Word::Replace if rules.replace_writes && self.previous == Word::Analyze => {
                self.filter.mentions_write = true;
            }
            Word::Into if rules.replace_writes && self.previous == Word::Replace => {
                self.filter.mentions_write = true;
                self.shape.writes_in_with |= self.shape.first == Word::With;
            }
            Word::Into if self.previous == Word::Merge => self.in_merge = true,
            Word::Conflict if self.previous == Word::On => self.in_conflict_action = true,
            _ => {}
        }
    }

    fn is_name(&self) -> bool {
        let as_starts_a_query = matches!(self.shape.first, Word::Prepare | Word::Create);
        self.after == Previous::Qualifier || (self.previous == Word::As && !as_starts_a_query)
    }

    fn belongs_to_another_verb(&self, word: Word) -> bool {
        let updates = word == Word::Update;
        match self.previous {
            Word::On => true,
            Word::Then => self.in_merge,
            Word::Do => updates && self.in_conflict_action,
            Word::Key => updates && self.key_names_update,
            Word::For => updates && self.shape.first != Word::Set,
            _ => false,
        }
    }

    fn may_open_block(&self, rules: &Rules) -> bool {
        if self.after_operator() {
            false
        } else if self.blocks.is_empty() {
            true
        } else if !rules.bodies_end_after_terminator {
            !matches!(self.previous, Word::As | Word::Select)
        } else {
            self.at_body_statement_start
                || self.after == Previous::Colon
                || self.body_statement == Word::Declare
                || matches!(
                    self.previous,
                    Word::Then | Word::Else | Word::Do | Word::Loop | Word::Repeat
                )
        }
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
                Word::Begin => !rules.begin_needs_atomic && self.may_open_block(rules),
                Word::Atomic => rules.begin_needs_atomic && self.previous == Word::Begin,
                _ => false,
            };
        if opens_body {
            self.blocks.push(Block::Begin);
        } else if word == Word::Case && !self.blocks.is_empty() && !closes_case {
            self.blocks.push(Block::Case);
        } else if word == Word::End && !self.after_operator() && self.previous != Word::As {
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
        if self.in_create_modifiers && !self.after_operator() {
            let modifier = matches!(
                word,
                Word::Or
                    | Word::Replace
                    | Word::Temp
                    | Word::Temporary
                    | Word::Definer
                    | Word::Aggregate
                    | Word::Constraint
            );
            self.in_create_modifiers = modifier;
            self.has_body = !modifier && rules.has_body(word);
            if !modifier {
                self.shape.creates = word;
            }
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
        let names_a_query = self.after_operator() || matches!(self.previous, Word::With | Word::Recursive);
        let awaits_verb = matches!(self.shape.first, Word::With | Word::Explain) && self.shape.main_verb == Word::Other;
        if is_verb && awaits_verb && !names_a_query {
            self.shape.main_verb = word;
        }
    }
}
