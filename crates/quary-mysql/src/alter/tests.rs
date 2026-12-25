use std::collections::HashMap;

use quary_core::alter::{Alter, AlterError, Caution, NewCheck, NewForeignKey, NewKey, Plan, TableEdits, Warning};
use quary_core::schema::{
    Check, ColumnInfo, ForeignKey, Generated, Identity, ReferentialAction, TableSource, TableStructure,
};
use quary_core::type_class::TypeClass;

use super::*;
use crate::dialect::{MARIADB, MYSQL};

const CREATE: &str = "CREATE TABLE `items` (
  `id` int NOT NULL AUTO_INCREMENT,
  `code` varchar(20) CHARACTER SET latin1 COLLATE latin1_bin DEFAULT 'a, (b' COMMENT 'it''s',
  `changed` timestamp(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3),
  `hidden` int DEFAULT '5' /*!80023 INVISIBLE */,
  `price` decimal(5,2) DEFAULT NULL,
  `double``d` decimal(5,2) GENERATED ALWAYS AS ((`price` * 2)) STORED COMMENT 'x',
  `data` longtext CHARACTER SET utf8mb4 COLLATE utf8mb4_bin DEFAULT NULL CHECK (json_valid(`data`)),
  `odd` int SOMETHING NEW,
  `loose` int DEFAULT 1 IS NOT NULL,
  PRIMARY KEY (`id`),
  KEY `by_code` (`code`,`price`),
  CONSTRAINT `positive` CHECK ((`price` > 0))
) ENGINE=InnoDB AUTO_INCREMENT=12 DEFAULT CHARSET=utf8mb4 COMMENT='AUTO_INCREMENT=3'";

fn text(value: &str) -> String {
    value.to_owned()
}

fn column(name: &str, type_name: &str, default: Option<&str>) -> ColumnInfo {
    ColumnInfo {
        name: text(name),
        number: None,
        type_name: text(type_name),
        type_class: TypeClass::Text,
        orderable: true,
        loses_type: false,
        nullable: true,
        default: default.map(text),
        identity: None,
        generated: None,
        comment: None,
        enum_values: Vec::new(),
    }
}

fn items() -> TableStructure {
    TableStructure {
        columns: vec![
            ColumnInfo {
                nullable: false,
                identity: Some(Identity::ByDefault),
                ..column("id", "int", None)
            },
            ColumnInfo {
                comment: Some(text("it's")),
                ..column("code", "varchar(20)", Some("'a, (b'"))
            },
            ColumnInfo {
                nullable: false,
                ..column("changed", "timestamp(3)", Some("CURRENT_TIMESTAMP(3)"))
            },
            column("hidden", "int", Some("5")),
            column("price", "decimal(5,2)", None),
            ColumnInfo {
                generated: Some(Generated {
                    expression: text("(`price` * 2)"),
                    stored: true,
                }),
                comment: Some(text("x")),
                ..column("double`d", "decimal(5,2)", None)
            },
            column("data", "json", None),
            column("odd", "int", None),
            column("loose", "int", Some("1 IS NOT NULL")),
        ],
        source: Some(TableSource {
            create: without_counter(CREATE),
            dependents: Vec::new(),
            failing: Vec::new(),
        }),
        ..TableStructure::default()
    }
}

fn plan(changes: Vec<Alter>) -> Result<Plan, AlterError> {
    plan_on(MYSQL, items(), changes)
}

fn plan_on(dialect: MySqlDialect, read: TableStructure, changes: Vec<Alter>) -> Result<Plan, AlterError> {
    let mut edits = TableEdits::new(ObjectRef::new(Some("shop"), "items"), read);
    for change in changes {
        edits.stage(change);
    }
    edits.plan(&dialect)
}

/// What the changes write to a table with one column `c`, whose definition the server wrote as `definition`.
fn written_on(
    dialect: MySqlDialect,
    read: ColumnInfo,
    definition: &str,
    changes: Vec<Alter>,
) -> Result<Vec<String>, String> {
    let structure = TableStructure {
        columns: vec![read],
        source: Some(TableSource {
            create: format!("CREATE TABLE `items` (\n  `c` {definition}\n)"),
            dependents: Vec::new(),
            failing: Vec::new(),
        }),
        ..TableStructure::default()
    };
    let plan = plan_on(dialect, structure, changes).map_err(|error| error.to_string())?;
    let sql = plan.statements.into_iter().map(|statement| statement.sql);
    Ok(sql
        .map(|sql| sql.replacen("ALTER TABLE `shop`.`items` ", "", 1))
        .collect())
}

fn planned(changes: Vec<Alter>) -> Plan {
    plan(changes).unwrap_or_else(|error| panic!("{error}"))
}

/// What the changes write behind `ALTER TABLE` and the name of the table.
fn actions(changes: Vec<Alter>) -> Vec<String> {
    let statements = planned(changes).statements.into_iter();
    statements
        .map(|statement| statement.sql.replacen("ALTER TABLE `shop`.`items` ", "", 1))
        .collect()
}

fn retype(column: &str, type_name: &str) -> Alter {
    Alter::SetType {
        column: text(column),
        type_name: text(type_name),
        using: None,
    }
}

fn set_default(column: &str, default: Option<&str>) -> Alter {
    Alter::SetDefault {
        column: text(column),
        default: default.map(text),
    }
}

fn set_nullable(column: &str, nullable: bool) -> Alter {
    Alter::SetNullable {
        column: text(column),
        nullable,
    }
}

fn set_comment(column: &str, comment: Option<&str>) -> Alter {
    Alter::SetComment {
        column: text(column),
        comment: comment.map(text),
    }
}

fn new_column(name: &str, type_name: &str) -> NewColumn {
    NewColumn {
        name: text(name),
        type_name: text(type_name),
        nullable: true,
        ..NewColumn::default()
    }
}

#[test]
fn a_changed_column_keeps_what_the_structure_does_not_know() {
    let code = "`code` varchar(20) CHARACTER SET latin1 COLLATE latin1_bin";
    for (change, sql) in [
        (
            retype("code", "varchar(40)"),
            text("`code` varchar(40) CHARACTER SET latin1 COLLATE latin1_bin NULL DEFAULT 'a, (b' COMMENT 'it''s'"),
        ),
        (
            retype("code", "varchar(40) COLLATE utf8mb4_bin"),
            text("`code` varchar(40) COLLATE utf8mb4_bin NULL DEFAULT 'a, (b' COMMENT 'it''s'"),
        ),
        (
            retype("code", "int"),
            text("`code` int NULL DEFAULT 'a, (b' COMMENT 'it''s'"),
        ),
        (
            set_nullable("code", false),
            format!("{code} NOT NULL DEFAULT 'a, (b' COMMENT 'it''s'"),
        ),
        (set_default("code", None), format!("{code} NULL COMMENT 'it''s'")),
        (
            set_comment("code", Some("a\\b'c")),
            format!("{code} NULL DEFAULT 'a, (b' COMMENT 'a\\\\b''c'"),
        ),
        (set_comment("code", None), format!("{code} NULL DEFAULT 'a, (b'")),
        (
            set_comment("changed", Some("when")),
            text(
                "`changed` timestamp(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3) \
                 COMMENT 'when'",
            ),
        ),
        (
            set_default("changed", Some("NOW(3)")),
            text("`changed` timestamp(3) NOT NULL DEFAULT NOW(3) ON UPDATE CURRENT_TIMESTAMP(3)"),
        ),
        (
            set_nullable("hidden", false),
            text("`hidden` int NOT NULL DEFAULT '5' /*!80023 INVISIBLE */"),
        ),
        (set_nullable("price", false), text("`price` decimal(5,2) NOT NULL")),
        (retype("id", "bigint"), text("`id` bigint NOT NULL AUTO_INCREMENT")),
        (
            retype("double`d", "decimal(9,2)"),
            text("`double``d` decimal(9,2) GENERATED ALWAYS AS ((`price` * 2)) STORED COMMENT 'x'"),
        ),
    ] {
        assert_eq!(actions(vec![change]), [format!("MODIFY COLUMN {sql}")]);
    }
}

#[test]
fn mariadbs_json_is_a_text_with_a_check_that_goes_with_the_type() {
    let kept = "`data` longtext CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL CHECK (json_valid(`data`))";
    assert_eq!(
        actions(vec![set_nullable("data", false)]),
        [format!("MODIFY COLUMN {kept}")]
    );
    assert_eq!(
        actions(vec![set_comment("data", Some("x"))]),
        [
            "MODIFY COLUMN `data` longtext CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NULL DEFAULT NULL COMMENT 'x' \
          CHECK (json_valid(`data`))"
        ]
    );
    assert_eq!(
        actions(vec![retype("data", "longtext")]),
        ["MODIFY COLUMN `data` longtext NULL DEFAULT NULL"]
    );
}

#[test]
fn a_column_that_is_not_understood_or_was_not_read_is_refused() {
    let refused = |outcome: Result<Plan, AlterError>| {
        let error = outcome.err().map(|error| error.to_string()).unwrap_or_default();
        assert!(error.contains("without losing a part of it"), "{error}");
    };
    refused(plan(vec![set_comment("odd", Some("x"))]));
    refused(plan(vec![set_comment("loose", Some("x"))]));
    refused(plan(vec![Alter::OrderColumns(vec![text("odd")])]));
    let unread = TableStructure {
        source: None,
        ..items()
    };
    let mut edits = TableEdits::new(ObjectRef::new(Some("shop"), "items"), unread);
    edits.stage(set_nullable("price", false));
    refused(edits.plan(&MYSQL));
    assert_eq!(actions(vec![Alter::DropColumn(text("odd"))]), ["DROP COLUMN `odd`"]);
}

#[test]
fn a_definition_that_names_a_renamed_column_waits_for_the_new_name() {
    let rename = || Alter::RenameColumn {
        column: text("price"),
        name: text("cost"),
    };
    let refused = plan(vec![rename(), set_comment("double`d", None)]).err();
    assert!(matches!(refused, Some(AlterError::Renamed { name, .. }) if name == "price"));
    assert_eq!(
        actions(vec![rename(), set_nullable("price", false)]),
        [
            "RENAME COLUMN `price` TO `cost`",
            "MODIFY COLUMN `cost` decimal(5,2) NOT NULL"
        ]
    );
}

#[test]
fn several_moves_and_several_types_are_one_statement() {
    let order = ["price", "id", "code", "hidden", "changed"].map(text).to_vec();
    assert_eq!(
        actions(vec![Alter::OrderColumns(order)]),
        ["MODIFY COLUMN `price` decimal(5,2) NULL DEFAULT NULL FIRST, \
          MODIFY COLUMN `changed` timestamp(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) \
          ON UPDATE CURRENT_TIMESTAMP(3) AFTER `hidden`"]
    );
    assert_eq!(
        actions(vec![retype("id", "bigint"), retype("price", "double")]),
        ["MODIFY COLUMN `id` bigint NOT NULL AUTO_INCREMENT, MODIFY COLUMN `price` double NULL DEFAULT NULL"]
    );
}

#[test]
fn a_default_is_bare_only_where_the_servers_take_it() {
    for (type_name, default, sql) in [
        ("int", "5", "5"),
        ("int", "-1.5e3", "-1.5e3"),
        ("int", "1 + 1", "(1 + 1)"),
        ("int", "null", "null"),
        ("varchar(9)", "'a # b'", "'a # b'"),
        ("varchar(9)", "_utf8mb4'x'", "_utf8mb4'x'"),
        ("varchar(9)", "concat('a')", "(concat('a'))"),
        ("varchar(9)", "(uuid())", "(uuid())"),
        ("int", "(1) + (2)", "((1) + (2))"),
        ("text", "'a'", "('a')"),
        ("bit(3)", "b'101'", "b'101'"),
        ("datetime(3)", "CURRENT_TIMESTAMP(3)", "CURRENT_TIMESTAMP(3)"),
        ("timestamp", "now()", "now()"),
        ("timestamp", "now() + interval 1 day", "(now() + interval 1 day)"),
        ("date", "current_timestamp", "(current_timestamp)"),
    ] {
        let column = NewColumn {
            default: Some(text(default)),
            ..new_column("c", type_name)
        };
        assert_eq!(
            column::fresh(MYSQL, &column),
            Ok(format!("{type_name} NULL DEFAULT {sql}"))
        );
    }
}

#[test]
fn a_new_column_fills_the_rows_that_exist_and_then_takes_its_own_default() {
    let stock = NewColumn {
        nullable: false,
        fill: Some(text("7")),
        comment: Some(text("left")),
        ..new_column("stock", "int")
    };
    assert_eq!(
        actions(vec![Alter::AddColumn(stock)]),
        [
            "ADD COLUMN `stock` int NOT NULL DEFAULT 7 COMMENT 'left'",
            "MODIFY COLUMN `stock` int NOT NULL COMMENT 'left'",
        ]
    );
    let half = NewColumn {
        generated: Some(Generated {
            expression: text("price / 2"),
            stored: false,
        }),
        ..new_column("half", "double")
    };
    assert_eq!(
        actions(vec![Alter::AddColumn(half)]),
        ["ADD COLUMN `half` double GENERATED ALWAYS AS (price / 2) VIRTUAL"]
    );
}

#[test]
fn keys_checks_indexes_and_the_table_itself() {
    let key = |name: Option<&str>| NewKey {
        name: name.map(text),
        columns: vec![text("code")],
    };
    let index = |method: Option<&str>| NewIndex {
        name: Some(text("i")),
        parts: vec![
            IndexPart::column("code"),
            IndexPart {
                on: IndexOn::Expression(text("price * 2")),
                descending: true,
            },
        ],
        method: method.map(text),
        ..NewIndex::default()
    };
    let foreign = |columns: &[&str]| {
        Alter::AddForeignKey(NewForeignKey {
            name: Some(text("f")),
            columns: vec![text("code")],
            referenced_table: ObjectRef::new(Some("shop"), "codes"),
            referenced_columns: columns.iter().map(|column| text(column)).collect(),
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::Cascade,
        })
    };
    let check = Alter::AddCheck(NewCheck {
        name: Some(text("c")),
        expression: text("price > 0"),
    });
    for (change, sql) in [
        (Alter::AddPrimaryKey(key(None)), "ADD PRIMARY KEY (`code`)"),
        (Alter::AddUnique(key(Some("u"))), "ADD CONSTRAINT `u` UNIQUE (`code`)"),
        (check, "ADD CONSTRAINT `c` CHECK (price > 0)"),
        (
            foreign(&["code"]),
            "ADD CONSTRAINT `f` FOREIGN KEY (`code`) REFERENCES `shop`.`codes` (`code`) ON DELETE CASCADE",
        ),
        (Alter::AddIndex(index(None)), "ADD INDEX `i` (`code`, (price * 2) DESC)"),
        (
            Alter::AddIndex(index(Some("BTREE"))),
            "ADD INDEX `i` (`code`, (price * 2) DESC) USING BTREE",
        ),
        (
            Alter::AddIndex(NewIndex {
                parts: vec![IndexPart::column("code")],
                ..index(Some("fulltext"))
            }),
            "ADD FULLTEXT INDEX `i` (`code`)",
        ),
        (Alter::RenameTable(text("goods")), "RENAME TO `shop`.`goods`"),
        (Alter::TableComment(Some(text("a\\b"))), "COMMENT = 'a\\\\b'"),
    ] {
        assert_eq!(actions(vec![change]), [sql]);
    }
    let partial = NewIndex {
        predicate: Some(text("price > 0")),
        ..index(None)
    };
    for change in [
        foreign(&[]),
        Alter::AddIndex(partial),
        Alter::AddIndex(index(Some("gin"))),
    ] {
        assert!(matches!(plan(vec![change]), Err(AlterError::Unsupported { .. })));
    }
}

#[test]
fn a_new_table_is_one_statement() {
    let mut draft = TableDraft::new(ObjectRef::new(Some("shop"), "goods"));
    draft.columns = vec![
        NewColumn {
            nullable: false,
            identity: Some(Identity::ByDefault),
            ..new_column("id", "int")
        },
        new_column("name", "text"),
    ];
    draft.primary_key = Some(NewKey {
        name: None,
        columns: vec![text("id")],
    });
    draft.comment = Some(text("all"));
    let statements = draft.to_statements(&MYSQL).unwrap_or_else(|error| panic!("{error}"));
    let sql: Vec<&str> = statements.iter().map(|statement| statement.sql.as_str()).collect();
    assert_eq!(
        sql,
        [
            "CREATE TABLE `shop`.`goods` (\n  `id` int NOT NULL AUTO_INCREMENT,\n  `name` text NULL,\n  \
          PRIMARY KEY (`id`)\n) COMMENT = 'all'"
        ]
    );
}

#[test]
fn the_counter_is_no_part_of_the_structure() {
    let without = without_counter(CREATE);
    assert_eq!(without, CREATE.replace(" AUTO_INCREMENT=12", ""));
    assert_eq!(without_counter(&without), without);
}

#[test]
fn a_change_waits_shortly_and_is_strict_and_says_who_is_in_the_way() {
    let plan = planned(vec![retype("price", "int"), Alter::DropColumn(text("hidden"))]);
    let script = plan.script(false);
    assert!(
        script.starts_with(
            "SET SESSION lock_wait_timeout = 3;\nSET SESSION sql_mode = 'STRICT_ALL_TABLES';\nALTER TABLE"
        ),
        "{script}"
    );
    let warned = |change: usize, warning: Warning| {
        plan.cautions.contains(&Caution {
            change: Some(change),
            warning,
        })
    };
    assert!(warned(0, Warning::Copies) && warned(0, Warning::ConvertsOnly));
    assert!(warned(1, Warning::BreaksViews));
    assert_eq!(MYSQL.longest_name().map(|most| most.fits(&"é".repeat(64))), Some(true));
    assert_eq!(MYSQL.longest_name().map(|most| most.fits(&"e".repeat(65))), Some(false));
}

#[test]
fn every_change_to_a_column_is_one_statement() {
    let changes = vec![
        set_comment("code", Some("x")),
        set_default("code", Some("'b'")),
        set_nullable("code", false),
        retype("code", "varchar(40)"),
        set_comment("price", Some("y")),
    ];
    let plan = planned(changes);
    let sql: Vec<&str> = plan.statements.iter().map(|statement| statement.sql.as_str()).collect();
    assert_eq!(
        sql,
        [
            "ALTER TABLE `shop`.`items` MODIFY COLUMN `code` varchar(40) CHARACTER SET latin1 COLLATE latin1_bin \
          NOT NULL DEFAULT 'b' COMMENT 'x', MODIFY COLUMN `price` decimal(5,2) NULL DEFAULT NULL COMMENT 'y'"
        ]
    );
    let copies: Vec<Option<usize>> = plan
        .cautions
        .iter()
        .filter(|caution| caution.warning == Warning::Copies)
        .map(|caution| caution.change)
        .collect();
    assert_eq!(copies, [Some(3), Some(2)], "words alone copy nothing");
    let words = planned(vec![set_comment("code", None), set_default("code", None)]);
    assert!(words.cautions.is_empty());
}

#[test]
fn a_question_mark_that_the_server_wrote_never_goes_back() {
    let read = || column("c", "varchar(9)", Some("'?'"));
    let definition = "varchar(9) DEFAULT '?' COMMENT 'why?'";
    for change in [
        set_comment("c", Some("x")),
        set_nullable("c", false),
        retype("c", "text"),
    ] {
        let refused = written_on(MYSQL, read(), definition, vec![change]);
        assert!(refused.is_err_and(|error| error.contains("whether a ? in")));
    }
    let labels = "enum('a','?') DEFAULT NULL";
    let retyped = vec![retype("c", "enum('a','?','b')")];
    assert!(written_on(MYSQL, column("c", "enum('a','?')", None), labels, retyped).is_err());
    assert_eq!(
        written_on(MYSQL, read(), definition, vec![set_default("c", Some("'x'"))]),
        Ok(vec![text(
            "MODIFY COLUMN `c` varchar(9) NULL DEFAULT 'x' COMMENT 'why?'"
        )])
    );
    let plain = written_on(
        MYSQL,
        column("c", "int", None),
        "int DEFAULT NULL",
        vec![set_default("c", Some("'?'"))],
    );
    assert_eq!(plain, Ok(vec![text("MODIFY COLUMN `c` int NULL DEFAULT '?'")]));
}

#[test]
fn a_kept_default_follows_the_type() {
    let retyped = |from: &str, default: &str, definition: &str, to: &str| {
        written_on(
            MYSQL,
            column("c", from, Some(default)),
            definition,
            vec![retype("c", to)],
        )
    };
    assert_eq!(
        retyped("varchar(9)", "'5'", "varchar(9) DEFAULT '5'", "text"),
        Ok(vec![text("MODIFY COLUMN `c` text NULL DEFAULT ('5')")])
    );
    let moment = "timestamp(3) NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3)";
    for (to, now) in [
        ("datetime(6)", "CURRENT_TIMESTAMP(6)"),
        ("timestamp", "CURRENT_TIMESTAMP"),
    ] {
        assert_eq!(
            retyped("timestamp(3)", "CURRENT_TIMESTAMP(3)", moment, to),
            Ok(vec![format!(
                "MODIFY COLUMN `c` {to} NULL DEFAULT {now} ON UPDATE {now}"
            )])
        );
    }
}

#[test]
fn a_reference_system_stays_with_a_shape() {
    let create = "CREATE TABLE `t` (\n  `a` int(11) DEFAULT NULL,\n  `c` point NOT NULL\n)";
    assert!(holds_shapes(create) && !holds_shapes(CREATE));
    let systems = HashMap::from([(text("c"), text("4326"))]);
    let with = with_reference_systems(create, &systems);
    assert!(with.contains("`c` point REF_SYSTEM_ID=4326 NOT NULL"), "{with}");
    let change = |definition: &str, change: Alter| {
        let read = ColumnInfo {
            nullable: false,
            ..column("c", "point", None)
        };
        written_on(MARIADB, read, definition, vec![change])
    };
    let definition = "point REF_SYSTEM_ID=4326 NOT NULL";
    assert_eq!(
        change(definition, set_nullable("c", true)),
        Ok(vec![text("MODIFY COLUMN `c` point REF_SYSTEM_ID=4326 NULL")])
    );
    assert_eq!(
        change(definition, retype("c", "blob")),
        Ok(vec![text("MODIFY COLUMN `c` blob NOT NULL")])
    );
    assert_eq!(
        change("point NOT NULL /*!80003 SRID 4326 */", retype("c", "geometry")),
        Ok(vec![text("MODIFY COLUMN `c` geometry NOT NULL /*!80003 SRID 4326 */")])
    );
}

#[test]
fn only_the_check_of_json_itself_goes_with_the_type() {
    let read = || column("c", "json", None);
    let changed = |check: &str| {
        let definition = format!("longtext DEFAULT NULL CHECK ({check})");
        written_on(MARIADB, read(), &definition, vec![retype("c", "longtext")])
    };
    assert_eq!(
        changed("json_valid(`c`)"),
        Ok(vec![text("MODIFY COLUMN `c` longtext NULL DEFAULT NULL")])
    );
    assert_eq!(
        changed("json_valid(`c`) and `c` <> ''"),
        Ok(vec![text(
            "MODIFY COLUMN `c` longtext NULL DEFAULT NULL CHECK (json_valid(`c`) and `c` <> '')"
        )])
    );
}

/// `items` with a check on `price` alone, one on two columns, and one in the definition of `data`.
fn checked() -> TableStructure {
    let check = |name: &str, definition: &str| Check {
        name: text(name),
        definition: text(definition),
    };
    TableStructure {
        checks: vec![
            check("positive", "CHECK (`price` > 0)"),
            check("both", "CHECK (`price` > `hidden`)"),
            check("data", "CHECK (json_valid(`data`))"),
        ],
        ..items()
    }
}

#[test]
fn each_server_gets_what_it_takes() {
    let drop = |name: &str| Alter::DropCheck(text(name));
    let sql = |dialect: MySqlDialect, change: Alter| {
        let plan = plan_on(dialect, checked(), vec![change]).map_err(|error| error.to_string())?;
        let sql: Vec<String> = plan.statements.into_iter().map(|statement| statement.sql).collect();
        Ok::<String, String>(sql.join("; "))
    };
    assert_eq!(
        sql(MYSQL, drop("positive")),
        Ok(text("ALTER TABLE `shop`.`items` DROP CHECK `positive`"))
    );
    assert_eq!(
        sql(MARIADB, drop("positive")),
        Ok(text("ALTER TABLE `shop`.`items` DROP CONSTRAINT `positive`"))
    );
    assert!(sql(MARIADB, drop("data")).is_err_and(|error| error.contains("written with its column")));
    let on_expression = || {
        Alter::AddIndex(NewIndex {
            parts: vec![IndexPart {
                on: IndexOn::Expression(text("price * 2")),
                descending: false,
            }],
            ..NewIndex::default()
        })
    };
    assert!(sql(MYSQL, on_expression()).is_ok());
    assert!(sql(MARIADB, on_expression()).is_err_and(|error| error.contains("index an expression")));
    let computed = || {
        Alter::AddColumn(NewColumn {
            nullable: false,
            generated: Some(Generated {
                expression: text("price * 2"),
                stored: true,
            }),
            ..new_column("twice", "int")
        })
    };
    for change in [computed(), set_nullable("double`d", false)] {
        assert!(sql(MYSQL, change.clone()).is_ok());
        assert!(sql(MARIADB, change).is_err_and(|error| error.contains("whether it may be NULL")));
    }
}

#[test]
fn a_typed_backslash_is_refused_where_the_session_reads_it_as_it_is() {
    let plain = *MySqlDialect::of(false, true);
    let typed = || {
        [
            set_default("code", Some("'a\\b'")),
            retype("code", "enum('a\\b')"),
            Alter::AddColumn(NewColumn {
                fill: Some(text("'a\\b'")),
                ..new_column("n", "varchar(9)")
            }),
            Alter::AddCheck(NewCheck {
                name: None,
                expression: text("code <> 'a\\b'"),
            }),
        ]
    };
    for change in typed() {
        let refused = plan_on(plain, items(), vec![change]);
        assert!(refused.is_err_and(|error| error.to_string().contains("NO_BACKSLASH_ESCAPES")));
    }
    for change in typed() {
        assert!(plan(vec![change]).is_ok());
    }
    assert!(plan_on(plain, items(), vec![set_comment("code", Some("a\\b"))]).is_ok());
}

#[test]
fn a_timestamp_is_written_with_the_defaults_that_are_typed() {
    let sets = |change: Alter| {
        let settings = planned(vec![change]).settings.into_iter().map(|setting| setting.name);
        settings.collect::<Vec<String>>()
    };
    let always = ["lock_wait_timeout", "sql_mode"];
    let timestamps = ["lock_wait_timeout", "sql_mode", "explicit_defaults_for_timestamp"];
    assert_eq!(sets(set_nullable("changed", true)), timestamps);
    assert_eq!(sets(Alter::AddColumn(new_column("at", "TIMESTAMP(6)"))), timestamps);
    assert_eq!(sets(retype("changed", "datetime(3)")), always);
    assert_eq!(sets(Alter::DropColumn(text("changed"))), always);
}

/// What is said of `change` to `checked` with a foreign key on `code`, on this server.
fn said(dialect: MySqlDialect, change: Alter) -> Vec<Warning> {
    let read = TableStructure {
        foreign_keys: vec![ForeignKey {
            name: text("coded"),
            table: ObjectRef::new(Some("shop"), "items"),
            columns: vec![text("code")],
            referenced_table: ObjectRef::new(Some("shop"), "codes"),
            referenced_columns: vec![text("code")],
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        }],
        ..checked()
    };
    let plan = plan_on(dialect, read, vec![change]).unwrap_or_else(|error| panic!("{error}"));
    plan.cautions.into_iter().map(|caution| caution.warning).collect()
}

#[test]
fn what_uses_a_column_goes_along_or_is_in_the_way() {
    let used = |names: &[&str]| Warning::UsedBy(names.iter().map(|name| text(name)).collect());
    for dialect in [MYSQL, MARIADB] {
        let dropped = said(dialect, Alter::DropColumn(text("price")));
        assert!(
            dropped.contains(&Warning::TakesAlong(vec![text("positive")])),
            "{dropped:?}"
        );
        assert!(dropped.contains(&used(&["both", "double`d"])) && !dropped.contains(&Warning::DeletesValues));
        assert!(said(dialect, Alter::DropColumn(text("code"))).contains(&used(&["coded"])));
    }
    let renamed = |dialect: MySqlDialect| {
        said(
            dialect,
            Alter::RenameColumn {
                column: text("price"),
                name: text("cost"),
            },
        )
    };
    assert!(renamed(MYSQL).contains(&used(&["positive", "both", "double`d"])));
    assert!(
        !renamed(MARIADB)
            .iter()
            .any(|warning| matches!(warning, Warning::UsedBy(_)))
    );
    let retyped = |dialect: MySqlDialect| said(dialect, retype("code", "varchar(40)"));
    assert!(retyped(MYSQL).contains(&Warning::MustMatch(vec![text("coded")])));
    assert!(retyped(MARIADB).contains(&used(&["coded"])));
}

#[test]
fn what_becomes_of_the_values_is_said_for_each_server() {
    let filled = NewColumn {
        fill: Some(text("7")),
        ..new_column("n", "int")
    };
    assert!(said(MYSQL, Alter::AddColumn(filled)).contains(&Warning::MayKeepFill));
    let mut read = items();
    read.columns[1].type_name = text("enum('a','b')");
    let plan = plan_on(MYSQL, read, vec![retype("code", "int")]).unwrap_or_else(|error| panic!("{error}"));
    let warnings: Vec<&Warning> = plan.cautions.iter().map(|caution| &caution.warning).collect();
    assert!(warnings.contains(&&Warning::TurnsLabelsIntoPlaces) && !warnings.contains(&&Warning::ConvertsOnly));
}

#[test]
fn a_row_without_a_value_that_gets_the_present_time_is_told_of() {
    let filled = |dialect: MySqlDialect, from: &str, to: Option<&str>| {
        let mut read = items();
        read.columns[2].type_name = text(from);
        read.columns[2].nullable = true;
        let retyped = to.map(|to| retype("changed", to));
        let changes = retyped.into_iter().chain([set_nullable("changed", false)]).collect();
        let plan = plan_on(dialect, read, changes).unwrap_or_else(|error| panic!("{error}"));
        plan.cautions
            .iter()
            .any(|caution| caution.warning == Warning::FillsWithNow)
    };
    for dialect in [MYSQL, MARIADB] {
        assert!(filled(dialect, "datetime", Some("timestamp")));
        assert!(filled(dialect, "timestamp", Some("timestamp(3)")));
        assert!(!filled(dialect, "timestamp", Some("datetime")));
        assert!(!filled(dialect, "datetime", None));
        assert_eq!(filled(dialect, "timestamp", None), dialect == MARIADB);
    }
    assert!(Warning::FillsWithNow.loses_data());
}

#[test]
fn a_reference_system_that_is_typed_takes_the_place_of_the_old_one() {
    let retyped = |dialect: MySqlDialect, definition: &str, to: &str| {
        let read = ColumnInfo {
            nullable: false,
            ..column("c", "point", None)
        };
        written_on(dialect, read, definition, vec![retype("c", to)])
    };
    assert_eq!(
        retyped(MYSQL, "point NOT NULL /*!80003 SRID 4326 */", "point SRID 3857"),
        Ok(vec![text("MODIFY COLUMN `c` point SRID 3857 NOT NULL")])
    );
    assert_eq!(
        retyped(MARIADB, "point REF_SYSTEM_ID=4326 NOT NULL", "point ref_system_id=3857"),
        Ok(vec![text("MODIFY COLUMN `c` point ref_system_id=3857 NOT NULL")])
    );
}

#[test]
fn a_type_in_long_words_keeps_the_character_set() {
    let kept = "CHARACTER SET latin1 COLLATE latin1_bin NULL DEFAULT 'a, (b' COMMENT 'it''s'";
    for type_name in ["character varying(40)", "character(40)", "char(40)"] {
        assert_eq!(
            actions(vec![retype("code", type_name)]),
            [format!("MODIFY COLUMN `code` {type_name} {kept}")]
        );
    }
    let typed = "character varying(40) character set utf8mb4";
    assert_eq!(
        actions(vec![retype("code", typed)]),
        [format!(
            "MODIFY COLUMN `code` {typed} NULL DEFAULT 'a, (b' COMMENT 'it''s'"
        )]
    );
}

#[test]
fn what_the_servers_would_lose_or_refuse_halfway_is_refused_before() {
    let emoji = "ready \u{1F600}";
    let mut draft = TableDraft::new(ObjectRef::new(Some("shop"), "goods"));
    draft.columns = vec![new_column("id", "int")];
    draft.comment = Some(text(emoji));
    assert!(draft.to_statements(&MYSQL).is_err());
    let commented = NewColumn {
        comment: Some(text(emoji)),
        ..new_column("n", "int")
    };
    for change in [
        set_comment("code", Some(emoji)),
        Alter::TableComment(Some(text(emoji))),
        Alter::AddColumn(commented),
    ] {
        let refused = plan(vec![change]);
        assert!(refused.is_err_and(|error| error.to_string().contains("an emoji")));
    }
    assert!(plan(vec![set_comment("code", Some("\u{20AC} \u{4E2D}"))]).is_ok());

    let added = || Alter::AddColumn(new_column("n", "int"));
    let refused = plan(vec![added(), set_default("price", Some("(n + 1)"))]);
    assert!(matches!(refused, Err(AlterError::Unsupported { change: Some(1), .. })));
    assert!(plan(vec![added(), set_default("price", Some("(id + 1)"))]).is_ok());
}
