//! The pages of a table tab, as `TableQuery` writes them.

use quary_core::dialect::Dialect;
use quary_core::driver::Session;
use quary_core::grid::Row;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::query::TableQuery;
use quary_core::query::page::{Paging, StableOrder, query_columns, stable_order};

use crate::{rows, scalar};

/// The query of a table tab on `object`, a relation of `kind`, ordered as its pages are, and
/// whether that order is total.
///
/// # Panics
/// When the structure cannot be read.
pub fn tab_query(
    session: &mut dyn Session,
    dialect: &dyn Dialect,
    object: &ObjectRef,
    kind: ObjectKind,
) -> (TableQuery, bool) {
    let structure = match session.table_structure(object) {
        Ok(structure) => structure,
        Err(err) => panic!("the structure of {} could not be read: {err}", object.name),
    };
    let StableOrder { sort, tiebreak, total } = stable_order(&structure, kind, dialect);
    let query = TableQuery {
        sort,
        tiebreak,
        ..TableQuery::new(object.clone(), query_columns(&structure))
    };
    (query, total)
}

/// The rows of page `page`, counted from 0.
///
/// # Panics
/// When the page cannot be written or read.
pub fn page(
    session: &mut dyn Session,
    dialect: &dyn Dialect,
    query: &TableQuery,
    paging: &Paging,
    page: u64,
) -> Vec<Row> {
    let sql = TableQuery {
        limit: Some(paging.size),
        offset: paging.offset_of(page),
        ..query.clone()
    }
    .to_sql(dialect);
    match sql {
        Ok(sql) => rows(session, &sql),
        Err(err) => panic!("the page could not be written: {err}"),
    }
}

/// Every page of `query` at `size` rows, until one comes back short.
///
/// # Panics
/// As [`page`] does, when the rows cannot be counted, and when no page is short by the one that has to
/// be, going by the count.
pub fn every_page(session: &mut dyn Session, dialect: &dyn Dialect, query: &TableQuery, size: u64) -> Vec<Row> {
    let paging = Paging::new(size);
    let count = match query.count_sql(dialect) {
        Ok(sql) => scalar(session, &sql),
        Err(err) => panic!("the count could not be written: {err}"),
    };
    let Some(count) = count.and_then(|count| count.parse::<u64>().ok()) else {
        panic!("{query:?} could not be counted");
    };
    let mut all = Vec::new();
    for n in 0..=count / paging.size {
        let rows = page(session, dialect, query, &paging, n);
        let short = (rows.len() as u64) < paging.size;
        all.extend(rows);
        if short {
            return all;
        }
    }
    panic!(
        "{count} rows do not end within {} pages of {}: {query:?}",
        count / paging.size + 1,
        paging.size
    );
}

/// The first column of each row that holds a whole number there.
pub fn first_ids(rows: &[Row]) -> Vec<i64> {
    rows.iter()
        .filter_map(|row| row.first()?.as_deref()?.parse().ok())
        .collect()
}
