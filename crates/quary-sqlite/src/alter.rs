//! The changes to a structure that SQLite has a statement for.

use quary_core::alter::{Cost, NewColumn, NewIndex, Step, TableDraft, Unsupported, Written, common};
use quary_core::dialect::Dialect;
use quary_core::object::ObjectRef;
use quary_core::split::TokenKind;

use crate::ddl::Text;
use crate::dialect::SqliteDialect;

/// SQLite locks the whole database for others that write, and lets them read until the commit.
pub fn alter(table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
    let mut written = match step {
        Step::RenameTable(_) | Step::DropColumn(_) | Step::RenameColumn { .. } | Step::DropIndex(_) => {
            common(&SqliteDialect, table, step)?
        }
        Step::AddColumn(column) if can_add(column) => {
            let mut written = common(&SqliteDialect, table, step)?;
            for statement in &mut written {
                statement.cost = Cost::Brief;
            }
            written
        }
        Step::AddIndex(index) => vec![add_index(table, index).ok_or_else(|| step.unsupported())?],
        Step::CreateTable(draft) => {
            let draft = in_one_file(draft).ok_or_else(|| step.unsupported())?;
            common(&SqliteDialect, table, &Step::CreateTable(draft))?
        }
        _ => return Err(step.unsupported()),
    };
    if let Step::DropColumn(_) = step {
        for statement in &mut written {
            statement.cost = Cost::Rewrites;
        }
    }
    for statement in &mut written {
        statement.blocks_reads = false;
    }
    Ok(written)
}

/// Whether `ALTER TABLE` can add `column`, also to a table with rows: they all get its default without
/// being written, so that has to be a constant.
pub fn can_add(column: &NewColumn) -> bool {
    let has_value = match &column.default {
        Some(default) => match constant(default) {
            Some(Constant::Null) => column.nullable,
            Some(Constant::Value) => true,
            None => return false,
        },
        None => column.nullable || column.generated.is_some(),
    };
    has_value
        && column.fill.is_none()
        && column.identity.is_none()
        && column.comment.is_none()
        && column.generated.as_ref().is_none_or(|generated| !generated.stored)
}

enum Constant {
    Null,
    Value,
}

/// What `sql` is when SQLite takes it for a constant: a number, a string, a blob or a word for a value.
fn constant(sql: &str) -> Option<Constant> {
    let text = Text::of(sql);
    let signed = text.is_symbol(0, "+") || text.is_symbol(0, "-");
    let start = usize::from(signed);
    if let Some(end) = text.literal(start) {
        let is_number = !signed || text.tokens[start].kind != TokenKind::String && text.word(start) != "X";
        return (end == text.tokens.len() && is_number).then_some(Constant::Value);
    }
    match (text.tokens.len(), text.word(0).as_str()) {
        (1, "NULL") => Some(Constant::Null),
        (1, "TRUE" | "FALSE") => Some(Constant::Value),
        _ => None,
    }
}

/// The name of the schema belongs before the index, never before its table. An index needs a name.
fn add_index(table: &ObjectRef, index: &NewIndex) -> Option<Written> {
    let name = index.name.as_deref().filter(|_| index.method.is_none())?;
    let bare = NewIndex {
        name: None,
        ..index.clone()
    };
    let step = Step::AddIndex(bare);
    let written = common(&SqliteDialect, &ObjectRef::new(None, &table.name), &step).ok()?;
    let [written] = written.as_slice() else {
        return None;
    };
    let (start, rest) = written.sql.split_once(" ON ")?;
    let name = SqliteDialect.qualified(&ObjectRef::new(table.schema.as_deref(), name));
    Some(Written {
        sql: format!("{start} {name} ON {rest}"),
        ..written.clone()
    })
}

/// `draft` as SQLite can create it: without comments and numbered columns, which it has no word for,
/// and with foreign keys that name tables of its own file, which stand there without a schema.
fn in_one_file(draft: &TableDraft) -> Option<TableDraft> {
    let is_plain = |column: &NewColumn| column.identity.is_none() && column.comment.is_none();
    if draft.comment.is_some() || !draft.columns.iter().all(is_plain) {
        return None;
    }
    let mut draft = draft.clone();
    for foreign in &mut draft.foreign_keys {
        foreign.referenced_table = beside(&draft.table, &foreign.referenced_table)?;
    }
    Some(draft)
}

/// `other` as the SQL of `table` names it, `None` when it is in another schema.
pub fn beside(table: &ObjectRef, other: &ObjectRef) -> Option<ObjectRef> {
    let same = other.schema.is_none() || other.schema == table.schema;
    same.then(|| ObjectRef::new(None, &other.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use quary_core::alter::{IndexPart, NewForeignKey};
    use quary_core::schema::{Generated, Identity, ReferentialAction};

    fn table() -> ObjectRef {
        ObjectRef::new(Some("aux"), "items")
    }

    fn sql(step: &Step) -> Vec<String> {
        match alter(&table(), step) {
            Ok(written) => {
                assert!(written.iter().all(|written| !written.blocks_reads));
                written.into_iter().map(|written| written.sql).collect()
            }
            Err(error) => vec![error.to_string()],
        }
    }

    fn column(default: Option<&str>, nullable: bool) -> NewColumn {
        NewColumn {
            name: "n".to_owned(),
            type_name: "text".to_owned(),
            nullable,
            default: default.map(str::to_owned),
            ..NewColumn::default()
        }
    }

    #[test]
    fn names_and_columns_change_with_one_statement() {
        assert_eq!(
            sql(&Step::RenameTable("goods".to_owned())),
            ["ALTER TABLE `aux`.`items` RENAME TO `goods`"]
        );
        assert_eq!(
            sql(&Step::DropColumn("n".to_owned())),
            ["ALTER TABLE `aux`.`items` DROP COLUMN `n`"]
        );
        assert_eq!(sql(&Step::DropIndex("i".to_owned())), ["DROP INDEX `aux`.`i`"]);
        assert_eq!(
            sql(&Step::AddColumn(column(Some("'x'"), false))),
            ["ALTER TABLE `aux`.`items` ADD COLUMN `n` text DEFAULT ('x') NOT NULL"]
        );
    }

    #[test]
    fn a_column_is_added_only_when_its_value_is_known_without_the_rows() {
        for (default, nullable) in [
            (None, true),
            (Some("NULL"), true),
            (Some("-5"), false),
            (Some("1.5e-3"), false),
            (Some("X'00'"), false),
            (Some("true"), false),
        ] {
            assert!(can_add(&column(default, nullable)), "{default:?}");
        }
        for (default, nullable) in [
            (None, false),
            (Some("null"), false),
            (Some("CURRENT_TIMESTAMP"), true),
            (Some("1 + 1"), true),
            (Some("abs(-1)"), true),
            (Some("-'a'"), true),
            (Some("'a' 'b'"), true),
        ] {
            assert!(!can_add(&column(default, nullable)), "{default:?}");
        }
        let computed = |stored| NewColumn {
            generated: Some(Generated {
                expression: "1".to_owned(),
                stored,
            }),
            ..column(None, true)
        };
        assert!(can_add(&computed(false)) && !can_add(&computed(true)));
        let filled = NewColumn {
            fill: Some("1".to_owned()),
            ..column(None, true)
        };
        assert!(!can_add(&filled));
    }

    #[test]
    fn an_index_has_the_schema_before_its_own_name() {
        let index = NewIndex {
            name: Some("a ON b".to_owned()),
            parts: vec![IndexPart::column("n")],
            unique: true,
            ..NewIndex::default()
        };
        assert_eq!(
            sql(&Step::AddIndex(index.clone())),
            ["CREATE UNIQUE INDEX `aux`.`a ON b` ON `items` (`n`)"]
        );
        let unnamed = NewIndex { name: None, ..index };
        assert_eq!(sql(&Step::AddIndex(unnamed)), ["this database cannot add this index"]);
    }

    #[test]
    fn a_new_table_points_at_tables_of_its_own_file_only() {
        let foreign = |schema: &str| NewForeignKey {
            name: None,
            columns: vec!["n".to_owned()],
            referenced_table: ObjectRef::new(Some(schema), "p"),
            referenced_columns: Vec::new(),
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        };
        let draft = |schema: &str| TableDraft {
            columns: vec![column(None, true)],
            foreign_keys: vec![foreign(schema)],
            ..TableDraft::new(table())
        };
        assert_eq!(
            sql(&Step::CreateTable(draft("aux"))),
            ["CREATE TABLE `aux`.`items` (\n  `n` text,\n  FOREIGN KEY (`n`) REFERENCES `p`\n)"]
        );
        let refused = ["this database cannot create this table"];
        assert_eq!(sql(&Step::CreateTable(draft("main"))), refused);
        let mut numbered = draft("aux");
        numbered.columns[0].identity = Some(Identity::Always);
        assert_eq!(sql(&Step::CreateTable(numbered)), refused);
    }
}
