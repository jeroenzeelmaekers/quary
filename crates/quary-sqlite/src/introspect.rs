//! What a SQLite database holds, read from its schema table and pragmas. Each attached database is a
//! schema; `main` is the file that was opened.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, Params, Result, Row};

use quary_core::dialect::Dialect;
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{
    ColumnInfo, Dependent, DependentKind, FailingWrite, ForeignKey, Generated, Identity, Index, Key, ReferentialAction,
    SchemaInfo, SchemaObject, TableSource, TableStructure, Trigger,
};

use crate::affinity::type_class;
use crate::ddl::{self, Constraints};
use crate::dialect::{ROW_ID, SqliteDialect};
use crate::error::{describe, is_not_understood};
use crate::rebuild::{mentions, writes};

pub const MAIN: &str = "main";
const TEMP: &str = "temp";

const LIST_SCHEMAS: &str = "SELECT name FROM pragma_database_list";

/// Without SQLite's own tables and the ones a virtual table keeps its data in.
const LIST_OBJECTS: &str = "SELECT name, type FROM pragma_table_list \
    WHERE schema = ?1 AND type <> 'shadow' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'";

const FIND_TABLE: &str = "SELECT type, wr FROM pragma_table_list(?2) WHERE schema = ?1 AND name = ?2";

/// `hidden` is 1 for a column of a virtual table that `*` leaves out, 2 for a generated column and 3
/// for one that is stored.
const LIST_COLUMNS: &str = "SELECT name, type, \"notnull\", dflt_value, pk, hidden \
    FROM pragma_table_xinfo(?2, ?1) WHERE hidden <> 1 ORDER BY cid";

const WRITABLE_COLUMNS: &str = "SELECT name FROM pragma_table_xinfo(?2, ?1) WHERE hidden = 0 ORDER BY cid";

const FIND_HOLDER: &str = "SELECT listed.schema FROM pragma_table_list listed \
    JOIN pragma_database_list db ON db.name = listed.schema \
    WHERE listed.name = ?1 COLLATE NOCASE ORDER BY db.name <> 'temp', db.seq LIMIT 1";

const LIST_INDEXES: &str = "SELECT name, \"unique\", origin FROM pragma_index_list(?2, ?1) ORDER BY name";

const INDEX_COLUMNS: &str = "SELECT name FROM pragma_index_xinfo(?2, ?1) WHERE key = 1 ORDER BY seqno";

/// SQLite numbers the keys from the last one written to the first.
const LIST_FOREIGN_KEYS: &str = "SELECT id, \"table\", \"from\", \"to\", on_update, on_delete \
    FROM pragma_foreign_key_list(?2, ?1) ORDER BY id DESC, seq";

fn rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    read: impl FnMut(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    conn.prepare(sql)?.query_map(params, read)?.collect()
}

/// The table in which a schema describes itself.
fn catalog(schema: &str) -> String {
    format!("{}.sqlite_schema", SqliteDialect.quote_ident(schema))
}

/// The databases of the connection by name, `temp` only while it holds something.
pub fn schemas(conn: &Connection) -> Result<Vec<SchemaInfo>> {
    let mut names: Vec<String> = rows(conn, LIST_SCHEMAS, (), |row| row.get(0))?;
    if names.iter().any(|name| name == TEMP) {
        let sql = format!("SELECT EXISTS (SELECT 1 FROM {})", catalog(TEMP));
        let holds_something: bool = conn.query_row(&sql, (), |row| row.get(0))?;
        names.retain(|name| holds_something || name != TEMP);
    }
    names.sort();
    Ok(names
        .into_iter()
        .map(|name| SchemaInfo {
            name,
            owner: None,
            comment: None,
        })
        .collect())
}

pub fn objects(conn: &Connection) -> Result<Vec<DbObject>> {
    let mut objects = Vec::new();
    for schema in schemas(conn)? {
        objects.extend(
            schema_objects(conn, &schema.name)?
                .iter()
                .map(SchemaObject::to_db_object),
        );
    }
    Ok(objects)
}

pub fn schema_objects(conn: &Connection, schema: &str) -> Result<Vec<SchemaObject>> {
    let estimates = estimates(conn, schema)?;
    let mut objects = rows(conn, LIST_OBJECTS, [schema], |row| {
        let name: String = row.get(0)?;
        let kind: String = row.get(1)?;
        Ok(SchemaObject {
            object: ObjectRef::new(Some(schema), &name),
            kind: if kind == "view" {
                ObjectKind::View
            } else {
                ObjectKind::Table
            },
            estimated_rows: estimates.get(&name).copied(),
            comment: None,
            arguments: None,
        })
    })?;
    objects.sort_by(|a, b| a.object.name.cmp(&b.object.name));
    Ok(objects)
}

/// The rows of each table when it was last analysed. Counting them instead would read the whole file.
fn estimates(conn: &Connection, schema: &str) -> Result<HashMap<String, u64>> {
    let catalog = catalog(schema);
    let analysed = format!("SELECT EXISTS (SELECT 1 FROM {catalog} WHERE name = 'sqlite_stat1')");
    if !conn.query_row(&analysed, (), |row| row.get::<_, bool>(0))? {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT CAST(tbl AS TEXT), CAST(stat AS TEXT) FROM {}.sqlite_stat1 WHERE tbl IS NOT NULL AND stat IS NOT NULL",
        SqliteDialect.quote_ident(schema)
    );
    let stats: Vec<(String, String)> = rows(conn, &sql, (), |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut estimates: HashMap<String, u64> = HashMap::new();
    for (table, stat) in stats {
        let rows: Option<u64> = stat.split_whitespace().next().and_then(|rows| rows.parse().ok());
        if let Some(rows) = rows {
            let known = estimates.entry(table).or_default();
            *known = rows.max(*known);
        }
    }
    Ok(estimates)
}

/// The text that created `object`, as SQLite keeps it.
pub fn definition(conn: &Connection, object: &ObjectRef) -> Result<Option<String>> {
    let sql = format!(
        "SELECT sql FROM {} WHERE type IN ('table', 'view') AND name = ?1",
        catalog(schema_of(object))
    );
    let found: Option<Option<String>> = conn.query_row(&sql, [&object.name], |row| row.get(0)).optional()?;
    Ok(found.flatten())
}

/// The text that created `object`, its indexes and its triggers.
pub fn create_statement(conn: &Connection, object: &ObjectRef) -> Result<Option<String>> {
    if definition(conn, object)?.is_none() {
        return Ok(None);
    }
    let schema = schema_of(object);
    let sql = format!(
        "SELECT sql FROM {} WHERE tbl_name = ?1 COLLATE NOCASE AND sql IS NOT NULL \
         ORDER BY type NOT IN ('table', 'view'), type, name",
        catalog(schema)
    );
    let mut parts: Vec<String> = rows(conn, &sql, [&object.name], |row| {
        row.get::<_, String>(0).map(|sql| format!("{sql};"))
    })?;
    if schema != MAIN {
        let comment = "-- SQLite keeps these without the attached or temporary database they are in.";
        parts.insert(0, comment.to_owned());
    }
    Ok(Some(parts.join("\n\n")))
}

fn schema_of(object: &ObjectRef) -> &str {
    object.schema.as_deref().unwrap_or(MAIN)
}

/// A column with its place in the primary key, counted from 1, or 0.
struct Described {
    info: ColumnInfo,
    key_place: i64,
}

struct Listed {
    name: String,
    unique: bool,
    /// `c` for a `CREATE INDEX`, `u` for a unique key, `pk` for the primary key.
    origin: String,
}

/// `None` when there is no such table or view.
pub fn table_structure(conn: &Connection, table: &ObjectRef) -> Result<Option<TableStructure>> {
    let schema = schema_of(table);
    let table = &ObjectRef::new(Some(schema), &table.name);
    let found: Option<(String, bool)> = conn
        .query_row(FIND_TABLE, [schema, &table.name], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((kind, without_row_id)) = found else {
        return Ok(None);
    };
    let is_plain = kind == "table";
    let kind = if kind == "view" {
        ObjectKind::View
    } else {
        ObjectKind::Table
    };
    let create = definition(conn, table)?.filter(|_| is_plain);
    let constraints = create.as_deref().map(ddl::constraints).unwrap_or_default();
    let mut columns = columns(conn, table, &constraints)?;
    let listed: Vec<Listed> = rows(conn, LIST_INDEXES, [schema, &table.name], |row| {
        Ok(Listed {
            name: row.get(0)?,
            unique: row.get(1)?,
            origin: row.get(2)?,
        })
    })?;
    let has_key_index = listed.iter().any(|index| index.origin == "pk");
    if is_plain && !without_row_id && !has_key_index {
        name_row_id(&mut columns);
    }
    let hides_row_id = columns
        .iter()
        .any(|column| column.info.name.eq_ignore_ascii_case(ROW_ID));
    let mut keyed: Vec<&Described> = columns.iter().filter(|column| column.key_place > 0).collect();
    keyed.sort_by_key(|column| column.key_place);
    let key: Vec<String> = keyed.iter().map(|column| column.info.name.clone()).collect();
    let primary_key = (!key.is_empty()).then_some(Key {
        name: constraints.primary_key.clone(),
        columns: key,
    });
    let (indexes, unique_keys) = indexes(conn, table, &listed, &constraints)?;
    Ok(Some(TableStructure {
        kind: Some(kind),
        columns: columns.into_iter().map(|column| column.info).collect(),
        primary_key,
        unique_keys,
        indexes,
        foreign_keys: foreign_keys(conn, table, &constraints)?,
        referenced_by: referenced_by(conn, table)?,
        checks: constraints.checks,
        resolves_conflicts: constraints.on_conflict,
        triggers: triggers(conn, table)?,
        estimated_rows: estimates(conn, schema)?.get(&table.name).copied(),
        source: create.map(|create| source(conn, table, create)).transpose()?,
        has_no_locator: !is_plain || without_row_id || hides_row_id,
        ..TableStructure::default()
    }))
}

/// An entry of a schema table: `on` is the table an index or a trigger is on.
struct Entry {
    listed: String,
    kind: DependentKind,
    name: String,
    on: String,
    sql: String,
}

/// The indexes and triggers of the table, and the triggers and views that reach it by its name or by that
/// of such a view, also those of the session itself.
fn source(conn: &Connection, table: &ObjectRef, create: String) -> Result<TableSource> {
    let schema = schema_of(table);
    let of_the_session = (schema != TEMP).then_some(TEMP);
    let mut entries = Vec::new();
    for listed in std::iter::once(schema).chain(of_the_session) {
        let sql = format!(
            "SELECT type, name, tbl_name, sql FROM {} \
             WHERE type IN ('index', 'trigger', 'view') AND sql IS NOT NULL ORDER BY rowid",
            catalog(listed)
        );
        entries.extend(rows(conn, &sql, (), |row| {
            Ok(Entry {
                listed: listed.to_owned(),
                kind: match row.get::<_, String>(0)?.as_str() {
                    "index" => DependentKind::Index,
                    "trigger" => DependentKind::Trigger,
                    _ => DependentKind::View,
                },
                name: row.get(1)?,
                on: row.get(2)?,
                sql: row.get(3)?,
            })
        })?);
    }
    let reached = reached(&table.name, &entries);
    let mut dependents = Vec::new();
    for entry in entries {
        let Entry {
            listed,
            kind,
            name,
            on,
            sql,
        } = entry;
        let temporary = listed != schema;
        let holder = if listed == TEMP {
            holder(conn, &sql, &on, &listed)?
        } else {
            listed
        };
        let own =
            kind != DependentKind::View && on.eq_ignore_ascii_case(&table.name) && holder.eq_ignore_ascii_case(schema);
        let of_another = temporary && kind == DependentKind::Index;
        if of_another || !(own || reached.iter().any(|name| mentions(&sql, name))) {
            continue;
        }
        let columns = match kind {
            DependentKind::Trigger => rows(conn, WRITABLE_COLUMNS, [&holder, &on], |row| row.get(0)),
            _ => Ok(Vec::new()),
        };
        dependents.push(Dependent {
            kind,
            name,
            sql,
            table: ObjectRef::new(Some(&holder), &on),
            columns: columns.unwrap_or_default(),
            own,
            temporary,
        });
    }
    let failing = failing(conn, table, &dependents)?;
    Ok(TableSource {
        create,
        dependents,
        failing,
    })
}

/// The name of the table and those of the views that read it, also through one another.
fn reached(table: &str, entries: &[Entry]) -> Vec<String> {
    let mut names = vec![table.to_owned()];
    let mut views: Vec<&Entry> = entries
        .iter()
        .filter(|entry| entry.kind == DependentKind::View)
        .collect();
    let mut at = 0;
    while let Some(name) = names.get(at).cloned() {
        views.retain(|view| {
            let reads = mentions(&view.sql, &name);
            if reads {
                names.push(view.name.clone());
            }
            !reads
        });
        at += 1;
    }
    names
}

/// The writes that SQLite does not even prepare on this connection.
fn failing(conn: &Connection, table: &ObjectRef, dependents: &[Dependent]) -> Result<Vec<FailingWrite>> {
    let columns: Vec<String> = rows(conn, WRITABLE_COLUMNS, [schema_of(table), &table.name], |row| {
        row.get(0)
    })?;
    let mut failing = Vec::new();
    for write in writes(table, &columns, dependents) {
        let Some(sql) = write.explained() else {
            continue;
        };
        match conn.prepare(&sql) {
            Ok(_) => {}
            Err(error) if is_not_understood(&error) => failing.push(FailingWrite {
                table: write.table,
                event: write.event,
                error: describe(&error).message,
            }),
            Err(error) => return Err(error),
        }
    }
    Ok(failing)
}

/// The schema of the table `on` that the statement `sql` in the schema `listed` is about. Only a
/// temporary trigger can be on a table of another one, and without a word for it SQLite looks in `temp`
/// first, then in `main` and in the attached databases.
fn holder(conn: &Connection, sql: &str, on: &str, listed: &str) -> Result<String> {
    let Some((written, _)) = ddl::trigger_table(sql) else {
        return Ok(listed.to_owned());
    };
    if let Some(written) = written {
        return Ok(written);
    }
    let found: Option<String> = conn.query_row(FIND_HOLDER, [on], |row| row.get(0)).optional()?;
    Ok(found.unwrap_or_else(|| listed.to_owned()))
}

fn columns(conn: &Connection, table: &ObjectRef, constraints: &Constraints) -> Result<Vec<Described>> {
    rows(conn, LIST_COLUMNS, [schema_of(table), &table.name], |row| {
        let name: String = row.get(0)?;
        let type_name: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
        let hidden: i64 = row.get(5)?;
        let default: Option<String> = row.get(3)?;
        let expression = constraints
            .generated
            .iter()
            .find(|(column, _)| column.eq_ignore_ascii_case(&name))
            .map(|(_, expression)| expression.clone());
        Ok(Described {
            key_place: row.get(4)?,
            info: ColumnInfo {
                number: None,
                type_class: type_class(&type_name),
                type_name,
                orderable: true,
                loses_type: false,
                nullable: !row.get::<_, bool>(2)?,
                default: default.as_deref().and_then(ddl::default_expression),
                identity: None,
                generated: matches!(hidden, 2 | 3).then(|| Generated {
                    expression: expression.unwrap_or_default(),
                    stored: hidden == 3,
                }),
                comment: None,
                enum_values: Vec::new(),
                name,
            },
        })
    })
}

/// An `INTEGER PRIMARY KEY` of a table with row numbers and without an index for the key is another
/// name for that number: never `NULL`, and filled in when an insert leaves it out.
fn name_row_id(columns: &mut [Described]) {
    let mut keyed = columns.iter_mut().filter(|column| column.key_place > 0);
    if let (Some(only), None) = (keyed.next(), keyed.next())
        && only.info.type_name.eq_ignore_ascii_case("INTEGER")
    {
        only.info.nullable = false;
        only.info.identity = Some(Identity::ByDefault);
    }
}

fn indexes(
    conn: &Connection,
    table: &ObjectRef,
    listed: &[Listed],
    constraints: &Constraints,
) -> Result<(Vec<Index>, Vec<Key>)> {
    let schema = schema_of(table);
    let created = format!("SELECT sql FROM {} WHERE type = 'index' AND name = ?1", catalog(schema));
    let (mut indexes, mut unique_keys) = (Vec::new(), Vec::new());
    for index in listed {
        let named: Vec<Option<String>> = rows(conn, INDEX_COLUMNS, [schema, &index.name], |row| row.get(0))?;
        let sql: Option<Option<String>> = conn.query_row(&created, [&index.name], |row| row.get(0)).optional()?;
        let sql = sql.flatten();
        let written = sql.as_deref().map(ddl::index).unwrap_or_default();
        let columns: Vec<String> = named
            .into_iter()
            .enumerate()
            .map(|(at, name)| name.or_else(|| written.columns.get(at).cloned()).unwrap_or_default())
            .collect();
        if index.origin == "u" {
            let name = constraints
                .unique
                .iter()
                .find(|(key, _)| {
                    key.len() == columns.len() && key.iter().zip(&columns).all(|(a, b)| a.eq_ignore_ascii_case(b))
                })
                .map(|(_, name)| name.clone());
            unique_keys.push(Key {
                name: name.unwrap_or_default(),
                columns: columns.clone(),
            });
        }
        indexes.push(Index {
            name: index.name.clone(),
            columns,
            unique: index.unique,
            primary: index.origin == "pk",
            valid: true,
            method: "btree".to_owned(),
            predicate: written.predicate,
            definition: sql.unwrap_or_default(),
        });
    }
    Ok((indexes, unique_keys))
}

struct Reference {
    id: i64,
    table: String,
    from: String,
    /// `None` when the clause names no columns, which means the other table's primary key.
    to: Option<String>,
    on_update: String,
    on_delete: String,
}

fn foreign_keys(conn: &Connection, table: &ObjectRef, constraints: &Constraints) -> Result<Vec<ForeignKey>> {
    let schema = schema_of(table);
    let references = rows(conn, LIST_FOREIGN_KEYS, [schema, &table.name], |row| {
        Ok(Reference {
            id: row.get(0)?,
            table: row.get(1)?,
            from: row.get(2)?,
            to: row.get(3)?,
            on_update: row.get(4)?,
            on_delete: row.get(5)?,
        })
    })?;
    let mut keys = Vec::new();
    for (at, columns) in references.chunk_by(|a, b| a.id == b.id).enumerate() {
        let Some(first) = columns.first() else { continue };
        let parent = stored_name(conn, schema, &first.table)?;
        let parent_columns = columns_with_key(conn, schema, &parent)?;
        let referenced_columns = if first.to.is_none() {
            let mut key: Vec<&(String, i64)> = parent_columns.iter().filter(|(_, place)| *place > 0).collect();
            key.sort_by_key(|(_, place)| *place);
            key.into_iter().map(|(name, _)| name.clone()).collect()
        } else {
            let written = columns.iter().filter_map(|column| column.to.as_deref());
            let stored = |name: &str| {
                parent_columns
                    .iter()
                    .find(|(known, _)| known.eq_ignore_ascii_case(name))
            };
            written
                .map(|name| stored(name).map_or_else(|| name.to_owned(), |(known, _)| known.clone()))
                .collect()
        };
        keys.push(ForeignKey {
            name: constraints.foreign_keys.get(at).cloned().unwrap_or_default(),
            table: table.clone(),
            columns: columns.iter().map(|column| column.from.clone()).collect(),
            referenced_table: ObjectRef::new(Some(schema), &parent),
            referenced_columns,
            on_update: action(&first.on_update),
            on_delete: action(&first.on_delete),
        });
    }
    Ok(keys)
}

/// A table's name as it was created: a foreign key can spell it in another case. The name as written
/// when there is no such table, which SQLite allows.
fn stored_name(conn: &Connection, schema: &str, name: &str) -> Result<String> {
    let sql = format!(
        "SELECT name FROM {} WHERE type = 'table' AND name = ?1 COLLATE NOCASE",
        catalog(schema)
    );
    let stored: Option<String> = conn.query_row(&sql, [name], |row| row.get(0)).optional()?;
    Ok(stored.unwrap_or_else(|| name.to_owned()))
}

fn columns_with_key(conn: &Connection, schema: &str, table: &str) -> Result<Vec<(String, i64)>> {
    rows(
        conn,
        "SELECT name, pk FROM pragma_table_xinfo(?2, ?1) ORDER BY cid",
        [schema, table],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

fn action(written: &str) -> ReferentialAction {
    match written {
        "CASCADE" => ReferentialAction::Cascade,
        "RESTRICT" => ReferentialAction::Restrict,
        "SET NULL" => ReferentialAction::SetNull,
        "SET DEFAULT" => ReferentialAction::SetDefault,
        _ => ReferentialAction::NoAction,
    }
}

/// A foreign key only points inside its own database file, so the schema's tables are all there are.
fn referenced_by(conn: &Connection, table: &ObjectRef) -> Result<Vec<ForeignKey>> {
    let schema = schema_of(table);
    let sql = format!(
        "SELECT DISTINCT child.name, child.sql FROM {} child, pragma_foreign_key_list(child.name, ?1) reference \
         WHERE child.type = 'table' AND reference.\"table\" = ?2 COLLATE NOCASE ORDER BY child.name",
        catalog(schema)
    );
    let children: Vec<(String, Option<String>)> =
        rows(conn, &sql, [schema, &table.name], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut keys = Vec::new();
    for (name, sql) in children {
        let constraints = sql.as_deref().map(ddl::constraints).unwrap_or_default();
        let child = ObjectRef::new(Some(schema), &name);
        keys.extend(
            foreign_keys(conn, &child, &constraints)?
                .into_iter()
                .filter(|key| key.referenced_table == *table),
        );
    }
    Ok(keys)
}

fn triggers(conn: &Connection, table: &ObjectRef) -> Result<Vec<Trigger>> {
    let schema = schema_of(table);
    let sql = format!(
        "SELECT name, sql FROM {} WHERE type = 'trigger' AND tbl_name = ?1 COLLATE NOCASE ORDER BY name",
        catalog(schema)
    );
    let found: Vec<(String, String)> = rows(conn, &sql, [&table.name], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(found
        .into_iter()
        .filter_map(|(name, sql)| {
            let (timing, event) = ddl::trigger(&sql)?;
            Some(Trigger {
                function: None,
                name,
                timing,
                events: vec![event],
                for_each_row: true,
                enabled: true,
                definition: sql,
            })
        })
        .collect())
}
