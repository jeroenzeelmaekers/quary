use std::ops::Range;

use crate::split::{Flavor, Token, TokenKind, tokens};

const CLAUSES: &[&str] = &[
    "FROM",
    "WHERE",
    "GROUP",
    "HAVING",
    "ORDER",
    "LIMIT",
    "OFFSET",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "RETURNING",
    "JOIN",
    "SET",
    "VALUES",
];

/// The word at the caret.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Typed {
    /// Its bytes in the script, or the empty range at the caret.
    pub range: Range<usize>,
    /// Its name up to the caret, without quotes.
    pub text: String,
    pub quoted: bool,
}

/// The tokens around the caret, without comments and without the word that is being typed, so that
/// a half-written word never changes what the rest means.
pub(super) struct Statement<'a> {
    sql: &'a str,
    tokens: Vec<Token>,
    groups: Vec<Option<Group>>,
    /// How many tokens stand before the caret.
    pub caret: usize,
    pub typed: Typed,
}

#[derive(Clone, Copy)]
struct Group {
    close: usize,
    next: usize,
}

impl<'a> Statement<'a> {
    /// `None` when the caret is in a string, a comment, a number or a parameter.
    pub fn read(sql: &'a str, extent: Range<usize>, caret: usize, flavor: Flavor) -> Option<Statement<'a>> {
        let text = sql.get(extent.clone())?;
        let at = caret.checked_sub(extent.start)?;
        let (_, rest) = text.split_at_checked(at)?;
        let mut before: Vec<Token> = Vec::new();
        let mut typed = Typed {
            range: at..at,
            text: String::new(),
            quoted: false,
        };
        for token in tokens(text, flavor).take_while(|token| token.range.start < at) {
            let is_line_comment = token.kind == TokenKind::Comment && !token.text(text).starts_with("/*");
            let holds_caret = at < token.range.end || !token.closed || (is_line_comment && at == token.range.end);
            match token.kind {
                TokenKind::Word if at <= token.range.end => {
                    typed.text = text.get(token.range.start..at)?.to_owned();
                    typed.range = token.range;
                    break;
                }
                TokenKind::QuotedIdentifier if at <= token.range.end => {
                    typed = quoted_word(text, &token, at, rest)?;
                    break;
                }
                TokenKind::Number | TokenKind::Parameter if at <= token.range.end => return None,
                _ if holds_caret => return None,
                TokenKind::Comment | TokenKind::ExecutableComment => {}
                _ => before.push(token),
            }
        }
        let is_variable = |last: &Token| {
            let touches = last.range.end == typed.range.start && !typed.text.is_empty();
            touches && matches!(last.text(text), ":" | "@" | "$" | "\\")
        };
        if before.last().is_some_and(is_variable) {
            return None;
        }
        let is_end = |token: &Token| token.text(text) == ";";
        if let Some(end) = before.iter().rposition(is_end) {
            before.drain(..=end);
        }
        let caret = before.len();
        let resumed = typed.range.end;
        let after = tokens(text.get(resumed..)?, flavor)
            .filter(|token| !matches!(token.kind, TokenKind::Comment | TokenKind::ExecutableComment))
            .map(|token| Token {
                range: token.range.start + resumed..token.range.end + resumed,
                ..token
            })
            .take_while(|token| !is_end(token));
        before.extend(after);
        typed.range = typed.range.start + extent.start..typed.range.end + extent.start;
        let mut statement = Statement {
            sql: text,
            groups: Vec::new(),
            tokens: before,
            caret,
            typed,
        };
        statement.groups = statement.match_groups();
        Some(statement)
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    fn text(&self, at: usize) -> &'a str {
        let sql: &'a str = self.sql;
        self.tokens.get(at).map_or("", |token| token.text(sql))
    }

    pub fn kind(&self, at: usize) -> Option<TokenKind> {
        self.tokens.get(at).map(|token| token.kind)
    }

    /// The unquoted word at `at`, or `""`.
    pub fn word(&self, at: usize) -> &'a str {
        match self.kind(at) {
            Some(TokenKind::Word) => self.text(at),
            _ => "",
        }
    }

    /// The symbol at `at`, or `""`.
    pub fn symbol(&self, at: usize) -> &'a str {
        match self.kind(at) {
            Some(TokenKind::Symbol) => self.text(at),
            _ => "",
        }
    }

    pub fn is(&self, at: usize, word: &str) -> bool {
        self.word(at).eq_ignore_ascii_case(word)
    }

    pub fn is_any(&self, at: usize, words: &[&str]) -> bool {
        let word = self.word(at);
        words.iter().any(|other| word.eq_ignore_ascii_case(other))
    }

    /// The name at `at` as the server stores it: folded to lower case unless it is quoted.
    pub fn name(&self, at: usize) -> Option<String> {
        match self.kind(at)? {
            TokenKind::Word => Some(self.text(at).to_ascii_lowercase()),
            TokenKind::QuotedIdentifier => Some(unquoted(self.text(at))),
            _ => None,
        }
    }

    /// The names of the dotted path that starts at `at`, and the token after it.
    pub fn path(&self, at: usize, end: usize) -> (Vec<String>, usize) {
        let mut names = Vec::new();
        let mut at = at;
        while at < end
            && let Some(name) = self.name(at)
        {
            names.push(name);
            at += 1;
            if at + 1 < end && self.symbol(at) == "." && self.name(at + 1).is_some() {
                at += 1;
            } else {
                break;
            }
        }
        (names, at)
    }

    /// The names before the caret that qualify the word there: `["public", "orders"]` in
    /// `public.orders.|`. `None` when what stands before the last point is not a name.
    pub fn qualifier(&self) -> Option<Vec<String>> {
        let mut names = Vec::new();
        let mut at = self.caret;
        while at > 0 && self.symbol(at - 1) == "." {
            let name = at.checked_sub(2).and_then(|name| self.name(name))?;
            names.insert(0, name);
            at -= 2;
        }
        Some(names)
    }

    /// The tokens between the parentheses that open at `at`.
    pub fn inside(&self, at: usize) -> Option<Range<usize>> {
        let group = self.groups.get(at).copied().flatten()?;
        Some(at + 1..group.close)
    }

    /// The token after `at`, past the whole group when one opens there.
    pub fn next(&self, at: usize) -> usize {
        self.groups
            .get(at)
            .copied()
            .flatten()
            .map_or(at + 1, |group| group.next)
    }

    /// The tokens of `range` that are in no group inside it; the parenthesis that opens a group
    /// stands for the group.
    pub fn level(&self, range: Range<usize>) -> impl Iterator<Item = usize> {
        let first = Some(range.start).filter(|&at| at < range.end);
        std::iter::successors(first, move |&at| Some(self.next(at)).filter(|&at| at < range.end))
    }

    /// The groups around the caret, the innermost first and the whole statement last.
    pub fn around_caret(&self) -> Vec<Range<usize>> {
        let mut around: Vec<Range<usize>> = (0..self.caret)
            .rev()
            .filter_map(|at| self.inside(at))
            .filter(|inside| inside.end >= self.caret)
            .collect();
        around.push(0..self.len());
        around
    }

    /// Whether the tokens from `at` start a query.
    pub fn starts_query(&self, at: usize) -> bool {
        self.is_any(at, &["SELECT", "WITH", "VALUES", "INSERT", "UPDATE", "DELETE", "MERGE"])
    }

    fn match_groups(&self) -> Vec<Option<Group>> {
        let mut groups = vec![None; self.len()];
        let mut open = Vec::new();
        for at in 0..self.len() {
            match self.symbol(at) {
                "(" => open.push(at),
                ")" => {
                    if let Some(start) = open.pop() {
                        groups[start] = Some(Group {
                            close: at,
                            next: at + 1,
                        });
                    }
                }
                _ => {}
            }
        }
        for start in open.into_iter().rev() {
            let end = if self.starts_query(start + 1) {
                self.len()
            } else {
                self.unclosed_end(start + 1, &groups)
            };
            groups[start] = Some(Group { close: end, next: end });
        }
        groups
    }

    /// Where a list whose parenthesis is not closed yet ends: at the next clause of the query
    /// around it.
    fn unclosed_end(&self, from: usize, groups: &[Option<Group>]) -> usize {
        let mut at = from;
        while at < self.len() && !self.is_any(at, CLAUSES) {
            at = groups[at].map_or(at + 1, |group| group.next);
        }
        at
    }
}

/// The quoted name at the caret. A quote that was only just typed pairs up with the next one in
/// the script, whatever that belongs to, so the name ends at its own quote only when the rest of
/// the line holds an odd number of them, and with the word otherwise.
fn quoted_word(text: &str, token: &Token, at: usize, rest: &str) -> Option<Typed> {
    let start = token.range.start;
    let quote = match text.get(start..=start)? {
        "[" => ']',
        "`" => '`',
        _ => '"',
    };
    let line = rest.lines().next().unwrap_or_default();
    let ends_here = at == token.range.end;
    let is_whole = token.closed && (ends_here || line.matches(quote).count() % 2 == 1);
    let (end, typed_end) = if is_whole {
        (token.range.end, at.min(token.range.end - 1))
    } else {
        let word = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'));
        (at + word.unwrap_or(rest.len()), at)
    };
    let doubled = format!("{quote}{quote}");
    Some(Typed {
        range: start..end,
        text: text.get(start + 1..typed_end)?.replace(&doubled, &quote.to_string()),
        quoted: true,
    })
}

fn unquoted(name: &str) -> String {
    let mut chars = name.chars();
    let quote = match chars.next() {
        Some('[') => ']',
        Some(quote) => quote,
        None => return String::new(),
    };
    let inner = chars.as_str();
    let inner = inner.strip_suffix(quote).unwrap_or(inner);
    inner.replace(&format!("{quote}{quote}"), &quote.to_string())
}
