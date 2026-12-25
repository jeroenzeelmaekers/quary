//! How Postgres changes a table, which changes make it write every row again, and which let others go on
//! reading.

use quary_core::alter::{ColumnEdit, Cost, NewColumn, Retype, Step, Unsupported, Written, common};
use quary_core::dialect::Dialect;
use quary_core::object::ObjectRef;

/// Types that are a number and a sequence, so every row gets a number of its own.
const NUMBERED: [&str; 6] = ["serial", "serial4", "bigserial", "serial8", "smallserial", "serial2"];

/// Defaults that are the same for the whole statement although they call a function or look like it.
const STABLE: [&str; 4] = [
    "now()",
    "pg_catalog.now()",
    "transaction_timestamp()",
    "statement_timestamp()",
];

/// Types of the server itself, whose new columns are written once in the catalog. A domain is not one
/// of them: when it has a constraint, the server writes every row to check it.
const BUILT_IN: [&str; 47] = [
    "bigint",
    "bit",
    "bit varying",
    "bool",
    "boolean",
    "bpchar",
    "bytea",
    "char",
    "character",
    "character varying",
    "cidr",
    "date",
    "daterange",
    "decimal",
    "double precision",
    "float",
    "float4",
    "float8",
    "inet",
    "int",
    "int2",
    "int4",
    "int8",
    "integer",
    "interval",
    "json",
    "jsonb",
    "macaddr",
    "money",
    "name",
    "numeric",
    "oid",
    "point",
    "real",
    "smallint",
    "text",
    "time",
    "time with time zone",
    "time without time zone",
    "timestamp",
    "timestamp with time zone",
    "timestamp without time zone",
    "timestamptz",
    "tsvector",
    "uuid",
    "varchar",
    "xml",
];

pub fn alter(dialect: &dyn Dialect, table: &ObjectRef, step: &Step) -> Result<Vec<Written>, Unsupported> {
    match step {
        Step::ChangeTypes(types) => {
            let actions: Vec<String> = types.iter().map(|new| retype(dialect, new)).collect();
            let sql = format!("ALTER TABLE {} {}", dialect.qualified(table), actions.join(", "));
            let kept = |new: &Retype| new.using.is_none() && keeps_values(&new.from, &new.column.type_name);
            let cost = if types.iter().all(kept) {
                Cost::Brief
            } else {
                Cost::Rewrites
            };
            Ok(vec![Written::new(sql, cost)])
        }
        Step::AddIndex(_)
        | Step::AddForeignKey(_)
        | Step::TableComment(_)
        | Step::ChangeColumn {
            edit: ColumnEdit::Comment,
            ..
        } => {
            let mut written = common(dialect, table, step)?;
            for statement in &mut written {
                statement.blocks_reads = false;
            }
            Ok(written)
        }
        Step::AddColumn(column) if !writes_rows(column) => {
            let mut written = common(dialect, table, step)?;
            for statement in &mut written {
                statement.cost = Cost::Brief;
            }
            Ok(written)
        }
        _ => common(dialect, table, step),
    }
}

fn retype(dialect: &dyn Dialect, new: &Retype) -> String {
    let name = dialect.quote_ident(&new.column.name);
    let mut action = format!("ALTER COLUMN {name} SET DATA TYPE {}", new.column.type_name.trim());
    if let Some(using) = &new.using {
        action.push_str(&format!(" USING ({})", using.trim()));
    }
    action
}

/// Whether a new column's value has to be written into every row. A constant is kept once in the
/// catalog; when it is not certain that a default is one, this says it is not.
fn writes_rows(column: &NewColumn) -> bool {
    let type_name = column.type_name.trim().to_ascii_lowercase();
    let default = column.fill.as_deref().or(column.default.as_deref()).map(str::trim);
    column.identity.is_some()
        || column.generated.as_ref().is_some_and(|generated| generated.stored)
        || NUMBERED.contains(&type_name.as_str())
        || !is_built_in(&type_name)
        || default.is_some_and(|sql| sql.contains('(') && !STABLE.contains(&sql.to_ascii_lowercase().as_str()))
}

/// Whether the lower-case `type_name` is one of [`BUILT_IN`], with modifiers or as an array.
fn is_built_in(type_name: &str) -> bool {
    let mut name = type_name.to_owned();
    while let Some(open) = name.find(['(', '[']) {
        let closing = if name[open..].starts_with('(') { ')' } else { ']' };
        let Some(length) = name[open..].find(closing) else {
            return false;
        };
        name.replace_range(open..=open + length, "");
    }
    BUILT_IN.contains(&name.trim_end())
}

/// Whether every value of the type `from` is stored the same way as one of `to`, so that the server
/// changes only the catalog.
fn keeps_values(from: &str, to: &str) -> bool {
    let (Some((from, had)), Some((to, has))) = (parts(from), parts(to)) else {
        return false;
    };
    let wider = |had: &[u32], has: &[u32]| match (had, has) {
        (_, []) => true,
        ([had], [has]) => has >= had,
        _ => false,
    };
    match (from, to) {
        ("text" | "character varying", "text") => true,
        ("text", "character varying") => has.is_empty(),
        ("character varying", "character varying") => wider(&had, &has),
        ("numeric", "numeric") => match (had.as_slice(), has.as_slice()) {
            (_, []) => true,
            ([had, scale], [has, same]) => has >= had && scale == same,
            ([had], [has]) => has >= had,
            _ => false,
        },
        _ => false,
    }
}

/// The name of one of the types [`keeps_values`] knows, whichever way it is written, and its
/// modifiers.
fn parts(type_name: &str) -> Option<(&'static str, Vec<u32>)> {
    let lower = type_name.trim().to_ascii_lowercase();
    let (name, modifiers) = match lower.split_once('(') {
        Some((name, rest)) => {
            let inside = rest.strip_suffix(')')?;
            let read: Result<Vec<u32>, _> = inside.split(',').map(|part| part.trim().parse()).collect();
            (name.trim(), read.ok()?)
        }
        None => (lower.as_str(), Vec::new()),
    };
    let name = match name {
        "text" => "text",
        "character varying" | "varchar" => "character varying",
        "numeric" | "decimal" => "numeric",
        _ => return None,
    };
    Some((name, modifiers))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use quary_core::alter::{
        Alter, AlterError, IndexOn, IndexPart, NewCheck, NewForeignKey, NewIndex, NewKey, TableDraft, TableEdits,
        Warning,
    };
    use quary_core::capabilities::StructureChange;
    use quary_core::changes::Change;
    use quary_core::dialect::NameLimit;
    use quary_core::driver::Driver;
    use quary_core::schema::{ColumnInfo, Generated, Identity, Key, ReferentialAction, TableStructure};
    use quary_core::type_class::TypeClass;

    use super::*;
    use crate::{PgDialect, PgDriver};

    fn column(name: &str, type_name: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.to_owned(),
            number: None,
            type_name: type_name.to_owned(),
            type_class: TypeClass::Text,
            orderable: true,
            loses_type: false,
            nullable: true,
            default: None,
            identity: None,
            generated: None,
            comment: None,
            enum_values: Vec::new(),
        }
    }

    fn structure() -> TableStructure {
        TableStructure {
            columns: vec![column("id", "bigint"), column("note", "character varying(40)")],
            primary_key: Some(Key {
                name: "t_pkey".to_owned(),
                columns: vec!["id".to_owned()],
            }),
            ..TableStructure::default()
        }
    }

    fn planned(change: Alter) -> (Vec<String>, Vec<Warning>) {
        let mut edits = TableEdits::new(ObjectRef::new(Some("shop"), "t"), structure());
        edits.stage(change);
        let plan = edits.plan(&PgDialect).unwrap_or_else(|err| panic!("{err}"));
        (
            plan.statements.into_iter().map(|statement| statement.sql).collect(),
            plan.cautions.into_iter().map(|caution| caution.warning).collect(),
        )
    }

    fn written(change: Alter) -> Vec<String> {
        planned(change).0
    }

    fn new_column(name: &str, type_name: &str) -> NewColumn {
        NewColumn {
            name: name.to_owned(),
            type_name: type_name.to_owned(),
            nullable: true,
            ..NewColumn::default()
        }
    }

    fn key(columns: &[&str]) -> NewKey {
        NewKey {
            name: Some("k".to_owned()),
            columns: columns.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    #[test]
    fn every_change_the_driver_offers_is_spelled_for_postgres() {
        let note = || "note".to_owned();
        let golden = [
            (
                Alter::RenameTable("u\"v".into()),
                "ALTER TABLE \"shop\".\"t\" RENAME TO \"u\"\"v\"",
            ),
            (
                Alter::TableComment(Some("a\\'b".into())),
                "COMMENT ON TABLE \"shop\".\"t\" IS E'a\\\\''b'",
            ),
            (
                Alter::AddColumn(new_column("at", "timestamp(3) with time zone")),
                "ALTER TABLE \"shop\".\"t\" ADD COLUMN \"at\" timestamp(3) with time zone",
            ),
            (
                Alter::DropColumn(note()),
                "ALTER TABLE \"shop\".\"t\" DROP COLUMN \"note\"",
            ),
            (
                Alter::RenameColumn {
                    column: note(),
                    name: "text".into(),
                },
                "ALTER TABLE \"shop\".\"t\" RENAME COLUMN \"note\" TO \"text\"",
            ),
            (
                Alter::SetType {
                    column: note(),
                    type_name: "integer".into(),
                    using: Some("note::integer".into()),
                },
                "ALTER TABLE \"shop\".\"t\" ALTER COLUMN \"note\" SET DATA TYPE integer USING (note::integer)",
            ),
            (
                Alter::SetDefault {
                    column: note(),
                    default: Some("'x'".into()),
                },
                "ALTER TABLE \"shop\".\"t\" ALTER COLUMN \"note\" SET DEFAULT ('x')",
            ),
            (
                Alter::SetNullable {
                    column: note(),
                    nullable: false,
                },
                "ALTER TABLE \"shop\".\"t\" ALTER COLUMN \"note\" SET NOT NULL",
            ),
            (
                Alter::SetComment {
                    column: note(),
                    comment: Some("why".into()),
                },
                "COMMENT ON COLUMN \"shop\".\"t\".\"note\" IS 'why'",
            ),
            (
                Alter::DropPrimaryKey,
                "ALTER TABLE \"shop\".\"t\" DROP CONSTRAINT \"t_pkey\"",
            ),
            (
                Alter::AddUnique(key(&["id", "note"])),
                "ALTER TABLE \"shop\".\"t\" ADD CONSTRAINT \"k\" UNIQUE (\"id\", \"note\")",
            ),
            (
                Alter::AddForeignKey(NewForeignKey {
                    name: None,
                    columns: vec![note()],
                    referenced_table: ObjectRef::new(Some("shop"), "o"),
                    referenced_columns: vec!["code".into()],
                    on_update: ReferentialAction::Cascade,
                    on_delete: ReferentialAction::SetNull,
                }),
                "ALTER TABLE \"shop\".\"t\" ADD FOREIGN KEY (\"note\") REFERENCES \"shop\".\"o\" (\"code\") \
                 ON UPDATE CASCADE ON DELETE SET NULL",
            ),
            (
                Alter::AddCheck(NewCheck {
                    name: Some("c".into()),
                    expression: "note <> ''".into(),
                }),
                "ALTER TABLE \"shop\".\"t\" ADD CONSTRAINT \"c\" CHECK (note <> '')",
            ),
            (
                Alter::AddIndex(NewIndex {
                    name: Some("i".into()),
                    parts: vec![
                        IndexPart {
                            on: IndexOn::Expression("lower(note)".into()),
                            descending: true,
                        },
                        IndexPart::column("id"),
                    ],
                    unique: true,
                    method: Some("btree".into()),
                    predicate: Some("id > 0".into()),
                }),
                "CREATE UNIQUE INDEX \"i\" ON \"shop\".\"t\" USING \"btree\" ((lower(note)) DESC, \"id\") WHERE (id > 0)",
            ),
        ];
        let mut spelled = HashSet::from([StructureChange::Trigger]);
        for (change, sql) in golden {
            spelled.insert(change.kind());
            assert_eq!(written(change), [sql]);
        }
        let offered: HashSet<StructureChange> = PgDriver.capabilities().structure.iter().copied().collect();
        assert_eq!(spelled, offered, "a trigger is not one of these changes");
    }

    #[test]
    fn a_new_column_says_where_its_values_come_from() {
        let identity = NewColumn {
            identity: Some(Identity::ByDefault),
            nullable: false,
            ..new_column("n", "bigint")
        };
        let generated = NewColumn {
            generated: Some(Generated {
                expression: "id * 2".to_owned(),
                stored: true,
            }),
            ..new_column("twice", "bigint")
        };
        let filled = NewColumn {
            fill: Some("0".to_owned()),
            nullable: false,
            ..new_column("stock", "integer")
        };
        let clause = |column: NewColumn| written(Alter::AddColumn(column)).join("; ");
        assert_eq!(
            clause(identity),
            "ALTER TABLE \"shop\".\"t\" ADD COLUMN \"n\" bigint GENERATED BY DEFAULT AS IDENTITY NOT NULL"
        );
        assert_eq!(
            clause(generated),
            "ALTER TABLE \"shop\".\"t\" ADD COLUMN \"twice\" bigint GENERATED ALWAYS AS (id * 2) STORED"
        );
        assert_eq!(
            clause(filled),
            "ALTER TABLE \"shop\".\"t\" ADD COLUMN \"stock\" integer DEFAULT (0) NOT NULL; \
             ALTER TABLE \"shop\".\"t\" ALTER COLUMN \"stock\" DROP DEFAULT"
        );
    }

    #[test]
    fn a_type_change_warns_of_a_rewrite_unless_only_the_catalog_changes() {
        for (from, to, kept) in [
            ("character varying(40)", "varchar(80)", true),
            ("character varying(40)", "character varying", true),
            ("character varying(40)", "text", true),
            ("text", "varchar", true),
            ("numeric(10,2)", "numeric(12, 2)", true),
            ("numeric(10,2)", "decimal", true),
            ("character varying(40)", "character varying(20)", false),
            ("character varying", "character varying(20)", false),
            ("text", "varchar(9)", false),
            ("numeric(10,2)", "numeric(12,3)", false),
            ("numeric", "numeric(12,3)", false),
            ("integer", "bigint", false),
            ("text", "text[]", false),
            ("text", "shop.text", false),
        ] {
            assert_eq!(keeps_values(from, to), kept, "{from} to {to}");
        }
        let retyped = |type_name: &str| {
            planned(Alter::SetType {
                column: "note".into(),
                type_name: type_name.into(),
                using: None,
            })
            .1
        };
        assert_eq!(retyped("text"), [Warning::Converts]);
        assert_eq!(retyped("integer"), [Warning::Rewrites, Warning::Converts]);
    }

    #[test]
    fn a_new_column_warns_of_a_rewrite_when_each_row_gets_its_own_value() {
        let rewrites = |type_name: &str, default: Option<&str>| {
            let column = NewColumn {
                default: default.map(str::to_owned),
                ..new_column("c", type_name)
            };
            planned(Alter::AddColumn(column)).1.contains(&Warning::Rewrites)
        };
        assert!(!rewrites("integer", None));
        assert!(!rewrites("integer", Some("1")));
        assert!(!rewrites("timestamptz", Some("now()")));
        assert!(rewrites("uuid", Some("gen_random_uuid()")));
        assert!(rewrites("BigSerial", None));
        assert!(rewrites("shop.positive", None), "a domain can have a constraint");
        for type_name in [
            "Numeric(10, 2)",
            "timestamp(3) with time zone",
            "varchar(9)[]",
            "int [3][]",
        ] {
            assert!(!rewrites(type_name, None), "{type_name}");
        }
    }

    #[test]
    fn types_change_together_so_that_each_conversion_reads_the_old_row() {
        let mut edits = TableEdits::new(ObjectRef::new(Some("shop"), "t"), structure());
        for (column, type_name, using) in [
            ("note", "date", Some("note::date")),
            ("id", "integer", Some("length(note)")),
        ] {
            edits.stage(Alter::SetType {
                column: column.to_owned(),
                type_name: type_name.to_owned(),
                using: using.map(str::to_owned),
            });
        }
        let plan = edits.plan(&PgDialect).unwrap_or_else(|err| panic!("{err}"));
        let sql: Vec<&str> = plan.statements.iter().map(|statement| statement.sql.as_str()).collect();
        assert_eq!(
            sql,
            [
                "ALTER TABLE \"shop\".\"t\" ALTER COLUMN \"id\" SET DATA TYPE integer USING (length(note)), \
              ALTER COLUMN \"note\" SET DATA TYPE date USING (note::date)"
            ]
        );
        assert_eq!(plan.statements[0].change, Change::Alter(vec![1, 0]));
    }

    #[test]
    fn an_index_lets_others_read_until_another_change_locks_them_out() {
        let index = Alter::AddIndex(NewIndex {
            parts: vec![IndexPart::column("note")],
            ..NewIndex::default()
        });
        assert_eq!(planned(index.clone()).1, [Warning::BuildsIndex { reads: true }]);
        assert_eq!(
            planned(Alter::AddUnique(key(&["note"]))).1,
            [Warning::BuildsIndex { reads: false }]
        );
        let mut edits = TableEdits::new(ObjectRef::new(Some("shop"), "t"), structure());
        edits.stage(index);
        edits.stage(Alter::AddColumn(new_column("at", "date")));
        let plan = edits.plan(&PgDialect).unwrap_or_else(|err| panic!("{err}"));
        let warnings: Vec<Warning> = plan.cautions.into_iter().map(|caution| caution.warning).collect();
        assert_eq!(warnings, [Warning::BuildsIndex { reads: false }]);
    }

    #[test]
    fn a_name_postgres_would_cut_is_refused() {
        let plan = |name: String| {
            let mut edits = TableEdits::new(ObjectRef::new(None, "t"), structure());
            edits.stage(Alter::RenameTable(name));
            edits.plan(&PgDialect).map(|plan| plan.statements.len())
        };
        assert_eq!(plan("é".repeat(31)), Ok(1));
        assert!(matches!(
            plan("é".repeat(32)),
            Err(AlterError::NameTooLong {
                most: NameLimit::Bytes(63),
                ..
            })
        ));
    }

    #[test]
    fn a_table_is_created_with_its_keys_and_then_its_comments_and_indexes() {
        let draft = TableDraft {
            columns: vec![
                NewColumn {
                    identity: Some(Identity::Always),
                    comment: Some("the key".to_owned()),
                    ..NewColumn {
                        nullable: false,
                        ..new_column("id", "bigint")
                    }
                },
                new_column("note", "text"),
            ],
            primary_key: Some(key(&["id"])),
            indexes: vec![NewIndex {
                parts: vec![IndexPart::column("note")],
                ..NewIndex::default()
            }],
            ..TableDraft::new(ObjectRef::new(Some("shop"), "new"))
        };
        let statements = draft.to_statements(&PgDialect).unwrap_or_else(|err| panic!("{err}"));
        let sql: Vec<&str> = statements.iter().map(|statement| statement.sql.as_str()).collect();
        assert_eq!(
            sql,
            [
                "CREATE TABLE \"shop\".\"new\" (\n  \
                 \"id\" bigint GENERATED ALWAYS AS IDENTITY NOT NULL,\n  \
                 \"note\" text,\n  \
                 CONSTRAINT \"k\" PRIMARY KEY (\"id\")\n)",
                "COMMENT ON COLUMN \"shop\".\"new\".\"id\" IS 'the key'",
                "CREATE INDEX ON \"shop\".\"new\" (\"note\")",
            ]
        );
    }
}
