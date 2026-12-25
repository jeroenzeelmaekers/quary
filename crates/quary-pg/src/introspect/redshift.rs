//! Redshift's own views of its catalog. It keeps the ones of Postgres 8.0, which lack most of what the
//! other queries ask for, and tables other databases share are only in these.

use postgres::Client;
use postgres::types::Type;

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{ColumnInfo, Key, SchemaObject, TableStructure};
use quary_core::type_class::TypeClass;

use super::{get, no_such_table, shown};
use crate::dialect::RedshiftDialect;
use crate::session::describe;

const TABLES: &str = "\
SELECT table_name::varchar, table_type::varchar, remarks::varchar
FROM svv_all_tables
WHERE database_name = current_database() AND schema_name = $1
ORDER BY table_name";

const COLUMNS: &str = "\
SELECT column_name::varchar, data_type::varchar, is_nullable::varchar, column_default::varchar,
  character_maximum_length::integer, numeric_precision::integer, numeric_scale::integer, remarks::varchar
FROM svv_all_columns
WHERE database_name = current_database() AND schema_name = $1 AND table_name = $2
ORDER BY ordinal_position";

const KEYS: &str = "\
SELECT con.conname::varchar, con.contype::varchar, a.attname::varchar
FROM pg_constraint con
JOIN pg_class c ON c.oid = con.conrelid
JOIN pg_namespace n ON n.oid = c.relnamespace
JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = ANY (con.conkey)
WHERE n.nspname = $1 AND c.relname = $2 AND con.contype IN ('p', 'u')
ORDER BY con.conname, a.attnum";

pub fn schema_objects(client: &mut Client, schema: &str) -> Result<Vec<SchemaObject>, DbError> {
    client
        .query_typed(TABLES, &[(&schema, Type::VARCHAR)])
        .map_err(describe)?
        .iter()
        .map(|row| {
            Ok(SchemaObject {
                object: ObjectRef::new(Some(schema), &get::<String>(row, 0)?),
                kind: kind(&get::<String>(row, 1)?),
                arguments: None,
                estimated_rows: None,
                comment: written(get(row, 2)?),
            })
        })
        .collect()
}

/// What the server itself writes.
pub fn create_statement(client: &mut Client, object: &SchemaObject) -> Result<String, DbError> {
    let what = if object.kind == ObjectKind::Table {
        "TABLE"
    } else {
        "VIEW"
    };
    let sql = format!("SHOW {what} {}", RedshiftDialect.qualified(&object.object));
    shown(client, &sql, 0)
}

/// Primary and unique keys are only what someone declared: the server does not check them.
pub fn table_structure(client: &mut Client, schema: &str, table: &ObjectRef) -> Result<TableStructure, DbError> {
    let names: [(&(dyn postgres::types::ToSql + Sync), Type); 2] =
        [(&schema, Type::VARCHAR), (&table.name, Type::VARCHAR)];
    let columns: Vec<ColumnInfo> = client
        .query_typed(COLUMNS, &names)
        .map_err(describe)?
        .iter()
        .map(|row| {
            let data_type: String = get(row, 1)?;
            let class = class(&data_type);
            Ok(ColumnInfo {
                name: get(row, 0)?,
                number: None,
                type_name: type_name(&data_type, get(row, 4)?, get(row, 5)?, get(row, 6)?),
                type_class: class,
                orderable: class != TypeClass::Other,
                loses_type: false,
                nullable: !get::<String>(row, 2)?.eq_ignore_ascii_case("no"),
                default: written(get(row, 3)?),
                identity: None,
                generated: None,
                comment: written(get(row, 7)?),
                enum_values: Vec::new(),
            })
        })
        .collect::<Result<_, DbError>>()?;
    if columns.is_empty() {
        return Err(no_such_table(table));
    }
    let mut structure = TableStructure {
        columns,
        has_unchecked_keys: true,
        ..TableStructure::default()
    };
    for row in client.query_typed(KEYS, &names).map_err(describe)? {
        let (name, column): (String, String) = (get(&row, 0)?, get(&row, 2)?);
        let key = Key {
            name,
            columns: vec![column],
        };
        let keys = &mut structure;
        if get::<String>(&row, 1)? == "p" {
            match &mut keys.primary_key {
                Some(known) => known.columns.extend(key.columns),
                None => keys.primary_key = Some(key),
            }
            continue;
        }
        match keys.unique_keys.iter_mut().find(|known| known.name == key.name) {
            Some(known) => known.columns.extend(key.columns),
            None => keys.unique_keys.push(key),
        }
    }
    Ok(structure)
}

fn kind(table_type: &str) -> ObjectKind {
    let table_type = table_type.to_ascii_uppercase();
    if table_type.contains("VIEW") {
        ObjectKind::View
    } else if table_type.contains("EXTERNAL") {
        ObjectKind::ForeignTable
    } else {
        ObjectKind::Table
    }
}

/// Text the catalog gives, `None` when it holds nothing.
fn written(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

fn type_name(data_type: &str, length: Option<i32>, precision: Option<i32>, scale: Option<i32>) -> String {
    match (data_type, length, precision, scale) {
        ("character varying" | "character" | "binary varying", Some(length), ..) => format!("{data_type}({length})"),
        ("numeric", _, Some(precision), Some(scale)) => format!("numeric({precision},{scale})"),
        _ => data_type.to_owned(),
    }
}

/// The class of a column by the name of its type, which is all these views tell.
fn class(data_type: &str) -> TypeClass {
    let base = data_type.split('(').next().unwrap_or_default().trim();
    match base {
        "smallint" | "integer" | "bigint" | "numeric" | "real" | "double precision" | "oid" => TypeClass::Number,
        "character varying" | "character" | "text" | "\"char\"" | "name" => TypeClass::Text,
        "boolean" => TypeClass::Bool,
        "date" => TypeClass::DateTime,
        "super" => TypeClass::Json,
        "binary varying" => TypeClass::Binary,
        _ if base.starts_with("time") || base.starts_with("interval") => TypeClass::DateTime,
        _ => TypeClass::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_is_classed_and_spelled_by_the_name_of_its_type() {
        for (name, expected) in [
            ("integer", TypeClass::Number),
            ("character varying", TypeClass::Text),
            ("timestamp without time zone", TypeClass::DateTime),
            ("time with time zone", TypeClass::DateTime),
            ("super", TypeClass::Json),
            ("geometry", TypeClass::Other),
        ] {
            assert_eq!(class(name), expected, "{name}");
        }
        assert_eq!(
            type_name("character varying", Some(20), None, None),
            "character varying(20)"
        );
        assert_eq!(type_name("numeric", None, Some(12), Some(2)), "numeric(12,2)");
        assert_eq!(type_name("integer", None, Some(32), Some(0)), "integer");
    }

    #[test]
    fn every_kind_of_table_is_listed_as_the_nearest_one() {
        assert_eq!(kind("TABLE"), ObjectKind::Table);
        assert_eq!(kind("VIEW"), ObjectKind::View);
        assert_eq!(kind("EXTERNAL TABLE"), ObjectKind::ForeignTable);
        assert_eq!(kind("SHARED TABLE"), ObjectKind::Table);
    }
}
