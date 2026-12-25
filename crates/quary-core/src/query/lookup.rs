//! Finds the row a foreign key can point at: the `SELECT` behind the box that lists rows of the
//! referenced table while a key is typed.

use crate::dialect::Dialect;
use crate::grid::SortDir;
use crate::object::ObjectRef;
use crate::query::page::query_columns;
use crate::query::{
    Combine, Filter, FilterOp, FilterValue, QueryColumn, QueryError, Sort, TableQuery, checked_name, filter, value,
};
use crate::schema::TableStructure;
use crate::type_class::TypeClass;

/// The most characters read of a row's text, which can be a whole document.
const TEXT_READ: usize = 200;

/// The rows of a referenced table: their key and, where the table has one, their first text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lookup {
    table: ObjectRef,
    key: QueryColumn,
    label: Option<QueryColumn>,
}

impl Lookup {
    /// The table and the column that `column` of the table `structure` describes points at. `None` when
    /// it points at none, at more than one, or only together with other columns.
    pub fn target<'a>(structure: &'a TableStructure, column: &str) -> Option<(&'a ObjectRef, &'a str)> {
        let mut keys = structure
            .foreign_keys
            .iter()
            .filter(|key| key.columns.iter().any(|c| c == column));
        let (key, None) = (keys.next()?, keys.next()) else {
            return None;
        };
        match key.referenced_columns.as_slice() {
            [referenced] if key.columns.len() == 1 => Some((&key.referenced_table, referenced)),
            _ => None,
        }
    }

    /// The rows of `table`, which `structure` describes, by its column `key`.
    pub fn new(table: ObjectRef, structure: &TableStructure, key: &str) -> Option<Lookup> {
        let columns = query_columns(structure);
        let label = columns.iter().find(|c| c.class == TypeClass::Text && c.name != key);
        Some(Lookup {
            table,
            label: label.cloned(),
            key: columns.iter().find(|c| c.name == key)?.clone(),
        })
    }

    /// The first `limit` rows that fit `typed`, each with its key and the start of its text. A number is
    /// only looked for at the start of a key that is one; anything else is looked for there and anywhere in
    /// the text. The rows whose key or text is `typed` come first, then those that start with it, then
    /// the rest, each by their key.
    pub fn sql(&self, typed: &str, limit: u64, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let typed = typed.trim();
        let columns = std::iter::once(&self.key).chain(&self.label);
        let mut query = TableQuery::new(self.table.clone(), columns.cloned().collect());
        query.combine = Combine::Or;
        if !typed.is_empty() {
            let filter = |column: &QueryColumn, op| Filter::new(&column.name, op, FilterValue::one(typed));
            let is_key = self.key.class == TypeClass::Number && value::typed(typed, TypeClass::Number).is_some();
            query.filters.push(filter(&self.key, FilterOp::StartsWith));
            if !is_key {
                let label = self.label.as_ref().map(|label| filter(label, FilterOp::Contains));
                query.filters.extend(label);
            }
        }
        let mut sql = format!("SELECT {}", self.selected(dialect)?);
        query.push_source_and_conditions(&mut sql, dialect)?;
        sql.push_str("\nORDER BY ");
        if !typed.is_empty() {
            sql.push_str(&self.rank(typed, dialect)?);
            sql.push_str(", ");
        }
        let by_key = Sort::new(&self.key.name, SortDir::Ascending);
        sql.push_str(&query.sort_key(&by_key, dialect)?);
        sql.push('\n');
        sql.push_str(&dialect.limit_offset(limit, 0));
        Ok(sql)
    }

    fn selected(&self, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let key = dialect.quote_ident(checked_name(&self.key.name)?);
        let Some(label) = &self.label else {
            return Ok(key);
        };
        let name = dialect.quote_ident(checked_name(&label.name)?);
        let start = dialect.first_chars(&dialect.as_text(&name, label.class), TEXT_READ);
        Ok(format!("{key}, {start} AS {name}"))
    }

    /// How well a row fits `typed`, the best first.
    fn rank(&self, typed: &str, dialect: &dyn Dialect) -> Result<String, QueryError> {
        let fits = |around| -> Result<String, QueryError> {
            let columns = std::iter::once(&self.key).chain(&self.label);
            let each = columns.map(|column| filter::like_plain(column, around, typed, dialect));
            Ok(each.collect::<Result<Vec<String>, QueryError>>()?.join(" OR "))
        };
        Ok(format!(
            "CASE WHEN {} THEN 0 WHEN {} THEN 1 ELSE 2 END",
            fits(("", ""))?,
            fits(("", "%"))?
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::AnsiDialect;
    use crate::schema::{ColumnInfo, ForeignKey, ReferentialAction};

    fn structure(columns: &[(&str, &str, TypeClass)]) -> TableStructure {
        let columns = columns.iter().map(|&(name, ty, class)| ColumnInfo {
            name: name.to_owned(),
            type_name: ty.to_owned(),
            type_class: class,
            base_type: None,
            has_equality: true,
            orderable: true,
            ties_differ: false,
            nullable: true,
            default: None,
            identity: None,
            generated: None,
            comment: None,
            enum_values: Vec::new(),
        });
        TableStructure {
            columns: columns.collect(),
            ..TableStructure::default()
        }
    }

    fn customers() -> Lookup {
        let table = ObjectRef::new(Some("public"), "customers");
        let columns = structure(&[
            ("id", "int4", TypeClass::Number),
            ("since", "date", TypeClass::DateTime),
            ("name", "text", TypeClass::Text),
            ("note", "text", TypeClass::Text),
        ]);
        Lookup::new(table, &columns, "id").expect("the table has the key")
    }

    fn sql(lookup: &Lookup, typed: &str) -> String {
        lookup.sql(typed, 20, &AnsiDialect).expect("the lookup can be written")
    }

    fn points(columns: &[&str], table: &str, referenced: &[&str]) -> ForeignKey {
        let owned = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        ForeignKey {
            name: format!("{table}_fk"),
            table: ObjectRef::new(None, "orders"),
            columns: owned(columns),
            referenced_table: ObjectRef::new(None, table),
            referenced_columns: owned(referenced),
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        }
    }

    #[test]
    fn nothing_typed_lists_the_first_rows() {
        assert_eq!(
            sql(&customers(), " "),
            "SELECT \"id\", SUBSTRING(\"name\", 1, 200) AS \"name\"\nFROM \"public\".\"customers\"\nORDER BY \"id\" ASC\nLIMIT 20"
        );
    }

    #[test]
    fn a_number_is_looked_for_in_the_key_and_a_text_in_both() {
        let number = sql(&customers(), "12");
        assert!(number.contains("'12%'") && !number.contains("'%12%'"), "{number}");
        let text = sql(&customers(), "O'Br_");
        assert!(text.contains("'O''Br!_%'") && text.contains("'%O''Br!_%'"), "{text}");
        assert!(text.contains(" OR ") && !text.contains("\"note\""), "{text}");
    }

    #[test]
    fn a_row_that_is_the_text_comes_before_one_that_starts_with_it_and_one_that_only_has_it() {
        let named = sql(&customers(), " Ann ");
        let (_, order) = named.split_once("ORDER BY ").expect("the rows are ordered");
        let places = [
            "LOWER('Ann')",
            "THEN 0",
            "LOWER('Ann%')",
            "THEN 1",
            "ELSE 2 END, \"id\" ASC\nLIMIT 20",
        ];
        let found = places.map(|part| order.find(part).unwrap_or_else(|| panic!("no {part}: {named}")));
        assert!(found.is_sorted(), "{named}");
        assert!(!order.contains("'%Ann%'"), "{named}");
    }

    #[test]
    fn a_key_that_is_a_text_has_the_next_text_beside_it() {
        let codes = structure(&[("code", "text", TypeClass::Text), ("name", "text", TypeClass::Text)]);
        let table = ObjectRef::new(None, "countries");
        let lookup = Lookup::new(table.clone(), &codes, "code").expect("the table has the key");
        assert!(sql(&lookup, "1").starts_with("SELECT \"code\", SUBSTRING(\"name\", 1, 200) AS \"name\"\nFROM"));
        assert!(sql(&lookup, "1").contains("'%1%'"), "a text key can hold any digit");
        assert_eq!(Lookup::new(table, &codes, "gone"), None);
    }

    #[test]
    fn a_table_without_a_text_is_looked_up_by_its_key_alone() {
        let bare = structure(&[("id", "int4", TypeClass::Number)]);
        let lookup = Lookup::new(ObjectRef::new(None, "t"), &bare, "id").expect("the table has the key");
        assert!(sql(&lookup, "abc").starts_with("SELECT \"id\"\nFROM"));
    }

    #[test]
    fn only_a_column_that_points_at_one_table_by_itself_has_a_target() {
        let orders = TableStructure {
            foreign_keys: vec![
                points(&["customer"], "customers", &["id"]),
                points(&["country", "city"], "cities", &["country", "name"]),
                points(&["thing"], "things", &["id"]),
                points(&["thing"], "items", &["id"]),
            ],
            ..TableStructure::default()
        };
        let customers = ObjectRef::new(None, "customers");
        assert_eq!(Lookup::target(&orders, "customer"), Some((&customers, "id")));
        for column in ["country", "thing", "total"] {
            assert_eq!(Lookup::target(&orders, column), None, "{column}");
        }
    }
}
