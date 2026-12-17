//! Postgres access. Every function here blocks and is meant for a worker thread; results go out
//! through a `sink` callback so this module knows nothing about the UI.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use postgres::{Client, NoTls, SimpleQueryMessage, SimpleQueryRow};

use crate::grid::{Column, Row, Status};

#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    pub schema: String,
    pub name: String,
    pub kind: Kind,
    /// The planner's row estimate, which is `None` until the table has been analysed.
    pub rows: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Table,
    View,
}

impl TableRef {
    pub fn select(&self) -> String {
        format!(
            "SELECT * FROM {}.{}",
            quote_ident(&self.schema),
            quote_ident(&self.name)
        )
    }
}

pub enum Event {
    Begin(Vec<Column>),
    Rows(Vec<Row>),
    Finished(Status),
}

/// Rows in the first fetch, kept small so the grid paints early, and in every later one.
const FIRST_FETCH: usize = 500;
const FETCH: usize = 10_000;

const LIST_TABLES: &str = "SELECT n.nspname, c.relname, c.relkind, c.reltuples::bigint \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE c.relkind IN ('r', 'p', 'v', 'm') \
      AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname !~ '^pg_toast' \
    ORDER BY n.nspname, c.relname";

fn connect(url: &str) -> Result<Client, String> {
    // No TLS yet: fine for a local or tunnelled server, not for a remote one.
    Client::connect(url, NoTls).map_err(describe)
}

fn describe(err: postgres::Error) -> String {
    match err.as_db_error() {
        Some(db) => db.message().to_owned(),
        None => err.to_string(),
    }
}

/// The database's name and its tables and views, user schemas only.
pub fn list_tables(url: &str) -> Result<(String, Vec<TableRef>), String> {
    let mut client = connect(url)?;
    let name = rows(client.simple_query("SELECT current_database()").map_err(describe)?)
        .first()
        .and_then(|r| r.get(0).map(str::to_owned))
        .unwrap_or_default();
    let tables = rows(client.simple_query(LIST_TABLES).map_err(describe)?)
        .iter()
        .map(|r| TableRef {
            schema: r.get(0).unwrap_or_default().to_owned(),
            name: r.get(1).unwrap_or_default().to_owned(),
            kind: if matches!(r.get(2), Some("v" | "m")) {
                Kind::View
            } else {
                Kind::Table
            },
            rows: r
                .get(3)
                .and_then(|n| n.parse::<i64>().ok())
                .and_then(|n| u64::try_from(n).ok()),
        })
        .collect();
    Ok((name, tables))
}

fn rows(messages: Vec<SimpleQueryMessage>) -> Vec<SimpleQueryRow> {
    messages
        .into_iter()
        .filter_map(|m| match m {
            SimpleQueryMessage::Row(r) => Some(r),
            _ => None,
        })
        .collect()
}

fn text_row(r: &SimpleQueryRow) -> Row {
    (0..r.len()).map(|i| r.get(i).map(Box::from)).collect()
}

/// Runs `sql` and streams what it returns to `sink`, always ending with [`Event::Finished`].
/// Setting `cancel` stops a streaming query at the next fetch.
pub fn run(url: &str, sql: &str, cancel: &Arc<AtomicBool>, sink: &dyn Fn(Event)) {
    let started = Instant::now();
    let sql = sql.trim().trim_end_matches(';').trim_end();
    let result = connect(url).and_then(|mut client| {
        if returns_rows(sql) {
            stream(&mut client, sql, cancel, sink, started)
        } else {
            execute(&mut client, sql, sink, started)
        }
    });
    sink(Event::Finished(result.unwrap_or_else(Status::Failed)));
}

/// A query: read through a server-side cursor so a large result arrives in batches and the
/// values come back as the text the server would print.
fn stream(
    client: &mut Client,
    sql: &str,
    cancel: &AtomicBool,
    sink: &dyn Fn(Event),
    started: Instant,
) -> Result<Status, String> {
    let statement = client.prepare(sql).map_err(describe)?;
    let columns = statement
        .columns()
        .iter()
        .enumerate()
        .map(|(i, c)| Column::new(i, c.name(), c.type_().name()))
        .collect();
    sink(Event::Begin(columns));
    client.batch_execute("BEGIN READ ONLY").map_err(describe)?;
    client
        .batch_execute(&format!("DECLARE quary_rows NO SCROLL CURSOR FOR {sql}"))
        .map_err(describe)?;
    let mut size = FIRST_FETCH;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Status::Cancelled);
        }
        let batch: Vec<Row> = rows(
            client
                .simple_query(&format!("FETCH {size} FROM quary_rows"))
                .map_err(describe)?,
        )
        .iter()
        .map(text_row)
        .collect();
        let last = batch.len() < size;
        if !batch.is_empty() {
            sink(Event::Rows(batch));
        }
        if last {
            return Ok(Status::Done(started.elapsed()));
        }
        size = FETCH;
    }
}

/// Anything else (DML, DDL, several statements): run it as is and show the last result.
fn execute(client: &mut Client, sql: &str, sink: &dyn Fn(Event), started: Instant) -> Result<Status, String> {
    let mut changed = 0;
    let mut batch: Vec<Row> = Vec::new();
    let mut columns: Option<Vec<Column>> = None;
    for message in client.simple_query(sql).map_err(describe)? {
        match message {
            SimpleQueryMessage::RowDescription(described) => {
                columns = Some(
                    described
                        .iter()
                        .enumerate()
                        .map(|(i, c)| Column::new(i, c.name(), ""))
                        .collect(),
                );
                batch.clear();
            }
            SimpleQueryMessage::Row(r) => batch.push(text_row(&r)),
            SimpleQueryMessage::CommandComplete(n) => changed = n,
            _ => {}
        }
    }
    let Some(columns) = columns else {
        return Ok(Status::Changed(changed, started.elapsed()));
    };
    sink(Event::Begin(columns));
    if !batch.is_empty() {
        sink(Event::Rows(batch));
    }
    Ok(Status::Done(started.elapsed()))
}

/// Whether `sql` is one statement a cursor can be declared for.
pub fn returns_rows(sql: &str) -> bool {
    let sql = sql.trim().trim_end_matches(';');
    if sql.contains(';') {
        return false;
    }
    let first = sql
        .split(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(first.as_str(), "select" | "with" | "values" | "table")
}

pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_single_queries_go_through_a_cursor() {
        assert!(returns_rows("select 1"));
        assert!(returns_rows("  WITH t AS (SELECT 1) SELECT * FROM t;"));
        assert!(returns_rows("VALUES (1), (2)"));
        assert!(returns_rows("table orders"));
        assert!(!returns_rows("update orders set total = 0"));
        assert!(!returns_rows("select 1; select 2"));
        assert!(!returns_rows("selection"));
        assert!(!returns_rows(""));
    }

    #[test]
    fn identifiers_are_quoted_with_embedded_quotes_doubled() {
        assert_eq!(quote_ident("orders"), "\"orders\"");
        assert_eq!(quote_ident("we\"ird"), "\"we\"\"ird\"");
        let t = TableRef {
            schema: "public".into(),
            name: "Order Lines".into(),
            kind: Kind::Table,
            rows: None,
        };
        assert_eq!(t.select(), "SELECT * FROM \"public\".\"Order Lines\"");
    }
}
