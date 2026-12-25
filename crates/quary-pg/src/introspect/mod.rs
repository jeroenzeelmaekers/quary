//! The schema model read from `pg_catalog`. Every query takes its names as parameters, and every
//! name comes back as the catalog stores it. No query is prepared under a name, which would stay in a
//! session that a pooler gives to someone else next.

mod cockroach;
mod decode;
mod queries;
mod redshift;
mod source;

use postgres::types::{FromSql, Type};
use postgres::{Client, Row, SimpleQueryMessage};

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{
    Check, ColumnInfo, ForeignKey, Index, Key, Owner, SchemaInfo, SchemaObject, TableStructure, Trigger,
};

use crate::dialect::PgDialect;
use crate::server::{Family, Server};
use crate::session::describe;

pub use decode::column_class;
pub use source::portable;

const UNDEFINED_TABLE: &str = "42P01";
const UNDEFINED_OBJECT: &str = "42704";

pub fn schemas(client: &mut Client) -> Result<Vec<SchemaInfo>, DbError> {
    client
        .query_typed(queries::SCHEMAS, &[])
        .map_err(describe)?
        .iter()
        .map(|row| {
            Ok(SchemaInfo {
                name: get(row, 0)?,
                owner: get(row, 1)?,
                comment: get(row, 2)?,
            })
        })
        .collect()
}

pub fn schema_objects(client: &mut Client, server: &Server, schema: &str) -> Result<Vec<SchemaObject>, DbError> {
    if server.family == Family::Redshift {
        return redshift::schema_objects(client, schema);
    }
    let mut objects = Vec::new();
    for row in client
        .query_typed(queries::SCHEMA_OBJECTS, &[(&schema, Type::NAME)])
        .map_err(describe)?
    {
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
        });
    }
    Ok(objects)
}

/// The column of [`queries::table`] that says whether the database has the TimescaleDB extension now: it
/// can be added while the session is open.
const HAS_TIMESCALE: usize = 7;

/// The row of [`queries::table`] for `table`.
fn find_table(client: &mut Client, family: Family, table: &ObjectRef) -> Result<Row, DbError> {
    let schema = table.schema.as_deref().unwrap_or("public");
    client
        .query_typed_opt(
            &queries::table(family),
            &[(&schema, Type::NAME), (&table.name, Type::NAME)],
        )
        .map_err(describe)?
        .ok_or_else(|| no_such_table(table))
}

pub fn table_structure(client: &mut Client, server: &Server, table: &ObjectRef) -> Result<TableStructure, DbError> {
    let schema = table.schema.as_deref().unwrap_or("public");
    if server.family == Family::Redshift {
        return redshift::table_structure(client, schema, table);
    }
    let found = &find_table(client, server.family, table)?;
    let oid: u32 = get(found, 0)?;
    let mut structure = TableStructure {
        id: Some(u64::from(oid)),
        kind: decode::object_kind(&format!("r{}", get::<String>(found, 1)?)),
        estimated_rows: decode::count(get(found, 2)?),
        size_bytes: decode::count(get(found, 3)?),
        comment: get(found, 4)?,
        owner: Some(Owner {
            name: get(found, 5)?,
            is_own: get(found, 6)?,
        }),
        ..TableStructure::default()
    };
    structure.columns = columns(client, server.family, oid)?;
    constraints(client, oid, &mut structure)?;
    structure.indexes = indexes(client, oid)?;
    structure.triggers = triggers(client, oid)?;
    for part in client
        .query_typed(queries::PARTS, &[(&oid, Type::OID)])
        .map_err(describe)?
    {
        structure.parts.push(ObjectRef::new(
            Some(&get::<String>(&part, 0)?),
            &get::<String>(&part, 1)?,
        ));
        structure.has_foreign_parts |= get::<String>(&part, 2)? == "f";
    }
    structure.has_inheriting_tables = !structure.parts.is_empty() && get::<String>(found, 1)? != "p";
    if server.family == Family::Cockroach {
        let hidden = hidden(client, oid)?;
        cockroach::leave_out(&mut structure, &hidden);
        return Ok(structure);
    }
    for parent in client
        .query_typed(queries::PARTITION_OF, &[(&oid, Type::OID)])
        .map_err(describe)?
    {
        structure.partition_of.push(ObjectRef::new(
            Some(&get::<String>(&parent, 0)?),
            &get::<String>(&parent, 1)?,
        ));
    }
    if get(found, HAS_TIMESCALE)? && is_hypertable(client, table)? {
        structure.has_no_locator = true;
        structure.size_bytes = None;
        structure.parts.clear();
        structure.has_inheriting_tables = false;
    }
    Ok(structure)
}

/// Whether TimescaleDB keeps the table in chunks: tables that inherit from it, which its unique keys
/// cover all the same, and whose compressed rows have no `ctid`.
fn is_hypertable(client: &mut Client, table: &ObjectRef) -> Result<bool, DbError> {
    let schema = table.schema.as_deref().unwrap_or("public");
    let rows = client
        .query_typed(queries::HYPERTABLE, &[(&schema, Type::NAME), (&table.name, Type::NAME)])
        .map_err(describe)?;
    Ok(!rows.is_empty())
}

fn hidden(client: &mut Client, oid: u32) -> Result<Vec<String>, DbError> {
    let rows = client
        .query_typed(queries::HIDDEN_COLUMNS, &[(&oid, Type::OID)])
        .map_err(describe)?;
    rows.iter().map(|row| get(row, 0)).collect()
}

fn no_such_table(table: &ObjectRef) -> DbError {
    DbError {
        sqlstate: Some(UNDEFINED_TABLE.to_owned()),
        ..DbError::new(format!(
            "no table, view or materialized view {}",
            PgDialect.qualified(table)
        ))
    }
}

/// The statements that create a table or view again. The caller has set what [`portable`] says.
pub fn create_statement(client: &mut Client, server: &Server, object: &SchemaObject) -> Result<String, DbError> {
    match server.family {
        Family::Cockroach => cockroach::create_statement(client, &object.object),
        Family::Redshift => redshift::create_statement(client, object),
        family => source::create_statement(client, family, &object.object),
    }
}

/// The value at `column` of the first row `sql` returns, for a statement that is no query and so takes no
/// parameters.
fn shown(client: &mut Client, sql: &str, column: usize) -> Result<String, DbError> {
    let messages = client.simple_query(sql).map_err(describe)?;
    let shown = messages.iter().find_map(|message| match message {
        SimpleQueryMessage::Row(row) => row.get(column).map(str::to_owned),
        _ => None,
    });
    shown.ok_or_else(|| DbError::new("the server did not say how the table was made"))
}

/// The `CREATE` statement of a view, materialized view, function or procedure. A view is written as
/// the kind of view it is now: it can have been replaced since it was listed.
pub fn definition(client: &mut Client, object: &SchemaObject) -> Result<String, DbError> {
    let schema = object.object.schema.as_deref().unwrap_or("public");
    let name = &object.object.name;
    let text: Option<String> = if matches!(object.kind, ObjectKind::View | ObjectKind::MaterializedView) {
        let row = client
            .query_typed_opt(queries::VIEW_DEFINITION, &[(&schema, Type::NAME), (name, Type::NAME)])
            .map_err(describe)?;
        match row {
            Some(row) => {
                let kind = if get::<String>(&row, 0)? == "m" {
                    ObjectKind::MaterializedView
                } else {
                    ObjectKind::View
                };
                let qualified = PgDialect.qualified(&object.object);
                Some(view_statement(kind, &qualified, &get::<String>(&row, 1)?))
            }
            None => None,
        }
    } else if matches!(object.kind, ObjectKind::Function | ObjectKind::Procedure) {
        let arguments = object.arguments.as_deref().unwrap_or_default();
        let row = client
            .query_typed_opt(
                queries::ROUTINE_DEFINITION,
                &[(&schema, Type::NAME), (name, Type::NAME), (&arguments, Type::TEXT)],
            )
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

fn view_statement(kind: ObjectKind, qualified: &str, body: &str) -> String {
    let what = if kind == ObjectKind::MaterializedView {
        "MATERIALIZED VIEW"
    } else {
        "VIEW"
    };
    let body = body.trim().trim_end_matches(';').trim_end();
    format!("CREATE {what} {qualified} AS\n{body};")
}

fn columns(client: &mut Client, family: Family, oid: u32) -> Result<Vec<ColumnInfo>, DbError> {
    client
        .query_typed(&queries::columns(family), &[(&oid, Type::OID)])
        .map_err(describe)?
        .iter()
        .map(|row| {
            let expression: Option<String> = get(row, 3)?;
            let generated = decode::generated(&get::<String>(row, 5)?, expression.as_deref());
            let identity = decode::identity(&get::<String>(row, 4)?);
            let not_null: bool = get(row, 2)?;
            let type_class = decode::column_class(get(row, 7)?, &get::<String>(row, 8)?);
            let mut column = ColumnInfo {
                name: get(row, 0)?,
                number: Some(get(row, 11)?),
                type_name: get(row, 1)?,
                type_class,
                orderable: decode::orderable(type_class, get(row, 10)?),
                loses_type: false,
                nullable: !not_null,
                default: expression.filter(|_| generated.is_none() && identity.is_none()),
                identity,
                generated,
                comment: get(row, 6)?,
                enum_values: get(row, 9)?,
            };
            if family == Family::Cockroach {
                column.orderable = cockroach::orderable(&column);
            }
            Ok(column)
        })
        .collect()
}

fn constraints(client: &mut Client, oid: u32, structure: &mut TableStructure) -> Result<(), DbError> {
    for row in client
        .query_typed(queries::CONSTRAINTS, &[(&oid, Type::OID)])
        .map_err(describe)?
    {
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
        .query_typed(queries::INDEXES, &[(&oid, Type::OID)])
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
        .query_typed(queries::TRIGGERS, &[(&oid, Type::OID)])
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
                function: Some(ObjectRef::new(Some(&get::<String>(row, 3)?), &get::<String>(row, 4)?)),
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
            view_statement(ObjectKind::View, "public.v", " SELECT 1 AS one;"),
            "CREATE VIEW public.v AS\nSELECT 1 AS one;"
        );
        assert_eq!(
            view_statement(ObjectKind::MaterializedView, "\"Odd\".m", "SELECT 2\n"),
            "CREATE MATERIALIZED VIEW \"Odd\".m AS\nSELECT 2;"
        );
    }
}
