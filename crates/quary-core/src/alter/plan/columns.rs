//! The steps that change columns and add new ones.

use super::super::{AlterError, ColumnEdit, NewColumn, Repeated, Retype, Step, Unsupported, Warning};
use super::names::mentions;
use super::{Column, Writer, after};

/// Everything about the columns that stay but their names, and the new columns. Comments are written later
/// where they do not need the whole column.
pub(super) fn change_columns(
    writer: &mut Writer<'_>,
    columns: &[Column<'_>],
    added: Vec<(usize, &NewColumn)>,
) -> Result<(), AlterError> {
    if writer.dialect.repeats_columns() {
        refuse_new_names(writer, columns, &added)?;
        repeat_columns(writer, columns)?;
        warn_of_types(writer, columns);
        return add_columns(writer, added);
    }
    let mut now: Vec<NewColumn> = columns.iter().map(Column::unchanged).collect();
    for (column, now) in columns.iter().zip(&mut now) {
        if let Some((at, true)) = column.nullable {
            now.nullable = true;
            writer.step(at, changed(now, ColumnEdit::Nullable))?;
        }
    }
    let mut retyped = Vec::new();
    let mut types = Vec::new();
    for (column, now) in columns.iter().zip(&mut now) {
        let Some((at, type_name, using)) = column.retyped else {
            continue;
        };
        if let Some((default_at, _)) = column.default
            && now.default.take().is_some()
        {
            writer.step(default_at, changed(now, ColumnEdit::Default))?;
        }
        let from = std::mem::replace(&mut now.type_name, type_name.to_owned());
        retyped.push(at);
        types.push(Retype {
            column: now.clone(),
            from,
            using: using.cloned(),
        });
    }
    writer.retype(&retyped, types)?;
    warn_of_types(writer, columns);
    add_columns(writer, added)?;
    for (column, now) in columns.iter().zip(&mut now) {
        if let Some((at, default)) = column.default
            && now.default.as_ref() != default
        {
            now.default = default.cloned();
            writer.step(at, changed(now, ColumnEdit::Default))?;
        }
    }
    for (column, now) in columns.iter().zip(&mut now) {
        if let Some((at, false)) = column.nullable {
            now.nullable = false;
            writer.step(at, changed(now, ColumnEdit::Nullable))?;
        }
    }
    Ok(())
}

/// Refuses a default that uses a new column, which does not exist yet when the default is written. The server
/// would refuse it too, but after the statements before it were saved.
fn refuse_new_names(
    writer: &Writer<'_>,
    columns: &[Column<'_>],
    added: &[(usize, &NewColumn)],
) -> Result<(), AlterError> {
    for column in columns {
        if let Some((at, Some(default))) = column.default
            && added
                .iter()
                .any(|(_, new)| mentions(default, &new.name, writer.dialect))
        {
            return Err(AlterError::Unsupported {
                change: Some(at),
                error: Unsupported {
                    what: "use a new column in the default of another one in the same commit: add the column first",
                },
            });
        }
    }
    Ok(())
}

/// Every change to the columns in one step, after asking for each column alone, which tells the one the
/// database cannot change.
fn repeat_columns(writer: &mut Writer<'_>, columns: &[Column<'_>]) -> Result<(), AlterError> {
    let mut changes = Vec::new();
    let mut costly = Vec::new();
    let mut repeated = Vec::new();
    for column in columns {
        let of_values = [column.retyped.map(|(at, _, _)| at), column.nullable.map(|(at, _)| at)];
        let of_words = [column.default.map(|(at, _)| at), column.comment.map(|(at, _)| at)];
        let all: Vec<usize> = of_values.into_iter().chain(of_words).flatten().collect();
        let Some(first) = all.first() else { continue };
        let one = Repeated {
            column: after(column),
            read: column.unchanged(),
            using: column.retyped.and_then(|(_, _, using)| using.cloned()),
        };
        writer.ask(*first, &Step::RepeatColumns(vec![one.clone()]))?;
        costly.extend(of_values.into_iter().flatten());
        changes.extend(all);
        repeated.push(one);
    }
    if repeated.is_empty() {
        return Ok(());
    }
    writer.write_at_cost_of(&changes, &costly, &Step::RepeatColumns(repeated))
}

fn warn_of_types(writer: &mut Writer<'_>, columns: &[Column<'_>]) {
    if writer.has_own_cautions {
        return;
    }
    let dialect = writer.dialect;
    for column in columns {
        let Some((at, _, _)) = column.retyped else {
            continue;
        };
        if !writer.is_done(at) {
            let warning = if column.written.is_some() {
                Warning::ConvertsOnly
            } else {
                Warning::Converts
            };
            writer.warn(at, warning);
        }
        let numbered = column.read.default.as_ref();
        if column.default.is_none() && numbered.is_some_and(|sql| mentions(sql, "nextval", dialect)) {
            writer.warn(at, Warning::KeepsSequence);
        }
        writer.edits.warn_of_readers(writer, at, &column.read.name);
    }
}

fn add_columns(writer: &mut Writer<'_>, mut added: Vec<(usize, &NewColumn)>) -> Result<(), AlterError> {
    added.sort_by_key(|(_, column)| column.generated.is_some());
    let has_rows = writer.edits.read.estimated_rows != Some(0);
    for (at, column) in added {
        writer.step(at, Step::AddColumn(column.clone()))?;
        if has_rows && needs_a_value(column) {
            let warning = if writer.dialect.fills_new_columns() {
                Warning::FillsWithEmpty
            } else {
                Warning::NeedsEmptyTable
            };
            writer.warn(at, warning);
        }
    }
    Ok(())
}

fn changed(column: &NewColumn, edit: ColumnEdit) -> Step {
    Step::ChangeColumn {
        column: column.clone(),
        edit,
    }
}

fn needs_a_value(column: &NewColumn) -> bool {
    let type_name = column.type_name.trim().to_ascii_lowercase();
    let given = column.default.is_some()
        || column.fill.is_some()
        || column.identity.is_some()
        || column.generated.is_some()
        || type_name.trim_end_matches(['2', '4', '8']).ends_with("serial");
    !column.nullable && !given
}
