//! What the names of DuckDB's types mean, as `duckdb_columns()` and a result spell them.

use quary_core::type_class::TypeClass;

use crate::value::unquoted;

/// The class of the type spelled `name`, such as `DECIMAL(18,3)`, `INTEGER[]` or `ENUM('a', 'b')`.
pub fn type_class(name: &str) -> TypeClass {
    let name = name.trim();
    if name.ends_with(']') {
        return TypeClass::Array;
    }
    let base = name.split('(').next().unwrap_or_default().trim();
    match base.to_ascii_uppercase().as_str() {
        "TINYINT" | "SMALLINT" | "INTEGER" | "BIGINT" | "HUGEINT" | "UTINYINT" | "USMALLINT" | "UINTEGER"
        | "UBIGINT" | "UHUGEINT" | "BIGNUM" | "VARINT" | "DECIMAL" | "FLOAT" | "DOUBLE" => TypeClass::Number,
        "VARCHAR" => TypeClass::Text,
        "BOOLEAN" => TypeClass::Bool,
        "JSON" => TypeClass::Json,
        "BLOB" => TypeClass::Binary,
        "UUID" => TypeClass::Uuid,
        "ENUM" => TypeClass::Enum,
        "INTERVAL" => TypeClass::DateTime,
        moment if ["DATE", "TIME"].iter().any(|start| moment.starts_with(start)) => TypeClass::DateTime,
        _ => TypeClass::Other,
    }
}

/// Whether a value of the type is a moment that prints in the session's time zone.
pub fn prints_in_the_session_zone(name: &str) -> bool {
    let name = name.trim().to_ascii_uppercase();
    name.starts_with("TIMESTAMP") && (name.ends_with("WITH TIME ZONE") || name.starts_with("TIMESTAMPTZ"))
}

/// Whether the text of a value of the type spelled `name` leaves out what it is: a `VARIANT`, or a union
/// inside another value. Only a union that is the whole value says which member it holds.
pub fn loses_its_type(name: &str) -> bool {
    let name = name.trim();
    let mut rest = name;
    while let Some(first) = rest.chars().next() {
        if matches!(first, '"' | '\'')
            && let Some((_, after)) = unquoted(rest, first)
        {
            rest = after;
            continue;
        }
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_'));
        let end = end.unwrap_or(rest.len()).max(first.len_utf8());
        let (word, after) = rest.split_at(end);
        let is_whole = rest.len() == name.len() && !name.ends_with(']');
        let is_lost = match word {
            "VARIANT" => !after.starts_with(' '),
            "UNION" => after.starts_with('(') && !is_whole,
            _ => false,
        };
        if is_lost {
            return true;
        }
        rest = after;
    }
    false
}

/// The labels of the type spelled `ENUM('a', 'b')`, none for any other type.
pub fn enum_labels(name: &str) -> Vec<String> {
    let Some(mut rest) = name.strip_prefix("ENUM(").and_then(|rest| rest.strip_suffix(')')) else {
        return Vec::new();
    };
    let mut labels = Vec::new();
    while let Some((label, after)) = unquoted(rest, '\'') {
        labels.push(label);
        rest = after.trim_start_matches([',', ' ']);
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_is_classed_by_its_name() {
        for (names, class) in [
            (
                &["INTEGER", "HUGEINT", "UHUGEINT", "DECIMAL(18,3)", "DOUBLE", "BIGNUM"][..],
                TypeClass::Number,
            ),
            (&["VARCHAR"], TypeClass::Text),
            (&["BOOLEAN"], TypeClass::Bool),
            (
                &[
                    "DATE",
                    "TIME",
                    "TIME_NS",
                    "TIME WITH TIME ZONE",
                    "TIMESTAMP",
                    "TIMESTAMP_NS",
                    "TIMESTAMP WITH TIME ZONE",
                    "INTERVAL",
                ],
                TypeClass::DateTime,
            ),
            (&["JSON"], TypeClass::Json),
            (&["BLOB"], TypeClass::Binary),
            (&["UUID"], TypeClass::Uuid),
            (&["ENUM('a', 'b[]')"], TypeClass::Enum),
            (
                &["INTEGER[]", "INTEGER[3]", "STRUCT(a INTEGER)[]", "VARCHAR[][]"],
                TypeClass::Array,
            ),
            (
                &[
                    "STRUCT(a INTEGER, b INTEGER[])",
                    "MAP(VARCHAR, INTEGER)",
                    "UNION(num INTEGER, str VARCHAR)",
                    "BIT",
                    "VARIANT",
                    "GEOMETRY",
                    "\"NULL\"",
                    "",
                ],
                TypeClass::Other,
            ),
        ] {
            for name in names {
                assert_eq!(type_class(name), class, "{name}");
            }
        }
    }

    #[test]
    fn only_a_timestamp_with_a_zone_depends_on_the_session() {
        assert!(prints_in_the_session_zone("TIMESTAMP WITH TIME ZONE"));
        for name in ["TIMESTAMP", "TIMESTAMP_NS", "TIME WITH TIME ZONE", "VARCHAR"] {
            assert!(!prints_in_the_session_zone(name), "{name}");
        }
    }

    #[test]
    fn a_variant_and_a_union_inside_a_value_lose_their_type() {
        for name in [
            "VARIANT",
            "VARIANT[]",
            "MAP(VARCHAR, VARIANT)",
            "STRUCT(u UNION(n INTEGER, v VARCHAR), n INTEGER)",
            "UNION(n INTEGER)[]",
            "UNION(a UNION(n INTEGER, v VARCHAR), b INTEGER)",
            "UNION(a VARIANT, b INTEGER)",
            "STRUCT(\"a \"\"b\" VARIANT)",
        ] {
            assert!(loses_its_type(name), "{name}");
        }
        for name in [
            "",
            "INTEGER",
            "UNION(n INTEGER, v VARCHAR)",
            "STRUCT(VARIANT INTEGER, UNION INTEGER)",
            "STRUCT(\"UNION(\" INTEGER, \"VARIANT\" DATE)",
            "ENUM('VARIANT', 'UNION(', 'it''s')",
            "DECIMAL(18,3)",
            "TIMESTAMP WITH TIME ZONE",
        ] {
            assert!(!loses_its_type(name), "{name}");
        }
    }

    #[test]
    fn the_labels_of_an_enum_keep_their_quotes_and_commas() {
        assert_eq!(enum_labels("ENUM('a', 'o''k', 'x, y')"), ["a", "o'k", "x, y"]);
        assert_eq!(enum_labels("ENUM('')"), [""]);
        assert!(enum_labels("VARCHAR").is_empty());
    }
}
