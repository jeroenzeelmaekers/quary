//! Reads a statement once, left to right: which words are keywords, and where a clause, a list
//! item or a subquery starts a new line. It judges from the pieces alone, never from the space or
//! the comments between them, so formatted text is read exactly as the text it came from.

use crate::split::TokenKind;

use super::keywords;
use super::piece::Piece;

/// How deep the line a piece starts is, from the query it stands in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Break {
    /// As deep as the query: a clause, or the first piece after an opening parenthesis.
    Clause,
    /// One step deeper: an item of a list or a condition.
    Item,
    /// One step back: the parenthesis that closes the query.
    Close,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Mark {
    pub keyword: bool,
    pub line: Option<Break>,
    /// An opening parenthesis, or a `CASE`, whose content gets lines of its own.
    pub opens: bool,
    /// The `END` of such a `CASE`.
    pub closes: bool,
    /// The parenthesis of a list of values, names or arguments.
    pub is_list: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    None,
    Conflict,
    Delete,
    From,
    Group,
    Having,
    Insert,
    Join,
    Limit,
    Lock,
    Merge,
    Order,
    Returning,
    Select,
    Set,
    SetOperation,
    Update,
    Using,
    Values,
    When,
    Where,
    Window,
    With,
}

impl Clause {
    fn is_list(self) -> bool {
        matches!(
            self,
            Clause::Select
                | Clause::From
                | Clause::Group
                | Clause::Order
                | Clause::Set
                | Clause::Values
                | Clause::Returning
                | Clause::Window
                | Clause::With
        )
    }

    fn holds_conditions(self) -> bool {
        matches!(self, Clause::Where | Clause::Having | Clause::Join)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Query,
    Columns,
    Inline,
}

/// What a statement waits for before its words are clauses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    Nothing,
    /// The verb after `EXPLAIN`.
    Verb,
    /// The query after the `AS` of a `CREATE` or `PREPARE`.
    QueryAfterAs,
    Forever,
}

/// The statement itself, or an open parenthesis in it.
struct Frame {
    scope: Scope,
    wait: Wait,
    wait_ended: bool,
    clause: Clause,
    verb: Clause,
    list_start: Option<usize>,
    open_cases: u32,
    open_betweens: u32,
    has_rows: bool,
    is_window: bool,
    orders: bool,
    is_empty: bool,
}

impl Frame {
    fn new(scope: Scope) -> Frame {
        Frame {
            scope,
            wait: Wait::Nothing,
            wait_ended: false,
            clause: Clause::None,
            verb: Clause::None,
            list_start: None,
            open_cases: 0,
            open_betweens: 0,
            has_rows: false,
            is_window: false,
            orders: false,
            is_empty: true,
        }
    }
}

struct Reader<'a> {
    pieces: &'a [Piece<'a>],
    marks: Vec<Mark>,
    outer: Vec<Frame>,
    frame: Frame,
    names_object: bool,
    object: &'a str,
    in_body: bool,
    saw_as: bool,
    opened: bool,
}

pub(super) fn read<'a>(pieces: &'a [Piece<'a>]) -> Vec<Mark> {
    let first = pieces.first().map_or("", |piece| &*piece.word);
    let opens = pieces.first().is_some_and(|piece| piece.is_symbol("("));
    let mut frame = Frame::new(Scope::Query);
    frame.wait = match first {
        "explain" | "describe" | "desc" => Wait::Verb,
        "create" | "prepare" => Wait::QueryAfterAs,
        _ if opens || keywords::is_verb(first) => Wait::Nothing,
        _ => Wait::Forever,
    };
    let mut reader = Reader {
        pieces,
        marks: vec![Mark::default(); pieces.len()],
        outer: Vec::new(),
        frame,
        names_object: matches!(first, "create" | "drop" | "alter"),
        object: "",
        in_body: false,
        saw_as: false,
        opened: false,
    };
    for at in 0..pieces.len() {
        reader.piece(at);
    }
    reader.marks
}

impl<'a> Reader<'a> {
    fn word(&self, at: usize) -> &'a str {
        self.pieces.get(at).map_or("", |piece| &*piece.word)
    }

    fn word_before(&self, at: usize) -> &'a str {
        at.checked_sub(1).map_or("", |before| self.word(before))
    }

    fn is_symbol(&self, at: usize, symbol: &str) -> bool {
        self.pieces.get(at).is_some_and(|piece| piece.is_symbol(symbol))
    }

    fn is_any(&self, at: usize, symbols: &[&str]) -> bool {
        symbols.iter().any(|symbol| self.is_symbol(at, symbol))
    }

    fn follows(&self, at: usize, symbols: &[&str]) -> bool {
        at.checked_sub(1).is_some_and(|before| self.is_any(before, symbols))
    }

    fn follows_keyword(&self, at: usize) -> bool {
        at.checked_sub(1).is_some_and(|before| self.marks[before].keyword)
    }

    fn kind(&self, at: usize) -> Option<TokenKind> {
        self.pieces.get(at).map(|piece| piece.kind)
    }

    fn line(&mut self, at: usize, line: Break) {
        if let Some(mark) = self.marks.get_mut(at) {
            mark.line = Some(line);
        }
    }

    fn is_top_level(&self) -> bool {
        self.outer.is_empty()
    }

    fn piece(&mut self, at: usize) {
        if self.pieces[at].kind == TokenKind::Word {
            self.in_body |= self.starts_body(at);
            if self.is_keyword(at) {
                self.marks[at].keyword = true;
                self.keyword(at, self.word(at));
            }
            self.frame.is_empty = false;
        } else if self.is_symbol(at, "(") {
            self.open(at);
        } else {
            self.frame.is_empty = false;
            if self.is_symbol(at, ")") {
                self.close(at);
            } else if self.is_symbol(at, ",") {
                self.comma(at);
            }
        }
    }

    fn open(&mut self, at: usize) {
        self.frame.is_empty = false;
        let starts_query = matches!(
            self.word(at + 1),
            "select" | "with" | "values" | "insert" | "update" | "delete"
        ) && at + 2 < self.pieces.len()
            && !self.is_any(at + 2, &[",", ")", ".", "="]);
        let starts_columns = self.word(0) == "create"
            && self.object == "table"
            && self.is_top_level()
            && !self.saw_as
            && !self.opened
            && !self.is_symbol(at + 1, ")");
        let mut frame = Frame::new(if starts_query {
            Scope::Query
        } else if starts_columns {
            Scope::Columns
        } else {
            Scope::Inline
        });
        let before = self.word_before(at);
        frame.is_window = before == "over" || (before == "as" && self.frame.clause == Clause::Window);
        self.marks[at].is_list = frame.scope == Scope::Inline && !frame.is_window;
        if frame.scope != Scope::Inline {
            self.opened = true;
            self.marks[at].opens = true;
            self.line(at + 1, Break::Clause);
        }
        self.outer.push(std::mem::replace(&mut self.frame, frame));
    }

    fn close(&mut self, at: usize) {
        let Some(outer) = self.outer.pop() else { return };
        let closed = std::mem::replace(&mut self.frame, outer);
        if closed.scope != Scope::Inline {
            self.line(at, Break::Close);
        }
    }

    fn comma(&mut self, at: usize) {
        let next = at + 1;
        let has_next = !self.is_symbol(next, ")");
        if self.frame.scope == Scope::Columns {
            if has_next {
                self.line(next, Break::Clause);
            }
            return;
        }
        if self.frame.scope != Scope::Query || self.frame.wait != Wait::Nothing || self.frame.open_cases > 0 {
            return;
        }
        let Some(start) = self.frame.list_start else { return };
        let is_with = self.frame.clause == Clause::With;
        if !is_with && start < at {
            self.line(start, Break::Item);
        }
        if has_next {
            self.line(next, if is_with { Break::Clause } else { Break::Item });
        }
    }

    /// Whether what stands before `at` ends a value or a name.
    fn follows_operand(&self, at: usize) -> bool {
        let Some(before) = at.checked_sub(1) else {
            return false;
        };
        match self.pieces[before].kind {
            TokenKind::Symbol => self.is_any(before, &[")", "]", "*"]),
            _ => {
                let ends_operand = matches!(
                    self.word(before),
                    "end" | "null" | "default" | "row" | "rows" | "asc" | "desc" | "first" | "last" | "only"
                );
                !self.marks[before].keyword || ends_operand
            }
        }
    }

    fn is_keyword(&mut self, at: usize) -> bool {
        let word = self.word(at);
        if self.is_part_of_a_name(at) {
            self.names_object = false;
            return false;
        }
        if self.word_before(at) == "as" && self.follows_keyword(at) {
            return self.is_keyword_after_as(at, word);
        }
        let is_first_of_body = self.follows(at, &[";"]) && !self.is_symbol(at + 1, ":");
        if at == 0 || is_first_of_body {
            return keywords::is_reserved(word) || keywords::starts_statement(word);
        }
        if self.names_object {
            let after_index = self.word_before(at) == "index";
            if (after_index && word == "concurrently") || (!after_index && keywords::modifies_object(word)) {
                return true;
            }
            self.names_object = false;
            if keywords::is_object(word) {
                self.object = word;
                self.names_object = word == "index";
                return true;
            }
        }
        keywords::is_reserved(word) || self.is_keyword_here(at, word)
    }

    /// `t.from`, `from.t`, `:from`, `@from`, and the prefix of `x'ff'`.
    fn is_part_of_a_name(&self, at: usize) -> bool {
        let is_prefix = self
            .pieces
            .get(at + 1)
            .is_some_and(|next| next.touches && next.kind == TokenKind::String);
        let has_sigil = self.pieces[at].touches && self.follows(at, &["@", ":", "$", "%", "#", "?"]);
        self.follows(at, &["."]) || self.is_symbol(at + 1, ".") || has_sigil || is_prefix
    }

    /// A word after `AS` names a column, whose case a client sees, unless a query starts there.
    fn is_keyword_after_as(&mut self, at: usize, word: &str) -> bool {
        let is_first = self.is_top_level() && !self.saw_as;
        self.saw_as |= self.is_top_level();
        let starts_query = is_first && matches!(self.word(0), "create" | "prepare") && keywords::is_verb(word);
        starts_query
            || (word == "materialized" && self.is_symbol(at + 1, "("))
            || (word == "not" && self.word(at + 1) == "materialized")
            || (word == "identity" && at >= 2 && matches!(self.word(at - 2), "always" | "default"))
    }

    /// Whether a word that may also be a name is a keyword at `at`, which is never 0.
    fn is_keyword_here(&mut self, at: usize, word: &str) -> bool {
        let before = self.word_before(at);
        let next = self.word(at + 1);
        let after_keyword = self.follows_keyword(at);
        if word == "by" {
            let is_keyword = after_keyword && (keywords::is_pair(before, word) || before == "generated");
            if is_keyword {
                self.frame.orders = before == "order";
            }
            return is_keyword;
        }
        if keywords::qualifies_join(word) {
            return self.is_join(at, word);
        }
        let first = self.word(0);
        let leads_pair = keywords::is_reserved(next)
            || matches!(word, "for" | "partition" | "with")
            || matches!(first, "alter" | "create");
        let is_pair =
            (leads_pair && keywords::is_pair(word, next)) || (after_keyword && keywords::is_pair(before, word));
        let names_query = (word == "with" && self.names_query(at + 1)) || (before == "with" && self.names_query(at));
        if is_pair && !names_query {
            return true;
        }
        if matches!(self.object, "function" | "procedure")
            && self.is_top_level()
            && !self.in_body
            && let Some(is_keyword) = self.describes_routine(at, word)
        {
            return is_keyword;
        }
        let has_next = at + 1 < self.pieces.len();
        let is_window = self.frame.is_window;
        match word {
            "always" => after_keyword && before == "generated",
            "asc" | "desc" => (self.frame.orders || self.object == "index") && self.follows_operand(at),
            "begin" => {
                matches!(self.object, "procedure" | "function" | "trigger" | "event")
                    && self.is_top_level()
                    && (self.follows(at, &[")"]) || (after_keyword && before == "row"))
            }
            "cascade" | "restrict" => matches!(first, "drop" | "truncate") && !has_next,
            "conflict" => {
                after_keyword
                    && before == "on"
                    && self.frame.verb == Clause::Insert
                    && (self.is_symbol(at + 1, "(") || matches!(next, "do" | "on"))
            }
            "current" => is_window && next == "row",
            "data" => after_keyword && before == "no",
            "do" => self.frame.clause == Clause::Conflict && matches!(next, "nothing" | "update"),
            "duplicate" => before == "on" && next == "key",
            "end" => self.frame.open_cases > 0 && self.follows_operand(at),
            "fetch" => matches!(next, "first" | "next") && self.follows_operand(at) && self.frame.has_rows,
            "first" | "last" => after_keyword && matches!(before, "nulls" | "fetch"),
            "generated" => matches!(next, "always" | "by") && matches!(first, "create" | "alter"),
            "if" => matches!(first, "create" | "drop" | "alter") && matches!(next, "exists" | "not"),
            "ignore" => after_keyword && before == "or" && at >= 2 && self.word(at - 2) == "insert",
            "key" => after_keyword && before == "duplicate",
            "lateral" => {
                let is_function = self.kind(at + 1) == Some(TokenKind::Word) && self.is_symbol(at + 2, "(");
                matches!(self.frame.clause, Clause::From | Clause::Join)
                    && (after_keyword || self.follows(at, &[","]))
                    && (self.is_symbol(at + 1, "(") || is_function)
            }
            "next" => after_keyword && before == "fetch",
            "no" => after_keyword && before == "with" && next == "data",
            "nothing" => after_keyword && before == "do",
            "nulls" => self.frame.orders && matches!(next, "first" | "last"),
            "offset" => {
                let counts = matches!(self.kind(at + 1), Some(TokenKind::Number | TokenKind::Parameter));
                self.follows_operand(at) && has_next && (self.frame.clause == Clause::Limit || counts)
            }
            "only" => after_keyword && matches!(before, "row" | "rows"),
            "filter" => self.follows(at, &[")"]) && self.is_symbol(at + 1, "("),
            "over" => {
                let names_window = match self.kind(at + 1) {
                    Some(TokenKind::QuotedIdentifier) => true,
                    Some(TokenKind::Word) => !keywords::is_reserved(next),
                    _ => false,
                };
                self.follows(at, &[")"]) && (names_window || self.is_symbol(at + 1, "("))
            }
            "preceding" | "following" => is_window && (self.follows_operand(at) || before == "unbounded"),
            "recursive" => after_keyword && before == "with" && next != "as" && !self.is_symbol(at + 1, "("),
            "replace" => after_keyword && before == "or",
            "returning" => {
                let writes = matches!(
                    self.frame.verb,
                    Clause::Insert | Clause::Update | Clause::Delete | Clause::Merge
                );
                writes
                    && self.frame.clause != Clause::Returning
                    && self.follows_operand(at)
                    && has_next
                    && !self.is_any(at + 1, &[",", ")", "="])
                    && next != "set"
            }
            "row" | "rows" if self.counts_rows(at, before) => true,
            "row" => is_window && after_keyword && before == "current",
            "rows" | "range" | "groups" => {
                is_window
                    && (matches!(next, "between" | "unbounded" | "current")
                        || self.kind(at + 1) == Some(TokenKind::Number))
            }
            "skip" => self.frame.clause == Clause::Lock && next == "locked",
            "type" => first == "alter" && at >= 2 && self.word(at - 2) == "column",
            "unbounded" => is_window && matches!(next, "preceding" | "following"),
            "window" => {
                self.word(at + 2) == "as"
                    && self.is_symbol(at + 3, "(")
                    && self.follows_operand(at)
                    && self.frame.has_rows
            }
            "with" => {
                let is_name = matches!(self.kind(at + 1), Some(TokenKind::Word | TokenKind::QuotedIdentifier));
                (self.is_symbol(at + 1, "(") && self.follows_operand(at))
                    || next == "recursive"
                    || (next == "no" && self.word(at + 2) == "data")
                    || self.word(at + 2) == "as"
                    || (is_name && self.is_symbol(at + 2, "("))
            }
            _ if keywords::matches_pattern(word) => {
                (self.follows_operand(at) || (after_keyword && before == "not"))
                    && has_next
                    && !self.is_any(at + 1, &[",", ")"])
                    && !matches!(next, "from" | "as")
            }
            _ => false,
        }
    }

    /// Whether the word at `at` names a query of a `WITH` clause, where `WITH ORDINALITY` and
    /// `WITH TIES` could stand too.
    fn names_query(&self, at: usize) -> bool {
        let has_query = self.word(at + 1) == "as"
            && (self.is_symbol(at + 2, "(") || matches!(self.word(at + 2), "not" | "materialized"));
        matches!(self.word(at), "ordinality" | "ties") && (has_query || self.is_symbol(at + 1, "("))
    }

    /// Whether the statements of a routine start at `at`. Names in them may read like one of its
    /// properties. A body in a string is no such start, as more properties may follow it.
    fn starts_body(&self, at: usize) -> bool {
        let before = self.word_before(at);
        let is_name = before == self.object || before == "exists" || self.follows(at, &["."]);
        if !matches!(self.object, "function" | "procedure") || !self.is_top_level() || is_name {
            return false;
        }
        match self.word(at) {
            "as" => self.kind(at + 1) != Some(TokenKind::String),
            word => keywords::starts_routine_body(word),
        }
    }

    /// Whether `word` belongs to what follows the arguments of a `CREATE FUNCTION`, or `None` when
    /// it has no meaning of its own there.
    fn describes_routine(&self, at: usize, word: &str) -> Option<bool> {
        let before = self.word_before(at);
        let after_keyword = self.follows_keyword(at);
        match word {
            "definer" | "invoker" if before == "security" => Some(after_keyword),
            "language" | "returns" => Some(self.starts_property(at)),
            "security" => Some(matches!(self.word(at + 1), "definer" | "invoker")),
            "setof" if before == "returns" => Some(after_keyword),
            _ if keywords::describes_routine(word) => Some(self.starts_property(at)),
            _ => None,
        }
    }

    fn starts_property(&self, at: usize) -> bool {
        let before = self.word_before(at);
        let ends_property = keywords::describes_routine(before) || matches!(before, "not" | "definer" | "invoker");
        self.follows_operand(at) || (self.follows_keyword(at) && ends_property)
    }

    /// The `ROWS` of `FETCH FIRST 5 ROWS` and `OFFSET 5 ROWS`.
    fn counts_rows(&self, at: usize, before: &str) -> bool {
        let after_count = self.follows(at, &[")"])
            || at
                .checked_sub(1)
                .and_then(|before| self.kind(before))
                .is_some_and(|kind| matches!(kind, TokenKind::Number | TokenKind::Parameter));
        let after_fetch = self.follows_keyword(at) && matches!(before, "first" | "next");
        self.frame.clause == Clause::Limit && (after_count || after_fetch)
    }

    fn is_join(&self, at: usize, word: &str) -> bool {
        let next = self.word(at + 1);
        let leads_to_join = matches!(next, "join" | "outer") || (word == "natural" && keywords::qualifies_join(next));
        leads_to_join && (self.is_inside_join(at) || self.follows_operand(at))
    }

    fn is_inside_join(&self, at: usize) -> bool {
        self.follows_keyword(at) && keywords::qualifies_join(self.word_before(at))
    }

    /// Starts `clause` at `at`, on a line of its own unless it is the first of the query. The items
    /// of a list start `length` pieces later.
    fn start(&mut self, at: usize, clause: Clause, length: usize) {
        if !self.frame.is_empty {
            self.line(at, Break::Clause);
        }
        self.enter(at, clause, length);
    }

    fn enter(&mut self, at: usize, clause: Clause, length: usize) {
        self.frame.clause = clause;
        self.frame.open_betweens = 0;
        self.frame.orders = false;
        self.frame.list_start = clause.is_list().then_some(at + length);
    }

    fn write(&mut self, at: usize, verb: Clause) {
        self.start(at, verb, 1);
        self.frame.verb = verb;
    }

    fn keyword(&mut self, at: usize, word: &str) {
        match word {
            "case" => self.frame.open_cases += 1,
            "end" if self.frame.open_cases > 0 => self.frame.open_cases -= 1,
            _ if self.frame.open_cases == 0 && self.frame.scope == Scope::Query && !self.is_waiting(at, word) => {
                self.clause(at, word);
            }
            _ => {}
        }
    }

    fn is_waiting(&mut self, at: usize, word: &str) -> bool {
        let is_over = match self.frame.wait {
            Wait::Nothing => true,
            Wait::Verb => at > 0 && keywords::is_verb(word),
            Wait::QueryAfterAs => self.word_before(at) == "as" && keywords::is_verb(word),
            Wait::Forever => false,
        };
        self.frame.wait_ended = is_over && self.frame.wait != Wait::Nothing;
        if is_over {
            self.frame.wait = Wait::Nothing;
        }
        !is_over
    }

    fn clause(&mut self, at: usize, word: &str) {
        let next = self.word(at + 1);
        let current = self.frame.clause;
        match word {
            _ if keywords::writes(word) => self.verb(at, word),
            "select" => {
                self.start(at, Clause::Select, self.select_length(at));
                self.frame.has_rows = true;
            }
            "with" if matches!(next, "ordinality" | "ties") && !self.names_query(at + 1) => {}
            "with" if !self.frame.is_empty && matches!(next, "check" | "no") => self.start(at, Clause::Lock, 1),
            "with" if self.frame.is_empty || !self.is_symbol(at + 1, "(") => {
                self.start(at, Clause::With, 1);
                self.frame.has_rows = false;
            }
            "values" if self.frame.is_empty || matches!(current, Clause::Insert | Clause::SetOperation) => {
                self.start(at, Clause::Values, 1);
            }
            "set" => match current {
                Clause::Update | Clause::Insert => {
                    self.start(at, Clause::Set, 1);
                    self.frame.has_rows = true;
                }
                Clause::Conflict => self.enter(at, Clause::Set, 1),
                _ => {}
            },
            "from" => {
                let compares =
                    self.word_before(at) == "distinct" && at >= 2 && matches!(self.word(at - 2), "is" | "not");
                if current == Clause::Delete {
                    self.enter(at, Clause::From, 1);
                } else if self.frame.has_rows && matches!(current, Clause::Select | Clause::Set) && !compares {
                    self.start(at, Clause::From, 1);
                }
            }
            "using" if current == Clause::Merge => self.start(at, Clause::Using, 1),
            "using" if current == Clause::From && self.frame.verb == Clause::Delete => {
                self.start(at, Clause::From, 1);
            }
            "where" => self.start(at, Clause::Where, 1),
            "having" => self.start(at, Clause::Having, 1),
            "window" => self.start(at, Clause::Window, 1),
            "limit" | "fetch" => self.start(at, Clause::Limit, 1),
            "offset" if current != Clause::Limit => self.start(at, Clause::Limit, 1),
            "group" if next == "by" => self.start(at, Clause::Group, 2),
            "order" if next == "by" => self.start(at, Clause::Order, 2),
            "returning" => self.start(at, Clause::Returning, 1),
            "union" | "except" | "intersect" => self.start(at, Clause::SetOperation, 1),
            "on" if matches!(next, "conflict" | "duplicate") && self.frame.verb == Clause::Insert => {
                self.start(at, Clause::Conflict, 1);
            }
            "for" if matches!(next, "update" | "share") && self.frame.has_rows => {
                self.start(at, Clause::Lock, 1);
            }
            "when" if self.frame.verb == Clause::Merge => self.start(at, Clause::When, 1),
            "between" => self.frame.open_betweens += 1,
            "and" if self.frame.open_betweens > 0 => self.frame.open_betweens -= 1,
            "and" | "or" if current.holds_conditions() => self.line(at, Break::Item),
            _ if (word == "join" || keywords::qualifies_join(word)) && !self.is_inside_join(at) => {
                self.start(at, Clause::Join, 1);
            }
            _ => {}
        }
    }

    /// `INSERT`, `UPDATE` and the like start a statement only first or after a `WITH` clause. The
    /// ones in `FOR UPDATE`, `ON DELETE` or a `MERGE` branch belong to what stands before them.
    fn verb(&mut self, at: usize, word: &str) {
        let after_with = self.frame.clause == Clause::With && self.follows(at, &[")"]);
        if self.frame.is_empty || self.frame.wait_ended || after_with {
            match word {
                "update" => self.write(at, Clause::Update),
                "delete" => self.write(at, Clause::Delete),
                "merge" => self.write(at, Clause::Merge),
                _ => self.write(at, Clause::Insert),
            }
        } else if word == "update" && self.word_before(at) == "key" && self.frame.clause == Clause::Conflict {
            self.enter(at, Clause::Set, 1);
        }
    }

    /// How many pieces `SELECT`, `SELECT DISTINCT` or `SELECT DISTINCT ON (…)` takes.
    fn select_length(&self, at: usize) -> usize {
        if !matches!(self.word(at + 1), "distinct" | "all") {
            return 1;
        }
        if self.word(at + 2) != "on" || !self.is_symbol(at + 3, "(") {
            return 2;
        }
        let mut depth = 0;
        for end in at + 3..self.pieces.len() {
            if self.is_symbol(end, "(") {
                depth += 1;
            } else if self.is_symbol(end, ")") {
                depth -= 1;
                if depth == 0 {
                    return end + 1 - at;
                }
            }
        }
        self.pieces.len() - at
    }
}
