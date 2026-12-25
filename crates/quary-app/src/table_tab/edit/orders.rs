//! The scenes of the larger editor and of the box of a foreign key, on a table that has both: orders
//! that point at the accounts.

use std::sync::Arc;

use quary_core::dialect::Dialect;
use quary_core::grid::Row;
use quary_core::object::ObjectRef;
use quary_core::query::Lookup;
use quary_core::schema::{ColumnInfo, ForeignKey, Key, ReferentialAction, TableStructure};
use quary_core::selection::CellAt;
use quary_core::type_class::TypeClass;

use crate::session::{Found, TabJob};
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::workspace::TabId;

use super::Begin;
use super::scenes::{accounts_structure, on_table_of, read_whole};

pub(super) const ACCOUNT: usize = 1;
pub(super) const DETAILS: usize = 3;

const COLUMNS: [(&str, &str, TypeClass); 4] = [
    ("id", "int4", TypeClass::Number),
    ("account_id", "int4", TypeClass::Number),
    ("note", "text", TypeClass::Text),
    ("details", "jsonb", TypeClass::Json),
];

/// JSON with a comma missing at the end of its third line.
const UNFINISHED: &str = "{\n  \"gift\": true,\n  \"lines\": [2, 5]\n  \"wrap\": \"paper\"\n}";

fn structure() -> TableStructure {
    let columns = COLUMNS.map(|(name, ty, class)| ColumnInfo {
        name: name.to_owned(),
        type_name: ty.to_owned(),
        type_class: class,
        base_type: None,
        has_equality: true,
        orderable: true,
        ties_differ: false,
        nullable: name != "id",
        default: None,
        identity: None,
        generated: None,
        comment: None,
        enum_values: Vec::new(),
    });
    TableStructure {
        columns: columns.to_vec(),
        primary_key: Some(Key {
            name: "orders_pkey".to_owned(),
            columns: vec!["id".to_owned()],
        }),
        foreign_keys: vec![ForeignKey {
            name: "orders_account_id_fkey".to_owned(),
            table: ObjectRef::new(Some("public"), "orders"),
            columns: vec!["account_id".to_owned()],
            referenced_table: ObjectRef::new(Some("public"), "accounts"),
            referenced_columns: vec!["id".to_owned()],
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        }],
        estimated_rows: Some(3),
        ..TableStructure::default()
    }
}

/// The tab `tab` on the orders, with its rows.
pub(super) fn orders(tab: TabId, dialect: &'static dyn Dialect) -> Option<TableTab> {
    let row = |values: [Option<&str>; 4]| -> Row { Box::new(values.map(|value| value.map(Box::from))) };
    let rows = vec![
        row([
            Some("10"),
            Some("1"),
            Some("Leave at the back door"),
            Some("{\"gift\": true}"),
        ]),
        row([Some("11"), Some("2"), None, Some("{\"gift\": false, \"lines\": [1]}")]),
        row([Some("12"), None, Some("Call first"), None]),
    ];
    read_whole(tab, dialect, "orders", structure(), rows)
}

/// What a search of the accounts finds: these rows, each its key and its name.
pub(super) fn found(rows: &[(&str, Option<&str>)]) -> Option<Found> {
    let table = ObjectRef::new(Some("public"), "accounts");
    let lookup = Lookup::new(table, &accounts_structure(), "id")?;
    let row = |&(key, name): &(&str, Option<&str>)| -> Row { Box::new([Some(key.into()), name.map(Box::from)]) };
    Some(Found {
        lookup: Arc::new(lookup),
        rows: rows.iter().map(row).collect(),
    })
}

/// The editor of a foreign key, with the accounts whose name holds what was typed.
pub fn reference(s: &mut AppState) {
    on_table_of(s, "orders", orders, |table, tab| {
        let _ = table.edit_cell(CellAt::new(1, ACCOUNT), Begin::Typed("a".to_owned()));
        let jobs = table.look_up(tab);
        let rows = found(&[("1", Some("Ada")), ("2", Some("Grace")), ("3", Some("Alan"))]);
        if let (Some(TabJob::Lookup(asked)), Some(rows)) = (jobs.first(), rows) {
            table.looked_up(asked.job, Ok(rows));
        }
    });
}

/// The larger editor on a JSON value that is not finished, with what is wrong and where.
pub fn large(s: &mut AppState) {
    on_table_of(s, "orders", orders, |table, _| {
        let at = CellAt::new(1, DETAILS);
        if table.edit_cell(at, Begin::Typed(UNFINISHED.to_owned())).is_ok() {
            table.enlarge(at);
        }
    });
}
