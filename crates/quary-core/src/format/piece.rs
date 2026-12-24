use crate::split::{Syntax, TokenKind, tokens};

const OPERATORS: &[u8] = b"+-*/<>=~!@#%^&|`?";
const SPACED_OPERATORS: [&str; 10] = ["=", "==", "<>", "!=", "<=", ">=", "<", ">", "||", "=>"];

pub(super) struct Comment<'a> {
    pub text: &'a str,
    pub after_newline: bool,
}

impl Comment<'_> {
    pub fn is_line(&self) -> bool {
        !self.text.starts_with("/*")
    }
}

/// A token that is not a comment, with the comments between it and the one before it.
pub(super) struct Piece<'a> {
    pub kind: TokenKind,
    pub text: &'a str,
    pub start: usize,
    pub end: usize,
    /// The word in lower case, and empty for anything else.
    pub word: String,
    /// Nothing stands between this and the piece before it.
    pub touches: bool,
    /// A line ends right before it, after its comments.
    pub after_newline: bool,
    pub comments: Vec<Comment<'a>>,
    /// Belongs to an operator that reads the same with a space on both sides.
    pub spaced_operator: bool,
}

impl Piece<'_> {
    pub fn is_symbol(&self, symbol: &str) -> bool {
        self.kind == TokenKind::Symbol && self.text == symbol
    }

    pub fn is_operator(&self) -> bool {
        self.kind == TokenKind::Symbol && matches!(self.text.as_bytes(), [byte] if OPERATORS.contains(byte))
    }

    /// Whether a line ends somewhere between this piece and the one before it.
    pub fn is_on_a_later_line(&self) -> bool {
        self.after_newline
            || self
                .comments
                .iter()
                .any(|comment| comment.after_newline || comment.is_line())
    }
}

/// The pieces of `sql`; comments after the last one belong to none.
pub(super) fn pieces(sql: &str, syntax: Syntax) -> Vec<Piece<'_>> {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut comments = Vec::new();
    let mut end = 0;
    for token in tokens(sql, syntax) {
        let text = token.text(sql);
        let gap = sql.get(end..token.range.start).unwrap_or_default();
        let after_newline = gap.contains('\n');
        end = token.range.end;
        if token.kind == TokenKind::Comment {
            comments.push(Comment { text, after_newline });
            continue;
        }
        pieces.push(Piece {
            kind: token.kind,
            text,
            start: token.range.start,
            end: token.range.end,
            word: match token.kind {
                TokenKind::Word => text.to_ascii_lowercase(),
                _ => String::new(),
            },
            touches: gap.is_empty() && comments.is_empty() && !pieces.is_empty(),
            after_newline,
            comments: std::mem::take(&mut comments),
            spaced_operator: false,
        });
    }
    mark_operators(&mut pieces);
    pieces
}

fn mark_operators(pieces: &mut [Piece]) {
    let mut at = 0;
    while at < pieces.len() {
        let start = at;
        at += 1;
        if !pieces[start].is_operator() {
            continue;
        }
        while pieces.get(at).is_some_and(|piece| piece.touches && piece.is_operator()) {
            at += 1;
        }
        let operator: String = pieces[start..at].iter().map(|piece| piece.text).collect();
        let is_qualified = start > 0 && pieces[start - 1].is_symbol(".");
        if !is_qualified && SPACED_OPERATORS.contains(&operator.as_str()) {
            for piece in &mut pieces[start..at] {
                piece.spaced_operator = true;
            }
        }
    }
}

/// Whether `piece` is written right after what stands before it.
pub(super) fn closes_up(piece: &Piece) -> bool {
    [",", ")", ";"].iter().any(|symbol| piece.is_symbol(symbol))
}

/// What stands between two pieces on one line. Outside a few pairs that read the same either way
/// it is a space exactly where the text had one: `x'ff'`, `count(` and `->>` depend on it.
pub(super) fn gap(before: &Piece, after: &Piece) -> &'static str {
    if before.is_symbol("(") || closes_up(after) {
        return "";
    }
    let inside_operator = after.touches && before.is_operator() && after.is_operator();
    let is_spaced = before.is_symbol(",")
        || before.is_symbol(":=")
        || after.is_symbol(":=")
        || (!inside_operator && (before.spaced_operator || after.spaced_operator));
    if is_spaced || !after.touches { " " } else { "" }
}

/// Two strings with a line end between them are one string in Postgres and the standard, and an
/// error without it.
pub(super) fn continues_string(before: &Piece, after: &Piece) -> bool {
    before.kind == TokenKind::String && after.kind == TokenKind::String && after.is_on_a_later_line()
}

/// Whether both texts hold the same tokens, words in any case, and nothing the server reads from
/// the space between them changed. `comments` asks for the same comments too.
pub(super) fn reads_the_same(before: &str, after: &str, syntax: Syntax, comments: bool) -> bool {
    let (before, after) = (pieces(before, syntax), pieces(after, syntax));
    before.len() == after.len()
        && before.iter().zip(&after).all(|(a, b)| {
            let same_text = match a.kind {
                TokenKind::Word => a.word == b.word,
                _ => a.text == b.text,
            };
            a.kind == b.kind && same_text && (!comments || same_comments(a, b))
        })
        && before.windows(2).zip(after.windows(2)).all(|(a, b)| {
            let touching_matters = (a[0].is_operator() && a[1].is_operator())
                || (a[1].kind == TokenKind::String && (a[0].kind == TokenKind::Word || a[0].is_symbol("&")));
            (!touching_matters || a[1].touches == b[1].touches)
                && continues_string(&a[0], &a[1]) == continues_string(&b[0], &b[1])
        })
}

fn same_comments(before: &Piece, after: &Piece) -> bool {
    before.comments.len() == after.comments.len()
        && before
            .comments
            .iter()
            .zip(&after.comments)
            .all(|(a, b)| a.text.trim_end() == b.text.trim_end())
}
