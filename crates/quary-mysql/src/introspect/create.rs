//! The `CREATE` statements a server writes, read on a connection without a database and with an empty
//! `sql_mode`, so that a name from another database comes with it and quotes are backticks.

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::SchemaObject;

use super::{Fields, Found, find};
use crate::ask::rows;
use crate::dialect::MYSQL;
use crate::wire::Connection;

const DELIMITER: &str = ";;";

/// The words of an `sql_mode` that change how a statement is read.
const READING_MODES: [&str; 5] = [
    "ANSI_QUOTES",
    "NO_BACKSLASH_ESCAPES",
    "PIPES_AS_CONCAT",
    "HIGH_NOT_PRECEDENCE",
    "IGNORE_SPACE",
];

/// The text that creates a view, function or procedure.
pub(crate) fn definition(connection: &mut Connection, object: &SchemaObject) -> Result<String, DbError> {
    let (what, column) = match object.kind {
        ObjectKind::View => ("VIEW", 1),
        ObjectKind::Function => ("FUNCTION", 2),
        ObjectKind::Procedure => ("PROCEDURE", 2),
        _ => {
            let name = MYSQL.qualified(&object.object);
            return Err(DbError::new(format!("{name} has no definition to show")));
        }
    };
    shown(connection, what, column, &object.object)
}

/// What `SHOW CREATE` has in its `column`. A server that keeps the text from a user leaves it empty.
fn shown(connection: &mut Connection, what: &str, column: usize, object: &ObjectRef) -> Result<String, DbError> {
    let name = MYSQL.qualified(object);
    let answer = rows(connection, &format!("SHOW CREATE {what} {name}"))?;
    let text = answer
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().nth(column).flatten());
    text.ok_or_else(|| {
        let right = if connection.is_mariadb() {
            "SHOW CREATE ROUTINE"
        } else {
            "SHOW_ROUTINE"
        };
        DbError {
            hint: Some(format!("The user needs the privilege {right}.")),
            ..DbError::new(format!("the server does not let this user read the text of {name}"))
        }
    })
}

/// The statements that create a table with its triggers, or a view, again.
pub(crate) fn create_statement(connection: &mut Connection, object: &ObjectRef) -> Result<String, DbError> {
    let found = find(connection, object)?;
    if found.kind == ObjectKind::View {
        return Ok(format!("{};\n", shown(connection, "VIEW", 1, object)?));
    }
    let text = shown(connection, "TABLE", 1, object)?;
    let named = ObjectRef::new(Some(&found.schema), &object.name);
    let table = qualified(&text, &named).ok_or_else(|| {
        let name = MYSQL.qualified(object);
        DbError::new(format!("the statement that creates {name} cannot be read"))
    })?;
    Ok(written(&table, &triggers(connection, &named, &found)?))
}

struct CreateTrigger {
    name: String,
    sql: String,
    /// The [`READING_MODES`] it was written under.
    modes: String,
}

/// Built from its parts, since a server shows a trigger as it was typed, with or without its database.
fn triggers(connection: &mut Connection, on: &ObjectRef, found: &Found) -> Result<Vec<CreateTrigger>, DbError> {
    let sql = format!(
        "SELECT trigger_name, definer, action_timing, event_manipulation, action_statement, sql_mode \
         FROM information_schema.triggers WHERE {} ORDER BY event_manipulation, action_timing, action_order",
        found.is(on, "event_object_schema", "event_object_table")
    );
    let read = |row| {
        let mut row = Fields::of(row);
        let name = row.text();
        let trigger = ObjectRef {
            name: name.clone(),
            ..on.clone()
        };
        let sql = format!(
            "CREATE {}TRIGGER {} {} {} ON {}\nFOR EACH ROW {}",
            definer(&row.text()),
            MYSQL.qualified(&trigger),
            row.text(),
            row.text(),
            MYSQL.qualified(on),
            row.text()
        );
        CreateTrigger {
            name,
            sql,
            modes: reading_modes(&row.text()),
        }
    };
    Ok(rows(connection, &sql)?.into_iter().map(read).collect())
}

/// `CREATE TABLE` with the table's database in it.
fn qualified(text: &str, table: &ObjectRef) -> Option<String> {
    let bare = format!("CREATE TABLE {}", MYSQL.quote_ident(&table.name));
    let rest = text.strip_prefix(&bare)?;
    Some(format!("CREATE TABLE {}{rest}", MYSQL.qualified(table)))
}

/// The clause for `user@host`, whose host never holds an `@`.
fn definer(account: &str) -> String {
    let quote = |name| MYSQL.quote_ident(name);
    match account.rsplit_once('@') {
        Some((user, host)) => format!("DEFINER={}@{} ", quote(user), quote(host)),
        None => String::new(),
    }
}

fn reading_modes(sql_mode: &str) -> String {
    let changes_reading = |mode: &&str| READING_MODES.contains(mode);
    sql_mode
        .split(',')
        .filter(changes_reading)
        .collect::<Vec<_>>()
        .join(",")
}

fn written(table: &str, triggers: &[CreateTrigger]) -> String {
    let mut sql = String::new();
    if table.contains('\\') {
        sql.push_str("-- Its texts double a backslash, which an sql_mode with NO_BACKSLASH_ESCAPES reads as two.\n");
    }
    for trigger in triggers.iter().filter(|trigger| !trigger.modes.is_empty()) {
        let name = MYSQL.quote_ident(&trigger.name).replace('\n', " ");
        sql.push_str(&format!(
            "-- The trigger {name} was written under sql_mode {}, which this leaves out.\n",
            trigger.modes
        ));
    }
    sql.push_str(table);
    sql.push_str(";\n");
    if !triggers.is_empty() {
        sql.push_str(&format!("\nDELIMITER {DELIMITER}\n"));
        for trigger in triggers {
            sql.push_str(&format!("{}{DELIMITER}\n", trigger.sql));
        }
        sql.push_str("DELIMITER ;\n");
    }
    sql
}

#[cfg(test)]
mod tests {
    use quary_core::split::{Flavor, split};

    use super::*;

    #[test]
    fn a_table_gets_its_database_and_nothing_else_changes() {
        let table = ObjectRef::new(Some("shop"), "or`ders");
        let text = "CREATE TABLE `or``ders` (\n  `a` int\n)";
        assert_eq!(
            qualified(text, &table).as_deref(),
            Some("CREATE TABLE `shop`.`or``ders` (\n  `a` int\n)")
        );
        assert_eq!(qualified("CREATE TEMPORARY TABLE `x` (a int)", &table), None);
    }

    #[test]
    fn the_statements_run_one_by_one_with_their_triggers() {
        let trigger = CreateTrigger {
            name: "touch".to_owned(),
            sql: "CREATE TRIGGER `shop`.`touch` BEFORE UPDATE ON `shop`.`t`\nFOR EACH ROW BEGIN SET NEW.a = 1; END"
                .to_owned(),
            modes: "ANSI_QUOTES".to_owned(),
        };
        let sql = written("CREATE TABLE `shop`.`t` (`a` int)", &[trigger]);
        assert!(sql.starts_with("-- The trigger `touch` was written under sql_mode ANSI_QUOTES"));
        let statements = split(&sql, Flavor::MySql);
        let texts: Vec<&str> = statements.iter().map(|statement| statement.text(&sql)).collect();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(texts[1].ends_with("END"), "{texts:?}");
        assert_eq!(written("CREATE TABLE t (a int)", &[]), "CREATE TABLE t (a int);\n");
    }

    #[test]
    fn a_definer_is_quoted_at_its_last_at_sign() {
        assert_eq!(definer("app@shop@%"), "DEFINER=`app@shop`@`%` ");
        assert_eq!(definer(""), "");
    }

    #[test]
    fn only_modes_that_change_the_reading_are_named() {
        assert_eq!(
            reading_modes("STRICT_TRANS_TABLES,ANSI_QUOTES,PIPES_AS_CONCAT"),
            "ANSI_QUOTES,PIPES_AS_CONCAT"
        );
        assert_eq!(reading_modes("STRICT_TRANS_TABLES"), "");
    }
}
