//! What a DuckDB database holds, read from its `duckdb_*()` functions and `information_schema`. All of it
//! is of the session's current database; other attached ones are reached with SQL.
//!
//! The functions take a [`Rows`], which runs one query and gives its rows as text, so nothing here knows
//! the engine.

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{
    Check, ColumnInfo, ForeignKey, Generated, Index, Key, ReferentialAction, SchemaInfo, SchemaObject, TableStructure,
    Trigger, TriggerEvent, TriggerTiming,
};

use crate::dialect::{DuckDbDialect, ROW_ID};
use crate::types::{enum_labels, loses_its_type, type_class};
use crate::value::{text_literal, unquoted};

/// Runs a query and gives its rows as text.
pub type Rows<'a> = dyn Fn(&str) -> Result<Vec<Vec<Option<String>>>, DbError> + 'a;

pub const MAIN: &str = "main";

/// `{schema}` and `{name}` stand for literals.
const LIST_SCHEMAS: &str = "SELECT schema_name, comment FROM duckdb_schemas() \
    WHERE database_name = current_database() AND schema_name NOT IN ('information_schema', 'pg_catalog') \
    ORDER BY schema_name";

/// Without the types that `PIVOT` makes for itself.
const LIST_OBJECTS: &str = "SELECT table_name, 'table', CAST(estimated_size AS VARCHAR), comment, NULL \
        FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = {schema} AND NOT internal \
    UNION ALL SELECT view_name, 'view', NULL, comment, NULL \
        FROM duckdb_views() WHERE database_name = current_database() AND schema_name = {schema} AND NOT internal \
    UNION ALL SELECT function_name, 'function', NULL, comment, array_to_string(parameters, ', ') \
        FROM duckdb_functions() WHERE database_name = current_database() AND schema_name = {schema} AND NOT internal \
    UNION ALL SELECT sequence_name, 'sequence', NULL, comment, NULL \
        FROM duckdb_sequences() WHERE database_name = current_database() AND schema_name = {schema} \
    UNION ALL SELECT type_name, CASE logical_type WHEN 'ENUM' THEN 'enum' WHEN 'STRUCT' THEN 'struct' ELSE 'alias' END, \
        NULL, comment, NULL \
        FROM duckdb_types() WHERE database_name = current_database() AND schema_name = {schema} AND NOT internal \
        AND NOT starts_with(type_name, '__pivot_enum_') \
    ORDER BY 1, 2, 5";

const FIND_RELATION: &str = "SELECT 'table', CAST(estimated_size AS VARCHAR), comment, sql \
        FROM duckdb_tables() WHERE database_name = current_database() AND schema_name = {schema} AND table_name = {name} \
    UNION ALL SELECT 'view', NULL, comment, sql \
        FROM duckdb_views() WHERE database_name = current_database() AND schema_name = {schema} AND view_name = {name}";

const LIST_COLUMNS: &str = "SELECT c.column_name, c.data_type, CAST(c.is_nullable AS VARCHAR), c.column_default, \
        c.comment, i.is_generated \
    FROM duckdb_columns() c LEFT JOIN information_schema.columns i ON i.table_catalog = c.database_name \
        AND i.table_schema = c.schema_name AND i.table_name = c.table_name AND i.column_name = c.column_name \
    WHERE c.database_name = current_database() AND c.schema_name = {schema} AND c.table_name = {name} \
    ORDER BY c.column_index";

/// A foreign key stays inside its schema.
const LIST_CONSTRAINTS: &str = "SELECT constraint_type, constraint_name, constraint_text, \
        CAST(to_json(constraint_column_names) AS VARCHAR), referenced_table, \
        CAST(to_json(referenced_column_names) AS VARCHAR), table_name \
    FROM duckdb_constraints() WHERE database_name = current_database() AND schema_name = {schema} \
        AND (table_name = {name} OR referenced_table = {name}) AND constraint_type <> 'NOT NULL' \
    ORDER BY table_name, constraint_index";

/// `expressions` is the text of a list.
const LIST_INDEXES: &str = "SELECT index_name, CAST(is_unique AS VARCHAR), CAST(is_primary AS VARCHAR), \
        CAST(to_json(CAST(expressions AS VARCHAR[])) AS VARCHAR), sql \
    FROM duckdb_indexes() WHERE database_name = current_database() AND schema_name = {schema} \
        AND table_name = {name} ORDER BY index_name";

const LIST_TRIGGERS: &str = "SELECT trigger_name, action_timing, event_manipulation, for_each, sql \
    FROM duckdb_triggers() WHERE database_name = current_database() AND schema_name = {schema} \
        AND table_name = {name} ORDER BY trigger_name";

const FIND_MACRO: &str = "SELECT function_type, macro_definition, array_to_string(parameters, ', '), \
        CAST(to_json(parameters) AS VARCHAR) \
    FROM duckdb_functions() WHERE database_name = current_database() AND schema_name = {schema} \
        AND function_name = {name} AND NOT internal";

fn about(sql: &str, object: &ObjectRef) -> String {
    let name = text_literal(&object.name);
    let parts: Vec<String> = sql
        .split("{schema}")
        .map(|part| part.replace("{name}", &name))
        .collect();
    parts.join(&text_literal(schema_of(object)))
}

fn schema_of(object: &ObjectRef) -> &str {
    object.schema.as_deref().unwrap_or(MAIN)
}

/// The next value of a row, empty for `NULL`.
fn text(row: &mut std::vec::IntoIter<Option<String>>) -> String {
    row.next().flatten().unwrap_or_default()
}

fn names(json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_default()
}

pub fn schemas(rows: &Rows<'_>) -> Result<Vec<SchemaInfo>, DbError> {
    let found = rows(LIST_SCHEMAS)?;
    Ok(found
        .into_iter()
        .map(|row| {
            let mut row = row.into_iter();
            SchemaInfo {
                name: text(&mut row),
                owner: None,
                comment: row.next().flatten(),
            }
        })
        .collect())
}

/// The tables and views of every schema.
pub fn objects(rows: &Rows<'_>) -> Result<Vec<DbObject>, DbError> {
    let mut objects = Vec::new();
    for schema in schemas(rows)? {
        objects.extend(
            schema_objects(rows, &schema.name)?
                .iter()
                .filter(|object| matches!(object.kind, ObjectKind::Table | ObjectKind::View))
                .map(SchemaObject::to_db_object),
        );
    }
    Ok(objects)
}

pub fn schema_objects(rows: &Rows<'_>, schema: &str) -> Result<Vec<SchemaObject>, DbError> {
    let found = rows(&about(LIST_OBJECTS, &ObjectRef::new(Some(schema), "")))?;
    Ok(found
        .into_iter()
        .map(|row| {
            let mut row = row.into_iter();
            let name = text(&mut row);
            let kind = match text(&mut row).as_str() {
                "view" => ObjectKind::View,
                "function" => ObjectKind::Function,
                "sequence" => ObjectKind::Sequence,
                "enum" => ObjectKind::Enum,
                "struct" => ObjectKind::Composite,
                "alias" => ObjectKind::Domain,
                _ => ObjectKind::Table,
            };
            SchemaObject {
                object: ObjectRef::new(Some(schema), &name),
                kind,
                estimated_rows: row.next().flatten().and_then(|rows| rows.parse().ok()),
                comment: row.next().flatten(),
                arguments: row.next().flatten(),
            }
        })
        .collect())
}

struct Relation {
    is_table: bool,
    estimated_rows: Option<u64>,
    comment: Option<String>,
    /// The statement that creates it, without the schema `main` and with a `;` at its end.
    sql: String,
}

fn relation(rows: &Rows<'_>, object: &ObjectRef) -> Result<Option<Relation>, DbError> {
    let found = rows(&about(FIND_RELATION, object))?;
    Ok(found.into_iter().next().map(|row| {
        let mut row = row.into_iter();
        Relation {
            is_table: text(&mut row) == "table",
            estimated_rows: row.next().flatten().and_then(|rows| rows.parse().ok()),
            comment: row.next().flatten(),
            sql: text(&mut row),
        }
    }))
}

/// `None` when there is no such table or view.
pub fn table_structure(rows: &Rows<'_>, table: &ObjectRef) -> Result<Option<TableStructure>, DbError> {
    let table = &ObjectRef::new(Some(schema_of(table)), &table.name);
    let Some(relation) = relation(rows, table)? else {
        return Ok(None);
    };
    let columns = columns(rows, table)?;
    let has_no_locator = !relation.is_table || columns.iter().any(|column| column.name.eq_ignore_ascii_case(ROW_ID));
    let mut structure = TableStructure {
        kind: Some(if relation.is_table {
            ObjectKind::Table
        } else {
            ObjectKind::View
        }),
        columns,
        comment: relation.comment,
        estimated_rows: relation.estimated_rows,
        has_no_locator,
        ..TableStructure::default()
    };
    if relation.is_table {
        add_constraints(rows, table, &mut structure)?;
        structure.indexes = indexes(rows, table)?;
        structure.triggers = triggers(rows, table)?;
    }
    Ok(Some(structure))
}

fn columns(rows: &Rows<'_>, table: &ObjectRef) -> Result<Vec<ColumnInfo>, DbError> {
    let found = rows(&about(LIST_COLUMNS, table))?;
    Ok(found
        .into_iter()
        .map(|row| {
            let mut row = row.into_iter();
            let name = text(&mut row);
            let type_name = text(&mut row);
            let nullable = text(&mut row) == "true";
            let default = row.next().flatten();
            let comment = row.next().flatten();
            let is_generated = text(&mut row) == "ALWAYS";
            let (default, generated) = match default {
                Some(expression) if is_generated => (
                    None,
                    Some(Generated {
                        expression,
                        stored: false,
                    }),
                ),
                default => (default, None),
            };
            ColumnInfo {
                number: None,
                name,
                type_class: type_class(&type_name),
                enum_values: enum_labels(&type_name),
                loses_type: loses_its_type(&type_name),
                type_name,
                orderable: true,
                loses_type: false,
                nullable,
                default,
                identity: None,
                generated,
                comment,
            }
        })
        .collect())
}

fn add_constraints(rows: &Rows<'_>, table: &ObjectRef, structure: &mut TableStructure) -> Result<(), DbError> {
    for row in rows(&about(LIST_CONSTRAINTS, table))? {
        let mut row = row.into_iter();
        let kind = text(&mut row);
        let name = text(&mut row);
        let definition = text(&mut row);
        let columns = names(&text(&mut row));
        let referenced = text(&mut row);
        let referenced_columns = names(&text(&mut row));
        let holder = ObjectRef::new(table.schema.as_deref(), &text(&mut row));
        if kind == "FOREIGN KEY" {
            let key = ForeignKey {
                name,
                columns,
                referenced_table: ObjectRef::new(table.schema.as_deref(), &referenced),
                referenced_columns,
                on_update: ReferentialAction::NoAction,
                on_delete: ReferentialAction::NoAction,
                table: holder,
            };
            if key.referenced_table == *table {
                structure.referenced_by.push(key.clone());
            }
            if key.table == *table {
                structure.foreign_keys.push(key);
            }
            continue;
        }
        if holder != *table {
            continue;
        }
        match kind.as_str() {
            "PRIMARY KEY" => structure.primary_key = Some(Key { name, columns }),
            "UNIQUE" => structure.unique_keys.push(Key { name, columns }),
            "CHECK" => structure.checks.push(Check { name, definition }),
            _ => {}
        }
    }
    Ok(())
}

fn indexes(rows: &Rows<'_>, table: &ObjectRef) -> Result<Vec<Index>, DbError> {
    let found = rows(&about(LIST_INDEXES, table))?;
    Ok(found
        .into_iter()
        .map(|row| {
            let mut row = row.into_iter();
            Index {
                name: text(&mut row),
                unique: text(&mut row) == "true",
                primary: text(&mut row) == "true",
                columns: names(&text(&mut row)).into_iter().map(indexed_column).collect(),
                valid: true,
                method: "ART".to_owned(),
                predicate: None,
                definition: text(&mut row),
            }
        })
        .collect())
}

/// The name of a column, which DuckDB quotes where it must, or the expression as it is.
fn indexed_column(written: String) -> String {
    match unquoted(&written, '"') {
        Some((name, "")) => name,
        _ => written,
    }
}

fn triggers(rows: &Rows<'_>, table: &ObjectRef) -> Result<Vec<Trigger>, DbError> {
    let found = rows(&about(LIST_TRIGGERS, table))?;
    Ok(found
        .into_iter()
        .map(|row| {
            let mut row = row.into_iter();
            Trigger {
                name: text(&mut row),
                timing: match text(&mut row).to_ascii_uppercase().as_str() {
                    "BEFORE" => TriggerTiming::Before,
                    "INSTEAD OF" => TriggerTiming::InsteadOf,
                    _ => TriggerTiming::After,
                },
                events: vec![match text(&mut row).to_ascii_uppercase().as_str() {
                    "INSERT" => TriggerEvent::Insert,
                    "DELETE" => TriggerEvent::Delete,
                    _ => TriggerEvent::Update,
                }],
                for_each_row: text(&mut row).eq_ignore_ascii_case("ROW"),
                function: None,
                enabled: true,
                definition: text(&mut row),
            }
        })
        .collect())
}

/// The statement that creates a view, a table or a macro.
pub fn definition(rows: &Rows<'_>, object: &SchemaObject) -> Result<Option<String>, DbError> {
    if object.kind != ObjectKind::Function {
        return Ok(relation(rows, &object.object)?.map(|relation| relation.sql));
    }
    for row in rows(&about(FIND_MACRO, &object.object))? {
        let mut row = row.into_iter();
        let returns_rows = text(&mut row) == "table_macro";
        let body = text(&mut row);
        let arguments = row.next().flatten();
        if object.arguments.is_some() && object.arguments != arguments {
            continue;
        }
        let parameters: Vec<String> = names(&text(&mut row))
            .iter()
            .map(|name| DuckDbDialect.quote_ident(name))
            .collect();
        return Ok(Some(format!(
            "{}CREATE MACRO {}({}) AS {}{body};",
            if parameters.is_empty() {
                ""
            } else {
                "-- DuckDB does not tell the default values of the parameters.\n"
            },
            DuckDbDialect.qualified(&object.object),
            parameters.join(", "),
            if returns_rows { "TABLE " } else { "" },
        )));
    }
    Ok(None)
}

/// The statements that create `object` with its indexes, triggers and comments, as DuckDB writes them.
pub fn create_statement(rows: &Rows<'_>, object: &ObjectRef) -> Result<Option<String>, DbError> {
    let object = &ObjectRef::new(Some(schema_of(object)), &object.name);
    let Some(relation) = relation(rows, object)? else {
        return Ok(None);
    };
    let mut parts = Vec::new();
    let mut comments = Vec::new();
    let whole = DuckDbDialect.qualified(object);
    let kind = if relation.is_table { "TABLE" } else { "VIEW" };
    if let Some(comment) = &relation.comment {
        comments.push(format!("COMMENT ON {kind} {whole} IS {};", text_literal(comment)));
    }
    for column in columns(rows, object)? {
        if let Some(comment) = &column.comment {
            let name = DuckDbDialect.quote_ident(&column.name);
            comments.push(format!(
                "COMMENT ON COLUMN {whole}.{name} IS {};",
                text_literal(comment)
            ));
        }
    }
    if relation.is_table {
        parts.push("-- DuckDB does not keep the names given to constraints in this text.".to_owned());
    }
    if schema_of(object) == MAIN {
        parts.push("-- DuckDB leaves out the schema main.".to_owned());
    }
    let mut statements = vec![relation.sql];
    if relation.is_table {
        statements.extend(indexes(rows, object)?.into_iter().map(|index| index.definition));
        statements.extend(triggers(rows, object)?.into_iter().map(|trigger| trigger.definition));
    }
    statements.extend(comments);
    parts.extend(statements.into_iter().map(|sql| ended(&sql)));
    Ok(Some(parts.join("\n\n")))
}

fn ended(sql: &str) -> String {
    format!("{};", sql.trim_end().trim_end_matches(';'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row<const N: usize>(values: [Option<&str>; N]) -> Vec<Option<String>> {
        values.into_iter().map(|value| value.map(str::to_owned)).collect()
    }

    #[test]
    fn a_name_in_a_query_is_a_literal() {
        let sql = about("{schema}.{name}", &ObjectRef::new(None, "o'k"));
        assert_eq!(sql, "'main'.'o''k'");
        let sql = about("{schema}.{name}", &ObjectRef::new(Some("{name}"), "{schema}"));
        assert_eq!(sql, "'{name}'.'{schema}'");
    }

    #[test]
    fn an_indexed_column_loses_its_quotes_and_an_expression_stays() {
        for (written, shown) in [
            ("a", "a"),
            ("\"with \"\"space\"", "with \"space"),
            ("((a + 1))", "((a + 1))"),
            ("\"a\" + \"b\"", "\"a\" + \"b\""),
        ] {
            assert_eq!(indexed_column(written.to_owned()), shown);
        }
    }

    #[test]
    fn a_key_that_points_at_its_own_table_is_on_both_sides() {
        let table = ObjectRef::new(Some("main"), "staff");
        let rows = |_: &str| {
            Ok(vec![
                row([
                    Some("FOREIGN KEY"),
                    Some("staff_boss"),
                    Some(""),
                    Some("[\"boss\"]"),
                    Some("staff"),
                    Some("[\"id\"]"),
                    Some("staff"),
                ]),
                row([
                    Some("PRIMARY KEY"),
                    Some("other_pkey"),
                    Some(""),
                    Some("[\"id\"]"),
                    None,
                    None,
                    Some("other"),
                ]),
            ])
        };
        let mut structure = TableStructure::default();
        add_constraints(&rows, &table, &mut structure).expect("the constraints");
        assert_eq!(structure.foreign_keys, structure.referenced_by);
        assert_eq!(structure.foreign_keys[0].columns, ["boss"]);
        assert_eq!(structure.primary_key, None);
    }

    #[test]
    fn a_macro_is_created_with_the_arguments_that_were_asked_for() {
        let rows = |_: &str| {
            Ok(vec![
                row([Some("macro"), Some("1"), Some(""), Some("[]")]),
                row([Some("table_macro"), Some("SELECT a"), Some("a"), Some("[\"a\"]")]),
            ])
        };
        let object = |arguments: &str| SchemaObject {
            object: ObjectRef::new(Some("main"), "f"),
            kind: ObjectKind::Function,
            estimated_rows: None,
            comment: None,
            arguments: Some(arguments.to_owned()),
        };
        assert_eq!(
            definition(&rows, &object("")),
            Ok(Some("CREATE MACRO \"main\".\"f\"() AS 1;".to_owned()))
        );
        let table = definition(&rows, &object("a")).expect("a macro").unwrap_or_default();
        assert!(
            table.ends_with("CREATE MACRO \"main\".\"f\"(\"a\") AS TABLE SELECT a;"),
            "{table}"
        );
    }
}
