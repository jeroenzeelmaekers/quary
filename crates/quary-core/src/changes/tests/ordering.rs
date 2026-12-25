use super::*;
use crate::schema::Index;

fn placed(id: &str, place: &str) -> ReadRow {
    row(id, &[("place", Some(place)), ("name", Some("a"))])
}

fn child(id: &str, parent: Option<&str>) -> ReadRow {
    row(id, &[("parent", parent)])
}

fn touched(changes: &ChangeSet) -> Vec<Change> {
    let statements = changes.to_statements(&AnsiDialect).expect("the edits can be written");
    statements.into_iter().map(|statement| statement.change).collect()
}

fn updates(ids: &[&str]) -> Vec<Change> {
    ids.iter().map(|id| Change::Update(key(id))).collect()
}

fn deletes(ids: &[&str]) -> Vec<Change> {
    ids.iter().map(|id| Change::Delete(key(id))).collect()
}

#[test]
fn rows_keep_the_order_they_were_first_edited_in() {
    let mut changes = changes();
    for id in ["3", "1", "2", "10"] {
        edit(&mut changes, &placed(id, id), "name", text("b"));
    }
    edit(&mut changes, &placed("3", "3"), "name", text("c"));
    assert_eq!(touched(&changes), updates(&["3", "1", "2", "10"]));
    for id in ["2", "3"] {
        delete(&mut changes, &placed(id, id));
    }
    assert_eq!(
        touched(&changes),
        [deletes(&["3", "2"]), updates(&["1", "10"])].concat()
    );
}

#[test]
fn a_unique_value_is_given_up_before_another_row_takes_it() {
    let mut changes = changes();
    edit(&mut changes, &placed("a", "1"), "place", text("2"));
    edit(&mut changes, &placed("b", "2"), "place", text("3"));
    edit(&mut changes, &placed("c", "3"), "place", text("4"));
    assert_eq!(touched(&changes), updates(&["c", "b", "a"]));
}

#[test]
fn a_value_set_to_null_or_an_expression_is_given_up_too() {
    for new in [NewValue::Null, NewValue::Default, NewValue::expr("place + 9")] {
        let mut changes = changes();
        edit(&mut changes, &placed("a", "1"), "place", text("2"));
        edit(&mut changes, &placed("b", "2"), "place", new);
        assert_eq!(touched(&changes), updates(&["b", "a"]));
    }
}

#[test]
fn a_unique_index_orders_its_rows_as_a_constraint_does() {
    let mut structure = structure();
    structure.unique_keys.clear();
    structure.indexes = vec![Index {
        name: "i".to_owned(),
        columns: names(&["place", "active"]),
        unique: true,
        primary: false,
        valid: true,
        method: "btree".to_owned(),
        predicate: None,
        definition: String::new(),
    }];
    let mut changes = ChangeSet::new(items(), &structure, identity(&["id"]));
    let at = |id: &str, place: &str| row(id, &[("place", Some(place)), ("active", Some("t"))]);
    edit(&mut changes, &at("a", "1"), "place", text("2"));
    edit(&mut changes, &at("b", "2"), "place", text("3"));
    assert_eq!(touched(&changes), updates(&["b", "a"]));
}

#[test]
fn rows_that_trade_a_unique_value_are_left_to_the_server() {
    let mut changes = changes();
    edit(&mut changes, &placed("a", "1"), "place", text("2"));
    edit(&mut changes, &placed("b", "2"), "place", text("1"));
    let mut order = touched(&changes);
    assert_eq!(order, touched(&changes));
    order.reverse();
    assert_eq!(order, updates(&["a", "b"]));
}

#[test]
fn a_key_is_given_up_before_another_row_takes_it() {
    let mut changes = changes();
    edit(&mut changes, &placed("1", "1"), "id", text("2"));
    edit(&mut changes, &placed("2", "2"), "id", text("3"));
    assert_eq!(touched(&changes), updates(&["2", "1"]));
}

#[test]
fn rows_that_change_their_key_come_last() {
    let mut changes = changes();
    edit(&mut changes, &placed("1", "1"), "id", text("02"));
    edit(&mut changes, &placed("2", "2"), "name", text("b"));
    assert_eq!(touched(&changes), updates(&["2", "1"]));
}

#[test]
fn rows_that_trade_keys_are_refused() {
    let mut changes = changes();
    edit(&mut changes, &placed("1", "1"), "id", text("2"));
    edit(&mut changes, &placed("2", "2"), "id", text("3"));
    edit(&mut changes, &placed("3", "3"), "id", text("1"));
    assert!(matches!(
        changes.to_statements(&AnsiDialect),
        Err(ChangeError::KeysTraded { .. })
    ));
    edit(&mut changes, &placed("3", "3"), "id", text("4"));
    assert_eq!(touched(&changes), updates(&["3", "2", "1"]));
}

#[test]
fn a_deleted_row_comes_before_the_one_it_references() {
    let mut changes = changes();
    delete(&mut changes, &child("1", None));
    delete(&mut changes, &child("2", Some("1")));
    delete(&mut changes, &child("3", Some("2")));
    delete(&mut changes, &child("4", Some("4")));
    delete(&mut changes, &child("5", Some("99")));
    assert_eq!(touched(&changes), deletes(&["3", "2", "1", "4", "5"]));
}

#[test]
fn a_deleted_row_frees_its_values_for_updates_and_an_updated_one_for_inserts() {
    let mut changes = changes();
    let id = insert(&mut changes, &[("place", text("1"))]);
    edit(&mut changes, &placed("a", "1"), "place", text("2"));
    delete(&mut changes, &placed("b", "2"));
    assert_eq!(
        touched(&changes),
        [Change::Delete(key("b")), Change::Update(key("a")), Change::Insert(id)]
    );
}

#[test]
fn a_key_is_not_taken_from_a_row_that_has_to_change_later() {
    let mut changes = changes();
    edit(&mut changes, &placed("2", "2"), "place", text("1"));
    edit(&mut changes, &placed("1", "1"), "id", text("2"));
    edit(&mut changes, &placed("1", "1"), "place", text("2"));
    assert_eq!(
        changes.to_statements(&AnsiDialect),
        Err(ChangeError::KeysTraded {
            taker: key("1"),
            holder: key("2")
        })
    );
}

#[test]
fn a_row_that_keeps_its_key_still_comes_before_the_one_that_takes_it() {
    let mut changes = changes();
    edit(&mut changes, &placed("3", "3"), "place", text("1"));
    edit(&mut changes, &placed("1", "1"), "id", text("2"));
    edit(&mut changes, &placed("1", "1"), "place", text("9"));
    edit(&mut changes, &placed("2", "2"), "name", text("b"));
    assert_eq!(touched(&changes), updates(&["2", "1", "3"]));
}

#[test]
fn a_row_moves_away_before_the_one_it_referenced_is_deleted() {
    let mut changes = changes();
    delete(&mut changes, &child("9", None));
    delete(&mut changes, &child("1", None));
    edit(&mut changes, &child("2", Some("1")), "parent", text("3"));
    edit(&mut changes, &child("4", Some("5")), "parent", text("3"));
    assert_eq!(
        touched(&changes),
        [deletes(&["9"]), updates(&["2"]), deletes(&["1"]), updates(&["4"])].concat()
    );
}

#[test]
fn a_row_cannot_take_the_key_of_the_deleted_row_it_references() {
    let mut changes = changes();
    delete(&mut changes, &child("1", None));
    let moved = child("2", Some("1"));
    edit(&mut changes, &moved, "parent", NewValue::Null);
    edit(&mut changes, &moved, "id", text("1"));
    assert!(matches!(
        changes.to_statements(&AnsiDialect),
        Err(ChangeError::KeysTraded { .. })
    ));
}

const SPREADING: [ReferentialAction; 3] = [
    ReferentialAction::Cascade,
    ReferentialAction::SetNull,
    ReferentialAction::SetDefault,
];

/// A row moved from a deleted row that references another deleted one.
fn moved_in(structure: &TableStructure) -> Vec<Change> {
    let mut changes = ChangeSet::new(items(), structure, identity(&["id"]));
    delete(&mut changes, &child("1", None));
    delete(&mut changes, &child("3", Some("1")));
    edit(&mut changes, &child("2", Some("3")), "parent", text("5"));
    touched(&changes)
}

#[test]
fn deletes_that_spread_come_before_every_update() {
    let expected = [deletes(&["3", "1"]), updates(&["2"])].concat();
    for action in SPREADING {
        let mut itself = structure();
        itself.foreign_keys[0].on_delete = action;
        assert_eq!(moved_in(&itself), expected, "{action:?}");

        let mut second = structure();
        second.foreign_keys.push(ForeignKey {
            columns: names(&["number"]),
            on_delete: action,
            ..second.foreign_keys[0].clone()
        });
        assert_eq!(moved_in(&second), expected, "{action:?} of a second reference");

        let mut through = structure();
        through.referenced_by = vec![ForeignKey {
            table: ObjectRef::new(Some("shop"), "links"),
            on_delete: action,
            ..through.foreign_keys[0].clone()
        }];
        assert_eq!(moved_in(&through), expected, "{action:?} through another table");
    }
}

#[test]
fn deletes_that_the_server_refuses_let_a_row_move_away_first() {
    let expected = [updates(&["2"]), deletes(&["3", "1"])].concat();
    for action in [ReferentialAction::NoAction, ReferentialAction::Restrict] {
        let mut structure = structure();
        structure.foreign_keys[0].on_delete = action;
        structure.referenced_by = structure.foreign_keys.clone();
        assert_eq!(moved_in(&structure), expected, "{action:?}");
    }
}

#[test]
fn a_reference_the_server_may_have_changed_does_not_tell_rows_apart() {
    use ReferentialAction::{Cascade, NoAction, Restrict, SetDefault, SetNull};
    for (on_update, on_delete, checked) in [
        (NoAction, NoAction, true),
        (Restrict, Restrict, true),
        (NoAction, Cascade, true),
        (NoAction, SetNull, false),
        (NoAction, SetDefault, false),
        (Cascade, NoAction, false),
    ] {
        let mut structure = structure();
        structure.foreign_keys[0].on_update = on_update;
        structure.foreign_keys[0].on_delete = on_delete;
        let mut changes = ChangeSet::new(items(), &structure, identity(&["id"]));
        edit(&mut changes, &child("5", None), "id", text("50"));
        edit(&mut changes, &child("2", Some("1")), "id", text("20"));
        let last = written(&changes).pop().expect("two rows are renamed");
        assert_eq!(last.contains("parent"), checked, "{on_update:?}, {on_delete:?}: {last}");
    }
}

fn with_update_action(action: ReferentialAction) -> ChangeSet {
    let mut structure = structure();
    structure.foreign_keys[0].on_update = action;
    ChangeSet::new(items(), &structure, identity(&["id"]))
}

fn is_cleared(changes: &ChangeSet, moved: &str, renamed: &str) -> bool {
    changes.to_statements(&AnsiDialect)
        == Err(ChangeError::ReferenceCleared {
            moved: key(moved),
            renamed: key(renamed),
        })
}

#[test]
fn a_new_reference_is_refused_next_to_a_changed_key_that_would_clear_it() {
    for action in [ReferentialAction::SetNull, ReferentialAction::SetDefault] {
        for new in [text("5"), text("05"), NewValue::expr("2 + 3"), NewValue::Default] {
            let mut changes = with_update_action(action);
            edit(&mut changes, &child("2", Some("1")), "parent", new);
            assert_eq!(touched(&changes), updates(&["2"]));
            edit(&mut changes, &child("5", None), "id", text("50"));
            assert!(is_cleared(&changes, "2", "5"), "{action:?}");
        }
    }
}

#[test]
fn a_row_that_is_renamed_and_references_itself_is_refused() {
    let mut changes = with_update_action(ReferentialAction::SetNull);
    let own = child("2", None);
    edit(&mut changes, &own, "id", text("20"));
    edit(&mut changes, &own, "parent", text("2"));
    assert!(is_cleared(&changes, "2", "2"));
}

#[test]
fn rows_that_are_renamed_and_move_under_each_other_are_refused() {
    let mut changes = with_update_action(ReferentialAction::SetNull);
    for (id, to, parent) in [("2", "20", "5"), ("5", "50", "2")] {
        edit(&mut changes, &child(id, None), "id", text(to));
        edit(&mut changes, &child(id, None), "parent", text(parent));
    }
    assert!(is_cleared(&changes, "2", "2"));
}

#[test]
fn a_reference_that_is_given_up_or_follows_goes_with_a_changed_key() {
    for (action, new) in [
        (ReferentialAction::SetNull, NewValue::Null),
        (ReferentialAction::SetDefault, NewValue::Null),
        (ReferentialAction::Cascade, text("5")),
        (ReferentialAction::NoAction, text("5")),
        (ReferentialAction::Restrict, text("5")),
    ] {
        let mut changes = with_update_action(action);
        edit(&mut changes, &child("5", None), "id", text("50"));
        edit(&mut changes, &child("2", Some("1")), "parent", new);
        assert_eq!(touched(&changes), updates(&["2", "5"]), "{action:?}");
    }
}

#[test]
fn a_partition_s_reference_to_the_whole_table_can_point_at_its_own_rows() {
    let whole = ObjectRef::new(Some("shop"), "all items");
    let mut to_the_whole = structure();
    to_the_whole.foreign_keys[0].referenced_table = whole.clone();
    to_the_whole.foreign_keys[0].on_update = ReferentialAction::SetNull;
    let mut to_a_part = to_the_whole.clone();
    to_the_whole.partition_of = vec![whole];
    to_a_part.referenced_by = to_a_part.foreign_keys.clone();
    for structure in [to_the_whole, to_a_part] {
        let mut changes = ChangeSet::new(items(), &structure, identity(&["id"]));
        edit(&mut changes, &child("2", Some("1")), "parent", text("5"));
        edit(&mut changes, &child("5", None), "id", text("50"));
        assert!(is_cleared(&changes, "2", "5"));
    }
}

#[test]
fn a_reference_only_a_part_of_the_table_holds_can_point_at_its_own_rows() {
    let part = ObjectRef::new(Some("shop"), "some items");
    let held_by = |table: &ObjectRef| {
        let mut structure = structure();
        let mut key = structure.foreign_keys.remove(0);
        key.table = table.clone();
        key.referenced_table = table.clone();
        key.on_update = ReferentialAction::SetNull;
        structure.referenced_by = vec![key];
        structure.parts = vec![part.clone()];
        let mut changes = ChangeSet::new(items(), &structure, identity(&["id"]));
        edit(&mut changes, &child("2", Some("1")), "parent", text("5"));
        edit(&mut changes, &child("5", None), "id", text("50"));
        changes
    };
    assert!(is_cleared(&held_by(&part), "2", "5"));
    let elsewhere = held_by(&ObjectRef::new(Some("shop"), "links"));
    assert_eq!(touched(&elsewhere), updates(&["2", "5"]));
}

#[test]
fn a_part_s_reference_over_a_column_of_its_own_is_refused_by_the_columns_known() {
    let part = ObjectRef::new(Some("shop"), "some items");
    let mut structure = structure();
    let mut key = structure.foreign_keys.remove(0);
    key.table = part.clone();
    key.referenced_table = part.clone();
    key.columns.push("region".to_owned());
    key.referenced_columns.push("region".to_owned());
    key.on_update = ReferentialAction::SetNull;
    structure.referenced_by = vec![key];
    structure.parts = vec![part];
    let staged = |renames: bool, moves: bool| {
        let mut changes = ChangeSet::new(items(), &structure, identity(&["id"]));
        if moves {
            edit(&mut changes, &child("2", Some("1")), "parent", text("5"));
        }
        if renames {
            edit(&mut changes, &child("5", None), "id", text("50"));
        }
        changes
    };
    assert!(is_cleared(&staged(true, true), "2", "5"));
    assert_eq!(touched(&staged(false, true)), updates(&["2"]));
    assert_eq!(touched(&staged(true, false)), updates(&["5"]));
}
