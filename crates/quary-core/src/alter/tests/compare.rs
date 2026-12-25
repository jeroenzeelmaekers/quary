use super::commits::{ONE_BY_ONE, Scripted, TRANSACTIONAL};
use super::*;
use crate::changes::Standing;
use crate::driver::{Driver, RunOptions, ServerProfile, Session};

/// How `changes` stand once the table is as `now` makes it.
fn standing(changes: Vec<Alter>, now: impl FnOnce(&mut TableStructure)) -> Standing {
    standing_on(items(), changes, now)
}

fn standing_on(read: TableStructure, changes: Vec<Alter>, now: impl FnOnce(&mut TableStructure)) -> Standing {
    let mut session = Scripted::new();
    session.now = Some(read.clone());
    if let Some(structure) = &mut session.now {
        now(structure);
    }
    let compared = compare(&mut session, &TRANSACTIONAL, &staged_on(read, changes));
    assert_eq!(session.ran.first().map(String::as_str), Some("BEGIN"));
    assert_eq!(session.ran.last().map(String::as_str), Some("ROLLBACK"));
    compared.expect("the table can be read")
}

fn named<'a>(structure: &'a mut TableStructure, name: &str) -> &'a mut ColumnInfo {
    let mut columns = structure.columns.iter_mut();
    columns.find(|column| column.name == name).expect("it has the column")
}

fn changes() -> Vec<Alter> {
    vec![
        Alter::AddColumn(new_column("size", "text")),
        rename("note", "memo"),
        retype("price", "int"),
        set_nullable("sku", true),
    ]
}

fn make_all(now: &mut TableStructure) {
    now.columns.push(column("size", "text", true));
    named(now, "note").name = text("memo");
    named(now, "price").type_name = text("integer");
    named(now, "sku").nullable = true;
}

#[test]
fn a_table_that_is_held_and_as_it_was_read_does_not_have_the_changes() {
    assert_eq!(standing(changes(), |_| {}), Standing::AsRead);
    let grown = |now: &mut TableStructure| now.estimated_rows = Some(11);
    assert_eq!(standing(changes(), grown), Standing::AsRead);
}

#[test]
fn a_table_with_every_change_was_most_likely_committed() {
    assert_eq!(standing(changes(), make_all), Standing::Changed);
    let dropped = vec![drop_column("note"), set_default("sku", Some("'a'"))];
    let without = |now: &mut TableStructure| {
        now.columns.retain(|column| column.name != "note");
        named(now, "sku").default = Some(text("'a'::text"));
    };
    assert_eq!(standing(dropped, without), Standing::Changed);
}

#[test]
fn a_table_that_someone_else_changed_does_not_tell() {
    let theirs = |now: &mut TableStructure| now.columns.push(column("theirs", "text", true));
    let missing = Standing::Mixed { as_read: 3, rows: 3 };
    assert_eq!(
        standing(changes(), theirs),
        missing,
        "a type written alike says nothing"
    );
    let some = |now: &mut TableStructure| named(now, "sku").nullable = true;
    assert_eq!(standing(changes(), some), Standing::Mixed { as_read: 2, rows: 3 });
    let another = |now: &mut TableStructure| now.id = Some(9);
    assert_eq!(standing(changes(), another), Standing::Unknown);
}

#[test]
fn a_conversion_that_leaves_no_trace_is_never_said_to_be_undone() {
    let doubled = || convert("price", "numeric(10,2)", "price * 2");
    assert_eq!(standing(vec![doubled()], |_| {}), Standing::Unknown);
    assert_eq!(
        standing(vec![doubled(), rename("note", "memo")], |_| {}),
        Standing::AsRead
    );
    let replaced = vec![
        doubled(),
        drop_column("note"),
        Alter::AddColumn(new_column("note", "text")),
    ];
    assert_eq!(
        standing(replaced, |_| {}),
        Standing::AsRead,
        "a new column has a new number"
    );
    assert_eq!(
        standing(vec![retype("price", "decimal(10,2)")], |_| {}),
        Standing::AsRead
    );
}

#[test]
fn a_table_the_commit_still_holds_is_busy_and_another_refusal_is_told() {
    let mut session = Scripted::new();
    session.fails = "HOLD";
    session.sqlstate = Some("55P03");
    let edits = staged(changes());
    assert_eq!(compare(&mut session, &TRANSACTIONAL, &edits), Ok(Standing::Busy));
    session.sqlstate = Some("42501");
    let refused = compare(&mut session, &TRANSACTIONAL, &edits);
    assert_eq!(refused.expect_err("it may not be locked").message, "refused");
    session
        .run("BEGIN", &RunOptions::default(), &mut |_| {})
        .expect("it runs");
    let ran = session.ran.len();
    assert!(compare(&mut session, &TRANSACTIONAL, &edits).is_err());
    assert_eq!(session.ran.len(), ran, "the user's transaction is left alone");
}

#[test]
fn a_table_that_was_renamed_is_found_under_its_new_name() {
    let mut session = Scripted::new();
    session.fails = "HOLD items";
    session.sqlstate = Some("42P01");
    let edits = staged(vec![Alter::RenameTable(text("goods")), set_nullable("sku", true)]);
    if let Some(now) = &mut session.now {
        named(now, "sku").nullable = true;
    }
    assert_eq!(compare(&mut session, &TRANSACTIONAL, &edits), Ok(Standing::Changed));
    assert!(session.ran.iter().any(|sql| sql == "HOLD goods"));
}

#[test]
fn changes_move_onto_the_table_as_it_is_now() {
    let mut now = items();
    now.columns.retain(|column| column.name != "note");
    named(&mut now, "sku").nullable = true;
    let before = staged(changes());
    let (edits, lost) = before.onto(now.clone());
    assert_eq!(lost, [(rename("note", "memo"), Lost::Gone)]);
    assert_eq!(edits.ids(), [before.ids()[0], before.ids()[2]], "each keeps its own");
    let kept = [Alter::AddColumn(new_column("size", "text")), retype("price", "int")];
    assert_eq!(edits.changes(), kept, "one that is made already goes unsaid");
    assert_eq!((edits.read(), edits.table()), (&now, &table()));
}

fn trade(now: &mut TableStructure, a: &str, b: &str) {
    named(now, a).name = text("spare");
    named(now, b).name = text(a);
    named(now, "spare").name = text(b);
}

/// What is left of `changes` staged on `read` once the table is as `change` makes it, and why the
/// others are not.
fn moved(
    read: TableStructure,
    changes: Vec<Alter>,
    change: impl FnOnce(&mut TableStructure),
) -> (Vec<Alter>, Vec<Lost>) {
    let mut now = read.clone();
    change(&mut now);
    let (edits, lost) = staged_on(read, changes).onto(now);
    (edits.changes().to_vec(), lost.into_iter().map(|(_, why)| why).collect())
}

#[test]
fn a_change_never_goes_to_another_column_that_took_the_name() {
    let traded = |now: &mut TableStructure| trade(now, "sku", "note");
    let changes = || {
        vec![
            drop_column("sku"),
            set_nullable("price", false),
            convert("price", "integer", "length(sku)"),
        ]
    };
    let (left, lost) = moved(items(), changes(), traded);
    assert_eq!(left, [set_nullable("price", false)]);
    assert_eq!(lost, [Lost::Taken, Lost::Uses]);
    let replaced = |now: &mut TableStructure| named(now, "sku").number = Some(9);
    assert_eq!(moved(items(), vec![drop_column("sku")], replaced).1, [Lost::Taken]);
    let another = |now: &mut TableStructure| now.id = Some(9);
    assert_eq!(moved(items(), vec![drop_column("sku")], another).1, [Lost::Untold]);
}

#[test]
fn without_numbers_any_other_column_takes_the_changes_to_columns_along() {
    let changes = || {
        vec![
            drop_column("sku"),
            convert("price", "integer", "length(sku)"),
            Alter::TableComment(Some(text("goods"))),
        ]
    };
    let other = |now: &mut TableStructure| named(now, "tax").nullable = false;
    let (left, lost) = moved(unnumbered(items()), changes(), other);
    assert_eq!(left, [Alter::TableComment(Some(text("goods")))]);
    assert_eq!(lost, [Lost::Untold, Lost::Untold]);
    let grown = |now: &mut TableStructure| now.comment = Some(text("more"));
    assert_eq!(moved(unnumbered(items()), changes(), grown).0, changes());
}

#[test]
fn a_key_is_not_made_on_a_column_that_took_the_name() {
    let unique = |name: &str| Alter::AddUnique(key(&[name]));
    let traded = |now: &mut TableStructure| trade(now, "sku", "note");
    assert_eq!(moved(items(), vec![unique("sku")], traded).1, [Lost::Uses]);
    let renamed = vec![rename("note", "memo"), unique("memo")];
    assert_eq!(moved(items(), renamed, traded).1, [Lost::Taken, Lost::Uses]);
    let added = vec![Alter::AddColumn(new_column("size", "text")), unique("size")];
    assert_eq!(moved(items(), added.clone(), traded), (added, Vec::new()));
}

#[test]
fn a_column_someone_else_converted_is_not_converted_again() {
    let converted = |now: &mut TableStructure| named(now, "price").type_name = text("integer");
    let cents = vec![convert("price", "integer", "price * 100")];
    assert_eq!(moved(items(), cents, converted), (Vec::new(), vec![Lost::Converted]));
    let wider = vec![retype("price", "bigint")];
    assert_eq!(moved(items(), wider, converted).1, [Lost::Converted]);
    let same = vec![retype("price", "integer")];
    assert_eq!(moved(items(), same, converted), (Vec::new(), Vec::new()));
}

#[test]
fn a_column_in_the_place_of_its_like_shows_by_its_number_only() {
    let replaced = || vec![drop_column("note"), Alter::AddColumn(new_column("note", "text"))];
    let made = |now: &mut TableStructure| named(now, "note").number = Some(6);
    assert_eq!(standing(replaced(), made), Standing::Changed);
    assert_eq!(standing(replaced(), |_| {}), Standing::AsRead);
    let unknown = standing_on(unnumbered(items()), replaced(), |_| {});
    assert_eq!(unknown, Standing::Unknown);
    let traded = vec![rename("sku", "note"), rename("note", "sku")];
    assert_eq!(standing(traded, |now| trade(now, "sku", "note")), Standing::Changed);
}

#[test]
fn a_name_that_comes_back_does_not_tell_where_columns_have_no_number() {
    let brought_back = || {
        vec![
            drop_column("sku"),
            rename("note", "sku"),
            Alter::AddColumn(new_column("note", "text")),
            set_nullable("price", false),
        ]
    };
    let unnumbered = standing_on(unnumbered(items()), brought_back(), |_| {});
    assert_eq!(unnumbered, Standing::Unknown);
    assert_eq!(standing(brought_back(), |_| {}), Standing::AsRead);
}

/// How `changes` stand where each statement is saved on its own.
fn one_by_one(changes: Vec<Alter>, now: impl FnOnce(&mut TableStructure)) -> Standing {
    let mut session = Scripted::new();
    session.now = Some(items());
    if let Some(structure) = &mut session.now {
        now(structure);
    }
    let compared = compare(&mut session, &ONE_BY_ONE, &staged_on(items(), changes));
    compared.expect("the table can be read")
}

#[test]
fn a_part_that_was_saved_is_not_taken_for_the_whole() {
    let half = || vec![set_nullable("sku", true), retype("price", "bigint")];
    let first = |now: &mut TableStructure| named(now, "sku").nullable = true;
    assert_eq!(one_by_one(half(), first), Standing::Unknown);
    assert_eq!(standing(half(), first), Standing::Changed, "all of it or nothing");
    let both = |now: &mut TableStructure| {
        first(now);
        named(now, "price").type_name = text("bigint");
    };
    assert_eq!(one_by_one(half(), both), Standing::Changed);
    let indexed = vec![set_nullable("sku", true), index_on("sku")];
    assert_eq!(one_by_one(indexed, first), Standing::Unknown);

    let typed = || vec![retype("note", "integer"), set_default("note", Some("0"))];
    let undefaulted = |now: &mut TableStructure| named(now, "note").default = None;
    assert_eq!(
        one_by_one(typed(), undefaulted),
        Standing::Mixed { as_read: 1, rows: 1 }
    );
    let retyped = |now: &mut TableStructure| {
        undefaulted(now);
        named(now, "note").type_name = text("integer");
    };
    assert_eq!(one_by_one(typed(), retyped), Standing::Mixed { as_read: 1, rows: 2 });
    let done = |now: &mut TableStructure| {
        retyped(now);
        named(now, "note").default = Some(text("0"));
    };
    assert_eq!(one_by_one(typed(), done), Standing::Changed);

    let dropped = vec![drop_column("note"), set_nullable("note", false)];
    let without = |now: &mut TableStructure| now.columns.retain(|column| column.name != "note");
    assert_eq!(
        one_by_one(dropped, without),
        Standing::Changed,
        "the other is not written"
    );
}

#[test]
fn a_key_a_check_and_an_index_show_by_their_name() {
    let drops = || {
        vec![
            Alter::DropPrimaryKey,
            Alter::DropUnique(text("items_sku_key")),
            Alter::DropForeignKey(text("items_sku_fkey")),
            Alter::DropCheck(text("items_price_check")),
            Alter::DropIndex(text("items_price_idx")),
        ]
    };
    let without = |now: &mut TableStructure| {
        now.primary_key = None;
        now.unique_keys.clear();
        now.foreign_keys.clear();
        now.checks.clear();
        now.indexes.clear();
    };
    assert_eq!(standing(drops(), without), Standing::Changed);
    let partly = |now: &mut TableStructure| {
        now.checks.clear();
        now.indexes.clear();
    };
    assert_eq!(standing(drops(), partly), Standing::Mixed { as_read: 3, rows: 5 });

    let unique = |name: Option<&str>| {
        Alter::AddUnique(NewKey {
            name: name.map(text),
            ..key(&["note"])
        })
    };
    let with_key = |now: &mut TableStructure| {
        now.unique_keys.push(Key {
            name: text("notes_key"),
            columns: texts(&["note"]),
        });
    };
    let commented = |now: &mut TableStructure| now.comment = Some(text("other"));
    assert_eq!(standing(vec![unique(Some("notes_key"))], with_key), Standing::Changed);
    assert_eq!(
        standing(vec![unique(Some("notes_key"))], commented),
        Standing::Mixed { as_read: 1, rows: 1 }
    );
    assert_eq!(standing(vec![unique(None)], with_key), Standing::Unknown);

    let replaced = |name| vec![Alter::DropUnique(text("items_sku_key")), unique(name)];
    assert_eq!(standing(replaced(None), commented), Standing::Unknown);
    assert_eq!(standing(replaced(Some("items_sku_key")), commented), Standing::Unknown);
}

#[test]
fn a_change_keeps_its_id_until_it_is_taken_out() {
    let mut edits = staged(vec![
        rename("note", "memo"),
        set_nullable("sku", true),
        drop_column("tax"),
    ]);
    let ids = edits.ids().to_vec();
    edits.stage(rename("note", "remark"));
    assert_eq!(edits.ids(), ids, "it takes the place of the one before");
    edits.remove(1);
    assert_eq!(edits.ids(), [ids[0], ids[2]]);
    edits.stage(set_nullable("sku", true));
    assert!(!ids.contains(&edits.ids()[2]), "an id is never given twice");
}

#[test]
fn what_uses_the_name_a_lost_change_was_to_give_goes_with_it() {
    let theirs = |now: &mut TableStructure| {
        now.columns.retain(|column| column.name != "note");
        named(now, "sku").name = text("memo");
    };
    let changes = vec![
        rename("note", "memo"),
        convert("price", "integer", "length(memo)"),
        set_nullable("id", true),
    ];
    let (left, lost) = moved(items(), changes, theirs);
    assert_eq!(left, [set_nullable("id", true)]);
    assert_eq!(lost, [Lost::Gone, Lost::Uses]);

    let traded = |now: &mut TableStructure| trade(now, "note", "sku");
    let computed = NewColumn {
        generated: Some(Generated {
            expression: text("length(sku)"),
            stored: true,
        }),
        ..new_column("note", "integer")
    };
    let changes = vec![
        drop_column("note"),
        Alter::AddColumn(computed),
        Alter::AddUnique(key(&["note"])),
    ];
    let (left, lost) = moved(items(), changes, traded);
    assert_eq!((left, lost), (Vec::new(), vec![Lost::Taken, Lost::Uses, Lost::Uses]));
}

#[test]
fn a_drop_does_not_go_to_another_key_of_the_same_name() {
    let changes = || {
        vec![
            Alter::DropPrimaryKey,
            Alter::DropUnique(text("items_sku_key")),
            Alter::DropForeignKey(text("items_sku_fkey")),
            Alter::DropCheck(text("items_price_check")),
            Alter::DropIndex(text("items_price_idx")),
        ]
    };
    let replaced = |now: &mut TableStructure| {
        now.primary_key.as_mut().expect("it has a key").columns = texts(&["sku"]);
        now.unique_keys[0].columns = texts(&["note"]);
        now.foreign_keys[0].on_delete = ReferentialAction::NoAction;
        now.checks[0].definition = text("CHECK ((price > 1))");
        now.indexes[2].predicate = Some(text("price > 0"));
    };
    assert_eq!(
        moved(items(), changes(), replaced),
        (Vec::new(), vec![Lost::Replaced; 5])
    );
    let unrelated = |now: &mut TableStructure| {
        now.indexes[2].valid = false;
        now.comment = None;
    };
    assert_eq!(moved(items(), changes(), unrelated), (changes(), Vec::new()));
}

#[test]
fn a_key_to_its_own_table_goes_with_the_column_it_points_at() {
    let own = |table: ObjectRef| {
        Alter::AddForeignKey(NewForeignKey {
            referenced_table: table,
            ..foreign_key(&["price"], "items", &["sku"])
        })
    };
    let traded = |now: &mut TableStructure| trade(now, "sku", "note");
    assert_eq!(moved(items(), vec![own(table())], traded).1, [Lost::Uses]);
    let other = ObjectRef::new(Some("shop"), "products");
    assert!(moved(items(), vec![own(other)], traded).1.is_empty());
}

#[test]
fn a_rename_someone_else_made_is_said_as_that() {
    let made = |now: &mut TableStructure| named(now, "note").name = text("memo");
    let changes = vec![
        rename("note", "memo"),
        set_nullable("note", false),
        Alter::AddUnique(key(&["memo"])),
    ];
    let (left, lost) = moved(items(), changes, made);
    assert_eq!(left, [Alter::AddUnique(key(&["memo"]))]);
    assert_eq!(lost, [Lost::Made, Lost::Renamed]);
}

#[test]
fn a_new_column_shows_only_by_a_number_that_was_not_read() {
    let size = || vec![Alter::AddColumn(new_column("size", "text"))];
    let theirs = |now: &mut TableStructure| named(now, "sku").name = text("size");
    let none = Standing::Mixed { as_read: 1, rows: 1 };
    assert_eq!(standing(size(), theirs), none);
    let made = |now: &mut TableStructure| {
        now.columns.push(ColumnInfo {
            number: Some(6),
            ..column("size", "text", true)
        });
    };
    assert_eq!(standing(size(), made), Standing::Changed);
    let replaced = vec![drop_column("note"), Alter::AddColumn(new_column("note", "text"))];
    let dropped = |now: &mut TableStructure| now.columns.retain(|column| column.name != "note");
    assert_eq!(standing(replaced, dropped), Standing::Mixed { as_read: 1, rows: 2 });
}

/// Puts the column called `name` before the others.
fn put_first(now: &mut TableStructure, name: &str) {
    let at = now.columns.iter().position(|column| column.name == name);
    let column = now.columns.remove(at.expect("it has the column"));
    now.columns.insert(0, column);
}

#[test]
fn a_moved_column_shows_by_its_place_among_those_that_stay() {
    let moved = |now: &mut TableStructure| put_first(now, "note");
    let commented = |now: &mut TableStructure| now.comment = Some(text("other"));
    let none = Standing::Mixed { as_read: 1, rows: 1 };
    assert_eq!(standing(vec![order(&["note"])], moved), Standing::Changed);
    assert_eq!(standing(vec![order(&["note"])], commented), none);
    let unnumbered_too = standing_on(unnumbered(items()), vec![order(&["note"])], moved);
    assert_eq!(unnumbered_too, Standing::Changed);

    let renamed = || vec![rename("note", "memo"), order(&["note"])];
    let first = |now: &mut TableStructure| named(now, "note").name = text("memo");
    assert_eq!(one_by_one(renamed(), first), Standing::Mixed { as_read: 1, rows: 2 });
    let both = |now: &mut TableStructure| {
        moved(now);
        first(now);
    };
    assert_eq!(one_by_one(renamed(), both), Standing::Changed);

    let alone = vec![drop_column("id"), order(&["sku"])];
    let without = |now: &mut TableStructure| now.columns.retain(|column| column.name != "id");
    assert_eq!(
        one_by_one(alone, without),
        Standing::Changed,
        "the others stand in that order already"
    );
}

#[test]
fn equal_columns_that_trade_their_names_and_places_leave_no_trace_without_numbers() {
    let traded = || {
        vec![
            rename("sku", "note"),
            rename("note", "sku"),
            order(&["id", "note", "price", "sku"]),
        ]
    };
    assert_eq!(standing_on(unnumbered(items()), traded(), |_| {}), Standing::Unknown);
    assert_eq!(standing(traded(), |_| {}), Standing::AsRead);
}

#[test]
fn an_order_is_lost_with_a_column_it_names() {
    let changes = || vec![order(&["note", "sku"])];
    let dropped = |now: &mut TableStructure| now.columns.retain(|column| column.name != "sku");
    assert_eq!(moved(items(), changes(), dropped), (Vec::new(), vec![Lost::Gone]));
    let renamed = |now: &mut TableStructure| named(now, "sku").name = text("code");
    assert_eq!(moved(items(), changes(), renamed), (Vec::new(), vec![Lost::Renamed]));
    let added = |now: &mut TableStructure| now.columns.push(column("theirs", "text", true));
    assert_eq!(moved(items(), changes(), added), (changes(), Vec::new()));
}

#[test]
fn a_key_or_check_without_a_name_is_found_by_what_it_is_on() {
    let mut read = items();
    read.unique_keys[0].name.clear();
    read.foreign_keys[0].name.clear();
    read.checks[0].name.clear();
    let drops = vec![
        Alter::DropUnique(read.unique_keys[0].handle()),
        Alter::DropForeignKey(read.foreign_keys[0].handle()),
        Alter::DropCheck(read.checks[0].handle()),
    ];
    let commented = |now: &mut TableStructure| now.comment = Some(text("other"));
    assert_eq!(
        moved(read.clone(), drops.clone(), commented),
        (drops.clone(), Vec::new()),
        "they are still there"
    );
    assert_eq!(
        standing_on(read.clone(), drops.clone(), commented),
        Standing::Mixed { as_read: 3, rows: 3 }
    );
    let without = |now: &mut TableStructure| {
        now.unique_keys.remove(0);
        now.foreign_keys.remove(0);
        now.checks.remove(0);
    };
    assert_eq!(standing_on(read.clone(), drops.clone(), without), Standing::Changed);
    assert_eq!(moved(read, drops, without), (Vec::new(), vec![Lost::Gone; 3]));
}

#[test]
fn the_connected_server_says_whether_a_part_can_be_saved() {
    let mut session = Scripted::new();
    session.info.profile = Some(ServerProfile {
        capabilities: ONE_BY_ONE.capabilities(),
        dialect: ONE_BY_ONE.dialect(),
        note: None,
    });
    if let Some(now) = &mut session.now {
        named(now, "sku").nullable = true;
    }
    let edits = staged(vec![set_nullable("sku", true), retype("price", "bigint")]);
    assert_eq!(compare(&mut session, &TRANSACTIONAL, &edits), Ok(Standing::Unknown));
}
