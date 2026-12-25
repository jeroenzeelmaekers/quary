//! The words of `information_schema` as the schema model has them.

use quary_core::dialect::{Dialect, is_plain_number};
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{Generated, Identity, Index, Key, ReferentialAction, Trigger, TriggerEvent, TriggerTiming};
use quary_core::type_class::TypeClass;

use crate::dialect::{MYSQL, string};

/// What both servers call the index of the primary key.
pub(super) const PRIMARY: &str = "PRIMARY";

/// The kind of a table or routine by its type, `None` for what Quary does not list, such as MariaDB's
/// packages.
pub(super) fn kind(word: &str) -> Option<ObjectKind> {
    match word {
        "BASE TABLE" | "SYSTEM VERSIONED" => Some(ObjectKind::Table),
        "VIEW" | "SYSTEM VIEW" => Some(ObjectKind::View),
        "SEQUENCE" => Some(ObjectKind::Sequence),
        "FUNCTION" => Some(ObjectKind::Function),
        "PROCEDURE" => Some(ObjectKind::Procedure),
        _ => None,
    }
}

/// A comment somebody wrote: the servers give every view the comment `VIEW`.
pub(super) fn comment(text: Option<String>, kind: ObjectKind) -> Option<String> {
    text.filter(|text| !text.is_empty() && !(kind == ObjectKind::View && text == "VIEW"))
}

pub(super) fn is_geometry(data_type: &str) -> bool {
    matches!(
        data_type,
        "geometry"
            | "point"
            | "linestring"
            | "polygon"
            | "multipoint"
            | "multilinestring"
            | "multipolygon"
            | "geomcollection"
            | "geometrycollection"
    )
}

pub(super) fn identity(extra: &str) -> Option<Identity> {
    extra.contains("auto_increment").then_some(Identity::ByDefault)
}

pub(super) fn generated(expression: Option<String>, extra: &str, is_mariadb: bool) -> Option<Generated> {
    let expression = expression.filter(|sql| !sql.is_empty())?;
    Some(Generated {
        expression: if is_mariadb { expression } else { unescaped(&expression) },
        stored: !extra.contains("VIRTUAL"),
    })
}

/// A column's default as SQL. MariaDB writes it so, and `NULL` for a column that has none. MySQL writes a
/// constant without its quotes and says in `extra` when it is an expression instead.
pub(super) fn default(value: String, class: TypeClass, extra: &str, is_mariadb: bool) -> Option<String> {
    if is_mariadb {
        return (value != "NULL").then_some(value);
    }
    if extra.contains("DEFAULT_GENERATED") {
        let is_time = value.starts_with("CURRENT_TIMESTAMP");
        let expression = unescaped(&value);
        return Some(if is_time { value } else { format!("({expression})") });
    }
    let is_sql = match class {
        TypeClass::Number => is_plain_number(&value) || value.starts_with("b'"),
        TypeClass::Binary => value.starts_with("0x"),
        _ => false,
    };
    Some(if is_sql { value } else { constant(&value) })
}

/// A text as `DEFAULT` takes it: one that is not a plain string is an expression, which has to be in
/// parentheses.
fn constant(value: &str) -> String {
    let text = string(value);
    if text.starts_with('\'') {
        text
    } else {
        format!("({text})")
    }
}

/// Undoes the escapes MySQL keeps expressions with: a quote in one comes as `\'`.
pub(super) fn unescaped(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            plain.push(c);
            continue;
        }
        match chars.next() {
            Some('0') => plain.push('\0'),
            Some('n') => plain.push('\n'),
            Some('r') => plain.push('\r'),
            Some('Z') => plain.push('\u{1A}'),
            Some(c) => plain.push(c),
            None => plain.push('\\'),
        }
    }
    plain
}

pub(super) fn check(clause: &str, is_enforced: bool, is_mariadb: bool) -> String {
    let clause = if is_mariadb {
        format!("({clause})")
    } else {
        unescaped(clause)
    };
    let enforced = if is_enforced { "" } else { " NOT ENFORCED" };
    format!("CHECK {clause}{enforced}")
}

pub(super) fn action(rule: &str) -> ReferentialAction {
    match rule {
        "CASCADE" => ReferentialAction::Cascade,
        "SET NULL" => ReferentialAction::SetNull,
        "SET DEFAULT" => ReferentialAction::SetDefault,
        "RESTRICT" => ReferentialAction::Restrict,
        _ => ReferentialAction::NoAction,
    }
}

/// One column or expression of an index.
#[derive(Clone, Debug)]
pub(super) struct IndexPart {
    pub index: String,
    pub unique: bool,
    pub method: String,
    pub column: Option<String>,
    /// How many characters or bytes of the column are indexed, `None` for all.
    pub prefix: Option<String>,
    pub descending: bool,
    pub expression: Option<String>,
}

/// The key an index makes, `None` when it is not unique, or only for a part of a value or an expression.
pub(super) fn key(parts: &[IndexPart]) -> Option<Key> {
    let first = parts.first().filter(|part| part.unique)?;
    let columns: Option<Vec<String>> = parts
        .iter()
        .map(|part| part.column.clone().filter(|_| part.prefix.is_none()))
        .collect();
    Some(Key {
        name: first.index.clone(),
        columns: columns?,
    })
}

pub(super) fn index(parts: &[IndexPart], table: &ObjectRef) -> Option<Index> {
    let first = parts.first()?;
    let named = |part: &IndexPart| match (&part.column, &part.expression) {
        (Some(column), _) => column.clone(),
        (None, Some(expression)) => format!("({expression})"),
        (None, None) => String::new(),
    };
    let written = |part: &IndexPart| {
        let mut sql = match &part.column {
            Some(column) => MYSQL.quote_ident(column),
            None => named(part),
        };
        if let Some(prefix) = &part.prefix
            && first.method != "SPATIAL"
        {
            sql.push_str(&format!("({prefix})"));
        }
        if part.descending {
            sql.push_str(" DESC");
        }
        sql
    };
    let columns = parts.iter().map(written).collect::<Vec<_>>().join(", ");
    let on = MYSQL.qualified(table);
    let name = MYSQL.quote_ident(&first.index);
    let is_primary = first.index == PRIMARY;
    let definition = match first.method.as_str() {
        _ if is_primary => format!("ALTER TABLE {on} ADD PRIMARY KEY ({columns})"),
        kind @ ("FULLTEXT" | "SPATIAL") => format!("CREATE {kind} INDEX {name} ON {on} ({columns})"),
        method => {
            let unique = if first.unique { "UNIQUE " } else { "" };
            format!("CREATE {unique}INDEX {name} ON {on} ({columns}) USING {method}")
        }
    };
    Some(Index {
        name: first.index.clone(),
        columns: parts.iter().map(named).collect(),
        unique: first.unique,
        primary: is_primary,
        valid: true,
        method: first.method.to_lowercase(),
        predicate: None,
        definition,
    })
}

/// A trigger on the table `on`, `None` for a timing or an event there is no word for.
pub(super) fn trigger(name: &str, timing: &str, event: &str, statement: &str, on: &ObjectRef) -> Option<Trigger> {
    let trigger = ObjectRef {
        name: name.to_owned(),
        ..on.clone()
    };
    Some(Trigger {
        name: name.to_owned(),
        timing: match timing {
            "BEFORE" => TriggerTiming::Before,
            "AFTER" => TriggerTiming::After,
            _ => return None,
        },
        events: vec![match event {
            "INSERT" => TriggerEvent::Insert,
            "UPDATE" => TriggerEvent::Update,
            "DELETE" => TriggerEvent::Delete,
            _ => return None,
        }],
        for_each_row: true,
        enabled: true,
        definition: format!(
            "CREATE TRIGGER {} {timing} {event} ON {} FOR EACH ROW {statement}",
            MYSQL.qualified(&trigger),
            MYSQL.qualified(on)
        ),
        function: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orders() -> ObjectRef {
        ObjectRef::new(Some("shop"), "orders")
    }

    fn part(index: &str, column: &str) -> IndexPart {
        IndexPart {
            index: index.to_owned(),
            unique: true,
            method: "BTREE".to_owned(),
            column: Some(column.to_owned()),
            prefix: None,
            descending: false,
            expression: None,
        }
    }

    fn mysql(value: &str, class: TypeClass, extra: &str) -> Option<String> {
        default(value.to_owned(), class, extra, false)
    }

    #[test]
    fn a_default_of_mysql_is_written_as_sql() {
        for (value, class, extra, sql) in [
            ("open", TypeClass::Text, "", "'open'"),
            ("it's", TypeClass::Text, "", "'it''s'"),
            (
                "C:\\new",
                TypeClass::Text,
                "",
                "(CONCAT(_utf8mb4'C:', _utf8mb4 X'5C', _utf8mb4'new'))",
            ),
            ("5", TypeClass::Number, "", "5"),
            ("b'101'", TypeClass::Number, "", "b'101'"),
            ("0x6162", TypeClass::Binary, "", "0x6162"),
            (
                "CURRENT_TIMESTAMP(6)",
                TypeClass::DateTime,
                "DEFAULT_GENERATED",
                "CURRENT_TIMESTAMP(6)",
            ),
            ("uuid()", TypeClass::Text, "DEFAULT_GENERATED", "(uuid())"),
            (r"_utf8mb4\'a\'", TypeClass::Text, "DEFAULT_GENERATED", "(_utf8mb4'a')"),
        ] {
            assert_eq!(mysql(value, class, extra).as_deref(), Some(sql), "{value}");
        }
    }

    #[test]
    fn a_default_of_mariadb_is_sql_already() {
        let read = |value: &str| default(value.to_owned(), TypeClass::Text, "", true);
        assert_eq!(read("'open'").as_deref(), Some("'open'"));
        assert_eq!(read("NULL"), None);
    }

    #[test]
    fn a_generated_column_says_whether_it_is_stored() {
        let read = |sql: &str, extra| generated(Some(sql.to_owned()), extra, false);
        let stored = read("(`a` + 1)", "STORED GENERATED").map(|generated| generated.stored);
        assert_eq!(stored, Some(true));
        let concat = read(r"concat(`a`,_utf8mb4\'it\\\'s\')", "VIRTUAL GENERATED");
        assert_eq!(
            concat,
            Some(Generated {
                expression: r"concat(`a`,_utf8mb4'it\'s')".to_owned(),
                stored: false,
            })
        );
        assert_eq!(read("", "DEFAULT_GENERATED"), None);
    }

    #[test]
    fn a_check_reads_the_same_from_both_servers() {
        assert_eq!(check("(`quantity` > 0)", true, false), "CHECK (`quantity` > 0)");
        assert_eq!(check("`quantity` > 0", true, true), "CHECK (`quantity` > 0)");
        assert_eq!(check("(`a` > 0)", false, false), "CHECK (`a` > 0) NOT ENFORCED");
    }

    #[test]
    fn only_whole_columns_make_a_key() {
        let whole = [part("k", "a"), part("k", "b")];
        assert_eq!(key(&whole).map(|key| key.columns), Some(vec!["a".into(), "b".into()]));
        let prefix = IndexPart {
            prefix: Some("3".into()),
            ..part("k", "a")
        };
        let expression = IndexPart {
            column: None,
            expression: Some("lower(`a`)".into()),
            ..part("k", "a")
        };
        let plain = IndexPart {
            unique: false,
            ..part("k", "a")
        };
        for parts in [[prefix], [expression], [plain]] {
            assert_eq!(key(&parts), None, "{parts:?}");
        }
    }

    #[test]
    fn an_index_is_written_with_what_it_covers() {
        let parts = [
            IndexPart {
                unique: false,
                prefix: Some("10".into()),
                descending: true,
                ..part("by name", "name")
            },
            IndexPart {
                column: None,
                expression: Some("lower(`a`)".into()),
                ..part("by name", "")
            },
        ];
        let Some(index) = index(&parts, &orders()) else {
            panic!("there is an index");
        };
        assert_eq!(index.columns, ["name", "(lower(`a`))"]);
        assert_eq!(
            index.definition,
            "CREATE INDEX `by name` ON `shop`.`orders` (`name`(10) DESC, (lower(`a`))) USING BTREE"
        );
        assert_eq!(
            (index.method.as_str(), index.unique, index.primary),
            ("btree", false, false)
        );
    }

    #[test]
    fn a_trigger_is_one_event_with_its_statement() {
        let Some(read) = trigger("touch", "BEFORE", "UPDATE", "SET NEW.a = 1", &orders()) else {
            panic!("there is a trigger");
        };
        assert_eq!(
            (read.timing, read.events.as_slice()),
            (TriggerTiming::Before, &[TriggerEvent::Update][..])
        );
        assert_eq!(
            read.definition,
            "CREATE TRIGGER `shop`.`touch` BEFORE UPDATE ON `shop`.`orders` FOR EACH ROW SET NEW.a = 1"
        );
        assert_eq!(trigger("t", "INSTEAD OF", "UPDATE", "", &orders()), None);
    }

    #[test]
    fn a_view_has_no_comment_of_its_own() {
        assert_eq!(comment(Some("VIEW".into()), ObjectKind::View), None);
        assert_eq!(comment(Some("VIEW".into()), ObjectKind::Table).as_deref(), Some("VIEW"));
        assert_eq!(comment(Some(String::new()), ObjectKind::Table), None);
    }
}
