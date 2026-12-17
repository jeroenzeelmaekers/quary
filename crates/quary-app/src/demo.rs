//! Generated data, so the app runs and snapshots without a database (`--demo`).

use quary_core::grid::{Column, Row};
use quary_pg::{Kind, TableRef};

const TABLES: [(&str, &str, u64); 5] = [
    ("public", "customers", 2_500),
    ("public", "order_lines", 100_000),
    ("public", "orders", 25_000),
    ("public", "products", 480),
    ("audit", "events", 60_000),
];

pub fn tables() -> Vec<TableRef> {
    TABLES
        .iter()
        .map(|&(schema, name, rows)| TableRef {
            schema: schema.into(),
            name: name.into(),
            kind: Kind::Table,
            rows: Some(rows),
        })
        .collect()
}

const COLUMNS: [(&str, &str); 14] = [
    ("id", "int8"),
    ("order_id", "int8"),
    ("sku", "text"),
    ("product", "text"),
    ("quantity", "int4"),
    ("unit_price", "numeric"),
    ("discount", "numeric"),
    ("currency", "bpchar"),
    ("status", "text"),
    ("warehouse", "text"),
    ("shipped_at", "timestamptz"),
    ("tracking_code", "text"),
    ("note", "text"),
    ("metadata", "jsonb"),
];
const PRODUCTS: [&str; 8] = [
    "Walnut desk",
    "Task lamp",
    "Monitor arm",
    "Felt desk pad",
    "Cable tray",
    "Laptop stand",
    "Bookshelf, oak",
    "Desk drawer",
];
const STATUSES: [&str; 5] = ["pending", "packed", "shipped", "delivered", "returned"];
const WAREHOUSES: [&str; 4] = ["ANR-1", "RTM-2", "LEJ-1", "LYS-3"];
const CURRENCIES: [&str; 3] = ["EUR", "USD", "GBP"];
const NOTES: [&str; 4] = [
    "Leave at the reception desk",
    "Fragile: glass top",
    "Call before delivery.\nGate code on file",
    "Gift wrap",
];

pub fn columns() -> Vec<Column> {
    COLUMNS
        .iter()
        .enumerate()
        .map(|(i, (name, ty))| Column::new(i, name, ty))
        .collect()
}

/// The same `count` rows on every run.
pub fn rows(count: u64) -> Vec<Row> {
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let pick = |list: &[&'static str], r: u64| list[(r % list.len() as u64) as usize];
    (1..=count)
        .map(|id| {
            let r = next();
            let shipped = r >> 5 & 7 != 0;
            let some = |v: String| Some(v.into_boxed_str());
            Box::from([
                some(id.to_string()),
                some((id / 4 + 1).to_string()),
                some(format!("SKU-{:05}", r >> 9 & 0xffff)),
                some(pick(&PRODUCTS, r >> 3).to_owned()),
                some((r >> 13 & 7).wrapping_add(1).to_string()),
                some(format!("{}.{:02}", r >> 17 & 0x3ff, (r >> 27) & (0x7f % 100))),
                (r >> 31 & 3 == 0).then(|| format!("0.{:02}", (r >> 33 & 7) * 5).into_boxed_str()),
                some(pick(&CURRENCIES, r >> 37).to_owned()),
                some(pick(&STATUSES, r >> 41).to_owned()),
                some(pick(&WAREHOUSES, r >> 45).to_owned()),
                shipped.then(|| {
                    format!(
                        "2026-{:02}-{:02} {:02}:{:02}:00+01",
                        r >> 47 & 11 | 1,
                        (r >> 51) % 28 + 1,
                        (r >> 55) % 24,
                        (r >> 58) % 60
                    )
                    .into_boxed_str()
                }),
                shipped.then(|| format!("1Z{:012X}", r & 0xffff_ffff_ffff).into_boxed_str()),
                (r >> 21 & 15 == 0).then(|| pick(&NOTES, r >> 25).into()),
                some(format!(
                    "{{\"channel\": \"{}\", \"priority\": {}}}",
                    if r & 1 == 0 { "web" } else { "store" },
                    r >> 61 & 3
                )),
            ])
        })
        .collect()
}
