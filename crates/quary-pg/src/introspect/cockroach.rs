//! What CockroachDB adds to a table for itself, which a query on the table does not show: a `rowid`
//! for one without a primary key, a shard column of a hash-sharded key, and what is made with them.

use postgres::Client;
use postgres::types::Type;

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::ObjectRef;
use quary_core::schema::{ColumnInfo, TableStructure};
use quary_core::type_class::TypeClass;

use super::{find_table, get, queries, shown};
use crate::dialect::CockroachDialect;
use crate::server::Family;
use crate::session::describe;

/// The types no index can order, by the start of their name.
const UNORDERED: [&str; 3] = ["tsvector", "tsquery", "vector"];

/// What the server itself writes, which leaves out the triggers.
pub fn create_statement(client: &mut Client, object: &ObjectRef) -> Result<String, DbError> {
    let found = find_table(client, Family::Cockroach, object)?;
    let oid: u32 = get(&found, 0)?;
    let sql = format!("SHOW CREATE TABLE {}", CockroachDialect.qualified(object));
    let mut statements = vec![shown(client, &sql, 1)?];
    for trigger in client
        .query_typed(queries::TRIGGERS, &[(&oid, Type::OID)])
        .map_err(describe)?
    {
        statements.push(get(&trigger, 5)?);
    }
    Ok(joined(&statements))
}

/// `statements` with one `;` after each, whether the server wrote it or not.
fn joined(statements: &[String]) -> String {
    let ended: Vec<String> = statements
        .iter()
        .map(|sql| format!("{};\n", sql.trim_end().trim_end_matches(';')))
        .collect();
    ended.join("\n")
}

/// CockroachDB lists no operator classes, so whether a column sorts goes by its type.
pub fn orderable(column: &ColumnInfo) -> bool {
    column.type_class != TypeClass::Other || !UNORDERED.iter().any(|name| column.type_name.starts_with(name))
}

/// Takes the `hidden` columns out of the keys, indexes and checks. A column that spreads a key over
/// shards goes alone, since the rest of the key is as unique without it. Any other goes with whatever is
/// made of it, and so does a key over a column the table does not show, such as the one behind an
/// expression.
pub fn leave_out(structure: &mut TableStructure, hidden: &[String]) {
    let shards: Vec<&String> = hidden.iter().filter(|name| is_shard(name)).collect();
    let shown: Vec<&String> = structure.columns.iter().map(|column| &column.name).collect();
    let is_key = |columns: &mut Vec<String>| {
        columns.retain(|name| !shards.contains(&name));
        !columns.is_empty() && columns.iter().all(|name| shown.contains(&name))
    };
    if structure
        .primary_key
        .as_mut()
        .is_some_and(|key| !is_key(&mut key.columns))
    {
        structure.primary_key = None;
    }
    structure.unique_keys.retain_mut(|key| is_key(&mut key.columns));
    structure.indexes.retain_mut(|index| {
        index.columns.retain(|name| !shards.contains(&name));
        !index.columns.is_empty() && !index.columns.iter().any(|name| hidden.contains(name))
    });
    structure
        .checks
        .retain(|check| !shards.iter().any(|name| check.definition.contains(name.as_str())));
}

/// Whether the server made the column to spread a key: `crdb_internal_id_shard_16`.
fn is_shard(name: &str) -> bool {
    let count = name
        .strip_prefix("crdb_internal_")
        .and_then(|rest| rest.rsplit_once("_shard_"));
    count.is_some_and(|(_, count)| !count.is_empty() && count.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quary_core::schema::{Check, Index, Key};

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn columns(names: &[&str]) -> Vec<ColumnInfo> {
        names
            .iter()
            .map(|name| ColumnInfo {
                name: (*name).to_owned(),
                number: None,
                type_name: "integer".to_owned(),
                type_class: TypeClass::Number,
                orderable: true,
                loses_type: false,
                nullable: false,
                default: None,
                identity: None,
                generated: None,
                comment: None,
                enum_values: Vec::new(),
            })
            .collect()
    }

    fn key(columns: &[&str]) -> Key {
        Key {
            name: "k".to_owned(),
            columns: names(columns),
        }
    }

    fn index(columns: &[&str]) -> Index {
        Index {
            name: "i".to_owned(),
            unique: true,
            primary: true,
            valid: true,
            method: "prefix".to_owned(),
            columns: names(columns),
            predicate: None,
            definition: String::new(),
        }
    }

    #[test]
    fn every_statement_ends_once() {
        assert_eq!(joined(&["CREATE TABLE t ();".to_owned()]), "CREATE TABLE t ();\n");
        assert_eq!(joined(&names(&["A;", "B"])), "A;\n\nB;\n");
    }

    #[test]
    fn a_table_without_a_key_does_not_show_the_one_the_server_made() {
        let mut structure = TableStructure {
            columns: columns(&["code"]),
            primary_key: Some(key(&["rowid"])),
            unique_keys: vec![key(&["code"])],
            indexes: vec![index(&["rowid"]), index(&["code"])],
            ..TableStructure::default()
        };
        leave_out(&mut structure, &names(&["rowid"]));
        assert_eq!(structure.primary_key, None);
        assert_eq!(structure.unique_keys, [key(&["code"])]);
        assert_eq!(structure.indexes, [index(&["code"])]);
    }

    #[test]
    fn a_sharded_key_is_the_one_the_user_declared() {
        let shard = "crdb_internal_id_shard_16";
        let mut structure = TableStructure {
            columns: columns(&["id"]),
            primary_key: Some(key(&[shard, "id"])),
            indexes: vec![index(&[shard, "id"])],
            checks: vec![Check {
                name: "check_shard".to_owned(),
                definition: format!("CHECK (({shard} IN (0, 1)))"),
            }],
            ..TableStructure::default()
        };
        leave_out(&mut structure, &names(&[shard]));
        assert_eq!(structure.primary_key, Some(key(&["id"])));
        assert_eq!(structure.indexes, [index(&["id"])]);
        assert!(structure.checks.is_empty());
    }

    #[test]
    fn a_key_over_an_expression_is_not_one_over_its_other_columns() {
        for internal in [
            "........pg.dropped.3........",
            "crdb_internal_idx_expr",
            "crdb_internal_a_shard_",
            "crdb_internal_a_shard_x",
        ] {
            for hidden in [&[][..], &[internal][..]] {
                let mut structure = TableStructure {
                    columns: columns(&["a", "b"]),
                    unique_keys: vec![key(&["a", internal]), key(&["b"])],
                    ..TableStructure::default()
                };
                leave_out(&mut structure, &names(hidden));
                assert_eq!(structure.unique_keys, [key(&["b"])], "{internal}");
            }
        }
    }
}
