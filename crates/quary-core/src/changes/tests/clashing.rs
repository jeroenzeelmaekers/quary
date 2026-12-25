use super::*;

fn now(changes: &ChangeSet, id: &str, name: Option<&str>, place: &str) -> ReadRow {
    let held = [Some(id), name, Some(place), None, None, None, None, None];
    let row = held.into_iter().map(|value| value.map(Box::from)).collect();
    changes.row_read_again(&key(id), row).expect("the key fits the table")
}

/// The name of row `1` edited from `ada` to `grace`.
fn edited() -> ChangeSet {
    let mut changes = changes();
    let read = row("1", &[("name", Some("ada")), ("place", Some("5"))]);
    edit(&mut changes, &read, "name", text("grace"));
    changes
}

fn keep(changes: &mut ChangeSet, now: &ReadRow) {
    let kept = changes.step("Keep My Edit", |staged| {
        staged.rebase(now);
        Ok(())
    });
    assert_eq!(kept, Ok(()));
}

#[test]
fn a_row_is_read_again_by_its_key() {
    let sql = edited()
        .to_row_query(&key("1"), &AnsiDialect)
        .expect("the row can be asked for");
    assert!(sql.starts_with("SELECT \"id\", \"name\", \"place\""), "{sql}");
    assert!(sql.ends_with("FROM \"shop\".\"items\"\nWHERE \"id\" = 1"), "{sql}");
}

#[test]
fn what_someone_else_changed_is_told_with_all_three_values() {
    let changes = edited();
    let clashes = changes.clashes(&now(&changes, "1", Some("alan"), "6"));
    let told: Vec<(&str, Option<&str>, Option<&str>)> = clashes
        .iter()
        .map(|c| (c.column.as_str(), c.was.as_deref(), c.theirs.as_deref()))
        .collect();
    assert_eq!(
        told,
        [("name", Some("ada"), Some("alan")), ("place", Some("5"), Some("6"))]
    );
    assert_eq!(clashes[0].mine, Some(text("grace")));
    assert_eq!(clashes[1].mine, None);
    assert!(changes.clashes(&now(&changes, "1", Some("ada"), "5")).is_empty());
}

#[test]
fn an_edit_kept_over_a_change_requires_the_value_the_row_has_now() {
    let mut changes = edited();
    let theirs = now(&changes, "1", Some("alan"), "5");
    keep(&mut changes, &theirs);
    let sql = written(&changes).remove(0);
    assert!(
        sql.contains("'grace'") && sql.contains("'alan'") && !sql.contains("'ada'"),
        "{sql}"
    );
    assert!(changes.undo().is_some());
    assert!(written(&changes)[0].contains("'ada'"), "it is one step of the history");
}

#[test]
fn an_edit_to_the_value_the_row_has_already_is_none() {
    let mut changes = edited();
    let theirs = now(&changes, "1", Some("grace"), "5");
    keep(&mut changes, &theirs);
    assert!(changes.is_empty());
}

#[test]
fn a_deletion_kept_over_a_change_requires_the_row_as_it_is_now() {
    let mut changes = changes();
    delete(&mut changes, &row("1", &[("name", Some("ada"))]));
    let theirs = now(&changes, "1", Some("alan"), "5");
    keep(&mut changes, &theirs);
    let sql = written(&changes).remove(0);
    assert!(
        sql.starts_with("DELETE") && sql.contains("'alan'") && !sql.contains("'ada'"),
        "{sql}"
    );
}
