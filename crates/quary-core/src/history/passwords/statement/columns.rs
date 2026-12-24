//! What a statement about rows gives a column with a secret's name, or compares it with. The
//! statement is cut into conditions, assignments and items of a list; one that names such a column
//! and compares or sets it loses its values, and the others keep theirs.

use std::ops::Range;

use super::super::connection::is_one_of;
use super::super::is_secret;
use super::Statement;

/// The words that end a condition, an assignment or an item.
const ENDS: [&str; 36] = [
    "AND",
    "OR",
    "XOR",
    "WHERE",
    "SET",
    "FROM",
    "GROUP",
    "ORDER",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "FETCH",
    "RETURNING",
    "ON",
    "USING",
    "WHEN",
    "THEN",
    "ELSE",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "SELECT",
    "VALUES",
    "JOIN",
    "WINDOW",
    "DO",
    "UPDATE",
    "INSERT",
    "DELETE",
    "MERGE",
    "FOR",
    "BEGIN",
    "RETURN",
    "IF",
    "LOOP",
    "QUALIFY",
];

/// Those that make what is in parentheses more than a value: its conditions are judged there.
const CONDITIONS: [&str; 5] = ["SELECT", "WHERE", "AND", "OR", "WHEN"];

/// The words that compare two values.
const COMPARES: [&str; 10] = [
    "LIKE", "ILIKE", "RLIKE", "REGEXP", "GLOB", "MATCH", "SIMILAR", "IN", "IS", "BETWEEN",
];

/// The functions whose result says nothing of what a secret is.
const MEASURES: [&str; 8] = [
    "COUNT",
    "LENGTH",
    "LEN",
    "CHAR_LENGTH",
    "CHARACTER_LENGTH",
    "OCTET_LENGTH",
    "BIT_LENGTH",
    "DATALENGTH",
];

/// The words before a parenthesis that follow another one and are no name of what is in it.
const NO_ALIASES: [&str; 10] = [
    "OVER",
    "IN",
    "KEY",
    "PARTITION",
    "BY",
    "FILTER",
    "NOT",
    "LIKE",
    "AS",
    "WITHIN",
];

/// How many pieces can stand between `INSERT` and its columns.
const BEFORE_COLUMNS: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Enclosure {
    Statement,
    Parentheses,
    Brackets,
    Case,
}

/// What is between two parentheses, two brackets, or `CASE` and `END`.
struct Frame {
    enclosure: Enclosure,
    open: usize,
    /// Where the condition, assignment or item starts that is being read.
    start: usize,
    names_secret: bool,
    compares: bool,
    /// After a `BETWEEN`, whose `AND` ends nothing.
    is_between: bool,
    /// Every value in it is compared with a secret: `CASE password WHEN …`.
    is_secret: bool,
    /// It stands for a value a secret is part of, as in `lower(password)`.
    holds_secret: bool,
    has_conditions: bool,
}

impl Frame {
    fn new(enclosure: Enclosure, open: usize, start: usize) -> Frame {
        Frame {
            enclosure,
            open,
            start,
            names_secret: false,
            compares: false,
            is_between: false,
            is_secret: false,
            holds_secret: false,
            has_conditions: false,
        }
    }

    fn end_part(&mut self, at: usize, found: &mut Vec<Range<usize>>) {
        if self.names_secret && self.compares {
            found.push(self.start..at);
            self.has_conditions = true;
        }
        let is_subject = self.enclosure == Enclosure::Case && self.start == self.open + 1;
        self.is_secret |= self.names_secret && is_subject;
        self.holds_secret |= self.names_secret;
        self.start = at + 1;
        self.names_secret = false;
        self.compares = false;
        self.is_between = false;
    }
}

impl Statement<'_> {
    pub(super) fn secret_columns(&self) -> Vec<Range<usize>> {
        let mut found = self.compared_with_secrets();
        self.in_secret_columns(&mut found);
        found
    }

    /// The conditions, assignments and items that give a column with a secret's name a value.
    fn compared_with_secrets(&self) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let mut frames = vec![Frame::new(Enclosure::Statement, 0, 0)];
        let mut open = [0_usize; 2];
        for at in 0..self.pieces.len() {
            if let Some(enclosure) = self.opens(at) {
                count(&mut open, enclosure, true);
                frames.push(Frame::new(enclosure, at, at + 1));
                continue;
            }
            let is_in_case = frames.last().is_some_and(|frame| frame.enclosure == Enclosure::Case);
            let closes = self.closes(at).filter(|enclosure| match enclosure {
                Enclosure::Parentheses => open[0] > 0,
                Enclosure::Brackets => open[1] > 0,
                _ => is_in_case,
            });
            if let Some(enclosure) = closes {
                while let Some(closed) = self.close(&mut frames, at, &mut found) {
                    count(&mut open, closed, false);
                    if closed == enclosure {
                        break;
                    }
                }
                continue;
            }
            if let Some(frame) = frames.last_mut() {
                self.read(frame, at, &mut found);
            }
        }
        let end = self.pieces.len();
        while self.close(&mut frames, end, &mut found).is_some() {}
        if let Some(statement) = frames.last_mut() {
            statement.end_part(end, &mut found);
        }
        found
    }

    fn opens(&self, at: usize) -> Option<Enclosure> {
        if self.symbol(at, "(") {
            Some(Enclosure::Parentheses)
        } else if self.symbol(at, "[") {
            Some(Enclosure::Brackets)
        } else {
            self.word(at, &["CASE"]).then_some(Enclosure::Case)
        }
    }

    fn closes(&self, at: usize) -> Option<Enclosure> {
        if self.symbol(at, ")") {
            Some(Enclosure::Parentheses)
        } else if self.symbol(at, "]") {
            Some(Enclosure::Brackets)
        } else {
            self.word(at, &["END"]).then_some(Enclosure::Case)
        }
    }

    /// Ends the innermost frame but that of the statement, which goes on.
    fn close(&self, frames: &mut Vec<Frame>, at: usize, found: &mut Vec<Range<usize>>) -> Option<Enclosure> {
        if frames.len() < 2 {
            return None;
        }
        let mut frame = frames.pop()?;
        frame.end_part(at, found);
        if frame.is_secret {
            found.push(frame.open..at);
        }
        let measures = frame.open > 0
            && frame.enclosure == Enclosure::Parentheses
            && is_one_of(&self.content(frame.open - 1), &MEASURES);
        if let Some(outer) = frames.last_mut() {
            outer.names_secret |= frame.holds_secret && !frame.has_conditions && !measures;
        }
        Some(frame.enclosure)
    }

    /// Takes in the piece at `at`, which is in no frame inside of `frame`.
    fn read(&self, frame: &mut Frame, at: usize, found: &mut Vec<Range<usize>>) {
        let is_distinct = self.word_before(at, 1, &["DISTINCT"]) && self.word_before(at, 2, &["IS", "NOT"]);
        let goes_on = (self.word(at, &["AND"]) && frame.is_between) || (self.word(at, &["FROM"]) && is_distinct);
        let is_call = self.word(at, &["IF"]) && self.symbol(at + 1, "(");
        if goes_on {
            frame.is_between = false;
        } else if self.symbol(at, ",") || (self.word(at, &ENDS) && !is_call) {
            frame.end_part(at, found);
            frame.has_conditions |= self.word(at, &CONDITIONS);
        } else if self.is_secret_column(at) {
            frame.names_secret = true;
            frame.compares |= self.word_before(at, 1, &["AS"]);
        } else {
            frame.is_between |= self.word(at, &["BETWEEN"]);
            frame.compares |= self.compares(at);
        }
    }

    fn compares(&self, at: usize) -> bool {
        let is_arrow = |end: usize| {
            let start = if end > 0 && self.symbol(end - 1, ">") {
                end - 1
            } else {
                end
            };
            start > 0 && ["-", "#"].iter().any(|symbol| self.symbol(start - 1, symbol))
        };
        ["=", "<", "~"].iter().any(|symbol| self.symbol(at, symbol))
            || (self.symbol(at, ">") && !is_arrow(at))
            || self.word(at, &COMPARES)
    }

    /// Whether the piece at `at` is a column with a secret's name, or the key of a JSON value.
    fn is_secret_column(&self, at: usize) -> bool {
        let is_parameter = at > 0 && self.symbol(at - 1, ":") && self.touches(at - 1);
        let is_column = self.is_word_or_name(at)
            && !self.symbol(at + 1, "(")
            && !self.symbol(at + 1, ".")
            && !is_parameter
            && is_secret(&self.content(at));
        is_column || self.is_secret_key(at)
    }

    /// Whether the literal at `at` is the key in `data->>'password'`.
    pub(super) fn is_secret_key(&self, at: usize) -> bool {
        let dash = if self.symbol_before(at, 2, ">") { 3 } else { 2 };
        self.is_literal(at)
            && self.symbol_before(at, 1, ">")
            && self.symbol_before(at, dash, "-")
            && is_secret(&self.content(at))
    }

    fn symbol_before(&self, at: usize, back: usize, symbol: &str) -> bool {
        at.checked_sub(back).is_some_and(|before| self.symbol(before, symbol))
    }

    /// Adds the values at the place of a column with a secret's name, for every list of columns
    /// that has one: that of an `INSERT`, and that of a query or `VALUES` with a name.
    fn in_secret_columns(&self, found: &mut Vec<Range<usize>>) {
        let closed_by = self.pairs();
        let mut opened_by = vec![None; self.pieces.len()];
        for (open, close) in closed_by.iter().enumerate() {
            if let Some(close) = *close {
                opened_by[close] = Some(open);
            }
        }
        let end = self.pieces.len();
        for open in (0..end).filter(|at| self.symbol(*at, "(")) {
            let Some(list) = self.columns(open).filter(|list| !list.secret.is_empty()) else {
                continue;
            };
            let next = list.close + 1;
            if self.is_insert(open, &opened_by) {
                let overrides = self.word(next, &["OVERRIDING"]);
                let values = if overrides { next + 3 } else { next };
                self.at_places(&list, values..end, 0..end, &closed_by, found);
                continue;
            }
            let after = (next + 1..next + 4).find(|at| !self.word(*at, &["NOT", "MATERIALIZED"]));
            let source = match after {
                Some(after) if self.word(next, &["AS"]) && self.symbol(after, "(") => Some(after),
                _ => self
                    .named_by(open)
                    .and_then(|close| opened_by.get(close).copied().flatten()),
            };
            if let Some(start) = source {
                let inside = start + 1..closed_by.get(start).copied().flatten().unwrap_or(end);
                self.at_places(&list, inside.clone(), inside, &closed_by, found);
            }
        }
    }

    /// For every opening parenthesis, the one that closes it.
    fn pairs(&self) -> Vec<Option<usize>> {
        let mut pairs = vec![None; self.pieces.len()];
        let mut open = Vec::new();
        for at in 0..self.pieces.len() {
            if self.symbol(at, "(") {
                open.push(at);
            } else if self.symbol(at, ")")
                && let Some(start) = open.pop()
            {
                pairs[start] = Some(at);
            }
        }
        pairs
    }

    /// The names in the parentheses that open at `open`, when they hold nothing else.
    fn columns(&self, open: usize) -> Option<Columns> {
        let mut columns = Columns {
            count: 0,
            secret: Vec::new(),
            close: open,
        };
        let mut at = open + 1;
        loop {
            while self.symbol(at + 1, ".") && self.is_word_or_name(at) {
                at += 2;
            }
            if !self.is_word_or_name(at) {
                return None;
            }
            if is_secret(&self.content(at)) {
                columns.secret.push(columns.count);
            }
            columns.count += 1;
            if self.symbol(at + 1, ")") {
                columns.close = at + 1;
                return Some(columns);
            }
            if !self.symbol(at + 1, ",") {
                return None;
            }
            at += 2;
        }
    }

    /// Whether the parentheses that open at `open` hold the columns of an `INSERT`.
    fn is_insert(&self, open: usize, opened_by: &[Option<usize>]) -> bool {
        let partitions = open
            .checked_sub(1)
            .and_then(|close| opened_by.get(close).copied().flatten())
            .filter(|start| self.word_before(*start, 1, &["PARTITION"]));
        let from = partitions.map_or(open, |start| start - 1);
        (from.saturating_sub(BEFORE_COLUMNS)..from)
            .rev()
            .take_while(|at| !self.word(*at, &["ON", "SET", "FROM", "WHERE", "USING", "SELECT", "VALUES"]))
            .take_while(|at| self.is_word_or_name(*at) || self.symbol(*at, "."))
            .any(|at| self.word(at, &["INSERT"]) || (self.word(at, &["REPLACE"]) && at + 1 < from))
    }

    /// The parenthesis that closes what the names in those at `open` are the columns of, as in
    /// `(VALUES …) AS v (id, password)`.
    fn named_by(&self, open: usize) -> Option<usize> {
        let name = open.checked_sub(1)?;
        if !self.is_word_or_name(name) || self.word(name, &NO_ALIASES) || self.word(name, &ENDS) {
            return None;
        }
        let has_as = self.word_before(name, 1, &["AS"]);
        name.checked_sub(if has_as { 2 } else { 1 })
            .filter(|close| self.symbol(*close, ")"))
    }

    /// Adds what stands at the places of the secrets in `list` in each row of the `VALUES` that
    /// `source` starts with; all of `rest` when it does not, or when the places do not match.
    fn at_places(
        &self,
        list: &Columns,
        source: Range<usize>,
        rest: Range<usize>,
        closed_by: &[Option<usize>],
        found: &mut Vec<Range<usize>>,
    ) {
        if !self.word(source.start, &["VALUES", "VALUE"]) {
            found.push(rest);
            return;
        }
        let mut places = Vec::new();
        let mut at = source.start + 1;
        let mut matches = false;
        loop {
            if self.word(at, &["ROW"]) {
                at += 1;
            }
            if !self.symbol(at, "(") {
                break;
            }
            let close = closed_by.get(at).copied().flatten().unwrap_or(source.end);
            let items = self.items(at + 1..close);
            matches = items.len() == list.count;
            if !matches {
                break;
            }
            places.extend(list.secret.iter().filter_map(|place| items.get(*place).cloned()));
            if !self.symbol(close + 1, ",") {
                break;
            }
            at = close + 2;
        }
        match matches {
            true => found.append(&mut places),
            false => found.push(rest),
        }
    }

    /// `row` cut at the commas that are in no parentheses or brackets of it.
    fn items(&self, row: Range<usize>) -> Vec<Range<usize>> {
        let mut items = Vec::new();
        let mut start = row.start;
        let mut depth = 0_usize;
        for at in row.start..row.end {
            if self.symbol(at, "(") || self.symbol(at, "[") {
                depth += 1;
            } else if self.symbol(at, ")") || self.symbol(at, "]") {
                depth = depth.saturating_sub(1);
            } else if depth == 0 && self.symbol(at, ",") {
                items.push(start..at);
                start = at + 1;
            }
        }
        items.push(start..row.end);
        items
    }
}

/// A list of columns.
struct Columns {
    count: usize,
    /// The places of those with a secret's name.
    secret: Vec<usize>,
    /// The parenthesis that closes it.
    close: usize,
}

fn count(open: &mut [usize; 2], enclosure: Enclosure, opens: bool) {
    let place = match enclosure {
        Enclosure::Parentheses => 0,
        Enclosure::Brackets => 1,
        Enclosure::Statement | Enclosure::Case => return,
    };
    open[place] = if opens {
        open[place] + 1
    } else {
        open[place].saturating_sub(1)
    };
}

#[cfg(test)]
mod tests {
    use crate::split::Flavor;
    use crate::split::pieces::pieces;

    use super::super::Reading;
    use super::*;

    /// The pieces of `sql` a secret column is given or compared with.
    fn secret(sql: &str) -> Vec<String> {
        let pieces = pieces(sql, Flavor::Postgres);
        let statement = Statement::new(sql, &pieces, Reading::Script);
        let said = |range: Range<usize>| {
            let words = pieces[range].iter().map(|piece| &sql[piece.range.clone()]);
            words.collect::<Vec<_>>().join(" ")
        };
        statement.secret_columns().into_iter().map(said).collect()
    }

    #[test]
    fn a_condition_ends_where_the_next_begins() {
        for (sql, parts) in [
            ("WHERE a = 1 AND password = 2 OR b = 3", vec!["password = 2"]),
            (
                "WHERE password BETWEEN 1 AND 2 AND b = 3",
                vec!["password BETWEEN 1 AND 2"],
            ),
            (
                "WHERE password IS DISTINCT FROM 1 AND b = 3",
                vec!["password IS DISTINCT FROM 1"],
            ),
            ("SET a = 1, password = f(2, 3), b = 4", vec!["password = f ( 2 , 3 )"]),
            ("WHERE 1 = lower(password)", vec!["1 = lower ( password )"]),
            ("WHERE length(password) = 8", vec![]),
            ("WHERE (password IS NULL OR a = 1) AND b = 2", vec!["password IS NULL"]),
            (
                "WHERE a IN (SELECT a FROM t WHERE token = 1 AND b = 2)",
                vec!["token = 1"],
            ),
            ("WHERE password.a = 1 AND a = :password AND password", vec![]),
            (
                "SELECT a->>'password' AS x, b->>'token' = 1",
                vec!["b - > > 'token' = 1"],
            ),
        ] {
            assert_eq!(secret(sql), parts, "{sql}");
        }
    }

    #[test]
    fn a_list_of_columns_says_where_its_secrets_are() {
        for (sql, parts) in [
            (
                "INSERT INTO t (a, token) VALUES (1, f(2, 3)), (4, 5)",
                vec!["f ( 2 , 3 )", "5"],
            ),
            (
                "INSERT INTO t (token) SELECT 1",
                vec!["INSERT INTO t ( token ) SELECT 1"],
            ),
            ("SELECT 1 FROM (VALUES (2, 3)) AS v (a, token)", vec!["3"]),
            ("WITH v (token) AS (SELECT 1) SELECT 2", vec!["SELECT 1"]),
            ("INSERT INTO t (a) VALUES (1) ON CONFLICT (token) DO NOTHING", vec![]),
            ("SELECT * FROM a JOIN (SELECT 1) b USING (token)", vec![]),
        ] {
            assert_eq!(secret(sql), parts, "{sql}");
        }
    }
}
