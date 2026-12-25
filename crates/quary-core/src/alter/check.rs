//! What a name, a type or an expression has to be before it goes into a statement.

use crate::dialect::Dialect;
use crate::query::raw;
use crate::schema::Generated;
use crate::split::{TokenKind, tokens};

use super::{AlterError, IndexOn, NewCheck, NewColumn, NewIndex};

/// Words that end a type and start something else about the column or the table.
const AFTER_A_TYPE: [&str; 17] = [
    "not",
    "null",
    "default",
    "using",
    "check",
    "references",
    "primary",
    "unique",
    "generated",
    "constraint",
    "as",
    "add",
    "drop",
    "alter",
    "first",
    "after",
    "on",
];

pub(super) fn name(name: &str, dialect: &dyn Dialect) -> Result<(), AlterError> {
    if name.is_empty() || name.contains('\0') {
        return Err(AlterError::InvalidName(name.to_owned()));
    }
    match dialect.longest_name() {
        Some(most) if !most.fits(name) => Err(AlterError::NameTooLong {
            name: name.to_owned(),
            most,
        }),
        _ => Ok(()),
    }
}

pub(super) fn given_name(given: Option<&String>, dialect: &dyn Dialect) -> Result<(), AlterError> {
    given.map_or(Ok(()), |given| name(given, dialect))
}

pub(super) fn expression(sql: &str, what: impl FnOnce() -> String) -> Result<(), AlterError> {
    match raw::contained(sql) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(AlterError::EmptyExpression(what())),
        Err(error) => Err(AlterError::Expression { what: what(), error }),
    }
}

/// A type is written as it is, so it has to be one type and nothing after it.
pub(super) fn type_name(column: &str, type_name: &str, dialect: &dyn Dialect) -> Result<(), AlterError> {
    let refused = || AlterError::Type {
        column: column.to_owned(),
        type_name: type_name.to_owned(),
    };
    if !matches!(raw::contained(type_name), Ok(Some(_))) {
        return Err(refused());
    }
    let mut depth = 0_usize;
    for token in tokens(type_name, dialect.flavor()) {
        let text = token.text(type_name);
        let ends = match token.kind {
            TokenKind::Symbol if matches!(text, "(" | "[") => {
                depth += 1;
                false
            }
            TokenKind::Symbol if matches!(text, ")" | "]") => {
                depth = depth.saturating_sub(1);
                false
            }
            TokenKind::Symbol => depth == 0 && text != ".",
            TokenKind::Word => depth == 0 && AFTER_A_TYPE.iter().any(|word| text.eq_ignore_ascii_case(word)),
            TokenKind::Comment | TokenKind::ExecutableComment => true,
            _ => false,
        };
        if ends {
            return Err(refused());
        }
    }
    Ok(())
}

pub(super) fn comment(comment: Option<&String>) -> Result<(), AlterError> {
    match comment {
        Some(text) if text.contains('\0') => Err(AlterError::NulInComment),
        _ => Ok(()),
    }
}

pub(super) fn column(column: &NewColumn, dialect: &dyn Dialect) -> Result<(), AlterError> {
    name(&column.name, dialect)?;
    type_name(&column.name, &column.type_name, dialect)?;
    comment(column.comment.as_ref())?;
    let set_here = column.default.is_some() || column.fill.is_some();
    let set_by_the_server = usize::from(column.identity.is_some()) + usize::from(column.generated.is_some());
    if set_by_the_server > 1 || (set_by_the_server == 1 && set_here) {
        return Err(AlterError::ServerValue(column.name.clone()));
    }
    let sql = [
        ("the default of", column.default.as_deref()),
        ("the value for the rows of", column.fill.as_deref()),
        (
            "the expression of",
            column
                .generated
                .as_ref()
                .map(|Generated { expression, .. }| expression.as_str()),
        ),
    ];
    for (what, sql) in sql {
        if let Some(sql) = sql {
            expression(sql, || format!("{what} \"{}\"", column.name))?;
        }
    }
    Ok(())
}

pub(super) fn condition(check: &NewCheck, dialect: &dyn Dialect) -> Result<(), AlterError> {
    given_name(check.name.as_ref(), dialect)?;
    expression(&check.expression, || "the condition of the check".to_owned())
}

pub(super) fn index(index: &NewIndex, dialect: &dyn Dialect) -> Result<(), AlterError> {
    given_name(index.name.as_ref(), dialect)?;
    given_name(index.method.as_ref(), dialect)?;
    if index.parts.is_empty() {
        return Err(AlterError::NoColumns);
    }
    for part in &index.parts {
        if let IndexOn::Expression(sql) = &part.on {
            expression(sql, || "an expression of the index".to_owned())?;
        }
    }
    match &index.predicate {
        Some(sql) => expression(sql, || "the condition of the index".to_owned()),
        None => Ok(()),
    }
}
