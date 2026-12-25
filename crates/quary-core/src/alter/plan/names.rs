//! Which names a text uses, and whether they still mean the same column.

use crate::dialect::Dialect;
use crate::split::{Flavor, TokenKind, tokens};

use super::super::{AlterError, NewColumn};
use super::Column;

/// The names that were read as one column and belong to another after the commit.
pub(super) fn moved<'a>(columns: &[Column<'a>], added: &[(usize, &NewColumn)]) -> Vec<&'a str> {
    let taken = |name: &str| {
        let renamed = |column: &Column<'_>| column.dropped.is_none() && column.name() == name;
        columns.iter().any(renamed) || added.iter().any(|(_, column)| column.name == name)
    };
    columns
        .iter()
        .filter(|column| column.dropped.is_some() || column.renamed.is_some())
        .map(|column| column.read.name.as_str())
        .filter(|name| taken(name))
        .collect()
}

/// Refuses SQL that computes values to keep and uses a name in `moved`, or can reach one: it cannot be
/// told which of the two columns is meant, and the values of the wrong one would be written.
pub(super) fn refuse_moved(
    moved: &[&str],
    table: &str,
    columns: &[Column<'_>],
    added: &[(usize, &NewColumn)],
    dialect: &dyn Dialect,
) -> Result<(), AlterError> {
    if moved.is_empty() {
        return Ok(());
    }
    let conversions = columns
        .iter()
        .filter(|column| column.dropped.is_none())
        .filter_map(|column| Some(("the conversion of", column.name(), column.retyped?.2?)));
    let fills = added.iter().filter_map(|(_, column)| {
        let sql = column.fill.as_ref().or(column.default.as_ref())?;
        Some(("the value for the rows of", column.name.as_str(), sql))
    });
    for (what, column, sql) in conversions.chain(fills) {
        if let Some(name) = moved.iter().find(|name| mentions(sql, name, dialect)) {
            return Err(AlterError::MovedName {
                what: format!("{what} \"{column}\""),
                name: (*name).to_owned(),
            });
        }
        if let Some(through) = way_to_any_name(sql, table, dialect) {
            return Err(AlterError::MayUseMovedName {
                what: format!("{what} \"{column}\""),
                through,
            });
        }
    }
    Ok(())
}

/// What in `sql` can read a column without spelling its name: the name of the table, which stands for
/// its whole row, or a name written with `U&"…"` escapes.
pub(super) fn way_to_any_name(sql: &str, table: &str, dialect: &dyn Dialect) -> Option<String> {
    if mentions(sql, table, dialect) {
        return Some(format!("\"{table}\""));
    }
    let tokens: Vec<_> = tokens(sql, dialect.flavor()).collect();
    tokens.windows(3).find_map(|window| {
        let [letter, sign, name] = window else { return None };
        let escaped = letter.text(sql).eq_ignore_ascii_case("u")
            && sign.text(sql) == "&"
            && name.kind == TokenKind::QuotedIdentifier
            && letter.range.end == sign.range.start
            && sign.range.end == name.range.start;
        escaped.then(|| format!("U&{}", name.text(sql)))
    })
}

/// Whether the name `column` stands in `sql` between quotes, as in text the server writes.
pub(super) fn names(sql: &str, column: &str, dialect: &dyn Dialect) -> bool {
    let quoted = dialect.quote_ident(column);
    tokens(sql, dialect.flavor())
        .any(|token| token.kind == TokenKind::QuotedIdentifier && token.text(sql).eq_ignore_ascii_case(&quoted))
}

/// Whether the name `column` stands in `sql`, quoted or not. SQLite takes each kind of quotes, and SQLite
/// and MySQL a name in any case.
pub fn mentions(sql: &str, column: &str, dialect: &dyn Dialect) -> bool {
    let in_any_way = matches!(dialect.flavor(), Flavor::Sqlite | Flavor::MySql);
    tokens(sql, dialect.flavor()).any(|token| {
        let text = token.text(sql);
        match token.kind {
            TokenKind::Word if in_any_way => text.eq_ignore_ascii_case(column),
            TokenKind::QuotedIdentifier if in_any_way => inside_quotes(text).eq_ignore_ascii_case(column),
            TokenKind::Word => text == column || text.to_lowercase() == column,
            TokenKind::QuotedIdentifier => text == dialect.quote_ident(column),
            _ => false,
        }
    })
}

/// The name that `quoted` stands for, with the quotes inside it no longer doubled.
fn inside_quotes(quoted: &str) -> String {
    let inner = quoted.len().checked_sub(1).and_then(|end| quoted.get(1..end));
    let quote = quoted.get(..1).unwrap_or_default();
    inner.unwrap_or(quoted).replace(&quote.repeat(2), quote)
}
