use super::*;
use crate::dialect::{LocatorColumn, RowLocator};
use crate::query::QueryError;

#[test]
fn an_update_writes_the_changed_columns_and_checks_what_they_held() {
    let mut changes = changes();
    let ada = row("1", &[("name", Some("Ada")), ("place", None), ("active", Some("t"))]);
    edit(&mut changes, &ada, "place", text("-4"));
    edit(&mut changes, &ada, "name", text("O'Brien"));
    assert_eq!(
        written(&changes),
        ["UPDATE \"shop\".\"items\"\nSET \"name\" = 'O''Brien', \"place\" = -4\n\
          WHERE \"id\" = 1\n  AND \"name\" = 'Ada'\n  AND \"place\" IS NULL"]
    );
}

#[test]
fn null_default_empty_text_and_expressions_are_told_apart() {
    for (new, sql) in [
        (NewValue::Null, "NULL"),
        (NewValue::Default, "DEFAULT"),
        (text(""), "''"),
        (text("NULL"), "'NULL'"),
        (text("DEFAULT"), "'DEFAULT'"),
        (NewValue::expr(" lower('A') "), "(\nlower('A')\n)"),
    ] {
        let mut changes = changes();
        edit(&mut changes, &row("1", &[("name", Some("a"))]), "name", new);
        assert_eq!(
            written(&changes),
            [format!(
                "UPDATE \"shop\".\"items\"\nSET \"name\" = {sql}\nWHERE \"id\" = 1\n  AND \"name\" = 'a'"
            )]
        );
    }
}

#[test]
fn a_deletion_checks_every_value_that_was_read() {
    let mut changes = changes();
    let ada = row("1", &[("name", Some("Ada")), ("place", None), ("ctid", Some("(0,1)"))]);
    edit(&mut changes, &ada, "name", text("Bob"));
    delete(&mut changes, &ada);
    assert_eq!(
        written(&changes),
        ["DELETE FROM \"shop\".\"items\"\nWHERE \"id\" = 1\n  AND \"name\" = 'Ada'\n  AND \"place\" IS NULL"]
    );
}

#[test]
fn a_restored_row_is_updated_again() {
    let mut changes = changes();
    let ada = row("1", &[("name", Some("Ada"))]);
    edit(&mut changes, &ada, "name", text("Bob"));
    let update = written(&changes);
    delete(&mut changes, &ada);
    assert_ne!(written(&changes), update);
    changes.undo();
    assert_eq!(written(&changes), update);
}

#[test]
fn an_insert_leaves_out_the_columns_left_at_their_default() {
    let mut changes = changes();
    insert(
        &mut changes,
        &[
            ("place", NewValue::Null),
            ("name", text("")),
            ("active", NewValue::Default),
            ("number", text("7")),
        ],
    );
    insert(&mut changes, &[]);
    assert_eq!(
        written(&changes),
        [
            "INSERT INTO \"shop\".\"items\" (\"name\", \"place\", \"number\")\nVALUES ('', NULL, 7)",
            "INSERT INTO \"shop\".\"items\" DEFAULT VALUES",
        ]
    );
}

#[test]
fn a_changed_key_is_looked_for_by_its_old_value() {
    let mut changes = changes();
    edit(&mut changes, &row("1", &[]), "id", text("5"));
    assert_eq!(
        written(&changes),
        ["UPDATE \"shop\".\"items\"\nSET \"id\" = 5\nWHERE \"id\" = 1\n  AND \"id\" = 1"]
    );
}

#[test]
fn a_hidden_key_column_can_be_part_of_the_key() {
    let identity = identity(&["id", "place"]);
    let mut changes = ChangeSet::new(items(), &structure(), identity.clone());
    let hidden = changes
        .read_row(key_of(&identity, &["1", "2"]), [("name", Some("a".into()))])
        .expect("the key fits the table");
    edit(&mut changes, &hidden, "name", text("b"));
    assert_eq!(
        written(&changes),
        ["UPDATE \"shop\".\"items\"\nSET \"name\" = 'b'\nWHERE \"id\" = 1 AND \"place\" = 2\n  AND \"name\" = 'a'"]
    );
}

#[test]
fn a_row_without_a_key_is_found_by_its_place_and_checked_whole_when_asked() {
    const PLACE: RowLocator = RowLocator {
        place: &["rowid"],
        columns: &[LocatorColumn::system("rowid")],
        stays: false,
    };
    let identity = RowIdentity::Locator {
        place: PLACE,
        checked: Vec::new(),
    };
    let key = key_of(&identity, &["17"]);
    let mut plain = ChangeSet::new(items(), &structure(), identity.clone());
    let mut whole = ChangeSet::checking_whole_rows(items(), &structure(), identity);
    let read = plain
        .read_row(key, [("id", Some("1".into())), ("name", Some("a".into()))])
        .expect("the key fits the table");
    edit(&mut plain, &read, "name", text("b"));
    edit(&mut whole, &read, "name", text("b"));
    let update = "UPDATE \"shop\".\"items\"\nSET \"name\" = 'b'\nWHERE rowid = '17'";
    assert_eq!(written(&plain), [format!("{update}\n  AND \"name\" = 'a'")]);
    assert_eq!(
        written(&whole),
        [format!("{update}\n  AND \"id\" = 1\n  AND \"name\" = 'a'")]
    );
    let reused = RowIdentity::Locator {
        place: RowLocator { stays: true, ..PLACE },
        checked: query_columns(&structure()),
    };
    let key = key_of(&reused, &["17"]);
    let mut numbered = ChangeSet::new(items(), &structure(), reused);
    edit(&mut numbered, &read, "name", text("b"));
    assert_eq!(written(&numbered), written(&whole), "a place a new row can take");
    assert_eq!(
        numbered.read_row(key, [("name", Some("a".into()))]).err(),
        Some(ChangeError::NotRead("id".to_owned()))
    );
}

#[test]
fn every_class_is_written_as_it_was_given() {
    let classes = [
        (TypeClass::Number, "1.50", "1.50"),
        (TypeClass::Number, "NaN", "'NaN'"),
        (TypeClass::Text, "  a\nb\t", "'  a\nb\t'"),
        (TypeClass::Bool, "f", "FALSE"),
        (
            TypeClass::DateTime,
            "2026-01-02 03:04:05+01",
            "'2026-01-02 03:04:05+01'",
        ),
        (TypeClass::Json, "{\"a\":  \"it's\"}", "'{\"a\":  \"it''s\"}'"),
        (TypeClass::Binary, "\\x00ff", "'\\x00ff'"),
        (
            TypeClass::Uuid,
            "6F1C2F0E-8A57-4F0B-9D55-0D6F3A1F2B3C",
            "'6F1C2F0E-8A57-4F0B-9D55-0D6F3A1F2B3C'",
        ),
        (TypeClass::Enum, "happy", "'happy'"),
        (TypeClass::Array, "{a,\"b c\"}", "'{a,\"b c\"}'"),
        (TypeClass::Other, "(1,2)", "'(1,2)'"),
    ];
    for (class, given, sql) in classes {
        let structure = TableStructure {
            columns: vec![column("value", class)],
            ..TableStructure::default()
        };
        let mut changes = ChangeSet::new(items(), &structure, identity(&["id"]));
        insert(&mut changes, &[("value", text(given))]);
        assert_eq!(
            written(&changes),
            [format!("INSERT INTO \"shop\".\"items\" (\"value\")\nVALUES ({sql})")],
            "{class:?}"
        );
    }
}

#[test]
fn hostile_names_and_values_stay_inside_their_quotes() {
    let structure = TableStructure {
        columns: vec![column("a\" = 1; --", TypeClass::Text)],
        ..TableStructure::default()
    };
    let table = ObjectRef::new(None, "t\"; DROP TABLE x; --");
    let mut changes = ChangeSet::new(table, &structure, identity(&["id"]));
    insert(&mut changes, &[("a\" = 1; --", text("'); DROP TABLE x; --"))]);
    assert_eq!(
        written(&changes),
        ["INSERT INTO \"t\"\"; DROP TABLE x; --\" (\"a\"\" = 1; --\")\nVALUES ('''); DROP TABLE x; --')"]
    );
    let unnamed = ChangeSet::new(ObjectRef::new(None, ""), &structure, identity(&["id"]));
    assert_eq!(
        unnamed.to_statements(&AnsiDialect),
        Err(ChangeError::Query(QueryError::InvalidName(String::new())))
    );
}

#[test]
fn a_statement_says_which_row_it_changes() {
    let mut changes = changes();
    let id = insert(&mut changes, &[]);
    edit(&mut changes, &row("1", &[("name", None)]), "name", text("a"));
    delete(&mut changes, &row("2", &[]));
    let statements = changes.to_statements(&AnsiDialect).expect("the edits can be written");
    let touched: Vec<Change> = statements.into_iter().map(|statement| statement.change).collect();
    assert_eq!(
        touched,
        [Change::Delete(key("2")), Change::Update(key("1")), Change::Insert(id)]
    );
}

#[test]
fn a_row_edit_has_to_touch_one_row() {
    let mut changes = changes();
    insert(&mut changes, &[]);
    edit(&mut changes, &row("1", &[("name", None)]), "name", text("a"));
    delete(&mut changes, &row("2", &[]));
    let statements = changes.to_statements(&AnsiDialect).expect("the edits can be written");
    assert!(statements.iter().all(|statement| statement.rows == Some(1)));
}

#[test]
fn an_update_after_a_changed_key_checks_the_columns_that_tell_rows_apart() {
    let mut changes = changes();
    let read = |id: &str, name: &str| {
        row(
            id,
            &[("name", Some(name)), ("place", None), ("parent", None), ("twice", None)],
        )
    };
    edit(&mut changes, &read("1", "Ada"), "id", text("02"));
    edit(&mut changes, &read("2", "Alan"), "id", text("3"));
    edit(&mut changes, &read("4", "Eve"), "name", text("Zoe"));
    assert_eq!(
        written(&changes),
        [
            "UPDATE \"shop\".\"items\"\nSET \"name\" = 'Zoe'\nWHERE \"id\" = 4\n  AND \"name\" = 'Eve'",
            "UPDATE \"shop\".\"items\"\nSET \"id\" = 02\nWHERE \"id\" = 1\n  AND \"id\" = 1",
            "UPDATE \"shop\".\"items\"\nSET \"id\" = 3\nWHERE \"id\" = 2\n  AND \"id\" = 2\n  \
             AND \"name\" = 'Alan'\n  AND \"place\" IS NULL",
        ]
    );
}
