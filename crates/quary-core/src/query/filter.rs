//! One condition on a table's rows, and how it is written as a predicate.

use crate::dialect::{Dialect, is_plain_number};
use crate::query::error::QueryError;
use crate::query::value;
use crate::query::{QueryColumn, checked_name};
use crate::type_class::TypeClass;

/// Marks `%`, `_` and itself as plain characters in the patterns the builder writes. It is not
/// the backslash, which string literals treat differently from one database to the next.
pub const LIKE_ESCAPE: char = '!';

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub column: FilterColumn,
    pub op: FilterOp,
    pub value: FilterValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilterColumn {
    Named(String),
    /// Every column the query lists; only [`FilterOp::Contains`] can be asked of it.
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilterOp {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    /// The value is a pattern in the database's own `LIKE` syntax, matched as `LIKE` does there.
    Like,
    NotLike,
    /// The value is plain text, found anywhere in the column whatever its case.
    Contains,
    StartsWith,
    EndsWith,
    In,
    NotIn,
    Between,
    IsNull,
    IsNotNull,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FilterValue {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
    Range(String, String),
}

/// What a [`FilterOp`] is given to compare with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operands {
    None,
    One,
    Many,
    Range,
}

/// How the filters of one query are joined.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Combine {
    #[default]
    And,
    Or,
}

impl Filter {
    pub fn new(column: &str, op: FilterOp, value: FilterValue) -> Filter {
        Filter {
            column: FilterColumn::Named(column.to_owned()),
            op,
            value,
        }
    }

    pub fn any_column_contains(text: &str) -> Filter {
        Filter {
            column: FilterColumn::Any,
            op: FilterOp::Contains,
            value: FilterValue::One(text.to_owned()),
        }
    }
}

impl FilterValue {
    pub fn one(value: &str) -> FilterValue {
        FilterValue::One(value.to_owned())
    }

    pub fn many(values: &[&str]) -> FilterValue {
        FilterValue::Many(values.iter().map(|v| (*v).to_owned()).collect())
    }

    pub fn range(low: &str, high: &str) -> FilterValue {
        FilterValue::Range(low.to_owned(), high.to_owned())
    }
}

impl FilterOp {
    pub const ALL: [FilterOp; 16] = [
        FilterOp::Equal,
        FilterOp::NotEqual,
        FilterOp::Less,
        FilterOp::LessOrEqual,
        FilterOp::Greater,
        FilterOp::GreaterOrEqual,
        FilterOp::Like,
        FilterOp::NotLike,
        FilterOp::Contains,
        FilterOp::StartsWith,
        FilterOp::EndsWith,
        FilterOp::In,
        FilterOp::NotIn,
        FilterOp::Between,
        FilterOp::IsNull,
        FilterOp::IsNotNull,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FilterOp::Equal => "=",
            FilterOp::NotEqual => "<>",
            FilterOp::Less => "<",
            FilterOp::LessOrEqual => "<=",
            FilterOp::Greater => ">",
            FilterOp::GreaterOrEqual => ">=",
            FilterOp::Like => "like",
            FilterOp::NotLike => "not like",
            FilterOp::Contains => "contains",
            FilterOp::StartsWith => "starts with",
            FilterOp::EndsWith => "ends with",
            FilterOp::In => "in",
            FilterOp::NotIn => "not in",
            FilterOp::Between => "between",
            FilterOp::IsNull => "is null",
            FilterOp::IsNotNull => "is not null",
        }
    }

    pub fn operands(self) -> Operands {
        match self {
            FilterOp::IsNull | FilterOp::IsNotNull => Operands::None,
            FilterOp::In | FilterOp::NotIn => Operands::Many,
            FilterOp::Between => Operands::Range,
            _ => Operands::One,
        }
    }
}

impl Operands {
    pub fn describe(self) -> &'static str {
        match self {
            Operands::None => "no value",
            Operands::One => "one value",
            Operands::Many => "a list of values",
            Operands::Range => "two values",
        }
    }
}

impl Combine {
    fn joiner(self) -> &'static str {
        match self {
            Combine::And => " AND ",
            Combine::Or => " OR ",
        }
    }
}

/// The filters as one predicate, `None` when there are none.
pub(super) fn predicates(
    filters: &[Filter],
    combine: Combine,
    columns: &[QueryColumn],
    dialect: &dyn Dialect,
) -> Result<Option<String>, QueryError> {
    let written = filters
        .iter()
        .map(|filter| predicate(filter, columns, dialect))
        .collect::<Result<Vec<String>, QueryError>>()?;
    Ok(Some(written.join(combine.joiner())).filter(|joined| !joined.is_empty()))
}

fn predicate(filter: &Filter, columns: &[QueryColumn], dialect: &dyn Dialect) -> Result<String, QueryError> {
    match &filter.column {
        FilterColumn::Named(name) => on_column(super::column(columns, name)?, filter, dialect),
        FilterColumn::Any => in_any_column(filter, columns, dialect),
    }
}

fn in_any_column(filter: &Filter, columns: &[QueryColumn], dialect: &dyn Dialect) -> Result<String, QueryError> {
    let (FilterOp::Contains, FilterValue::One(text)) = (filter.op, &filter.value) else {
        return Err(match filter.op {
            FilterOp::Contains => QueryError::WrongValues {
                column: "any column".to_owned(),
                op: filter.op,
            },
            op => QueryError::AnyColumnNeedsContains(op),
        });
    };
    if columns.is_empty() {
        return Err(QueryError::NoColumnsToSearch);
    }
    let found = columns
        .iter()
        .map(|column| found_in(column, FilterOp::Contains, text, dialect))
        .collect::<Result<Vec<String>, QueryError>>()?;
    Ok(format!("({})", found.join(" OR ")))
}

fn on_column(column: &QueryColumn, filter: &Filter, dialect: &dyn Dialect) -> Result<String, QueryError> {
    let name = dialect.quote_ident(checked_name(&column.name)?);
    let compared = || dialect.comparable(&name, column.class, &column.ty);
    let literal = |value: &str| typed_literal(column, value, dialect);
    Ok(match (filter.op, &filter.value) {
        (FilterOp::IsNull, FilterValue::None) => format!("{name} IS NULL"),
        (FilterOp::IsNotNull, FilterValue::None) => format!("{name} IS NOT NULL"),
        (FilterOp::In | FilterOp::NotIn, FilterValue::Many(values)) => {
            if values.is_empty() {
                return Err(QueryError::EmptyList {
                    column: column.name.clone(),
                });
            }
            let list = values
                .iter()
                .map(|value| literal(value))
                .collect::<Result<Vec<String>, QueryError>>()?;
            let keyword = if filter.op == FilterOp::In { "IN" } else { "NOT IN" };
            format!("{} {keyword} ({})", compared(), list.join(", "))
        }
        (FilterOp::Between, FilterValue::Range(low, high)) => {
            format!("{} BETWEEN {} AND {}", compared(), literal(low)?, literal(high)?)
        }
        (FilterOp::Like | FilterOp::NotLike, FilterValue::One(pattern)) => {
            let keyword = if filter.op == FilterOp::Like {
                "LIKE"
            } else {
                "NOT LIKE"
            };
            format!(
                "{} {keyword} {}",
                dialect.as_text(&name, column.class),
                text_literal(column, pattern, dialect)?
            )
        }
        (FilterOp::Contains | FilterOp::StartsWith | FilterOp::EndsWith, FilterValue::One(text)) => {
            found_in(column, filter.op, text, dialect)?
        }
        (
            FilterOp::Equal
            | FilterOp::NotEqual
            | FilterOp::Less
            | FilterOp::LessOrEqual
            | FilterOp::Greater
            | FilterOp::GreaterOrEqual,
            FilterValue::One(value),
        ) => format!("{} {} {}", compared(), filter.op.label(), literal(value)?),
        _ => {
            return Err(QueryError::WrongValues {
                column: column.name.clone(),
                op: filter.op,
            });
        }
    })
}

/// `text` found in the column as plain characters, whatever its case.
fn found_in(column: &QueryColumn, op: FilterOp, text: &str, dialect: &dyn Dialect) -> Result<String, QueryError> {
    let name = dialect.quote_ident(checked_name(&column.name)?);
    let escaped = like_escaped(text);
    let pattern = match op {
        FilterOp::StartsWith => format!("{escaped}%"),
        FilterOp::EndsWith => format!("%{escaped}"),
        _ => format!("%{escaped}%"),
    };
    Ok(format!(
        "{} ESCAPE {}",
        dialect.like_ignoring_case(
            &dialect.as_text(&name, column.class),
            &text_literal(column, &pattern, dialect)?
        ),
        dialect.literal(Some(LIKE_ESCAPE.encode_utf8(&mut [0; 4])), TypeClass::Text)
    ))
}

/// `text` with every character a `LIKE` pattern reads specially marked as plain.
pub fn like_escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '%' | '_') || c == LIKE_ESCAPE {
            escaped.push(LIKE_ESCAPE);
        }
        escaped.push(c);
    }
    escaped
}

fn typed_literal(column: &QueryColumn, entered: &str, dialect: &dyn Dialect) -> Result<String, QueryError> {
    without_nul(column, entered)?;
    let Some(written) = value::typed(entered, column.class) else {
        return Err(QueryError::InvalidValue {
            column: column.name.clone(),
            class: column.class,
            value: entered.to_owned(),
        });
    };
    if column.ty.is_empty() && column.class == TypeClass::Other && is_number_as_typed(&written) {
        return Ok(written);
    }
    Ok(dialect.literal(Some(&written), column.class))
}

/// Whether `entered` is a number however many zeros end it, as in `10.00`. One that zeros lead, as in
/// `007`, is a code.
fn is_number_as_typed(entered: &str) -> bool {
    let digits = entered.strip_prefix('-').unwrap_or(entered);
    let is_code = digits.starts_with('0') && digits[1..].starts_with(|c: char| c.is_ascii_digit());
    is_plain_number(entered) && !is_code
}

fn text_literal(column: &QueryColumn, text: &str, dialect: &dyn Dialect) -> Result<String, QueryError> {
    without_nul(column, text)?;
    Ok(dialect.literal(Some(text), TypeClass::Text))
}

fn without_nul(column: &QueryColumn, value: &str) -> Result<(), QueryError> {
    if value.contains('\0') {
        return Err(QueryError::NulInValue {
            column: column.name.clone(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::AnsiDialect;

    #[test]
    fn the_characters_a_pattern_reads_specially_are_marked_plain() {
        assert_eq!(like_escaped("plain"), "plain");
        assert_eq!(like_escaped("50%"), "50!%");
        assert_eq!(like_escaped("a_b"), "a!_b");
        assert_eq!(like_escaped("wow!"), "wow!!");
        assert_eq!(like_escaped("!%_"), "!!!%!_");
        assert_eq!(like_escaped("back\\slash"), "back\\slash");
        assert_eq!(like_escaped("％＿"), "％＿");
        assert_eq!(like_escaped(""), "");
    }

    #[test]
    fn a_number_is_compared_as_one_with_a_column_of_no_known_type() {
        let literal = |entered: &str, ty: &str| {
            let column = QueryColumn::new("total", ty, TypeClass::Other);
            typed_literal(&column, entered, &AnsiDialect)
        };
        for (entered, sql) in [("10.00", "10.00"), ("-1.50", "-1.50"), ("0.5", "0.5"), ("0", "0")] {
            assert_eq!(literal(entered, ""), Ok(sql.to_owned()));
        }
        for (entered, sql) in [("007", "'007'"), ("1 OR 1", "'1 OR 1'"), ("", "''")] {
            assert_eq!(literal(entered, ""), Ok(sql.to_owned()));
        }
        assert_eq!(literal("10.00", "point"), Ok("'10.00'".to_owned()));
    }

    #[test]
    fn every_operator_has_a_label_and_says_what_it_compares_with() {
        let mut labels: Vec<&str> = FilterOp::ALL.iter().map(|op| op.label()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), FilterOp::ALL.len());
        assert_eq!(FilterOp::IsNull.operands(), Operands::None);
        assert_eq!(FilterOp::NotIn.operands(), Operands::Many);
        assert_eq!(FilterOp::Between.operands(), Operands::Range);
        assert_eq!(FilterOp::Contains.operands(), Operands::One);
    }
}
