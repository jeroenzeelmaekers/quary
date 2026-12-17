use serde_json::json;

use super::super::document::{decode, encode, rebase};
use super::*;

const LOCAL: &str = "6f1c2d3e-0000-4000-8000-000000000001";
const STAGING: &str = "6f1c2d3e-0000-4000-8000-000000000002";

fn read(value: Value) -> UiState {
    decode::<UiState>(value.to_string().as_bytes()).unwrap().value
}

fn written(state: &UiState) -> Value {
    serde_json::from_slice(&encode(state)).unwrap()
}

fn orders() -> ObjectRef {
    ObjectRef::new(Some("public"), "orders")
}

fn customers() -> ObjectRef {
    ObjectRef::new(Some("public"), "customers")
}

fn arranged_local() -> ConnectionState {
    let mut local = ConnectionState::default();
    let table = local.table_mut(&orders());
    table.column_widths.insert("id".to_owned(), 80.0);
    table.column_widths.insert("note".to_owned(), 320.0);
    table.hidden_columns.insert("internal".to_owned());
    table.column_order = vec!["total".to_owned(), "id".to_owned()];
    local.pin(&orders());
    local.opened(&customers());
    local.opened(&orders());
    local.expanded.insert("public".to_owned());
    local
}

#[test]
fn a_new_state_remembers_nothing_and_writes_an_empty_document() {
    let state = UiState::default();
    assert_eq!(state.connection(LOCAL), None);
    assert_eq!(written(&state), json!({"version": 1, "connections": {}}));
    assert_eq!(read(json!({})), state);
}

#[test]
fn a_connection_is_written_under_its_id() {
    let mut state = UiState::default();
    state.set_connection(LOCAL, arranged_local());
    assert_eq!(
        written(&state),
        json!({
            "version": 1,
            "connections": {
                LOCAL: {
                    "tables": {
                        "public": {
                            "orders": {
                                "column_widths": {"id": 80.0, "note": 320.0},
                                "hidden_columns": ["internal"],
                                "column_order": ["total", "id"]
                            }
                        }
                    },
                    "pinned": [{"schema": "public", "name": "orders"}],
                    "recent": [
                        {"schema": "public", "name": "orders"},
                        {"schema": "public", "name": "customers"}
                    ],
                    "expanded": ["public"]
                }
            }
        })
    );
}

#[test]
fn everything_round_trips() {
    let mut state = UiState::default();
    state.set_connection(LOCAL, arranged_local());
    let mut staging = ConnectionState::default();
    staging.pin(&ObjectRef::new(None, "events"));
    staging
        .table_mut(&ObjectRef::new(None, "events"))
        .hidden_columns
        .insert("payload".to_owned());
    state.set_connection(STAGING, staging);

    let bytes = encode(&state);
    let decoded = decode::<UiState>(&bytes).unwrap();

    assert_eq!(decoded.value, state);
    assert_eq!(encode(&decoded.value), bytes);
    assert_eq!(decoded.value.connection_ids().collect::<Vec<_>>(), [LOCAL, STAGING]);
    let staging = decoded.value.connection(STAGING).unwrap();
    assert_eq!(staging.tables().collect::<Vec<_>>(), [ObjectRef::new(None, "events")]);
    assert_eq!(staging.pinned(), [ObjectRef::new(None, "events")]);
}

#[test]
fn unknown_keys_survive_at_every_level() {
    let stored = json!({
        "version": 1,
        "window": {"width": 1180},
        "connections": {
            LOCAL: {
                "last_database": "shop",
                "tables": {
                    "public": {
                        "orders": {
                            "column_widths": {"id": 80.0},
                            "frozen_columns": 1
                        },
                        "audit": {
                            "row_height": 40
                        }
                    }
                }
            }
        }
    });
    let mut state = read(stored.clone());
    assert_eq!(written(&state), stored);

    let mut local = state.connection(LOCAL).cloned().unwrap();
    local.table_mut(&orders()).column_widths.insert("id".to_owned(), 96.0);
    state.set_connection(LOCAL, local);
    let changed = written(&state);
    let table = &changed["connections"][LOCAL]["tables"]["public"]["orders"];
    assert_eq!(table["column_widths"], json!({"id": 96.0}));
    assert_eq!(table["frozen_columns"], json!(1));
    assert_eq!(changed["connections"][LOCAL]["last_database"], json!("shop"));
    assert_eq!(changed["window"], json!({"width": 1180}));
}

#[test]
fn values_of_the_wrong_type_are_dropped_one_by_one() {
    let state = read(json!({
        "connections": {
            LOCAL: {
                "tables": {
                    "public": {
                        "orders": {
                            "column_widths": {"id": 80, "note": "wide", "total": null},
                            "hidden_columns": "internal",
                            "column_order": ["total", 4, "id", "total"]
                        },
                        "broken": 12
                    },
                    "archive": []
                },
                "pinned": [
                    {"schema": "public", "name": "orders"},
                    {"schema": 9, "name": "bad_schema"},
                    {"schema": "public"},
                    "orders",
                    {"name": "events"},
                    {"schema": null, "name": "logs"}
                ],
                "recent": {"schema": "public", "name": "orders"},
                "expanded": ["public", 3, null]
            },
            STAGING: "gone wrong"
        }
    }));

    assert_eq!(state.connection(STAGING), None);
    let local = state.connection(LOCAL).unwrap();
    assert_eq!(local.tables().collect::<Vec<_>>(), [orders()]);
    let table = local.table(&orders()).unwrap();
    assert_eq!(table.column_widths, BTreeMap::from([("id".to_owned(), 80.0)]));
    assert!(table.hidden_columns.is_empty());
    assert_eq!(table.column_order, ["total", "id"]);
    assert_eq!(
        local.pinned(),
        [orders(), ObjectRef::new(None, "events"), ObjectRef::new(None, "logs")]
    );
    assert!(local.recent().is_empty());
    assert_eq!(local.expanded, BTreeSet::from(["public".to_owned()]));
}

#[test]
fn connections_of_the_wrong_type_fall_back_to_none() {
    assert_eq!(read(json!({"connections": [1, 2, 3]})), UiState::default());
}

#[test]
fn column_widths_are_rounded_and_clamped() {
    let state = read(json!({
        "connections": {LOCAL: {"tables": {"public": {"orders": {
            "column_widths": {"tiny": 2, "huge": 1e9, "negative": -40, "fraction": 120.6}
        }}}}}
    }));
    let table = state.connection(LOCAL).unwrap().table(&orders()).cloned().unwrap();
    assert_eq!(
        table.column_widths,
        BTreeMap::from([
            ("fraction".to_owned(), 121.0),
            ("huge".to_owned(), 4_000.0),
            ("negative".to_owned(), 24.0),
            ("tiny".to_owned(), 24.0),
        ])
    );

    let mut resized = TableState::default();
    resized.column_widths.insert("id".to_owned(), 5.0);
    resized.column_widths.insert("lost".to_owned(), f32::NAN);
    resized.normalize();
    assert_eq!(resized.column_widths, BTreeMap::from([("id".to_owned(), 24.0)]));
}

#[test]
fn the_recent_list_is_latest_first_without_repeats_and_bounded() {
    let mut local = ConnectionState::default();
    local.opened(&orders());
    local.opened(&customers());
    local.opened(&orders());
    assert_eq!(local.recent(), [orders(), customers()]);

    for index in 0..40 {
        local.opened(&ObjectRef::new(Some("public"), &format!("t{index}")));
    }
    assert_eq!(local.recent().len(), ConnectionState::RECENT_LIMIT);
    assert_eq!(local.recent()[0], ObjectRef::new(Some("public"), "t39"));

    let many: Vec<Value> = (0..50).map(|index| json!({"name": format!("t{index}")})).collect();
    let state = read(json!({"connections": {LOCAL: {"recent": many}}}));
    let recent = state.connection(LOCAL).unwrap().recent();
    assert_eq!(recent.len(), ConnectionState::RECENT_LIMIT);
    assert_eq!(recent[0], ObjectRef::new(None, "t0"));
}

#[test]
fn pinning_twice_keeps_one_pin_and_unpinning_removes_it() {
    let mut local = ConnectionState::default();
    local.pin(&orders());
    local.pin(&customers());
    local.pin(&orders());
    assert_eq!(local.pinned(), [orders(), customers()]);
    assert!(local.is_pinned(&customers()));
    local.unpin(&orders());
    assert_eq!(local.pinned(), [customers()]);
    assert!(!local.is_pinned(&orders()));
}

#[test]
fn a_table_nothing_is_remembered_about_reads_as_none() {
    let local = arranged_local();
    assert_eq!(local.table(&customers()), None);
    assert_eq!(local.table(&ObjectRef::new(None, "orders")), None);
    assert_eq!(local.table(&ObjectRef::new(Some("sales"), "orders")), None);
}

#[test]
fn state_for_a_table_that_no_longer_exists_is_kept_until_the_objects_are_known() {
    let mut state = UiState::default();
    let mut local = arranged_local();
    let dropped = ObjectRef::new(Some("public"), "dropped_last_week");
    local.table_mut(&dropped).column_widths.insert("id".to_owned(), 64.0);
    local.pin(&dropped);
    local.opened(&dropped);
    state.set_connection(LOCAL, local);

    let mut local = read(written(&state)).connection(LOCAL).cloned().unwrap();
    assert_eq!(local.table(&dropped).map(|table| table.column_widths.len()), Some(1));
    assert!(local.is_pinned(&dropped));

    let existing = [orders(), customers()];
    local.retain_objects(|object| existing.contains(object));

    assert_eq!(local.table(&dropped), None);
    assert_eq!(local.tables().collect::<Vec<_>>(), [orders()]);
    assert_eq!(local.pinned(), [orders()]);
    assert_eq!(local.recent(), [orders(), customers()]);
    assert_eq!(local.table(&orders()), arranged_local().table(&orders()));

    state.set_connection(LOCAL, local);
    let stored = written(&state);
    assert_eq!(
        stored["connections"][LOCAL]["tables"]["public"]
            .as_object()
            .map(|tables| tables.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["orders".to_owned()])
    );
}

#[test]
fn a_connection_whose_last_table_is_gone_is_not_stored() {
    let mut state = UiState::default();
    let mut local = ConnectionState::default();
    local.table_mut(&orders()).hidden_columns.insert("note".to_owned());
    state.set_connection(LOCAL, local.clone());
    assert!(state.connection(LOCAL).is_some());

    local.retain_objects(|_| false);
    assert!(local.is_empty());
    state.set_connection(LOCAL, local);
    assert_eq!(state.connection(LOCAL), None);
    assert_eq!(written(&state), json!({"version": 1, "connections": {}}));
}

#[test]
fn a_table_entry_left_empty_is_not_stored() {
    let mut state = UiState::default();
    let mut local = ConnectionState::default();
    local.pin(&orders());
    let _ = local.table_mut(&customers());
    state.set_connection(LOCAL, local);
    assert_eq!(
        written(&state)["connections"][LOCAL],
        json!({"pinned": [{"schema": "public", "name": "orders"}]})
    );
    assert_eq!(state.connection(LOCAL).unwrap().tables().count(), 0);
}

#[test]
fn forgetting_a_connection_removes_only_that_connection() {
    let mut state = UiState::default();
    state.set_connection(LOCAL, arranged_local());
    state.set_connection(STAGING, arranged_local());
    assert!(state.forget_connection(LOCAL));
    assert!(!state.forget_connection(LOCAL));
    assert_eq!(state.connection_ids().collect::<Vec<_>>(), [STAGING]);
}

#[test]
fn columns_are_arranged_from_what_the_table_has_now() {
    let table = arranged_local().table(&orders()).cloned().unwrap();
    assert_eq!(
        table.arrange(&["id", "customer_id", "total", "internal", "created_at"]),
        ["total", "id", "customer_id", "created_at"]
    );
    assert_eq!(table.arrange(&["id", "added_later"]), ["id", "added_later"]);
    assert_eq!(TableState::default().arrange(&["b", "a"]), ["b", "a"]);
    assert!(table.arrange(&[]).is_empty());
}

#[test]
fn columns_that_no_longer_exist_can_be_forgotten() {
    let mut table = arranged_local().table(&orders()).cloned().unwrap();
    table.retain_columns(&["id", "created_at"]);
    assert_eq!(table.column_widths, BTreeMap::from([("id".to_owned(), 80.0)]));
    assert!(table.hidden_columns.is_empty());
    assert_eq!(table.column_order, ["id"]);
}

#[test]
fn an_edit_made_before_the_file_loaded_keeps_the_rest_of_the_file() {
    let loaded = read(json!({
        "connections": {
            LOCAL: {
                "tables": {"public": {
                    "orders": {"column_widths": {"id": 60, "note": 200}},
                    "customers": {"hidden_columns": ["email"]}
                }},
                "pinned": [{"schema": "public", "name": "customers"}]
            },
            STAGING: {"expanded": ["public"]}
        }
    }));
    let mut edited = UiState::default();
    let mut local = ConnectionState::default();
    local.table_mut(&orders()).column_widths.insert("id".to_owned(), 96.0);
    edited.set_connection(LOCAL, local);

    let rebased = rebase(&UiState::default(), &edited, &loaded);

    let local = rebased.connection(LOCAL).unwrap();
    assert_eq!(
        local.table(&orders()).map(|table| table.column_widths.clone()),
        Some(BTreeMap::from([("id".to_owned(), 96.0), ("note".to_owned(), 200.0)]))
    );
    assert!(local.table(&customers()).is_some());
    assert_eq!(local.pinned(), [customers()]);
    assert_eq!(rebased.connection(STAGING), loaded.connection(STAGING));
}
