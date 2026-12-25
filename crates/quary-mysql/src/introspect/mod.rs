//! What a server holds, read from `information_schema`. A database is the only namespace there is, so it
//! takes the place of a schema. The columns are read by their place, because MySQL and MariaDB do not
//! write their names in the same case.

mod create;
mod decode;

use std::collections::HashMap;

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{Check, ColumnInfo, ForeignKey, SchemaObject, TableSource, TableStructure, Trigger};
use quary_core::type_class::TypeClass;

use crate::alter::{holds_shapes, with_reference_systems, without_counter};
use crate::ask::{Answer, rows, scalar};
use crate::dialect::{MYSQL, string};
use crate::types;
use crate::wire::{Connection, LOCK_NOT_AVAILABLE, LOCK_WAIT_TIMEOUT, WireError};

pub(crate) use create::{create_statement, definition};

/// The SQLSTATE of a table that does not exist.
const NO_SUCH_TABLE: &str = "42S02";

/// The server's error for a table the user may not see all of.
const TABLE_DENIED: u16 = 1142;

/// The warnings of the last statement that say it waited too long for a lock.
fn waits(connection: &mut Connection) -> Result<Vec<String>, WireError> {
    if connection.last().warnings == 0 {
        return Ok(Vec::new());
    }
    let code = LOCK_WAIT_TIMEOUT.to_string();
    let warnings = rows(connection, "SHOW WARNINGS")?;
    let message = |warning: Answer| {
        let mut warning = Fields::of(warning);
        warning.next();
        (warning.text() == code).then(|| warning.text())
    };
    Ok(warnings.into_iter().filter_map(message).collect())
}

/// The rows of `sql` about one table. MariaDB opens the table for them, and when it waited too long for a
/// lock it only warns and leaves out what it did not read, so that is an error here.
fn described(connection: &mut Connection, sql: &str) -> Result<Vec<Answer>, DbError> {
    let answer = rows(connection, sql)?;
    if !waits(connection)?.is_empty() {
        return Err(DbError {
            sqlstate: Some(LOCK_NOT_AVAILABLE.to_owned()),
            ..DbError::new("another session has locked the table")
        });
    }
    Ok(answer)
}

/// Keeps out the databases that belong to the server, unless the session is in one.
fn is_users(column: &str) -> String {
    format!("({column} NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') OR {column} = DATABASE())")
}

pub(crate) fn databases(connection: &mut Connection) -> Result<Vec<String>, DbError> {
    let sql = format!(
        "SELECT schema_name FROM information_schema.schemata WHERE {} ORDER BY schema_name",
        is_users("schema_name")
    );
    Ok(rows(connection, &sql)?.into_iter().flatten().flatten().collect())
}

/// Every table and view of the user's databases. MariaDB also lists sequences and the session's temporary
/// tables, which MySQL does not.
pub(crate) fn objects(connection: &mut Connection) -> Result<Vec<DbObject>, DbError> {
    let sql = format!(
        "SELECT table_schema, table_name, table_type, table_rows FROM information_schema.tables \
         WHERE {} AND table_type NOT IN ('TEMPORARY', 'SEQUENCE') ORDER BY table_schema, table_name",
        is_users("table_schema")
    );
    Ok(rows(connection, &sql)?
        .into_iter()
        .filter_map(|row| {
            let mut row = Fields::of(row);
            Some(DbObject {
                object: ObjectRef {
                    schema: Some(row.text()),
                    name: row.text(),
                },
                kind: decode::kind(&row.text())?,
                estimated_rows: row.number(),
            })
        })
        .collect())
}

/// Has MySQL write lists longer than the 1,024 characters it stops at, for this statement only. MariaDB
/// reads a comment here, and has room for 1,048,576.
const WHOLE_LISTS: &str = "/*+ SET_VAR(group_concat_max_len = 1048576) */";

/// A table that MariaDB waited for too long is listed with the server's error as its comment, which is left
/// out.
pub(crate) fn schema_objects(connection: &mut Connection, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
    let schema = database(connection, schema)?;
    let wanted = string(&schema);
    let sql = format!(
        "SELECT {WHOLE_LISTS} table_name, table_type, table_rows, table_comment, NULL FROM information_schema.tables \
         WHERE table_schema = {wanted} AND table_type <> 'TEMPORARY' \
         UNION ALL SELECT r.routine_name, r.routine_type, NULL, r.routine_comment, \
           (SELECT COALESCE(GROUP_CONCAT(p.dtd_identifier ORDER BY p.ordinal_position SEPARATOR ', '), '') \
            FROM information_schema.parameters p WHERE p.specific_schema = r.routine_schema \
              AND p.specific_name = r.specific_name AND p.routine_type = r.routine_type AND p.ordinal_position > 0) \
         FROM information_schema.routines r WHERE r.routine_schema = {wanted} ORDER BY 1"
    );
    let listed = rows(connection, &sql)?;
    let errors = waits(connection)?;
    Ok(listed
        .into_iter()
        .filter_map(|row| {
            let mut row = Fields::of(row);
            let name = row.text();
            let kind = decode::kind(&row.text())?;
            Some(SchemaObject {
                object: ObjectRef::new(Some(&schema), &name),
                kind,
                estimated_rows: row.number(),
                comment: decode::comment(row.next(), kind).filter(|comment| !errors.contains(comment)),
                arguments: row.next(),
            })
        })
        .collect())
}

/// `schema`, else the database the session is in.
fn database(connection: &mut Connection, schema: Option<&str>) -> Result<String, DbError> {
    if let Some(schema) = schema {
        return Ok(schema.to_owned());
    }
    scalar(connection, "SELECT DATABASE()")?.ok_or_else(|| DbError::new("this connection is in no database"))
}

/// A table or view as `information_schema.tables` has it.
struct Found {
    schema: String,
    kind: ObjectKind,
    estimated_rows: Option<u64>,
    size_bytes: Option<u64>,
    comment: Option<String>,
}

impl Found {
    /// The condition that a table's schema and name, in these columns, are the found one's.
    fn is(&self, table: &ObjectRef, schema_column: &str, name_column: &str) -> String {
        format!(
            "{schema_column} = {} AND {name_column} = {}",
            string(&self.schema),
            string(&table.name)
        )
    }
}

fn find(connection: &mut Connection, table: &ObjectRef) -> Result<Found, DbError> {
    let schema = database(connection, table.schema.as_deref())?;
    let sql = format!(
        "SELECT table_type, table_rows, data_length + index_length, table_comment FROM information_schema.tables \
         WHERE table_schema = {} AND table_name = {} AND table_type <> 'TEMPORARY'",
        string(&schema),
        string(&table.name)
    );
    let missing = || DbError {
        sqlstate: Some(NO_SUCH_TABLE.to_owned()),
        ..DbError::new(format!("no table or view {}", MYSQL.qualified(table)))
    };
    let row = described(connection, &sql)?.into_iter().next().ok_or_else(missing)?;
    let mut row = Fields::of(row);
    let kind = decode::kind(&row.text()).ok_or_else(missing)?;
    Ok(Found {
        schema,
        kind,
        estimated_rows: row.number(),
        size_bytes: row.number(),
        comment: decode::comment(row.next(), kind),
    })
}

pub(crate) fn table_structure(connection: &mut Connection, table: &ObjectRef) -> Result<TableStructure, DbError> {
    let found = find(connection, table)?;
    let checks = checks(connection, table, &found)?;
    let mut structure = TableStructure {
        kind: Some(found.kind),
        columns: columns(connection, table, &found, &checks)?,
        checks,
        triggers: triggers(connection, table, &found)?,
        estimated_rows: found.estimated_rows,
        size_bytes: found.size_bytes,
        comment: found.comment.clone(),
        source: source(connection, table, &found)?,
        ..TableStructure::default()
    };
    keys(connection, table, &found, &mut structure)?;
    foreign_keys(connection, table, &found, &mut structure)?;
    Ok(structure)
}

/// The statement that creates a table, without which its columns cannot be repeated to change them. `None` for
/// a view, and for a user who may see only some of the columns. The text depends on the `sql_mode`.
fn source(connection: &mut Connection, table: &ObjectRef, found: &Found) -> Result<Option<TableSource>, DbError> {
    if found.kind != ObjectKind::Table {
        return Ok(None);
    }
    let name = MYSQL.qualified(table);
    let answer = match rows(connection, &format!("SHOW CREATE TABLE {name}")) {
        Err(WireError::Server(error)) if error.code == TABLE_DENIED => return Ok(None),
        answer => answer?,
    };
    let text = answer
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().nth(1).flatten());
    let create = text.unwrap_or_default();
    if create.starts_with("CREATE TEMPORARY") {
        return Err(DbError::new(format!("a temporary table of this session hides {name}")));
    }
    let mut create = without_counter(&create);
    if connection.is_mariadb() && holds_shapes(&create) {
        create = with_reference_systems(&create, &reference_systems(connection, table, found)?);
    }
    Ok(Some(TableSource {
        create,
        dependents: Vec::new(),
        failing: Vec::new(),
    }))
}

/// The reference system of each column with shapes that has one, which MariaDB does not write in its `CREATE`.
fn reference_systems(
    connection: &mut Connection,
    table: &ObjectRef,
    found: &Found,
) -> Result<HashMap<String, String>, DbError> {
    let sql = format!(
        "SELECT g_geometry_column, srid FROM information_schema.geometry_columns WHERE {} AND srid <> 0",
        found.is(table, "f_table_schema", "f_table_name")
    );
    let answer = described(connection, &sql)?.into_iter().map(|row| {
        let mut row = Fields::of(row);
        (row.text(), row.text())
    });
    Ok(answer.collect())
}

/// MariaDB keeps `json` as `longtext` with a check that the text is valid, which is all there is to tell
/// it by.
fn columns(
    connection: &mut Connection,
    table: &ObjectRef,
    found: &Found,
    checks: &[Check],
) -> Result<Vec<ColumnInfo>, DbError> {
    let is_mariadb = connection.is_mariadb();
    let sql = format!(
        "SELECT column_name, data_type, column_type, is_nullable, column_default, extra, generation_expression, \
         column_comment FROM information_schema.columns WHERE {} ORDER BY ordinal_position",
        found.is(table, "table_schema", "table_name")
    );
    let read = |row: Answer| {
        let mut row = Fields::of(row);
        let name = row.text();
        let data_type = row.text();
        let column_type = row.text();
        let holds_json = data_type == "longtext" && {
            let valid = format!("CHECK (json_valid({}))", MYSQL.quote_ident(&name));
            checks.iter().any(|check| check.definition == valid)
        };
        let type_class = if holds_json {
            TypeClass::Json
        } else {
            types::of_column(&data_type)
        };
        let nullable = row.text() == "YES";
        let default = row.next();
        let extra = row.text();
        let generated = decode::generated(row.next(), &extra, is_mariadb);
        let identity = decode::identity(&extra);
        ColumnInfo {
            number: None,
            type_name: if holds_json {
                "json".to_owned()
            } else {
                column_type.clone()
            },
            type_class,
            orderable: !matches!(type_class, TypeClass::Json) && !decode::is_geometry(&data_type),
            loses_type: false,
            nullable,
            default: default
                .filter(|_| generated.is_none() && identity.is_none())
                .and_then(|default| decode::default(default, type_class, &extra, is_mariadb)),
            identity,
            generated,
            comment: decode::comment(row.next(), ObjectKind::Table),
            enum_values: types::enum_values(&column_type),
            name,
        }
    };
    Ok(described(connection, &sql)?.into_iter().map(read).collect())
}

fn keys(
    connection: &mut Connection,
    table: &ObjectRef,
    found: &Found,
    structure: &mut TableStructure,
) -> Result<(), DbError> {
    let expression = if connection.is_mariadb() { "NULL" } else { "expression" };
    let sql = format!(
        "SELECT index_name, non_unique, index_type, column_name, sub_part, collation, {expression} \
         FROM information_schema.statistics WHERE {} ORDER BY index_name, seq_in_index",
        found.is(table, "table_schema", "table_name")
    );
    let mut parts: Vec<decode::IndexPart> = Vec::new();
    for row in described(connection, &sql)? {
        let mut row = Fields::of(row);
        parts.push(decode::IndexPart {
            index: row.text(),
            unique: row.text() == "0",
            method: row.text(),
            column: row.next(),
            prefix: row.next(),
            descending: row.next().as_deref() == Some("D"),
            expression: row.next().map(|sql| decode::unescaped(&sql)),
        });
    }
    let named = ObjectRef::new(Some(&found.schema), &table.name);
    for parts in parts.chunk_by(|a, b| a.index == b.index) {
        if let Some(key) = decode::key(parts) {
            if key.name == decode::PRIMARY {
                structure.primary_key = Some(key);
            } else {
                structure.unique_keys.push(key);
            }
        }
        structure.indexes.extend(decode::index(parts, &named));
    }
    Ok(())
}

/// The keys of the table and those that point at it, from any database. MariaDB compares the names of
/// tables without regard for case also where the server tells them apart, so they are compared again.
fn foreign_keys(
    connection: &mut Connection,
    table: &ObjectRef,
    found: &Found,
    structure: &mut TableStructure,
) -> Result<(), DbError> {
    let sql = format!(
        "SELECT @@lower_case_table_names, k.constraint_name, k.table_schema, k.table_name, \
         k.referenced_table_schema, k.referenced_table_name, r.update_rule, r.delete_rule, k.column_name, \
         k.referenced_column_name FROM information_schema.key_column_usage k \
         JOIN information_schema.referential_constraints r ON r.constraint_schema = k.constraint_schema \
           AND r.constraint_name = k.constraint_name AND r.table_name = k.table_name \
         WHERE k.referenced_table_name IS NOT NULL AND (({}) OR ({})) \
         ORDER BY k.table_schema, k.table_name, k.constraint_name, k.ordinal_position",
        found.is(table, "k.table_schema", "k.table_name"),
        found.is(table, "k.referenced_table_schema", "k.referenced_table_name")
    );
    let mut ignores_case = false;
    let mut keys: Vec<ForeignKey> = Vec::new();
    for row in described(connection, &sql)? {
        let mut row = Fields::of(row);
        ignores_case = row.text() != "0";
        let name = row.text();
        let mut object = || ObjectRef {
            schema: Some(row.text()),
            name: row.text(),
        };
        let (table, referenced_table) = (object(), object());
        let on_update = decode::action(&row.text());
        let on_delete = decode::action(&row.text());
        let (column, referenced_column) = (row.text(), row.text());
        match keys.last_mut() {
            Some(key) if key.name == name && key.table == table => {
                key.columns.push(column);
                key.referenced_columns.push(referenced_column);
            }
            _ => keys.push(ForeignKey {
                name,
                table,
                columns: vec![column],
                referenced_table,
                referenced_columns: vec![referenced_column],
                on_update,
                on_delete,
            }),
        }
    }
    let is_this = |other: &ObjectRef| {
        let same = |a: &str, b: &str| a == b || (ignores_case && a.to_lowercase() == b.to_lowercase());
        same(other.schema.as_deref().unwrap_or_default(), &found.schema) && same(&other.name, &table.name)
    };
    for key in keys {
        if is_this(&key.referenced_table) {
            structure.referenced_by.push(key.clone());
        }
        if is_this(&key.table) {
            structure.foreign_keys.push(key);
        }
    }
    Ok(())
}

/// Only MariaDB says which table a check is on, since only there two tables can have checks of one name.
fn checks(connection: &mut Connection, table: &ObjectRef, found: &Found) -> Result<Vec<Check>, DbError> {
    let is_mariadb = connection.is_mariadb();
    let sql = if is_mariadb {
        format!(
            "SELECT constraint_name, check_clause, 'YES' FROM information_schema.check_constraints \
             WHERE {} ORDER BY constraint_name",
            found.is(table, "constraint_schema", "table_name")
        )
    } else {
        format!(
            "SELECT c.constraint_name, c.check_clause, t.enforced FROM information_schema.table_constraints t \
             JOIN information_schema.check_constraints c ON c.constraint_schema = t.constraint_schema \
               AND c.constraint_name = t.constraint_name \
             WHERE {} AND t.constraint_type = 'CHECK' ORDER BY c.constraint_name",
            found.is(table, "t.table_schema", "t.table_name")
        )
    };
    Ok(described(connection, &sql)?
        .into_iter()
        .map(|row| {
            let mut row = Fields::of(row);
            Check {
                name: row.text(),
                definition: decode::check(&row.text(), row.text() != "NO", is_mariadb),
            }
        })
        .collect())
}

fn triggers(connection: &mut Connection, table: &ObjectRef, found: &Found) -> Result<Vec<Trigger>, DbError> {
    let sql = format!(
        "SELECT trigger_name, action_timing, event_manipulation, action_statement \
         FROM information_schema.triggers WHERE {} ORDER BY trigger_name",
        found.is(table, "event_object_schema", "event_object_table")
    );
    let on = ObjectRef::new(Some(&found.schema), &table.name);
    Ok(described(connection, &sql)?
        .into_iter()
        .filter_map(|row| {
            let mut row = Fields::of(row);
            decode::trigger(&row.text(), &row.text(), &row.text(), &row.text(), &on)
        })
        .collect())
}

/// The values of a row in their order.
struct Fields(std::vec::IntoIter<Option<String>>);

impl Fields {
    fn of(row: Answer) -> Fields {
        Fields(row.into_iter())
    }

    /// `None` for `NULL`.
    fn next(&mut self) -> Option<String> {
        self.0.next().flatten()
    }

    /// Empty for `NULL`.
    fn text(&mut self) -> String {
        self.next().unwrap_or_default()
    }

    fn number(&mut self) -> Option<u64> {
        self.next()?.parse().ok()
    }
}
