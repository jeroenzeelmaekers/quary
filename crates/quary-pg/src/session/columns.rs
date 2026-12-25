//! What columns a query returns, asked in a way that leaves nothing behind in the server session.

use postgres::SimpleQueryMessage;
use quary_core::error::DbError;
use quary_core::grid::Column;
use quary_core::type_class::TypeClass;

use super::{PgSession, describe, shifted};
use crate::introspect::column_class;
use crate::types::type_class;

/// The type each column of a prepared statement has: its name, and the class of the type a domain is
/// based on.
const RESULT_TYPES: &str = "\
SELECT t.typname, b.oid, b.typcategory
FROM pg_prepared_statements p
CROSS JOIN LATERAL unnest(p.result_types::oid[]) WITH ORDINALITY AS c(oid, place)
JOIN pg_type t ON t.oid = c.oid
CROSS JOIN LATERAL (
  WITH RECURSIVE chain(oid, typtype, typbasetype, typcategory, depth) AS (
    SELECT t.oid, t.typtype, t.typbasetype, t.typcategory, 0
    UNION ALL
    SELECT up.oid, up.typtype, up.typbasetype, up.typcategory, chain.depth + 1
    FROM pg_type up JOIN chain ON up.oid = chain.typbasetype
    WHERE chain.typtype = 'd'
  )
  SELECT chain.oid, chain.typcategory FROM chain ORDER BY chain.depth DESC LIMIT 1
) b
WHERE p.name = ";

/// The columns of a query, as far as they are known before its cursor is open.
pub(super) enum Columns {
    Whole(Vec<Column>),
    /// Their types only, in order.
    Types(Vec<(String, TypeClass)>),
}

impl PgSession {
    /// The columns of `sql` through a statement the client library prepares, which it may keep.
    pub(super) fn prepared_columns(&mut self, sql: &str) -> Result<Vec<Column>, DbError> {
        let statement = self.client()?.prepare(sql).map_err(describe)?;
        Ok(statement
            .columns()
            .iter()
            .enumerate()
            .map(|(i, c)| Column::new(i, c.name(), c.type_().name(), type_class(c.type_())))
            .collect())
    }

    /// The columns of `sql` inside the open transaction of a session that others get next. The
    /// client library looks up a type it does not know with statements it keeps on the session, so
    /// the server is asked where it can tell. Its statement has a name of its own, since one of a
    /// transaction that failed stays.
    pub(super) fn columns_inside(&mut self, sql: &str) -> Result<Columns, DbError> {
        if !self.server.tells_result_types() {
            return self.prepared_columns(sql).map(Columns::Whole);
        }
        let name = format!("quary_{}", crate::pooler::mark());
        let prepare = format!("PREPARE {name} AS ");
        self.client()?
            .batch_execute(&format!("{prepare}{sql}"))
            .map_err(|err| shifted(describe(err), &prepare))?;
        let rows = self.query(&format!("{RESULT_TYPES}'{name}' ORDER BY c.place; DEALLOCATE {name}"))?;
        let types = rows
            .iter()
            .map(|row| {
                let oid = row.get(1).and_then(|oid| oid.parse().ok()).unwrap_or_default();
                let class = column_class(oid, row.get(2).unwrap_or_default());
                (row.get(0).unwrap_or_default().to_owned(), class)
            })
            .collect();
        Ok(Columns::Types(types))
    }

    /// The columns of the open cursor, whose names it tells without moving.
    pub(super) fn cursor_columns(&mut self, columns: Columns) -> Result<Vec<Column>, DbError> {
        let types = match columns {
            Columns::Whole(columns) => return Ok(columns),
            Columns::Types(types) => types,
        };
        let messages = self
            .client()?
            .simple_query("FETCH 0 FROM quary_rows")
            .map_err(describe)?;
        let named = messages.iter().find_map(|message| match message {
            SimpleQueryMessage::RowDescription(columns) => Some(columns),
            _ => None,
        });
        Ok(named
            .into_iter()
            .flat_map(|columns| columns.iter())
            .enumerate()
            .map(|(i, column)| match types.get(i) {
                Some((ty, class)) => Column::new(i, column.name(), ty, *class),
                None => Column::new(i, column.name(), "", TypeClass::Other),
            })
            .collect())
    }
}
