//! The states of the structure side the headless scenes show, set up on a demo workspace whose
//! active tab is a table tab. The demo's own tables have only columns and a key, so each scene
//! answers the read itself.

use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::schema::{
    Check, ColumnInfo, ForeignKey, Generated, Identity, Index, Key, ReferentialAction, TableStructure, Trigger,
    TriggerEvent, TriggerTiming,
};
use quary_core::type_class::TypeClass;

use crate::session::Details;
use crate::workspace::Workspace;

/// How many parts the long definition joins, each on two lines.
const LONG_PARTS: usize = 1_000;

fn public(name: &str) -> ObjectRef {
    ObjectRef::new(Some("public"), name)
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn column(name: &str, type_name: &str, type_class: TypeClass, comment: Option<&str>) -> ColumnInfo {
    ColumnInfo {
        name: name.to_owned(),
        type_name: type_name.to_owned(),
        type_class,
        base_type: None,
        has_equality: true,
        orderable: true,
        ties_differ: false,
        nullable: false,
        default: None,
        identity: None,
        generated: None,
        comment: comment.map(str::to_owned),
        enum_values: Vec::new(),
    }
}

fn index(name: &str, columns: &[&str], predicate: Option<&str>) -> Index {
    let condition = predicate.map(|p| format!(" WHERE {p}")).unwrap_or_default();
    Index {
        name: name.to_owned(),
        columns: names(columns),
        unique: false,
        primary: false,
        valid: true,
        method: "btree".to_owned(),
        predicate: predicate.map(str::to_owned),
        definition: format!(
            "CREATE INDEX {name} ON public.orders USING btree ({}){condition}",
            columns.join(", ")
        ),
    }
}

fn foreign_key(name: &str, table: &str, column: &str, referenced: &str, on_delete: ReferentialAction) -> ForeignKey {
    ForeignKey {
        name: name.to_owned(),
        table: public(table),
        columns: names(&[column]),
        referenced_table: public(referenced),
        referenced_columns: names(&["id"]),
        on_update: ReferentialAction::NoAction,
        on_delete,
    }
}

fn check(name: &str, definition: &str) -> Check {
    Check {
        name: name.to_owned(),
        definition: definition.to_owned(),
    }
}

fn trigger(name: &str, table: &str, timing: TriggerTiming, events: &[TriggerEvent], enabled: bool) -> Trigger {
    let when = match timing {
        TriggerTiming::Before => "BEFORE",
        TriggerTiming::After => "AFTER",
        TriggerTiming::InsteadOf => "INSTEAD OF",
    };
    Trigger {
        name: name.to_owned(),
        timing,
        events: events.to_vec(),
        for_each_row: timing == TriggerTiming::Before,
        function: public(name),
        enabled,
        definition: format!("CREATE TRIGGER {name} {when} UPDATE ON {table} EXECUTE FUNCTION {name}()"),
    }
}

/// Stands for the statements the server's text makes, which no scene shows.
fn created(name: &str) -> Option<Result<String, String>> {
    Some(Ok(format!("CREATE {name}")))
}

/// `public.orders`: every kind of object the structure side lists, and a unique index whose
/// build failed.
pub(super) fn orders_details() -> Details {
    let structure = TableStructure {
        columns: vec![
            ColumnInfo {
                identity: Some(Identity::Always),
                ..column("id", "bigint", TypeClass::Number, None)
            },
            column("customer_id", "bigint", TypeClass::Number, None),
            ColumnInfo {
                default: Some("'open'::order_status".to_owned()),
                enum_values: names(&["open", "shipped"]),
                ..column(
                    "status",
                    "order_status",
                    TypeClass::Enum,
                    Some("Where the order stands."),
                )
            },
            column("reference", "character varying(24)", TypeClass::Text, None),
            ColumnInfo {
                generated: Some(Generated {
                    expression: "net + vat".to_owned(),
                    stored: true,
                }),
                nullable: true,
                ..column("total", "numeric(12,2)", TypeClass::Number, None)
            },
            ColumnInfo {
                nullable: true,
                ..column("placed_at", "timestamp with time zone", TypeClass::DateTime, None)
            },
        ],
        primary_key: Some(Key {
            name: "orders_pkey".to_owned(),
            columns: names(&["id"]),
        }),
        unique_keys: vec![Key {
            name: "orders_reference_key".to_owned(),
            columns: names(&["reference"]),
        }],
        indexes: vec![
            index("orders_open_idx", &["placed_at"], Some("status = 'open'::order_status")),
            Index {
                unique: true,
                primary: true,
                ..index("orders_pkey", &["id"], None)
            },
            Index {
                unique: true,
                valid: false,
                ..index("orders_placed_once", &["customer_id", "placed_at"], None)
            },
            Index {
                unique: true,
                ..index("orders_reference_key", &["reference"], None)
            },
        ],
        foreign_keys: vec![foreign_key(
            "orders_customer_id_fkey",
            "orders",
            "customer_id",
            "customers",
            ReferentialAction::Cascade,
        )],
        referenced_by: vec![foreign_key(
            "order_lines_order_id_fkey",
            "order_lines",
            "order_id",
            "orders",
            ReferentialAction::Cascade,
        )],
        checks: vec![check("orders_reference_check", "CHECK (length(reference::text) > 3)")],
        triggers: vec![trigger(
            "touch_updated_at",
            "orders",
            TriggerTiming::Before,
            &[TriggerEvent::Update],
            true,
        )],
        comment: Some("One row per order a customer placed, from the web shop and the counter alike.".to_owned()),
        estimated_rows: Some(25_000),
        size_bytes: Some(4_404_019),
        ..TableStructure::default()
    };
    Details {
        structure,
        definition: None,
        create: created("orders"),
    }
}

/// `public.products`: checks, one of them far longer than its cell, and triggers, and neither
/// indexes nor foreign keys.
fn products_details() -> Details {
    let codes: Vec<String> = (1..=80).map(|n| format!("'SKU-{n:03}'::text")).collect();
    Details {
        structure: TableStructure {
            columns: vec![
                column("sku", "text", TypeClass::Text, None),
                column("price", "numeric(10,2)", TypeClass::Number, None),
            ],
            checks: vec![
                check("products_price_check", "CHECK (price >= 0::numeric)"),
                check(
                    "products_sku_check",
                    &format!("CHECK (sku = ANY (ARRAY[{}]))", codes.join(", ")),
                ),
            ],
            triggers: vec![
                trigger(
                    "log_products",
                    "products",
                    TriggerTiming::After,
                    &[TriggerEvent::Insert, TriggerEvent::Delete, TriggerEvent::Truncate],
                    false,
                ),
                trigger(
                    "touch_updated_at",
                    "products",
                    TriggerTiming::Before,
                    &[TriggerEvent::Update],
                    true,
                ),
            ],
            estimated_rows: Some(480),
            size_bytes: Some(98_304),
            ..TableStructure::default()
        },
        definition: None,
        create: created("products"),
    }
}

/// `public.order_totals`, a view.
pub(super) fn view_details() -> Details {
    let nullable = |c: ColumnInfo| ColumnInfo { nullable: true, ..c };
    Details {
        structure: TableStructure {
            columns: vec![
                nullable(column("order_id", "bigint", TypeClass::Number, None)),
                nullable(column(
                    "total",
                    "numeric",
                    TypeClass::Number,
                    Some("Discounts included."),
                )),
                nullable(column("lines", "bigint", TypeClass::Number, None)),
            ],
            comment: Some("What each order comes to.".to_owned()),
            ..TableStructure::default()
        },
        create: created("order_totals"),
        definition: Some(Ok(
            "CREATE VIEW \"public\".\"order_totals\" AS\n SELECT order_id,\n    \
             sum(quantity::numeric * unit_price - discount) AS total,\n    count(*) AS lines\n   \
             FROM order_lines\n  GROUP BY order_id;"
                .to_owned(),
        )),
    }
}

/// A view whose definition starts with a line far wider than the window and runs to thousands.
fn long_details() -> Details {
    let columns: Vec<String> = (1..=60).map(|n| format!("measure_{n:02}")).collect();
    let mut definition = format!(
        "CREATE VIEW \"public\".\"order_totals\" AS\n SELECT {}\n   FROM measures_0000",
        columns.join(", ")
    );
    for part in 1..=LONG_PARTS {
        definition.push_str(&format!("\nUNION ALL\n SELECT * FROM measures_{part:04}"));
    }
    definition.push(';');
    Details {
        definition: Some(Ok(definition)),
        ..view_details()
    }
}

/// Shows the structure side of the active table tab with `answer` as what the server sent, or
/// still loading without one.
pub(super) fn show(w: &mut Workspace, answer: Option<Result<Details, DbError>>) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    let Some(job) = table.show_structure(tab) else { return };
    if let Some(answer) = answer {
        table.detailed(job.job, answer);
    }
}

fn on_table(w: &mut Workspace, name: &str, answer: Option<Result<Details, DbError>>) {
    w.open_object_in_new_tab(ObjectKind::Table, &public(name));
    show(w, answer);
}

fn on_view(w: &mut Workspace, answer: Option<Result<Details, DbError>>) {
    w.open_object_in_new_tab(ObjectKind::View, &public("order_totals"));
    show(w, answer);
}

/// A table with every kind of object.
pub fn table(w: &mut Workspace) {
    on_table(w, "orders", Some(Ok(orders_details())));
}

/// A table with checks and triggers, and the sections it has nothing for.
pub fn triggers(w: &mut Workspace) {
    on_table(w, "products", Some(Ok(products_details())));
}

/// A view: its columns and its definition.
pub fn view(w: &mut Workspace) {
    on_view(w, Some(Ok(view_details())));
}

/// The structure still being read.
pub fn loading(w: &mut Workspace) {
    on_view(w, None);
}

/// The structure could not be read.
pub fn failed(w: &mut Workspace) {
    on_view(w, Some(Err(DbError::new("permission denied for schema public"))));
}

/// The structure read before, over which a refresh failed.
pub fn stale(w: &mut Workspace) {
    table(w);
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    let Some(job) = table.refresh_structure(tab) else {
        return;
    };
    table.detailed(job.job, Err(DbError::new("the server closed the connection")));
}

/// A view that selects no columns.
pub fn empty(w: &mut Workspace) {
    on_view(
        w,
        Some(Ok(Details {
            structure: TableStructure::default(),
            definition: Some(Ok("CREATE VIEW \"public\".\"order_totals\" AS\n SELECT;".to_owned())),
            create: created("order_totals"),
        })),
    );
}

/// A view with a very long definition.
pub fn long(w: &mut Workspace) {
    on_view(w, Some(Ok(long_details())));
}
