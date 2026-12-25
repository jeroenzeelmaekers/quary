use serde_json::json;

use super::super::document::{decode, encode, encode_onto, rebase};
use super::*;

const LOCAL: &str = "6f1c2d3e-0000-4000-8000-000000000001";
const STAGING: &str = "6f1c2d3e-0000-4000-8000-000000000002";

const SHOP: &str = "shop";

fn id(text: &str) -> ConnectionId {
    ConnectionId::parse(text).unwrap()
}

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
    let table = local.table_mut(SHOP, &orders());
    table.column_widths.insert("id".to_owned(), 80.0);
    table.column_widths.insert("note".to_owned(), 320.0);
    table.hidden_columns.insert("internal".to_owned());
    table.column_order = vec!["total".to_owned(), "id".to_owned()];
    local.pin(SHOP, &orders());
    local.opened(SHOP, &customers());
    local.opened(SHOP, &orders());
    local.expanded.insert("public".to_owned());
    local
}

#[test]
fn a_new_state_remembers_nothing_and_writes_an_empty_document() {
    let state = UiState::default();
    assert_eq!(state.connection(&id(LOCAL)), None);
    assert_eq!(written(&state), json!({"version": 1, "connections": {}}));
    assert_eq!(read(json!({})), state);
}

#[test]
fn a_connection_is_written_under_its_id() {
    let mut state = UiState::default();
    state.set_connection(&id(LOCAL), arranged_local());
    assert_eq!(
        written(&state),
        json!({
            "version": 1,
            "connections": {
                LOCAL: {
                    "tables": {SHOP: {
                        "public": {
                            "orders": {
                                "column_widths": {"id": 80.0, "note": 320.0},
                                "hidden_columns": ["internal"],
                                "column_order": ["total", "id"]
                            }
                        }
                    }},
                    "pinned": {SHOP: [{"schema": "public", "name": "orders"}]},
                    "recent": {SHOP: [
                        {"schema": "public", "name": "orders"},
                        {"schema": "public", "name": "customers"}
                    ]},
                    "expanded": ["public"]
                }
            }
        })
    );
}

#[test]
fn everything_round_trips() {
    let mut state = UiState::default();
    state.set_connection(&id(LOCAL), arranged_local());
    let mut staging = ConnectionState::default();
    staging.pin(SHOP, &ObjectRef::new(None, "events"));
    staging
        .table_mut(SHOP, &ObjectRef::new(None, "events"))
        .hidden_columns
        .insert("payload".to_owned());
    state.set_connection(&id(STAGING), staging);

    let bytes = encode(&state);
    let decoded = decode::<UiState>(&bytes).unwrap();

    assert_eq!(decoded.value, state);
    assert_eq!(encode(&decoded.value), bytes);
    assert_eq!(
        decoded.value.connection_ids().collect::<Vec<_>>(),
        [&id(LOCAL), &id(STAGING)]
    );
    let staging = decoded.value.connection(&id(STAGING)).unwrap();
    assert_eq!(
        staging.tables(SHOP).collect::<Vec<_>>(),
        [ObjectRef::new(None, "events")]
    );
    assert_eq!(staging.pinned(SHOP), [ObjectRef::new(None, "events")]);
}

#[test]
fn a_dismissed_introduction_is_stored_and_nothing_says_so_before() {
    let mut state = UiState::default();
    assert_eq!(written(&state).get("intro_dismissed"), None);
    state.intro_dismissed = true;
    assert_eq!(written(&state)["intro_dismissed"], json!(true));
    assert!(read(written(&state)).intro_dismissed);
    assert!(!read(json!({"version": 1, "intro_dismissed": "later"})).intro_dismissed);
}

#[test]
fn unknown_keys_survive_at_every_level() {
    let stored = json!({
        "version": 1,
        "window": {"width": 1180},
        "connections": {
            LOCAL: {
                "last_database": "shop",
                "tables": {SHOP: {
                    "public": {
                        "orders": {
                            "column_widths": {"id": 80.0},
                            "frozen_columns": 1
                        },
                        "audit": {
                            "row_height": 40
                        }
                    }
                }}
            }
        }
    });
    let mut state = read(stored.clone());
    assert_eq!(written(&state), stored);

    let mut local = state.connection(&id(LOCAL)).cloned().unwrap();
    local
        .table_mut(SHOP, &orders())
        .column_widths
        .insert("id".to_owned(), 96.0);
    state.set_connection(&id(LOCAL), local);
    let changed = written(&state);
    let table = &changed["connections"][LOCAL]["tables"][SHOP]["public"]["orders"];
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
                "tables": {SHOP: {
                    "public": {
                        "orders": {
                            "column_widths": {"id": 80, "note": "wide", "total": null},
                            "hidden_columns": "internal",
                            "column_order": ["total", 4, "id", "total"]
                        },
                        "broken": 12
                    },
                    "archive": []
                }},
                "pinned": {"archive": 7, SHOP: [
                    {"schema": "public", "name": "orders"},
                    {"schema": 9, "name": "bad_schema"},
                    {"schema": "public"},
                    "orders",
                    {"name": "events"},
                    {"schema": null, "name": "logs"}
                ]},
                "recent": {"schema": "public", "name": "orders"},
                "expanded": ["public", 3, null]
            },
            STAGING: "gone wrong"
        }
    }));

    assert_eq!(state.connection(&id(STAGING)), None);
    let local = state.connection(&id(LOCAL)).unwrap();
    assert_eq!(local.tables(SHOP).collect::<Vec<_>>(), [orders()]);
    let table = local.table(SHOP, &orders()).unwrap();
    assert_eq!(table.column_widths, BTreeMap::from([("id".to_owned(), 80.0)]));
    assert!(table.hidden_columns.is_empty());
    assert_eq!(table.column_order, ["total", "id"]);
    assert_eq!(
        local.pinned(SHOP),
        [orders(), ObjectRef::new(None, "events"), ObjectRef::new(None, "logs")]
    );
    assert!(local.recent(SHOP).is_empty());
    assert_eq!(local.expanded, BTreeSet::from(["public".to_owned()]));
}

#[test]
fn connections_of_the_wrong_type_fall_back_to_none() {
    assert_eq!(read(json!({"connections": [1, 2, 3]})), UiState::default());
}

#[test]
fn column_widths_are_rounded_and_clamped() {
    let state = read(json!({
        "connections": {LOCAL: {"tables": {SHOP: {"public": {"orders": {
            "column_widths": {"tiny": 2, "huge": 1e9, "negative": -40, "fraction": 120.6}
        }}}}}}
    }));
    let table = state
        .connection(&id(LOCAL))
        .unwrap()
        .table(SHOP, &orders())
        .cloned()
        .unwrap();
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
    local.opened(SHOP, &orders());
    local.opened(SHOP, &customers());
    local.opened(SHOP, &orders());
    assert_eq!(local.recent(SHOP), [orders(), customers()]);

    for index in 0..40 {
        local.opened(SHOP, &ObjectRef::new(Some("public"), &format!("t{index}")));
    }
    assert_eq!(local.recent(SHOP).len(), ConnectionState::RECENT_LIMIT);
    assert_eq!(local.recent(SHOP)[0], ObjectRef::new(Some("public"), "t39"));

    let many: Vec<Value> = (0..50).map(|index| json!({"name": format!("t{index}")})).collect();
    let state = read(json!({"connections": {LOCAL: {"recent": {SHOP: many}}}}));
    let recent = state.connection(&id(LOCAL)).unwrap().recent(SHOP);
    assert_eq!(recent.len(), ConnectionState::RECENT_LIMIT);
    assert_eq!(recent[0], ObjectRef::new(None, "t0"));
}

#[test]
fn pinning_twice_keeps_one_pin_and_unpinning_removes_it() {
    let mut local = ConnectionState::default();
    local.pin(SHOP, &orders());
    local.pin(SHOP, &customers());
    local.pin(SHOP, &orders());
    assert_eq!(local.pinned(SHOP), [orders(), customers()]);
    assert!(local.is_pinned(SHOP, &customers()));
    local.unpin(SHOP, &orders());
    assert_eq!(local.pinned(SHOP), [customers()]);
    assert!(!local.is_pinned(SHOP, &orders()));
}

#[test]
fn a_table_nothing_is_remembered_about_reads_as_none() {
    let local = arranged_local();
    assert_eq!(local.table(SHOP, &customers()), None);
    assert_eq!(local.table(SHOP, &ObjectRef::new(None, "orders")), None);
    assert_eq!(local.table(SHOP, &ObjectRef::new(Some("sales"), "orders")), None);
}

#[test]
fn only_the_layout_of_a_table_that_no_longer_exists_goes_once_the_objects_are_known() {
    let mut state = UiState::default();
    let mut local = arranged_local();
    let dropped = ObjectRef::new(Some("public"), "dropped_last_week");
    local
        .table_mut(SHOP, &dropped)
        .column_widths
        .insert("id".to_owned(), 64.0);
    local.pin(SHOP, &dropped);
    local.opened(SHOP, &dropped);
    state.set_connection(&id(LOCAL), local);

    let mut local = read(written(&state)).connection(&id(LOCAL)).cloned().unwrap();
    assert_eq!(
        local.table(SHOP, &dropped).map(|table| table.column_widths.len()),
        Some(1)
    );
    assert!(local.is_pinned(SHOP, &dropped));

    let existing = [orders(), customers()];
    local.retain_tables(SHOP, |object| existing.contains(object));

    assert_eq!(local.table(SHOP, &dropped), None);
    assert_eq!(local.tables(SHOP).collect::<Vec<_>>(), [orders()]);
    assert_eq!(local.pinned(SHOP), [orders(), dropped.clone()]);
    assert_eq!(local.recent(SHOP), [dropped, orders(), customers()]);
    assert_eq!(local.table(SHOP, &orders()), arranged_local().table(SHOP, &orders()));

    state.set_connection(&id(LOCAL), local);
    let stored = written(&state);
    assert_eq!(
        stored["connections"][LOCAL]["tables"][SHOP]["public"]
            .as_object()
            .map(|tables| tables.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["orders".to_owned()])
    );
}

#[test]
fn a_connection_whose_last_table_is_gone_is_not_stored() {
    let mut state = UiState::default();
    let mut local = ConnectionState::default();
    local
        .table_mut(SHOP, &orders())
        .hidden_columns
        .insert("note".to_owned());
    state.set_connection(&id(LOCAL), local.clone());
    assert!(state.connection(&id(LOCAL)).is_some());

    local.retain_tables(SHOP, |_| false);
    assert!(local.is_empty());
    state.set_connection(&id(LOCAL), local);
    assert_eq!(state.connection(&id(LOCAL)), None);
    assert_eq!(written(&state), json!({"version": 1, "connections": {}}));
}

#[test]
fn a_table_entry_left_empty_is_not_stored() {
    let mut state = UiState::default();
    let mut local = ConnectionState::default();
    local.pin(SHOP, &orders());
    let _ = local.table_mut(SHOP, &customers());
    state.set_connection(&id(LOCAL), local);
    assert_eq!(
        written(&state)["connections"][LOCAL],
        json!({"pinned": {SHOP: [{"schema": "public", "name": "orders"}]}})
    );
    assert_eq!(state.connection(&id(LOCAL)).unwrap().tables(SHOP).count(), 0);
}

#[test]
fn forgetting_a_connection_removes_only_that_connection() {
    let mut state = UiState::default();
    state.set_connection(&id(LOCAL), arranged_local());
    state.set_connection(&id(STAGING), arranged_local());
    assert!(state.forget_connection(&id(LOCAL)));
    assert!(!state.forget_connection(&id(LOCAL)));
    assert_eq!(state.connection_ids().collect::<Vec<_>>(), [&id(STAGING)]);
}

#[test]
fn a_change_to_one_table_leaves_the_rest_of_its_connection() {
    let mut state = UiState::default();
    state.set_connection(&id(LOCAL), arranged_local());
    assert!(!state.update_table(&id(LOCAL), SHOP, &orders(), |_| {}));
    let widen = |table: &mut TableState| {
        table.column_widths.insert("id".to_owned(), 99.6);
    };
    assert!(state.update_table(&id(LOCAL), SHOP, &orders(), widen));
    let mut expected = arranged_local();
    let table = expected.table_mut(SHOP, &orders());
    table.column_widths.insert("id".to_owned(), 100.0);
    assert_eq!(state.connection(&id(LOCAL)), Some(&expected));

    assert!(state.update_table(&id(STAGING), SHOP, &customers(), widen));
    assert!(state.connection(&id(STAGING)).is_some());
    assert!(state.update_table(&id(STAGING), SHOP, &customers(), |table| {
        table.reset();
    }));
    assert_eq!(state.connection(&id(STAGING)), None, "nothing is left to remember");
}

#[test]
fn columns_are_arranged_from_what_the_table_has_now() {
    let table = arranged_local().table(SHOP, &orders()).cloned().unwrap();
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
    let mut table = arranged_local().table(SHOP, &orders()).cloned().unwrap();
    table.retain_columns(&["id", "created_at"]);
    assert_eq!(table.column_widths, BTreeMap::from([("id".to_owned(), 80.0)]));
    assert!(table.hidden_columns.is_empty());
    assert_eq!(table.column_order, ["id"]);
}

const COLUMNS: [&str; 4] = ["id", "note", "total", "state"];

#[test]
fn a_hidden_column_comes_back_where_it_was() {
    let mut table = TableState::default();
    assert!(table.hide(&COLUMNS, &["note", "state", "gone"]));
    assert!(!table.hidden_columns.contains("gone"));
    assert_eq!(table.arrange(&COLUMNS), ["id", "total"]);
    assert_eq!(table.ordered(&COLUMNS), COLUMNS);
    assert!(table.show("note"));
    assert!(!table.show("note"));
    assert_eq!(table.arrange(&COLUMNS), ["id", "note", "total"]);
    assert!(table.show_all());
    assert!(!table.show_all());
    assert_eq!(table.arrange(&COLUMNS), COLUMNS);
}

#[test]
fn one_column_always_stays_shown() {
    let mut table = TableState::default();
    assert!(!table.hide(&COLUMNS, &COLUMNS));
    assert!(table.hide(&COLUMNS, &["id", "note", "total"]));
    assert!(!table.hide(&COLUMNS, &["state"]));
    assert!(!table.hide(&COLUMNS, &["id"]), "it is hidden already");
    let left = ["id", "note"];
    assert_eq!(table.arrange(&left), left, "the only one shown was dropped");
    let mut later = table.clone();
    assert!(later.hide(&left, &["id"]));
    assert_eq!(later.arrange(&left), ["note"]);
    table.retain_columns(&left);
    assert!(table.hidden_columns.is_empty());
}

#[test]
fn a_moved_column_takes_the_place_of_the_one_it_is_put_on() {
    let mut table = TableState::default();
    table.hide(&COLUMNS, &["note"]);
    assert!(table.move_to(&COLUMNS, "id", "total"));
    assert_eq!(table.arrange(&COLUMNS), ["total", "id", "state"]);
    assert!(table.move_to(&COLUMNS, "state", "total"));
    assert_eq!(table.arrange(&COLUMNS), ["state", "total", "id"]);
    assert!(!table.move_to(&COLUMNS, "id", "id"));
    assert!(!table.move_to(&COLUMNS, "id", "gone"));
}

#[test]
fn an_order_put_back_by_hand_is_forgotten_and_a_reset_keeps_what_it_cannot_read() {
    let mut table = TableState::default();
    table.move_to(&COLUMNS, "id", "note");
    assert!(!table.is_empty());
    table.move_to(&COLUMNS, "id", "note");
    assert!(table.is_empty());

    let state = read(json!({"connections": {LOCAL: {"tables": {SHOP: {"public": {"orders": {
        "column_widths": {"id": 60}, "hidden_columns": ["note"], "later": true
    }}}}}}}));
    let mut local = state.connection(&id(LOCAL)).cloned().unwrap();
    assert!(local.table_mut(SHOP, &orders()).reset());
    assert!(!local.table_mut(SHOP, &orders()).reset());
    let mut state = UiState::default();
    state.set_connection(&id(LOCAL), local);
    let tables = &written(&state)["connections"][LOCAL]["tables"];
    assert_eq!(tables[SHOP]["public"]["orders"], json!({"later": true}));
}

#[test]
fn an_edit_made_before_the_file_loaded_keeps_the_rest_of_the_file() {
    let loaded = read(json!({
        "connections": {
            LOCAL: {
                "tables": {SHOP: {"public": {
                    "orders": {"column_widths": {"id": 60, "note": 200}},
                    "customers": {"hidden_columns": ["email"]}
                }}},
                "pinned": {SHOP: [{"schema": "public", "name": "customers"}]}
            },
            STAGING: {"expanded": ["public"]}
        }
    }));
    let mut edited = UiState::default();
    let mut local = ConnectionState::default();
    local
        .table_mut(SHOP, &orders())
        .column_widths
        .insert("id".to_owned(), 96.0);
    edited.set_connection(&id(LOCAL), local);

    let rebased = rebase(&UiState::default(), &edited, &loaded);

    let local = rebased.connection(&id(LOCAL)).unwrap();
    assert_eq!(
        local.table(SHOP, &orders()).map(|table| table.column_widths.clone()),
        Some(BTreeMap::from([("id".to_owned(), 96.0), ("note".to_owned(), 200.0)]))
    );
    assert!(local.table(SHOP, &customers()).is_some());
    assert_eq!(local.pinned(SHOP), [customers()]);
    assert_eq!(rebased.connection(&id(STAGING)), loaded.connection(&id(STAGING)));
}

#[test]
fn tables_of_the_same_name_in_two_databases_are_remembered_apart() {
    let mut local = ConnectionState::default();
    local
        .table_mut(SHOP, &orders())
        .hidden_columns
        .insert("note".to_owned());
    assert_eq!(local.table("archive", &orders()), None);
    local
        .table_mut("archive", &orders())
        .column_widths
        .insert("id".to_owned(), 64.0);

    let mut state = UiState::default();
    state.set_connection(&id(LOCAL), local);
    let mut local = read(written(&state)).connection(&id(LOCAL)).cloned().unwrap();
    assert!(local.table(SHOP, &orders()).unwrap().column_widths.is_empty());
    assert!(local.table("archive", &orders()).unwrap().hidden_columns.is_empty());

    local.retain_tables("archive", |_| false);
    assert_eq!(local.table("archive", &orders()), None);
    assert!(local.table(SHOP, &orders()).is_some());
}

#[test]
fn what_this_build_cannot_read_stays_when_something_else_changes() {
    let stored = json!({
        "version": 7,
        "connections": {
            LOCAL: {
                "tables": {SHOP: {"public": {"orders": {"column_widths": {"id": "auto", "note": 80}}}}},
                "expanded": {"public": "all"}
            },
            "by-name": {"expanded": ["public"]}
        }
    });
    let decoded = decode::<UiState>(stored.to_string().as_bytes()).unwrap();
    let mut state = decoded.value;
    assert_eq!(state.connection_ids().collect::<Vec<_>>(), [&id(LOCAL)]);

    let mut local = state.connection(&id(LOCAL)).cloned().unwrap();
    local
        .table_mut(SHOP, &orders())
        .column_widths
        .insert("note".to_owned(), 96.0);
    state.set_connection(&id(LOCAL), local);
    let (bytes, written) = encode_onto(&state, &decoded.stored);

    let mut expected = stored;
    expected["connections"][LOCAL]["tables"][SHOP]["public"]["orders"]["column_widths"]["note"] = json!(96.0);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);

    assert!(state.forget_connection(&id(LOCAL)));
    let (bytes, _) = encode_onto(&state, &written);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"version": 7, "connections": {"by-name": {"expanded": ["public"]}}})
    );
}

#[test]
fn pinned_and_recent_objects_are_remembered_per_database() {
    let mut local = ConnectionState::default();
    local.pin(SHOP, &orders());
    local.pin("archive", &orders());
    local.pin("archive", &customers());
    local.opened("archive", &customers());
    assert!(!local.is_pinned(SHOP, &customers()));
    assert!(local.recent(SHOP).is_empty());

    local.unpin("archive", &orders());
    assert_eq!(local.pinned(SHOP), [orders()]);

    let mut state = UiState::default();
    state.set_connection(&id(LOCAL), local);
    let mut local = read(written(&state)).connection(&id(LOCAL)).cloned().unwrap();
    local.retain_tables(SHOP, |_| false);
    assert_eq!(local.pinned(SHOP), [orders()]);
    assert_eq!(local.pinned("archive"), [customers()]);
    assert_eq!(local.recent("archive"), [customers()]);
}

#[test]
fn emptying_an_entry_keeps_what_this_build_cannot_read_in_it() {
    let stored = json!({
        "version": 7,
        "connections": {
            LOCAL: {
                "tables": ["a newer shape"],
                "pinned": {SHOP: [{"schema": "public", "name": "orders"}]}
            },
            STAGING: {
                "tables": {SHOP: {"public": {
                    "orders": {"column_widths": {"id": "auto", "note": 80}},
                    "customers": {"column_widths": {"note": 80}}
                }}}
            }
        }
    });
    let decoded = decode::<UiState>(stored.to_string().as_bytes()).unwrap();
    let mut state = decoded.value;

    let mut local = state.connection(&id(LOCAL)).cloned().unwrap();
    local.unpin(SHOP, &orders());
    state.set_connection(&id(LOCAL), local);
    let mut staging = state.connection(&id(STAGING)).cloned().unwrap();
    for table in [orders(), customers()] {
        staging.table_mut(SHOP, &table).column_widths.clear();
    }
    state.set_connection(&id(STAGING), staging);
    assert_eq!(state.connection_ids().count(), 0);

    let (bytes, stored) = encode_onto(&state, &decoded.stored);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({
            "version": 7,
            "connections": {
                LOCAL: {"tables": ["a newer shape"]},
                STAGING: {"tables": {SHOP: {"public": {"orders": {"column_widths": {"id": "auto"}}}}}}
            }
        })
    );

    assert!(UiState::is_stored(&id(LOCAL), &stored));
    state.forget_connection(&id(LOCAL));
    let (bytes, stored) = encode_onto(&state, &stored);
    let left = serde_json::from_slice::<Value>(&bytes).unwrap();
    assert!(left["connections"].get(LOCAL).is_none());
    assert!(left["connections"].get(STAGING).is_some());
    assert!(!UiState::is_stored(&id(LOCAL), &stored));
}

#[test]
fn a_connection_forgotten_before_the_file_is_read_stays_forgotten() {
    let mut edited = UiState::default();
    edited.forget_connection(&id(LOCAL));
    let mut saved = UiState::default();
    saved.set_connection(&id(LOCAL), arranged_local());
    saved.set_connection(&id(STAGING), arranged_local());
    let decoded = decode::<UiState>(&encode(&saved)).unwrap();

    let state = rebase(&UiState::default(), &edited, &decoded.value);
    assert_eq!(state.connection_ids().collect::<Vec<_>>(), [&id(STAGING)]);

    let (bytes, _) = encode_onto(&state, &decoded.stored);
    let written = serde_json::from_slice::<Value>(&bytes).unwrap();
    assert!(written["connections"].get(LOCAL).is_none());
    assert!(written["connections"].get(STAGING).is_some());
    assert_eq!(
        serde_json::from_slice::<Value>(&encode(&edited)).unwrap(),
        json!({"version": 1, "connections": {}})
    );
}
