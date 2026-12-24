//! The statements that create a table or a view again, put together from the server's own text
//! for each of its parts. A part the driver found but cannot give is named in a comment above
//! them, so nothing goes missing without a word.

use crate::dialect::Dialect;
use crate::object::{ObjectKind, ObjectRef};
use crate::type_class::TypeClass;

use super::{Generated, Identity};

/// What it takes to create a table or view again. Every text is the server's own, with the
/// schema of each name outside the system catalog, so it means the same on any connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateSource {
    pub columns: Vec<ColumnSource>,
    pub constraints: Vec<ConstraintSource>,
    /// The sequences columns own by a `serial` type.
    pub sequences: Vec<SequenceSource>,
    /// The statement of each index that no constraint makes.
    pub indexes: Vec<String>,
    pub triggers: Vec<TriggerSource>,
    /// The options of a `WITH` clause: `fillfactor='70'`.
    pub options: Vec<String>,
    pub comment: Option<String>,
    pub unlogged: bool,
    /// The query of a view or materialized view.
    pub query: Option<String>,
    /// Whether a materialized view holds the rows of its query.
    pub populated: bool,
    /// What the table or view has that is not here, each in a few words.
    pub left_out: Vec<String>,
}

impl Default for CreateSource {
    fn default() -> CreateSource {
        CreateSource {
            columns: Vec::new(),
            constraints: Vec::new(),
            sequences: Vec::new(),
            indexes: Vec::new(),
            triggers: Vec::new(),
            options: Vec::new(),
            comment: None,
            unlogged: false,
            query: None,
            populated: true,
            left_out: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnSource {
    pub name: String,
    pub type_name: String,
    /// The collation, when it is not the type's own.
    pub collation: Option<String>,
    pub not_null: bool,
    pub value: ColumnValue,
    pub comment: Option<String>,
}

/// Where a column's value comes from when a row leaves it out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ColumnValue {
    /// Nowhere: the row gives it, else it is null.
    Given,
    Default(String),
    Generated(Generated),
    Identity(Identity, Option<SequenceSource>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstraintSource {
    pub name: String,
    pub definition: String,
    /// Whether it is added once the table and its indexes are there, not with the table.
    pub after_indexes: bool,
}

/// A sequence one column owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequenceSource {
    pub column: String,
    /// The name, quoted and with its schema. `None` for an identity's that has the name the
    /// server gives one.
    pub name: Option<String>,
    pub options: SequenceOptions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequenceOptions {
    pub type_name: String,
    pub start: i64,
    pub increment: i64,
    pub min: i64,
    pub max: i64,
    pub cache: i64,
    pub cycle: bool,
}

impl SequenceOptions {
    /// The clauses for what differs from a new sequence of the same type and direction.
    fn clauses(&self) -> Vec<String> {
        let (lowest, highest) = match self.type_name.as_str() {
            "smallint" => (i64::from(i16::MIN), i64::from(i16::MAX)),
            "integer" => (i64::from(i32::MIN), i64::from(i32::MAX)),
            _ => (i64::MIN, i64::MAX),
        };
        let ascending = self.increment > 0;
        let (min, max) = if ascending { (1, highest) } else { (lowest, -1) };
        let first = if ascending { self.min } else { self.max };
        let mut clauses = Vec::new();
        for (words, value, usual) in [
            ("START WITH", self.start, first),
            ("INCREMENT BY", self.increment, 1),
            ("MINVALUE", self.min, min),
            ("MAXVALUE", self.max, max),
            ("CACHE", self.cache, 1),
        ] {
            if value != usual {
                clauses.push(format!("{words} {value}"));
            }
        }
        if self.cycle {
            clauses.push("CYCLE".to_owned());
        }
        clauses
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerSource {
    pub name: String,
    pub definition: String,
    pub firing: TriggerFiring,
}

/// When a trigger fires, by the replication role of the session that changes the rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TriggerFiring {
    /// Everywhere but on a replica, as a new trigger does.
    #[default]
    Origin,
    Replica,
    Always,
    Disabled,
}

/// The statements that create `object`, an ordinary table, a view or a materialized view, with
/// its constraints, indexes, comments and triggers.
pub fn create_sql(object: &ObjectRef, kind: ObjectKind, source: &CreateSource, dialect: &dyn Dialect) -> String {
    let name = dialect.qualified(object);
    let word = match kind {
        ObjectKind::MaterializedView => "MATERIALIZED VIEW",
        ObjectKind::View => "VIEW",
        _ => "TABLE",
    };
    let mut statements: Vec<String> = left_out(&source.left_out).into_iter().collect();
    match &source.query {
        Some(query) => statements.push(view(&name, word, query, source)),
        None => table(&mut statements, &name, source, dialect),
    }
    statements.extend(source.indexes.iter().map(|index| terminated(index)));
    for constraint in source.constraints.iter().filter(|c| c.after_indexes) {
        statements.push(format!(
            "ALTER TABLE {name} ADD {};",
            constraint_line(constraint, dialect)
        ));
    }
    let literal = |text: &str| dialect.literal(Some(text), TypeClass::Text);
    if let Some(comment) = &source.comment {
        statements.push(format!("COMMENT ON {word} {name} IS {};", literal(comment)));
    }
    for column in &source.columns {
        if let Some(comment) = &column.comment {
            let column = dialect.quote_ident(&column.name);
            statements.push(format!("COMMENT ON COLUMN {name}.{column} IS {};", literal(comment)));
        }
    }
    for trigger in &source.triggers {
        statements.push(terminated(&trigger.definition));
        let action = match trigger.firing {
            TriggerFiring::Origin => continue,
            TriggerFiring::Replica => "ENABLE REPLICA",
            TriggerFiring::Always => "ENABLE ALWAYS",
            TriggerFiring::Disabled => "DISABLE",
        };
        let trigger = dialect.quote_ident(&trigger.name);
        statements.push(format!("ALTER TABLE {name} {action} TRIGGER {trigger};"));
    }
    statements.join("\n\n")
}

/// The comment that names `parts`. Nothing in a name can end its line and become a statement.
fn left_out(parts: &[String]) -> Option<String> {
    if parts.is_empty() {
        return None;
    }
    let lines: Vec<String> = parts
        .iter()
        .map(|part| format!("--   {}", part.replace(char::is_control, " ")))
        .collect();
    Some(format!("-- Not included in this statement:\n{}", lines.join("\n")))
}

fn table(statements: &mut Vec<String>, name: &str, source: &CreateSource, dialect: &dyn Dialect) {
    let unlogged = if source.unlogged { "UNLOGGED " } else { "" };
    let owned: Vec<(&String, &SequenceSource)> = source
        .sequences
        .iter()
        .filter_map(|sequence| Some((sequence.name.as_ref()?, sequence)))
        .collect();
    for (sequence, SequenceSource { options, .. }) in &owned {
        let mut words = vec![format!("CREATE {unlogged}SEQUENCE {sequence} AS {}", options.type_name)];
        words.extend(options.clauses());
        statements.push(format!("{};", words.join(" ")));
    }
    let mut lines: Vec<String> = source.columns.iter().map(|c| column_line(c, dialect)).collect();
    lines.extend(
        source
            .constraints
            .iter()
            .filter(|c| !c.after_indexes)
            .map(|c| constraint_line(c, dialect)),
    );
    let options = with(&source.options);
    statements.push(if lines.is_empty() {
        format!("CREATE {unlogged}TABLE {name} (){options};")
    } else {
        format!(
            "CREATE {unlogged}TABLE {name} (\n    {}\n){options};",
            lines.join(",\n    ")
        )
    });
    for (sequence, SequenceSource { column, .. }) in &owned {
        let column = dialect.quote_ident(column);
        statements.push(format!("ALTER SEQUENCE {sequence} OWNED BY {name}.{column};"));
    }
}

fn view(name: &str, word: &str, query: &str, source: &CreateSource) -> String {
    let empty = if source.populated { "" } else { "\nWITH NO DATA" };
    format!(
        "CREATE {word} {name}{} AS\n{}{empty};",
        with(&source.options),
        bare(query)
    )
}

fn with(options: &[String]) -> String {
    if options.is_empty() {
        String::new()
    } else {
        format!(" WITH ({})", options.join(", "))
    }
}

fn bare(statement: &str) -> &str {
    statement.trim_end().trim_end_matches(';').trim_end()
}

fn terminated(statement: &str) -> String {
    format!("{};", bare(statement))
}

fn column_line(column: &ColumnSource, dialect: &dyn Dialect) -> String {
    let mut line = format!("{} {}", dialect.quote_ident(&column.name), column.type_name);
    if let Some(collation) = &column.collation {
        line.push_str(&format!(" COLLATE {collation}"));
    }
    match &column.value {
        ColumnValue::Given => {}
        ColumnValue::Default(default) => line.push_str(&format!(" DEFAULT {default}")),
        ColumnValue::Generated(generated) => {
            let kept = if generated.stored { "STORED" } else { "VIRTUAL" };
            line.push_str(&format!(" GENERATED ALWAYS AS ({}) {kept}", generated.expression));
        }
        ColumnValue::Identity(identity, sequence) => {
            line.push_str(match identity {
                Identity::Always => " GENERATED ALWAYS AS IDENTITY",
                Identity::ByDefault => " GENERATED BY DEFAULT AS IDENTITY",
            });
            let mut clauses = Vec::new();
            if let Some(sequence) = sequence {
                clauses.extend(sequence.name.iter().map(|name| format!("SEQUENCE NAME {name}")));
                clauses.extend(sequence.options.clauses());
            }
            if !clauses.is_empty() {
                line.push_str(&format!(" ({})", clauses.join(" ")));
            }
        }
    }
    if column.not_null {
        line.push_str(" NOT NULL");
    }
    line
}

fn constraint_line(constraint: &ConstraintSource, dialect: &dyn Dialect) -> String {
    format!(
        "CONSTRAINT {} {}",
        dialect.quote_ident(&constraint.name),
        constraint.definition
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::AnsiDialect;

    fn column(name: &str, type_name: &str) -> ColumnSource {
        ColumnSource {
            name: name.to_owned(),
            type_name: type_name.to_owned(),
            collation: None,
            not_null: false,
            value: ColumnValue::Given,
            comment: None,
        }
    }

    fn constraint(name: &str, definition: &str, after_indexes: bool) -> ConstraintSource {
        ConstraintSource {
            name: name.to_owned(),
            definition: definition.to_owned(),
            after_indexes,
        }
    }

    fn sequence(column: &str, name: Option<&str>) -> SequenceSource {
        SequenceSource {
            column: column.to_owned(),
            name: name.map(str::to_owned),
            options: ascending(),
        }
    }

    fn ascending() -> SequenceOptions {
        SequenceOptions {
            type_name: "integer".to_owned(),
            start: 1,
            increment: 1,
            min: 1,
            max: i64::from(i32::MAX),
            cache: 1,
            cycle: false,
        }
    }

    fn orders() -> ObjectRef {
        ObjectRef::new(Some("public"), "orders")
    }

    fn table_sql(source: &CreateSource) -> String {
        create_sql(&orders(), ObjectKind::Table, source, &AnsiDialect)
    }

    #[test]
    fn a_table_is_written_from_the_server_s_text_for_each_part() {
        let touch = "CREATE TRIGGER touch BEFORE UPDATE ON public.orders FOR EACH ROW EXECUTE FUNCTION public.touch()";
        let source = CreateSource {
            columns: vec![
                ColumnSource {
                    not_null: true,
                    value: ColumnValue::Identity(Identity::Always, Some(sequence("id", None))),
                    ..column("id", "integer")
                },
                ColumnSource {
                    not_null: true,
                    value: ColumnValue::Default("'open'::app.mood".to_owned()),
                    comment: Some("where it's at".to_owned()),
                    ..column("status", "app.mood")
                },
                ColumnSource {
                    value: ColumnValue::Generated(Generated {
                        expression: "net * 1.21".to_owned(),
                        stored: true,
                    }),
                    ..column("gross", "numeric(10,2)")
                },
                ColumnSource {
                    collation: Some("app.nocase".to_owned()),
                    ..column("customer mail", "text")
                },
            ],
            constraints: vec![
                constraint("orders_pkey", "PRIMARY KEY (id)", false),
                constraint(
                    "orders_once",
                    "UNIQUE NULLS NOT DISTINCT (status) DEFERRABLE INITIALLY DEFERRED",
                    false,
                ),
                constraint("orders_net_check", "CHECK ((net >= 0)) NOT VALID", true),
            ],
            indexes: vec!["CREATE INDEX orders_open ON public.orders USING btree (status)".to_owned()],
            triggers: vec![TriggerSource {
                name: "touch".to_owned(),
                definition: touch.to_owned(),
                firing: TriggerFiring::Disabled,
            }],
            comment: Some("one per basket".to_owned()),
            ..CreateSource::default()
        };
        assert_eq!(
            table_sql(&source),
            format!(
                "CREATE TABLE \"public\".\"orders\" (\n    \
                 \"id\" integer GENERATED ALWAYS AS IDENTITY NOT NULL,\n    \
                 \"status\" app.mood DEFAULT 'open'::app.mood NOT NULL,\n    \
                 \"gross\" numeric(10,2) GENERATED ALWAYS AS (net * 1.21) STORED,\n    \
                 \"customer mail\" text COLLATE app.nocase,\n    \
                 CONSTRAINT \"orders_pkey\" PRIMARY KEY (id),\n    \
                 CONSTRAINT \"orders_once\" UNIQUE NULLS NOT DISTINCT (status) DEFERRABLE INITIALLY DEFERRED\n);\n\n\
                 CREATE INDEX orders_open ON public.orders USING btree (status);\n\n\
                 ALTER TABLE \"public\".\"orders\" ADD CONSTRAINT \"orders_net_check\" CHECK ((net >= 0)) NOT VALID;\n\n\
                 COMMENT ON TABLE \"public\".\"orders\" IS 'one per basket';\n\n\
                 COMMENT ON COLUMN \"public\".\"orders\".\"status\" IS 'where it''s at';\n\n\
                 {touch};\n\n\
                 ALTER TABLE \"public\".\"orders\" DISABLE TRIGGER \"touch\";"
            )
        );
    }

    #[test]
    fn a_table_without_columns_is_still_a_statement() {
        assert_eq!(
            table_sql(&CreateSource::default()),
            "CREATE TABLE \"public\".\"orders\" ();"
        );
    }

    #[test]
    fn what_is_left_out_is_named_first_and_cannot_leave_its_comment() {
        let source = CreateSource {
            left_out: vec![
                "row-level security".to_owned(),
                "policies: \"a\n; DROP TABLE x; \r--\"".to_owned(),
            ],
            ..CreateSource::default()
        };
        assert_eq!(
            table_sql(&source),
            "-- Not included in this statement:\n\
             --   row-level security\n\
             --   policies: \"a ; DROP TABLE x;  --\"\n\n\
             CREATE TABLE \"public\".\"orders\" ();"
        );
    }

    #[test]
    fn a_serial_column_gets_its_sequence_before_the_table_and_owns_it_after() {
        let source = CreateSource {
            unlogged: true,
            columns: vec![ColumnSource {
                value: ColumnValue::Default("nextval('public.orders_id_seq'::regclass)".to_owned()),
                ..column("id", "integer")
            }],
            sequences: vec![sequence("id", Some("public.orders_id_seq"))],
            ..CreateSource::default()
        };
        assert_eq!(
            table_sql(&source),
            "CREATE UNLOGGED SEQUENCE public.orders_id_seq AS integer;\n\n\
             CREATE UNLOGGED TABLE \"public\".\"orders\" (\n    \
             \"id\" integer DEFAULT nextval('public.orders_id_seq'::regclass)\n);\n\n\
             ALTER SEQUENCE public.orders_id_seq OWNED BY \"public\".\"orders\".\"id\";"
        );
    }

    #[test]
    fn a_sequence_says_only_what_differs_from_a_new_one() {
        assert!(ascending().clauses().is_empty());
        let descending = SequenceOptions {
            start: -1,
            increment: -1,
            min: i64::from(i32::MIN),
            max: -1,
            ..ascending()
        };
        assert_eq!(descending.clauses(), ["INCREMENT BY -1"]);
        let stepped = SequenceOptions {
            type_name: "bigint".to_owned(),
            start: 1_000,
            increment: 10,
            min: 5,
            max: 9_000,
            cache: 20,
            cycle: true,
        };
        assert_eq!(
            stepped.clauses(),
            [
                "START WITH 1000",
                "INCREMENT BY 10",
                "MINVALUE 5",
                "MAXVALUE 9000",
                "CACHE 20",
                "CYCLE"
            ]
        );
        let named = ColumnSource {
            value: ColumnValue::Identity(
                Identity::ByDefault,
                Some(SequenceSource {
                    options: stepped,
                    ..sequence("id", Some("public.odd"))
                }),
            ),
            ..column("id", "bigint")
        };
        assert_eq!(
            column_line(&named, &AnsiDialect),
            "\"id\" bigint GENERATED BY DEFAULT AS IDENTITY (SEQUENCE NAME public.odd START WITH 1000 \
             INCREMENT BY 10 MINVALUE 5 MAXVALUE 9000 CACHE 20 CYCLE)"
        );
    }

    #[test]
    fn a_hostile_name_stays_inside_its_quotes() {
        let source = CreateSource {
            columns: vec![column("a\"); DROP TABLE x; --", "text")],
            ..CreateSource::default()
        };
        let sql = table_sql(&source);
        assert!(sql.contains("\"a\"\"); DROP TABLE x; --\" text"), "{sql}");
    }

    #[test]
    fn a_view_keeps_its_options_and_a_materialized_one_its_indexes() {
        let totals = ObjectRef::new(Some("public"), "totals");
        let view = CreateSource {
            options: vec!["security_barrier='true'".to_owned(), "check_option='local'".to_owned()],
            query: Some(" SELECT 1 AS total;".to_owned()),
            columns: vec![column("total", "integer")],
            ..CreateSource::default()
        };
        assert_eq!(
            create_sql(&totals, ObjectKind::View, &view, &AnsiDialect),
            "CREATE VIEW \"public\".\"totals\" WITH (security_barrier='true', check_option='local') AS\n \
             SELECT 1 AS total;"
        );
        let materialized = CreateSource {
            query: Some(" SELECT 1 AS total;".to_owned()),
            indexes: vec!["CREATE INDEX totals_total ON public.totals USING btree (total)".to_owned()],
            comment: Some("per order".to_owned()),
            populated: false,
            ..CreateSource::default()
        };
        assert_eq!(
            create_sql(&totals, ObjectKind::MaterializedView, &materialized, &AnsiDialect),
            "CREATE MATERIALIZED VIEW \"public\".\"totals\" AS\n SELECT 1 AS total\nWITH NO DATA;\n\n\
             CREATE INDEX totals_total ON public.totals USING btree (total);\n\n\
             COMMENT ON MATERIALIZED VIEW \"public\".\"totals\" IS 'per order';"
        );
    }
}
