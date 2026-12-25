//! The changes `ALTER TABLE` cannot make, by the steps that SQLite's documentation gives for them: a
//! new table, the rows copied, the old one dropped, and the new one under its name.
//!
//! The new table is the text of the old one with only the changed places written again, so that what
//! is not touched stays as it was, comments included. Its indexes and triggers are created again from
//! their own text. Whatever cannot be read for certain stops the change.
//!
//! Views and triggers elsewhere are left alone, and SQLite is made to read them all again, as
//! [`proof`] says. What it does not see is a name in double quotes in a view, which becomes a text, and
//! [`fits`] looks for that, and for a trigger that names a dropped column, to say so in clear words.

pub use proof::writes;

mod edit;
mod order;
mod parse;
mod proof;

use quary_core::alter::{
    Alter, AlterError, Caution, NewColumn, Proof, Rebuild, Setting, Step, TableEdits, Unsupported, Warning,
};
use quary_core::dialect::Dialect;
use quary_core::object::ObjectRef;
use quary_core::schema::{DependentKind, TableSource};
use quary_core::split::TokenKind;

use crate::alter::can_add;
use crate::ddl::{Text, unquoted};
use crate::dialect::SqliteDialect;
use crate::value::text_literal;

use edit::NewTable;

/// The names SQLite knows a row's number by, each unless a column has it.
const ROW_IDS: [&str; 3] = ["_rowid_", "rowid", "oid"];

/// The statements that make the table again when a change needs that, with their checks. `ALTER TABLE` can
/// break the triggers of others too, so for a column that is only added or dropped there are checks alone.
pub fn rebuild(edits: &TableEdits) -> Result<Option<Rebuild>, AlterError> {
    let Some(source) = &edits.read().source else {
        return Ok(None);
    };
    let dropped = dropped(edits);
    fits(source, &dropped)?;
    let mut careful = proof::untried(source);
    careful.extend(moved_places(edits, source, &dropped)?);
    if !edits.changes().iter().any(|change| needs_it(edits, &dropped, change)) {
        return Ok(proof::proofs_of_columns(edits, source).map(|checks| Rebuild {
            checks,
            cautions: careful,
            ..Rebuild::default()
        }));
    }
    for (at, change) in edits.changes().iter().enumerate() {
        if let Alter::AddColumn(column) = change
            && (column.identity.is_some() || column.comment.is_some())
        {
            return Err(AlterError::Unsupported {
                change: Some(at),
                error: Step::AddColumn(column.clone()).unsupported(),
            });
        }
    }
    let copy = ObjectRef::new(
        edits.table().schema.as_deref(),
        &format!("quary_new_{}", edits.table().name),
    );
    let new = edit::new_table(edits, source, &dropped, &SqliteDialect.qualified(&copy))?;
    let done = |change: &Alter| {
        !matches!(
            change,
            Alter::RenameTable(_)
                | Alter::RenameColumn { .. }
                | Alter::AddIndex(_)
                | Alter::TableComment(_)
                | Alter::SetComment { .. }
        )
    };
    let changes = || edits.changes().iter().enumerate();
    let mut cautions = vec![Caution {
        change: None,
        warning: Warning::Rebuilds,
    }];
    cautions.extend(changes().filter_map(|(at, change)| match change {
        Alter::SetType {
            column, using: None, ..
        } if !dropped.contains(&column.as_str()) => Some(Caution {
            change: Some(at),
            warning: Warning::StoresAgain,
        }),
        _ => None,
    }));
    cautions.extend(careful);
    let mut rebuild = Rebuild {
        settings: ["PRAGMA foreign_keys", "PRAGMA legacy_alter_table"]
            .map(|name| Setting::named(name, "0"))
            .to_vec(),
        done: changes().filter(|(_, change)| done(change)).map(|(at, _)| at).collect(),
        cautions,
        ..Rebuild::default()
    };
    write(edits, source, new, &copy, &mut rebuild)?;
    Ok(Some(rebuild))
}

fn dropped(edits: &TableEdits) -> Vec<&str> {
    let changes = edits.changes().iter();
    changes
        .filter_map(|change| match change {
            Alter::DropColumn(name) => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

/// Whether `ALTER TABLE` has no way to make `change`.
fn needs_it(edits: &TableEdits, dropped: &[&str], change: &Alter) -> bool {
    let read = edits.read();
    match change {
        Alter::SetType { column, .. } | Alter::SetDefault { column, .. } | Alter::SetNullable { column, .. } => {
            !dropped.contains(&column.as_str())
        }
        Alter::AddPrimaryKey(_)
        | Alter::DropPrimaryKey
        | Alter::AddUnique(_)
        | Alter::DropUnique(_)
        | Alter::AddForeignKey(_)
        | Alter::DropForeignKey(_)
        | Alter::AddCheck(_)
        | Alter::DropCheck(_) => true,
        Alter::OrderColumns(_) => is_reordered(edits, dropped),
        Alter::AddColumn(column) => !can_add(column) && column.identity.is_none() && column.comment.is_none(),
        Alter::DropColumn(name) => {
            let keys = read.primary_key.iter().chain(&read.unique_keys).map(|key| &key.columns);
            let mut keyed = keys.chain(read.foreign_keys.iter().map(|key| &key.columns));
            keyed.any(|columns| columns.contains(name))
        }
        Alter::RenameTable(_)
        | Alter::RenameColumn { .. }
        | Alter::TableComment(_)
        | Alter::SetComment { .. }
        | Alter::AddIndex(_)
        | Alter::DropIndex(_) => false,
    }
}

/// Whether the columns that stay change places.
fn is_reordered(edits: &TableEdits, dropped: &[&str]) -> bool {
    let read = edits.read().columns.iter().map(|column| column.name.as_str());
    let stays = |name: &&str| !dropped.contains(name);
    edits
        .order()
        .is_ok_and(|order| !order.into_iter().filter(stays).eq(read.filter(stays)))
}

/// What to know when a column stands where another one stood: after another order, and after a drop and a
/// new column in one commit, which leave as many columns as there were.
fn moved_places(edits: &TableEdits, source: &TableSource, dropped: &[&str]) -> Result<Option<Caution>, AlterError> {
    let is_new = |change: &Alter| !dropped.is_empty() && matches!(change, Alter::AddColumn(_));
    let is_order = |change: &Alter| matches!(change, Alter::OrderColumns(_)) && is_reordered(edits, dropped);
    let change = edits
        .changes()
        .iter()
        .position(|change| is_new(change) || is_order(change));
    if change.is_none() {
        return Ok(None);
    }
    let readers = by_place(source, &edits.table().name)?;
    Ok((!readers.is_empty()).then_some(Caution {
        change,
        warning: Warning::ReadsByPlace(readers),
    }))
}

/// The views and triggers that take the columns by their place. A trigger that writes values by it is
/// refused, since they would end up in the wrong columns from then on and nothing would tell.
fn by_place(source: &TableSource, table: &str) -> Result<Vec<String>, AlterError> {
    let of_kind = |kind: DependentKind| source.dependents.iter().filter(move |dependent| dependent.kind == kind);
    let views = of_kind(DependentKind::View).filter(|view| has_star(&view.sql));
    let moving: Vec<&str> = std::iter::once(table)
        .chain(views.map(|view| view.name.as_str()))
        .collect();
    if let Some(trigger) = of_kind(DependentKind::Trigger).find(|trigger| writes_by_place(&trigger.sql, &moving)) {
        return Err(AlterError::StillUsed {
            what: "the order of the columns".to_owned(),
            by: format!("the trigger \"{}\"", trigger.name),
        });
    }
    let readers = of_kind(DependentKind::View).chain(of_kind(DependentKind::Trigger));
    Ok(readers
        .filter(|dependent| has_star(&dependent.sql))
        .map(|dependent| {
            let kind = match dependent.kind {
                DependentKind::View => "view",
                _ => "trigger",
            };
            format!("the {kind} \"{}\"", dependent.name)
        })
        .collect())
}

/// Whether an `INSERT` in `sql` goes to one of `tables` without a list of columns, or copies one of them
/// with a `*`.
fn writes_by_place(sql: &str, tables: &[&str]) -> bool {
    let text = Text::of(sql);
    let is_one = |at: usize| {
        let name = text.name(at);
        tables.iter().any(|table| table.eq_ignore_ascii_case(&name))
    };
    let mut into = (0..text.tokens.len()).filter(|&at| text.word(at) == "INTO");
    into.any(|into| {
        let is_qualified = text.is_symbol(into + 2, ".");
        let table = if is_qualified { into + 3 } else { into + 1 };
        let is_renamed = text.word(table + 1) == "AS";
        let next = if is_renamed { table + 3 } else { table + 1 };
        let gives_values = !text.is_symbol(next, "(") && text.word(next) != "DEFAULT";
        (is_one(table) && gives_values) || copies(&text, next, &is_one)
    })
}

/// Whether the statement that goes on at `start` has a `*` of its own, not one inside parentheses, and
/// reads a table that `is_one`. What stands behind `EXISTS` or `IN` gives it no values.
fn copies(text: &Text<'_>, start: usize, is_one: &dyn Fn(usize) -> bool) -> bool {
    let mut at = start;
    let mut inside_until = start;
    let (mut has_star, mut reads) = (false, false);
    while at < text.tokens.len() && !text.is_symbol(at, ";") {
        if text.is_symbol(at, "(") {
            if at > start && matches!(text.word(at - 1).as_str(), "EXISTS" | "IN") {
                at = text.close(at);
            } else {
                inside_until = inside_until.max(text.close(at));
            }
        }
        has_star |= at >= inside_until && is_star(text, at);
        reads |= is_one(at);
        at += 1;
    }
    has_star && reads
}

fn has_star(sql: &str) -> bool {
    let text = Text::of(sql);
    (0..text.tokens.len()).any(|at| is_star(&text, at))
}

/// Whether the token is a `*` that stands for columns, rather than for a product or in `count(*)`.
fn is_star(text: &Text<'_>, at: usize) -> bool {
    let Some(before) = at.checked_sub(1).filter(|_| text.is_symbol(at, "*")) else {
        return false;
    };
    matches!(text.word(before).as_str(), "SELECT" | "DISTINCT" | "ALL")
        || text.is_symbol(before, ",")
        || text.is_symbol(before, ".")
}

/// Refuses to drop a column that a trigger or a view may use where SQLite would not see it. A trigger
/// that only names a column of another table that is called the same is refused too.
fn fits(source: &TableSource, dropped: &[&str]) -> Result<(), AlterError> {
    for column in dropped {
        let user = source.dependents.iter().find(|dependent| match dependent.kind {
            DependentKind::Index => false,
            DependentKind::Trigger => mentions(&dependent.sql, column),
            DependentKind::View => mentions_in_double_quotes(&dependent.sql, column),
        });
        if let Some(user) = user {
            return Err(AlterError::StillUsed {
                what: format!("the column \"{column}\""),
                by: match user.kind {
                    DependentKind::View => format!("the view \"{}\"", user.name),
                    _ => format!("the trigger \"{}\"", user.name),
                },
            });
        }
    }
    Ok(())
}

/// Whether the name stands in `sql`, with any quotes and in any case.
pub fn mentions(sql: &str, name: &str) -> bool {
    let text = Text::of(sql);
    text.tokens.iter().enumerate().any(|(at, token)| {
        matches!(token.kind, TokenKind::Word | TokenKind::QuotedIdentifier) && text.name(at).eq_ignore_ascii_case(name)
    })
}

fn mentions_in_double_quotes(sql: &str, name: &str) -> bool {
    let text = Text::of(sql);
    (0..text.tokens.len())
        .map(|at| text.text(at))
        .any(|token| token.starts_with('"') && unquoted(token).eq_ignore_ascii_case(name))
}

/// The statements and checks that put `new` in the place of the table.
fn write(
    edits: &TableEdits,
    source: &TableSource,
    new: NewTable,
    copy: &ObjectRef,
    rebuild: &mut Rebuild,
) -> Result<(), AlterError> {
    let table = edits.table();
    let schema = table.schema.as_deref();
    let (from, to) = (SqliteDialect.qualified(table), SqliteDialect.qualified(copy));
    let statements = &mut rebuild.statements;
    let insert = insert(edits, &new, &from, &to)?;
    statements.push(new.create);
    statements.push(insert);
    rebuild.checks.push(Proof {
        after: Some(statements.len()),
        sql: format!(
            "SELECT 'Not every row could be copied' WHERE (SELECT count(*) FROM {from}) <> (SELECT count(*) FROM {to})"
        ),
        rows_tell: true,
        refused: None,
    });
    if new.keeps_sequence {
        let sequence = SqliteDialect.qualified(&ObjectRef::new(schema, "sqlite_sequence"));
        let (old, new) = (text_literal(&table.name), text_literal(&copy.name));
        statements.push(format!("DELETE FROM {sequence} WHERE name = {new}"));
        statements.push(format!(
            "INSERT INTO {sequence} (name, seq) SELECT {new}, seq FROM {sequence} WHERE name = {old}"
        ));
    }
    statements.push(format!("DROP TABLE {from}"));
    statements.push("PRAGMA legacy_alter_table = 1".to_owned());
    statements.push(format!(
        "ALTER TABLE {to} RENAME TO {}",
        SqliteDialect.quote_ident(&table.name)
    ));
    statements.push("PRAGMA legacy_alter_table = 0".to_owned());
    let own = source.dependents.iter().filter(|dependent| dependent.own);
    for dependent in own {
        let is_dropped = dependent.kind == DependentKind::Index
            && edits.changes().contains(&Alter::DropIndex(dependent.name.clone()));
        if dependent.temporary {
            return Err(AlterError::StillUsed {
                what: "the table".to_owned(),
                by: format!("the temporary trigger \"{}\"", dependent.name),
            });
        }
        if !is_dropped {
            statements.push(in_schema(&dependent.sql, &dependent.name, schema)?);
        }
    }
    let columns: Vec<String> = new.values.into_iter().map(|(column, _)| column).collect();
    let proofs = proof::proofs(edits, source, &columns, &new.foreign_keys, statements.len());
    rebuild.checks.extend(proofs);
    rebuild.names = vec![
        (copy.name.clone(), table.name.clone()),
        (proof::probe(table), table.name.clone()),
    ];
    Ok(())
}

/// Copies the rows under the numbers they have. `OR ABORT` takes the place of the table's own
/// `ON CONFLICT` clauses, which could leave rows out.
fn insert(edits: &TableEdits, new: &NewTable, from: &str, to: &str) -> Result<String, AlterError> {
    let mut columns = Vec::new();
    let mut values = Vec::new();
    if !new.without_row_id {
        let is_taken = |name: &str| {
            let read = edits.read().columns.iter().map(|column| &column.name);
            read.chain(&new.added).any(|column| column.eq_ignore_ascii_case(name))
        };
        match ROW_IDS.into_iter().find(|name| !is_taken(name)) {
            Some(name) => {
                columns.push(name.to_owned());
                values.push(name.to_owned());
            }
            None if !new.numbers_rows => {
                return Err(AlterError::Unsupported {
                    change: None,
                    error: Unsupported {
                        what: "change this in a table whose columns take every name of the row's number",
                    },
                });
            }
            None => {}
        }
    }
    for (column, value) in &new.values {
        columns.push(SqliteDialect.quote_ident(column));
        values.push(value.clone());
    }
    Ok(format!(
        "INSERT OR ABORT INTO {to} ({}) SELECT {} FROM {from}",
        columns.join(", "),
        values.join(", ")
    ))
}

/// The text of an index or a trigger with its schema, which SQLite keeps without one.
fn in_schema(sql: &str, name: &str, schema: Option<&str>) -> Result<String, AlterError> {
    let Some(schema) = schema else {
        return Ok(sql.to_owned());
    };
    let text = Text::of(sql);
    let kind = (0..text.tokens.len().min(4)).find(|&at| matches!(text.word(at).as_str(), "INDEX" | "TRIGGER"));
    let at = kind
        .map(|kind| kind + 1)
        .filter(|&at| text.name(at) == name && !text.is_symbol(at + 1, "."));
    let start = at.and_then(|at| text.tokens.get(at)).map(|token| token.range.start);
    match start {
        Some(start) => Ok(format!(
            "{}{}.{}",
            &sql[..start],
            SqliteDialect.quote_ident(schema),
            &sql[start..]
        )),
        None => Err(AlterError::NotUnderstood {
            near: format!("\"{name}\""),
        }),
    }
}

/// The value the rows that exist get in a new column.
fn first_value(column: &NewColumn) -> String {
    match column.fill.as_ref().or(column.default.as_ref()) {
        Some(sql) => format!("({})", sql.trim()),
        None => "NULL".to_owned(),
    }
}

#[cfg(test)]
mod tests;
