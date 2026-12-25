//! The definition of a view, a routine or a trigger as a statement that can be edited and run
//! again: what the server writes under [`EDITABLE`], with what a replace would
//! reset added to it, and what a replace cannot do.

use postgres::{Client, Row};

use quary_core::dialect::Dialect;
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{DefinitionTarget, EditableDefinition, SchemaObject};

use crate::dialect::PgDialect;
use crate::session::describe;

use super::decode::object_kind;
use super::{create_statement, get, view_statement};

/// The settings an editable text is read under, for the transaction or savepoint they are set in: as
/// [`PORTABLE`](super::PORTABLE), with two differences, since this text runs on the session that reads
/// it. `standard_conforming_strings` stays the session's own, because a constant with a backslash is
/// written the way that setting reads it back. `TimeZone` is fixed, so that two sessions in different
/// zones read the same text.
pub const EDITABLE: &str = "SET LOCAL search_path = ''; SET LOCAL datestyle = 'ISO'; \
    SET LOCAL intervalstyle = 'postgres'; SET LOCAL extra_float_digits = 3; SET LOCAL bytea_output = 'hex'; \
    SET LOCAL TimeZone = 'UTC'; SET LOCAL quote_all_identifiers = off";

/// The first four columns are the ones [`notes`] reads.
const VIEW: &str = "\
SELECT quote_ident(pg_get_userbyid(c.relowner)), pg_has_role(c.relowner, 'USAGE'),
  (SELECT quote_ident(x.extname) FROM pg_depend d JOIN pg_extension x ON x.oid = d.refobjid
   WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e'
     AND d.refclassid = 'pg_extension'::regclass),
  c.relkind::text, pg_get_viewdef(c.oid, true),
  ARRAY(
    SELECT quote_ident(o.option_name) || '=' || quote_literal(o.option_value)
    FROM pg_options_to_table(c.reloptions) o
  )
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('v', 'm')";

const ROUTINE: &str = "\
SELECT quote_ident(pg_get_userbyid(p.proowner)), pg_has_role(p.proowner, 'USAGE'),
  (SELECT quote_ident(x.extname) FROM pg_depend d JOIN pg_extension x ON x.oid = d.refobjid
   WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'e'
     AND d.refclassid = 'pg_extension'::regclass),
  p.prokind::text, CASE WHEN p.prokind <> 'a' THEN pg_get_functiondef(p.oid) END, l.lanname::text,
  ARRAY(
    SELECT quote_ident(x.extname) FROM pg_depend d JOIN pg_extension x ON x.oid = d.refobjid
    WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid AND d.deptype = 'x'
      AND d.refclassid = 'pg_extension'::regclass
  )
FROM pg_proc p
JOIN pg_namespace n ON n.oid = p.pronamespace
JOIN pg_language l ON l.oid = p.prolang
WHERE n.nspname = $1 AND p.proname = $2 AND pg_get_function_identity_arguments(p.oid) = $3";

const TRIGGER: &str = "\
SELECT pg_get_triggerdef(t.oid), t.tgenabled::text, t.tgconstraint <> 0,
  (SELECT quote_ident(un.nspname) || '.' || quote_ident(uc.relname)
   FROM pg_trigger up JOIN pg_class uc ON uc.oid = up.tgrelid JOIN pg_namespace un ON un.oid = uc.relnamespace
   WHERE up.oid = t.tgparentid),
  has_table_privilege(c.oid, 'TRIGGER'), t.oid, pg_has_role(c.relowner, 'USAGE'),
  quote_ident(pg_get_userbyid(c.relowner)),
  ARRAY(
    SELECT quote_ident(x.extname) FROM pg_depend d JOIN pg_extension x ON x.oid = d.refobjid
    WHERE d.classid = 'pg_trigger'::regclass AND d.objid = t.oid AND d.deptype = 'x'
      AND d.refclassid = 'pg_extension'::regclass
  ),
  current_setting('server_version_num')::integer < 140000
FROM pg_trigger t
JOIN pg_class c ON c.oid = t.tgrelid
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = $1 AND c.relname = $2 AND t.tgname = $3 AND NOT t.tgisinternal";

/// The copies a trigger has on the partitions of its table, at every level, that fire otherwise than
/// the trigger they come from, the ones nearest to the table first.
const PARTITIONS: &str = "\
WITH RECURSIVE clones AS (
  SELECT t.oid, t.tgrelid, t.tgname, t.tgenabled, parent.tgenabled AS above, 1 AS level
  FROM pg_trigger t JOIN pg_trigger parent ON parent.oid = t.tgparentid WHERE parent.oid = $1
  UNION ALL
  SELECT t.oid, t.tgrelid, t.tgname, t.tgenabled, parent.tgenabled, parent.level + 1
  FROM pg_trigger t JOIN clones parent ON parent.oid = t.tgparentid
)
SELECT quote_ident(n.nspname) || '.' || quote_ident(c.relname), quote_ident(clones.tgname::text),
  clones.tgenabled::text
FROM clones JOIN pg_class c ON c.oid = clones.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE clones.tgenabled <> clones.above
ORDER BY clones.level, 1";

const NAMED_VIEW: &str = "\
SELECT 'r' || c.relkind::text, NULL::text, NULL::text
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('v', 'm')";

const NAMED_ROUTINE: &str = "\
SELECT 'p' || p.prokind::text, pg_get_function_identity_arguments(p.oid), pg_get_function_result(p.oid)
FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
WHERE n.nspname = $1 AND p.proname = $2 AND p.prokind IN ('f', 'p')
ORDER BY age(p.xmin), p.oid DESC";

const REPLACE_VIEW: &str = "Saving replaces the view, which keeps its rights, its comment and what depends on it. \
    A replace can add columns at the end, but not remove, rename, reorder or retype one.";
const RECREATE_VIEW: &str = "Dropping the view and creating it again would lose its rights, comments, triggers, rules \
    and column defaults. The new one would belong to you and read its tables with your rights. It is refused while \
    something depends on it, unless CASCADE drops that too.";

const KEEP_MATERIALIZED: &str = "Postgres cannot replace a materialized view: saving fails while it exists. \
    It would have to be dropped first.";
const RECREATE_MATERIALIZED: &str = "Dropping it and creating it again would lose its rights and whatever the comment \
    at the top names, and read its rows again, with your rights: the new one would belong to you. It is refused \
    while something depends on it, unless CASCADE drops that too.";

const RECREATE_TRIGGER: &str = "Dropping the trigger and creating it again would lose its comment, and rows that change \
    in between do not fire it.";

/// The definition of `target`, `None` when nothing has that name. The caller has set
/// [`EDITABLE`].
pub fn editable(client: &mut Client, target: &DefinitionTarget) -> Result<Option<EditableDefinition>, DbError> {
    match target {
        DefinitionTarget::Object(object) if object.kind.is_view() => view(client, &object.object),
        DefinitionTarget::Object(object) if object.kind.is_routine() => routine(client, object),
        DefinitionTarget::Object(object) => Err(DbError::new(format!(
            "{} has no definition to edit",
            PgDialect.qualified(&object.object)
        ))),
        DefinitionTarget::Trigger { table, name } => trigger(client, table, name),
    }
}

fn schema_of(object: &ObjectRef) -> &str {
    object.schema.as_deref().unwrap_or("public")
}

fn view(client: &mut Client, object: &ObjectRef) -> Result<Option<EditableDefinition>, DbError> {
    let Some(row) = client
        .query_opt(VIEW, &[&schema_of(object), &object.name])
        .map_err(describe)?
    else {
        return Ok(None);
    };
    let notes = notes(&row, "view")?;
    if get::<String>(&row, 3)? == "m" {
        return Ok(Some(EditableDefinition {
            sql: create_statement(client, object)?,
            about: KEEP_MATERIALIZED.to_owned(),
            recreate: RECREATE_MATERIALIZED.to_owned(),
            notes,
            as_of_transaction: false,
        }));
    }
    let name = PgDialect.qualified(object);
    let statement = view_statement(
        ObjectKind::View,
        &name,
        &get::<Vec<String>>(&row, 5)?,
        &get::<String>(&row, 4)?,
    );
    Ok(Some(EditableDefinition {
        sql: replacing(&statement, "VIEW"),
        about: REPLACE_VIEW.to_owned(),
        recreate: RECREATE_VIEW.to_owned(),
        notes,
        as_of_transaction: false,
    }))
}

fn routine(client: &mut Client, object: &SchemaObject) -> Result<Option<EditableDefinition>, DbError> {
    let arguments = object.arguments.as_deref().unwrap_or_default();
    let Some(row) = client
        .query_opt(ROUTINE, &[&schema_of(&object.object), &object.object.name, &arguments])
        .map_err(describe)?
    else {
        return Ok(None);
    };
    let Some(text) = get::<Option<String>>(&row, 4)? else {
        return Err(DbError::new(format!(
            "{} is an aggregate now, and Postgres writes no definition of one",
            PgDialect.qualified(&object.object)
        )));
    };
    let (what, cannot) = match get::<String>(&row, 3)?.as_str() {
        "p" => ("procedure", "the names of its arguments"),
        _ => ("function", "what it returns or the names of its arguments"),
    };
    let mut notes = notes(&row, what)?;
    if matches!(get::<String>(&row, 5)?.as_str(), "c" | "internal") {
        notes.push("It is written in C: its source is not on the server, and this only declares it.".to_owned());
    }
    notes.extend(extension_note(&get::<Vec<String>>(&row, 6)?));
    Ok(Some(EditableDefinition {
        sql: format!("{};", text.trim_end().trim_end_matches(';')),
        about: format!(
            "Saving replaces the {what}, which keeps its rights, its comment and what depends on it. A \
             replace cannot change {cannot}, nor take away an argument's default. With other argument types it \
             makes a second {what}."
        ),
        recreate: format!(
            "Dropping the {what} and creating it again would lose its rights and comment. The new one would belong \
             to you, run with your rights if it is SECURITY DEFINER, and be open to everyone until you revoke that. \
             It is refused while something depends on it, unless CASCADE drops that too."
        ),
        notes,
        as_of_transaction: false,
    }))
}

fn trigger(client: &mut Client, table: &ObjectRef, name: &str) -> Result<Option<EditableDefinition>, DbError> {
    let Some(row) = client
        .query_opt(TRIGGER, &[&schema_of(table), &table.name, &name])
        .map_err(describe)?
    else {
        return Ok(None);
    };
    let statement: String = get(&row, 0)?;
    let parent: Option<String> = get(&row, 3)?;
    let mut notes = Vec::new();
    if !get::<bool>(&row, 4)? {
        notes.push("You do not have the TRIGGER right on its table, so the server will refuse a change.".to_owned());
    }
    let (sql, about) = if let Some(parent) = parent {
        let about = format!(
            "This trigger comes from the one on {parent}, and Postgres refuses to replace it here: edit that one."
        );
        (format!("{statement};"), about)
    } else if get(&row, 2)? {
        let about = "Postgres cannot replace a constraint trigger: saving fails while it exists. It would have \
                     to be dropped first.";
        (format!("{statement};"), about.to_owned())
    } else {
        if get::<bool>(&row, 9)? {
            notes.push(
                "This server is older than Postgres 14, the first that can replace a trigger, so saving fails."
                    .to_owned(),
            );
        }
        let mut sql = replacing(&format!("{statement};"), "TRIGGER");
        let restored = firing_again(client, &row, table, name)?;
        if !restored.is_empty() {
            sql.push_str(&format!("\n\n{}", restored.join("\n")));
            notes.push(
                "A replace makes a trigger fire like a new one, on every partition too. The statements after it set \
                 that back, in the same transaction when you save."
                    .to_owned(),
            );
            if !get::<bool>(&row, 6)? {
                let owner: String = get(&row, 7)?;
                notes.push(format!(
                    "Only {owner}, who owns the table, can set that back, so the server will refuse the whole save."
                ));
            }
        }
        notes.extend(extension_note(&get::<Vec<String>>(&row, 8)?));
        let about = "Saving replaces the trigger, which keeps its comment.";
        (sql, about.to_owned())
    };
    Ok(Some(EditableDefinition {
        sql,
        about,
        recreate: RECREATE_TRIGGER.to_owned(),
        notes,
        as_of_transaction: false,
    }))
}

/// The statements that make the trigger of [`TRIGGER`]'s `row` fire as it does now after a replace,
/// which makes it and its copies on the partitions fire as new ones. The one for a partitioned table
/// reaches its partitions as well, so only those that differ from the level above get their own.
fn firing_again(client: &mut Client, row: &Row, table: &ObjectRef, name: &str) -> Result<Vec<String>, DbError> {
    let mut statements = Vec::new();
    let own: String = get(row, 1)?;
    if own != "O" {
        statements.push(firing(&PgDialect.qualified(table), &PgDialect.quote_ident(name), &own));
    }
    let oid: u32 = get(row, 5)?;
    for copy in client.query(PARTITIONS, &[&oid]).map_err(describe)? {
        let [partition, name, state] = [get::<String>(&copy, 0)?, get(&copy, 1)?, get(&copy, 2)?];
        statements.push(firing(&partition, &name, &state));
    }
    Ok(statements)
}

/// The statement that makes a trigger, both names quoted, fire as one whose `tgenabled` is `code`.
fn firing(table: &str, trigger: &str, code: &str) -> String {
    let action = match code {
        "D" => "DISABLE",
        "R" => "ENABLE REPLICA",
        "A" => "ENABLE ALWAYS",
        _ => "ENABLE",
    };
    format!("ALTER TABLE {table} {action} TRIGGER {trigger};")
}

/// What to know of an object that is dropped with the `extensions` it was made to depend on.
fn extension_note(extensions: &[String]) -> Option<String> {
    (!extensions.is_empty()).then(|| {
        format!(
            "It DEPENDS ON EXTENSION {}: a replace takes that away, and an ALTER sets it again.",
            extensions.join(", ")
        )
    })
}

/// The views or routines called `name` in `schema` that a `CREATE` of `kind` can have made, the one
/// changed last first. The caller has set [`EDITABLE`], which the arguments are looked up under.
pub fn named(client: &mut Client, schema: &str, name: &str, kind: ObjectKind) -> Result<Vec<SchemaObject>, DbError> {
    let query = if kind.is_routine() { NAMED_ROUTINE } else { NAMED_VIEW };
    let mut found = Vec::new();
    for row in client.query(query, &[&schema, &name]).map_err(describe)? {
        let Some(kind) = object_kind(&get::<String>(&row, 0)?) else {
            continue;
        };
        found.push(SchemaObject {
            object: ObjectRef::new(Some(schema), name),
            kind,
            estimated_rows: None,
            comment: None,
            arguments: get(&row, 1)?,
            returns: get(&row, 2)?,
        });
    }
    Ok(found)
}

/// `CREATE <what> …` as `CREATE OR REPLACE <what> …`.
fn replacing(statement: &str, what: &str) -> String {
    match statement.strip_prefix(&format!("CREATE {what} ")) {
        Some(rest) => format!("CREATE OR REPLACE {what} {rest}"),
        None => statement.to_owned(),
    }
}

/// What the first three columns of [`VIEW`] and [`ROUTINE`] say: the owner, whether the user acts for
/// it, and the extension the object belongs to.
fn notes(row: &Row, what: &str) -> Result<Vec<String>, DbError> {
    let owner: String = get(row, 0)?;
    let is_owner: bool = get(row, 1)?;
    let extension: Option<String> = get(row, 2)?;
    let mut notes = Vec::new();
    if !is_owner {
        notes.push(format!(
            "It belongs to {owner}, so the server will refuse a change by anyone else."
        ));
    }
    if let Some(extension) = extension {
        notes.push(format!(
            "The {what} is part of the extension {extension}: an update of the extension can undo your change, and a \
             dump leaves it out."
        ));
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_create_becomes_a_replace_only_where_postgres_has_one() {
        assert_eq!(
            replacing("CREATE VIEW \"a\".\"v\" AS SELECT 1;", "VIEW"),
            "CREATE OR REPLACE VIEW \"a\".\"v\" AS SELECT 1;"
        );
        let constraint = "CREATE CONSTRAINT TRIGGER t AFTER INSERT ON o EXECUTE FUNCTION f();";
        assert_eq!(replacing(constraint, "TRIGGER"), constraint);
    }

    #[test]
    fn each_way_a_trigger_can_fire_has_its_statement() {
        for (code, action) in [
            ("O", "ENABLE"),
            ("D", "DISABLE"),
            ("R", "ENABLE REPLICA"),
            ("A", "ENABLE ALWAYS"),
        ] {
            let expected = format!("ALTER TABLE \"a\".\"o\" {action} TRIGGER \"t\";");
            assert_eq!(firing("\"a\".\"o\"", "\"t\"", code), expected);
        }
    }
}
