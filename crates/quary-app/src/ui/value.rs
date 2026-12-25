//! A value in full, a piece at a time, for whatever shows more of one than a grid's cell does.

use quary_core::detail::{Piece, Token};
use quary_core::display::CellValue;
use quary_core::type_class::TypeClass;
use rune::{El, Span, row, text};
use rune_kit::syntax::{Syntax, SyntaxTheme};

use super::Theme;
use super::cells::Cells;

/// The word a grid has for a `value` without text of its own.
pub fn word(value: CellValue<'_>, t: &Theme) -> El {
    let word = Cells::new(t).draw(TypeClass::Other, value);
    row().w_full().child(word)
}

/// Draws `piece` of a value of `class`, wrapped and selectable; `None` stands for `NULL`. `NULL`
/// and empty text are the words a grid has for them.
pub fn view(piece: Option<&Piece>, class: TypeClass, t: &Theme) -> El {
    let Some(piece) = piece else {
        return word(CellValue::Null, t);
    };
    if piece.text.is_empty() {
        return word(CellValue::Text(""), t);
    }
    let mono = matches!(
        class,
        TypeClass::Number | TypeClass::Uuid | TypeClass::Binary | TypeClass::Json
    );
    let color = match class {
        TypeClass::Json => t.kit.c.text_base,
        _ => t.types.of(class),
    };
    let shown = text(&*piece.text)
        .font(if mono { t.ty.mono } else { t.ty.body })
        .color(color)
        .w_full()
        .wrap_anywhere()
        .selectable(true);
    if piece.tokens.is_empty() {
        return shown;
    }
    let syntax = SyntaxTheme::from_kit(&t.kit);
    let color_of = |token| kind(token).map_or(t.types.null, |kind| syntax.color(kind));
    let spans: Vec<Span> = piece
        .tokens
        .iter()
        .map(|(range, token)| Span::new(range.start, range.end).color(color_of(*token)))
        .collect();
    shown.spans(spans)
}

/// What a part of JSON is coloured as; `None` for a mark, which is dimmed as in a grid.
fn kind(token: Token) -> Option<Syntax> {
    match token {
        Token::Key => Some(Syntax::Property),
        Token::String => Some(Syntax::String),
        Token::Number | Token::Literal => Some(Syntax::Number),
        Token::Punctuation => Some(Syntax::Punctuation),
        Token::Mark => None,
    }
}
