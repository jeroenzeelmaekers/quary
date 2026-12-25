//! How MySQL and MariaDB change the structure of a table. A column is changed with `MODIFY COLUMN`, which
//! repeats all of it: `ALTER COLUMN … SET DEFAULT` makes MariaDB forget `ON UPDATE`.

mod cautions;
mod column;

use quary_core::alter::{
    Cost, IndexOn, IndexPart, Move, NewColumn, NewIndex, Place, Repeated, Step, TableDraft, Unsupported, Written,
    clause, enclosed,
};
use quary_core::dialect::{Dialect, single_quoted};
use quary_core::object::ObjectRef;

use crate::dialect::MySqlDialect;

pub(crate) use cautions::cautions;
pub(crate) use column::{definitions, holds_shapes, is_timestamp, with_reference_systems, without_counter};

/// The servers keep a comment in a character set of at most three bytes for each, and write `?` for the rest
/// without an error.
const LOST_IN_A_COMMENT: Unsupported = Unsupported {
    what: "keep an emoji, or another character of four bytes, in a comment",
};
/// A commit runs without that mode, so a backslash would escape where the user means a plain one.
const PLAIN_BACKSLASH: Unsupported = Unsupported {
    what: "change a table with a backslash in what is typed while the session has NO_BACKSLASH_ESCAPES: write it \
           without one, or take that mode away first",
};

/// The statement for `step`. Others go on reading the table while it runs, and wait only for its end.
pub(crate) fn alter(dialect: MySqlDialect, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
    if dialect.plain_backslashes && typed(step).iter().any(|sql| sql.contains('\\')) {
        return Err(PLAIN_BACKSLASH);
    }
    let on = dialect.qualified(table);
    let quoted = |name: &str| dialect.quote_ident(name);
    let altered = |action: String, cost: Cost| vec![written(format!("ALTER TABLE {on} {action}"), cost)];
    let added = |cost: Cost| -> Result<Vec<Written>, Unsupported> {
        let clause = clause(&dialect, step).ok_or_else(|| step.unsupported())?;
        Ok(altered(format!("ADD {clause}"), cost))
    };
    Ok(match step {
        Step::CreateTable(draft) => vec![written(create_table(dialect, draft)?, Cost::Brief)],
        Step::RenameTable(name) => {
            let renamed = ObjectRef::new(table.schema.as_deref(), name);
            altered(format!("RENAME TO {}", dialect.qualified(&renamed)), Cost::Brief)
        }
        Step::TableComment(comment) => {
            let comment = plain_string(comment.as_deref().unwrap_or_default())?;
            altered(format!("COMMENT = {comment}"), Cost::Brief)
        }
        Step::AddColumn(column) => add_column(dialect, &on, column)?,
        Step::DropColumn(name) => altered(format!("DROP COLUMN {}", quoted(name)), Cost::Rewrites),
        Step::RenameColumn { from, to } => {
            altered(format!("RENAME COLUMN {} TO {}", quoted(from), quoted(to)), Cost::Brief)
        }
        Step::ChangeTypes(_) | Step::ChangeColumn { .. } => return Err(step.unsupported()),
        Step::RepeatColumns(columns) if columns.iter().any(|new| new.using.is_some()) => {
            return Err(step.unsupported());
        }
        Step::RepeatColumns(columns) => {
            let changed: Result<Vec<String>, Unsupported> =
                columns.iter().map(|new| modify(dialect, &new.column)).collect();
            let writes_rows =
                |new: &Repeated| new.column.type_name != new.read.type_name || new.column.nullable != new.read.nullable;
            let cost = if columns.iter().any(writes_rows) {
                Cost::Rewrites
            } else {
                Cost::Brief
            };
            altered(changed?.join(", "), cost)
        }
        Step::MoveColumns(moves) => {
            let moved: Result<Vec<String>, Unsupported> = moves.iter().map(|to| moved(dialect, to)).collect();
            altered(moved?.join(", "), Cost::Rewrites)
        }
        Step::AddForeignKey(foreign) if foreign.referenced_columns.is_empty() => {
            return Err(Unsupported {
                what: "add a foreign key that does not name the columns it refers to",
            });
        }
        Step::AddPrimaryKey(_) | Step::AddForeignKey(_) | Step::AddCheck(_) => added(Cost::Rewrites)?,
        Step::AddUnique(_) => added(Cost::BuildsIndex)?,
        Step::DropPrimaryKey(_) => altered("DROP PRIMARY KEY".to_owned(), Cost::Rewrites),
        Step::DropUnique(name) | Step::DropIndex(name) => altered(format!("DROP INDEX {}", quoted(name)), Cost::Brief),
        Step::DropForeignKey(name) => altered(format!("DROP FOREIGN KEY {}", quoted(name)), Cost::Brief),
        Step::DropCheck(name) if dialect.is_mariadb => {
            altered(format!("DROP CONSTRAINT {}", quoted(name)), Cost::Brief)
        }
        Step::DropCheck(name) => altered(format!("DROP CHECK {}", quoted(name)), Cost::Brief),
        Step::AddIndex(index) => {
            let is_expression = |part: &IndexPart| matches!(part.on, IndexOn::Expression(_));
            if dialect.is_mariadb && index.parts.iter().any(is_expression) {
                return Err(Unsupported {
                    what: "index an expression: add a computed column and index that",
                });
            }
            let index = index_clause(dialect, index).ok_or_else(|| step.unsupported())?;
            altered(format!("ADD {index}"), Cost::BuildsIndex)
        }
    })
}

/// The SQL in `step` that the user typed, rather than what the server wrote.
fn typed(step: &Step) -> Vec<&str> {
    fn of_new(column: &NewColumn) -> impl Iterator<Item = &str> {
        let expressions = [&column.default, &column.fill];
        let generated = column.generated.as_ref().map(|generated| generated.expression.as_str());
        let expressions = expressions.into_iter().flatten().map(String::as_str);
        std::iter::once(column.type_name.as_str())
            .chain(expressions)
            .chain(generated)
    }
    match step {
        Step::CreateTable(draft) => {
            let checks = draft.checks.iter().map(|check| check.expression.as_str());
            draft.columns.iter().flat_map(of_new).chain(checks).collect()
        }
        Step::AddColumn(column) => of_new(column).collect(),
        Step::RepeatColumns(columns) => {
            let mut typed = Vec::new();
            for Repeated { column, read, .. } in columns {
                typed.extend(Some(column.type_name.as_str()).filter(|_| column.type_name != read.type_name));
                typed.extend(column.default.as_deref().filter(|_| column.default != read.default));
            }
            typed
        }
        Step::AddCheck(check) => vec![check.expression.as_str()],
        Step::AddIndex(index) => {
            let parts = index.parts.iter().filter_map(|part| match &part.on {
                IndexOn::Expression(sql) => Some(sql.as_str()),
                IndexOn::Column(_) => None,
            });
            parts.collect()
        }
        _ => Vec::new(),
    }
}

fn written(sql: String, cost: Cost) -> Written {
    Written {
        blocks_reads: false,
        ..Written::new(sql, cost)
    }
}

fn modify(dialect: MySqlDialect, column: &NewColumn) -> Result<String, Unsupported> {
    let definition = column::repeated(dialect, column)?;
    Ok(format!(
        "MODIFY COLUMN {} {definition}",
        dialect.quote_ident(&column.name)
    ))
}

fn moved(dialect: MySqlDialect, moved: &Move) -> Result<String, Unsupported> {
    let place = match &moved.to {
        Place::First => "FIRST".to_owned(),
        Place::After(name) => format!("AFTER {}", dialect.quote_ident(name)),
    };
    Ok(format!("{} {place}", modify(dialect, &moved.column)?))
}

/// The rows that exist get the first default, which then makes way for the column's own.
fn add_column(dialect: MySqlDialect, on: &str, column: &NewColumn) -> Result<Vec<Written>, Unsupported> {
    let name = dialect.quote_ident(&column.name);
    let filled = NewColumn {
        default: column.fill.clone().or_else(|| column.default.clone()),
        ..column.clone()
    };
    let is_stored = column.generated.as_ref().is_some_and(|generated| generated.stored);
    let cost = if is_stored || column.identity.is_some() {
        Cost::Rewrites
    } else {
        Cost::Brief
    };
    let mut statements = vec![written(
        format!(
            "ALTER TABLE {on} ADD COLUMN {name} {}",
            column::fresh(dialect, &filled)?
        ),
        cost,
    )];
    if column.fill.is_some() {
        statements.push(written(
            format!(
                "ALTER TABLE {on} MODIFY COLUMN {name} {}",
                column::fresh(dialect, column)?
            ),
            Cost::Brief,
        ));
    }
    Ok(statements)
}

fn create_table(dialect: MySqlDialect, draft: &TableDraft) -> Result<String, Unsupported> {
    let columns = draft.columns.iter().map(|column| -> Result<String, Unsupported> {
        let definition = column::fresh(dialect, column)?;
        Ok(format!("{} {definition}", dialect.quote_ident(&column.name)))
    });
    let mut clauses = columns.collect::<Result<Vec<String>, Unsupported>>()?;
    let primary = draft.primary_key.iter().cloned().map(Step::AddPrimaryKey);
    let unique = draft.unique_keys.iter().cloned().map(Step::AddUnique);
    let checks = draft.checks.iter().cloned().map(Step::AddCheck);
    let foreign = draft.foreign_keys.iter().cloned().map(Step::AddForeignKey);
    for step in primary.chain(unique).chain(checks).chain(foreign) {
        clauses.push(clause(&dialect, &step).ok_or_else(|| step.unsupported())?);
    }
    let comment = match &draft.comment {
        Some(text) => format!(" COMMENT = {}", plain_string(text)?),
        None => String::new(),
    };
    Ok(format!(
        "CREATE TABLE {} (\n  {}\n){}",
        dialect.qualified(&draft.table),
        clauses.join(",\n  "),
        comment
    ))
}

/// `None` for an index neither server can make: one with a condition or of another kind.
fn index_clause(dialect: MySqlDialect, index: &NewIndex) -> Option<String> {
    let method = index.method.as_deref().unwrap_or_default().to_ascii_lowercase();
    let (kind, using) = match method.as_str() {
        "" => ("INDEX", ""),
        "btree" => ("INDEX", " USING BTREE"),
        "hash" => ("INDEX", " USING HASH"),
        "fulltext" => ("FULLTEXT INDEX", ""),
        "spatial" | "rtree" => ("SPATIAL INDEX", ""),
        _ => return None,
    };
    if index.predicate.is_some() || (index.unique && kind != "INDEX") {
        return None;
    }
    let unique = if index.unique { "UNIQUE " } else { "" };
    let name = index
        .name
        .as_ref()
        .map(|name| format!(" {}", dialect.quote_ident(name)));
    let parts = index.parts.iter().map(|part| {
        let on = match &part.on {
            IndexOn::Column(name) => dialect.quote_ident(name),
            IndexOn::Expression(sql) => enclosed(sql),
        };
        if part.descending { format!("{on} DESC") } else { on }
    });
    let parts: Vec<String> = parts.collect();
    Some(format!(
        "{unique}{kind}{} ({}){using}",
        name.unwrap_or_default(),
        parts.join(", ")
    ))
}

/// A string where the servers take nothing but one, not even with its character set. It is right under the
/// `sql_mode` that [`structure_settings`](Dialect::structure_settings) sets, where a backslash escapes.
fn plain_string(text: &str) -> Result<String, Unsupported> {
    if text.chars().any(|c| c > '\u{FFFF}') {
        return Err(LOST_IN_A_COMMENT);
    }
    Ok(single_quoted(&text.replace('\\', "\\\\")))
}

#[cfg(test)]
mod tests;
