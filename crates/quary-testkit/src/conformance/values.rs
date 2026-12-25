use quary_core::changes::NewValue;
use quary_core::driver::Finish;
use quary_core::grid::{SortDir, Value};
use quary_core::object::ObjectRef;
use quary_core::query::page::query_columns;
use quary_core::query::{Filter, FilterOp, FilterValue, Sort, TableQuery};
use quary_core::type_class::TypeClass;

use super::bench::{Bench, text};
use super::{HOSTILE_TEXT, TypeCase};

const NO_EDITS: &str = "no value is edited, since the driver does not claim transactions";

pub(super) const CLASSES: [TypeClass; 10] = [
    TypeClass::Number,
    TypeClass::Text,
    TypeClass::Bool,
    TypeClass::DateTime,
    TypeClass::Json,
    TypeClass::Binary,
    TypeClass::Uuid,
    TypeClass::Enum,
    TypeClass::Array,
    TypeClass::Other,
];

pub(super) fn type_classes(bench: &mut Bench<'_>) {
    let fixture = bench.fixture;
    for class in CLASSES {
        let known = fixture.types.iter().any(|case| case.class == class);
        let missing = fixture.missing_classes.contains(&class);
        assert!(
            known != missing,
            "the fixture has to give a type of class {class:?} or say that there is none"
        );
        if missing {
            bench.leave_out(format!("the database has no type of class {class:?}"));
        }
    }
    if !fixture.driver.capabilities().transactions {
        bench.leave_out(NO_EDITS);
    }
    for case in fixture.types {
        round_trip(bench, case);
    }
}

/// Every value and `NULL`, written, read back, changed into the next one and deleted.
fn round_trip(bench: &mut Bench<'_>, case: &TypeCase) {
    let TypeCase { class, ty, values } = *case;
    assert!(!values.is_empty(), "the fixture has no value of {ty}");
    let table = bench.create("types", &format!("id integer NOT NULL PRIMARY KEY, v {ty}"));
    let expected: Vec<Value> = values.iter().map(|value| text(value)).chain([None]).collect();
    for (id, value) in expected.iter().enumerate() {
        let id = id.to_string();
        bench.insert(
            &table,
            &[(TypeClass::Number, Some(id.as_str())), (class, value.as_deref())],
        );
    }
    let structure = bench.structure(&table);
    let described = structure.column("v").map(|column| column.type_class);
    assert_eq!(described, Some(class), "the class table_structure gives {ty}");
    assert_eq!(read(bench, &table, class, ty), expected, "{ty} reads back as written");
    if !bench.fixture.driver.capabilities().transactions {
        return;
    }

    let mut rotated = expected.clone();
    rotated.rotate_left(1);
    let mut edited = bench.edit(&table);
    for (row, value) in rotated.iter().enumerate() {
        edited.update(row, "v", value.clone().map_or(NewValue::Null, NewValue::Value));
    }
    assert_eq!(bench.commit(&edited.changes), Ok(()), "a commit that updates {ty}");
    assert_eq!(read(bench, &table, class, ty), rotated, "{ty} reads back as edited");
    let mut edited = bench.edit(&table);
    for row in 0..rotated.len() {
        edited.delete(row);
    }
    assert_eq!(bench.commit(&edited.changes), Ok(()), "a commit that deletes {ty}");
    assert_eq!(bench.count(&table), 0, "{ty}");
}

fn read(bench: &mut Bench<'_>, table: &ObjectRef, class: TypeClass, ty: &str) -> Vec<Value> {
    let sql = format!("SELECT v FROM {} ORDER BY id", bench.dialect().qualified(table));
    let ran = bench.run(&sql);
    assert!(matches!(ran.finish, Some(Finish::Done(_))), "{sql}: {:?}", ran.finish);
    let classes: Vec<TypeClass> = ran.columns.iter().flatten().map(|column| column.class).collect();
    assert_eq!(classes, [class], "the class a result gives {ty}");
    ran.firsts()
}

/// The ids of the rows whose `v` passes `filter`.
fn found(bench: &mut Bench<'_>, table: &ObjectRef, op: FilterOp, value: FilterValue) -> Vec<Value> {
    let query = TableQuery {
        filters: vec![Filter::new("v", op, value)],
        sort: vec![Sort::new("id", SortDir::Ascending)],
        ..TableQuery::new(table.clone(), query_columns(&bench.structure(table)))
    };
    match query.to_sql(bench.dialect()) {
        Ok(sql) => bench.run(&sql).firsts(),
        Err(err) => panic!("{query:?} could not be written: {err}"),
    }
}

pub(super) fn hostile_text(bench: &mut Bench<'_>) {
    let table = bench.create("hostile", "id integer NOT NULL PRIMARY KEY, v varchar(80)");
    for (id, value) in HOSTILE_TEXT.into_iter().enumerate() {
        let id = id.to_string();
        bench.insert(
            &table,
            &[(TypeClass::Number, Some(id.as_str())), (TypeClass::Text, Some(value))],
        );
    }
    let stored = read(bench, &table, TypeClass::Text, "varchar(80)");
    assert_eq!(stored, HOSTILE_TEXT.map(text));
    for (id, value) in HOSTILE_TEXT.into_iter().enumerate() {
        let sql = format!("SELECT {}", bench.dialect().literal(Some(value), TypeClass::Text));
        assert_eq!(bench.run(&sql).firsts(), [text(value)], "{sql}");
        let rows = found(bench, &table, FilterOp::Equal, FilterValue::one(value));
        assert_eq!(rows, [text(&id.to_string())], "the row that holds {value:?}");
    }
}

pub(super) fn null_and_empty_text(bench: &mut Bench<'_>) {
    let table = bench.create("empty", "id integer NOT NULL PRIMARY KEY, v varchar(10)");
    bench.insert(&table, &[(TypeClass::Number, Some("1")), (TypeClass::Text, Some(""))]);
    bench.insert(&table, &[(TypeClass::Number, Some("2")), (TypeClass::Text, None)]);
    let mut expected = [text(""), None];
    let mut ids = ["1", "2"];
    let edits = bench.fixture.driver.capabilities().transactions;
    for edited in [false, true] {
        if edited {
            if !edits {
                bench.leave_out(NO_EDITS);
                return;
            }
            let mut rows = bench.edit(&table);
            rows.update(0, "v", NewValue::Null);
            rows.update(1, "v", NewValue::value(""));
            assert_eq!(bench.commit(&rows.changes), Ok(()));
            expected.swap(0, 1);
            ids.swap(0, 1);
        }
        let [empty, null] = ids;
        assert_eq!(read(bench, &table, TypeClass::Text, "varchar(10)"), expected);
        let equal = found(bench, &table, FilterOp::Equal, FilterValue::one(""));
        assert_eq!(equal, [text(empty)], "the row that holds empty text");
        let is_null = found(bench, &table, FilterOp::IsNull, FilterValue::None);
        assert_eq!(is_null, [text(null)], "the row that holds NULL");
        let not_null = found(bench, &table, FilterOp::IsNotNull, FilterValue::None);
        assert_eq!(not_null, [text(empty)], "the row that does not hold NULL");
    }
}
