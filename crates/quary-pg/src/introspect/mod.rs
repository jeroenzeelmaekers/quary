//! The schema model read from `pg_catalog`. Every query takes its names as parameters, and every
//! name comes back as the catalog stores it.

mod decode;
mod definition;
mod queries;
mod source;

use postgres::types::FromSql;
use postgres::{Client, Row};

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{
    Check, ColumnInfo, ForeignKey, Index, Key, SchemaInfo, SchemaObject, TableStructure, Trigger,
};

use crate::dialect::PgDialect;
use crate::session::describe;

pub use definition::{EDITABLE, editable, named};
pub use source::{PORTABLE, create_statement};

const UNDEFINED_TABLE: &str = "42P01";
const UNDEFINED_OBJECT: &str = "42704";

pub fn schemas(client: &mut Client) -> Result<Vec<SchemaInfo>, DbError> {
    client
        .query(queries::SCHEMAS, &[])
        .map_err(describe)?
        .iter()
        .map(|row| {
            Ok(SchemaInfo {
                name: get(row, 0)?,
                owner: get(row, 1)?,
                comment: get(row, 2)?,
                search_order: get::<Option<i32>>(row, 3)?.and_then(|at| u32::try_from(at).ok()),
            })
        })
        .collect()
}

pub fn schema_objects(client: &mut Client, schema: &str) -> Result<Vec<SchemaObject>, DbError> {
    let mut objects = Vec::new();
    for row in client.query(queries::SCHEMA_OBJECTS, &[&schema]).map_err(describe)? {
        let code: String = get(&row, 1)?;
        let Some(kind) = decode::object_kind(&code) else {
            continue;
        };
        objects.push(SchemaObject {
            object: ObjectRef::new(Some(schema), &get::<String>(&row, 0)?),
            kind,
            arguments: get(&row, 2)?,
            estimated_rows: decode::count(get(&row, 3)?),
            comment: get(&row, 4)?,
            returns: get(&row, 5)?,
        });
    }
    Ok(objects)
}

/// The row of [`queries::TABLE`] for `table`.
fn find_table(client: &mut Client, table: &ObjectRef) -> Result<Row, DbError> {
    let schema = table.schema.as_deref().unwrap_or("public");
    client
        .query_opt(queries::TABLE, &[&schema, &table.name])
        .map_err(describe)?
        .ok_or_else(|| DbError {
            sqlstate: Some(UNDEFINED_TABLE.to_owned()),
            ..DbError::new(format!(
                "no table, view or materialized view {}",
                PgDialect.qualified(table)
            ))
        })
}

pub fn table_structure(client: &mut Client, table: &ObjectRef) -> Result<TableStructure, DbError> {
    let found = &find_table(client, table)?;
    let oid: u32 = get(found, 0)?;
    let mut structure = TableStructure {
        kind: decode::object_kind(&format!("r{}", get::<String>(found, 1)?)),
        estimated_rows: decode::count(get(found, 2)?),
        size_bytes: decode::count(get(found, 3)?),
        comment: get(found, 4)?,
        ..TableStructure::default()
    };
    structure.columns = columns(client, oid)?;
    constraints(client, oid, &mut structure)?;
    structure.indexes = indexes(client, oid)?;
    structure.triggers = triggers(client, oid)?;
    for part in client.query(queries::PARTS, &[&oid]).map_err(describe)? {
        structure.parts.push(ObjectRef::new(
            Some(&get::<String>(&part, 0)?),
            &get::<String>(&part, 1)?,
        ));
        structure.has_foreign_parts |= get::<String>(&part, 2)? == "f";
    }
    structure.has_inheriting_tables = !structure.parts.is_empty() && get::<String>(found, 1)? != "p";
    for parent in client.query(queries::PARTITION_OF, &[&oid]).map_err(describe)? {
        structure.partition_of.push(ObjectRef::new(
            Some(&get::<String>(&parent, 0)?),
            &get::<String>(&parent, 1)?,
        ));
    }
    Ok(structure)
}

/// The `CREATE` statement of a view, materialized view, function or procedure. A view is written as
/// the kind of view it is now: it can have been replaced since it was listed.
pub fn definition(client: &mut Client, object: &SchemaObject) -> Result<String, DbError> {
    let schema = object.object.schema.as_deref().unwrap_or("public");
    let name = &object.object.name;
    let text: Option<String> = if matches!(object.kind, ObjectKind::View | ObjectKind::MaterializedView) {
        let row = client
            .query_opt(queries::VIEW_DEFINITION, &[&schema, name])
            .map_err(describe)?;
        match row {
            Some(row) => {
                let kind = if get::<String>(&row, 0)? == "m" {
                    ObjectKind::MaterializedView
                } else {
                    ObjectKind::View
                };
                let qualified = PgDialect.qualified(&object.object);
                Some(view_statement(kind, &qualified, &[], &get::<String>(&row, 1)?))
            }
            None => None,
        }
    } else if object.kind.is_routine() {
        let arguments = object.arguments.as_deref().unwrap_or_default();
        let row = client
            .query_opt(queries::ROUTINE_DEFINITION, &[&schema, name, &arguments])
            .map_err(describe)?;
        row.as_ref().map(|r| get(r, 0)).transpose()?.flatten()
    } else {
        return Err(DbError::new(format!(
            "{} has no definition to show",
            PgDialect.qualified(&object.object)
        )));
    };
    text.ok_or_else(|| DbError {
        sqlstate: Some(UNDEFINED_OBJECT.to_owned()),
        ..DbError::new(format!("{} no longer exists", PgDialect.qualified(&object.object)))
    })
}

fn view_statement(kind: ObjectKind, qualified: &str, options: &[String], body: &str) -> String {
    let what = if kind == ObjectKind::MaterializedView {
        "MATERIALIZED VIEW"
    } else {
        "VIEW"
    };
    let options = if options.is_empty() {
        String::new()
    } else {
        format!(" WITH ({})", options.join(", "))
    };
    let body = body.trim().trim_end_matches(';').trim_end();
    format!("CREATE {what} {qualified}{options} AS\n{body};")
}

fn columns(client: &mut Client, oid: u32) -> Result<Vec<ColumnInfo>, DbError> {
    client
        .query(queries::COLUMNS, &[&oid])
        .map_err(describe)?
        .iter()
        .map(|row| {
            let expression: Option<String> = get(row, 3)?;
            let generated = decode::generated(&get::<String>(row, 5)?, expression.as_deref());
            let identity = decode::identity(&get::<String>(row, 4)?);
            let not_null: bool = get(row, 2)?;
            let type_class = decode::column_class(get(row, 7)?, &get::<String>(row, 8)?);
            Ok(ColumnInfo {
                name: get(row, 0)?,
                type_name: get(row, 1)?,
                type_class,
                base_type: get(row, 11)?,
                has_equality: decode::has_equality(type_class, get(row, 12)?),
                orderable: decode::orderable(type_class, get(row, 10)?),
                ties_differ: get(row, 13)?,
                nullable: !not_null,
                default: expression.filter(|_| generated.is_none() && identity.is_none()),
                identity,
                generated,
                comment: get(row, 6)?,
                enum_values: get(row, 9)?,
            })
        })
        .collect()
}

fn constraints(client: &mut Client, oid: u32, structure: &mut TableStructure) -> Result<(), DbError> {
    for row in client.query(queries::CONSTRAINTS, &[&oid]).map_err(describe)? {
        let name: String = get(&row, 0)?;
        let columns: Vec<String> = get(&row, 6)?;
        match get::<String>(&row, 1)?.as_str() {
            "p" => structure.primary_key = Some(Key { name, columns }),
            "u" => structure.unique_keys.push(Key { name, columns }),
            "c" => structure.checks.push(Check {
                name,
                definition: get(&row, 12)?,
            }),
            "f" => {
                let key = ForeignKey {
                    name,
                    table: ObjectRef::new(Some(&get::<String>(&row, 4)?), &get::<String>(&row, 5)?),
                    columns,
                    referenced_table: ObjectRef::new(
                        get::<Option<String>>(&row, 7)?.as_deref(),
                        &get::<Option<String>>(&row, 8)?.unwrap_or_default(),
                    ),
                    referenced_columns: get(&row, 9)?,
                    on_update: decode::referential_action(&get::<String>(&row, 10)?),
                    on_delete: decode::referential_action(&get::<String>(&row, 11)?),
                };
                let outgoing: bool = get(&row, 2)?;
                let incoming: bool = get(&row, 3)?;
                if incoming {
                    structure.referenced_by.push(key.clone());
                }
                if outgoing {
                    structure.foreign_keys.push(key);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn indexes(client: &mut Client, oid: u32) -> Result<Vec<Index>, DbError> {
    client
        .query(queries::INDEXES, &[&oid])
        .map_err(describe)?
        .iter()
        .map(|row| {
            Ok(Index {
                name: get(row, 0)?,
                unique: get(row, 1)?,
                primary: get(row, 2)?,
                method: get(row, 3)?,
                columns: get(row, 4)?,
                predicate: get(row, 5)?,
                definition: get(row, 6)?,
                valid: get(row, 7)?,
            })
        })
        .collect()
}

fn triggers(client: &mut Client, oid: u32) -> Result<Vec<Trigger>, DbError> {
    client
        .query(queries::TRIGGERS, &[&oid])
        .map_err(describe)?
        .iter()
        .map(|row| {
            let (timing, events, for_each_row) = decode::trigger_type(get(row, 1)?);
            Ok(Trigger {
                name: get(row, 0)?,
                timing,
                events,
                for_each_row,
                enabled: decode::trigger_enabled(&get::<String>(row, 2)?),
                function: ObjectRef::new(Some(&get::<String>(row, 3)?), &get::<String>(row, 4)?),
                definition: get(row, 5)?,
            })
        })
        .collect()
}

fn get<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, DbError> {
    row.try_get(index).map_err(describe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_definition_becomes_its_create_statement() {
        assert_eq!(
            view_statement(ObjectKind::View, "public.v", &[], " SELECT 1 AS one;"),
            "CREATE VIEW public.v AS\nSELECT 1 AS one;"
        );
        assert_eq!(
            view_statement(ObjectKind::MaterializedView, "\"Odd\".m", &[], "SELECT 2\n"),
            "CREATE MATERIALIZED VIEW \"Odd\".m AS\nSELECT 2;"
        );
        let options = ["security_invoker='true'".to_owned(), "check_option='local'".to_owned()];
        assert_eq!(
            view_statement(ObjectKind::View, "v", &options, "SELECT 3;"),
            "CREATE VIEW v WITH (security_invoker='true', check_option='local') AS\nSELECT 3;"
        );
    }
}
