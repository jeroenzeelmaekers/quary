use super::*;
use crate::error::DbError;
use crate::split::Flavor;

fn column(name: &str, nullable: bool) -> ColumnInfo {
    ColumnInfo {
        name: name.to_owned(),
        type_name: "integer".to_owned(),
        type_class: TypeClass::Number,
        base_type: None,
        has_equality: true,
        orderable: true,
        ties_differ: false,
        nullable,
        default: None,
        identity: None,
        generated: None,
        comment: None,
        enum_values: Vec::new(),
    }
}

fn key(name: &str, columns: &[&str]) -> Key {
    Key {
        name: name.to_owned(),
        columns: columns.iter().map(|c| (*c).to_owned()).collect(),
    }
}

fn object(schema: &str, name: &str) -> SchemaObject {
    SchemaObject {
        object: ObjectRef::new(Some(schema), name),
        kind: ObjectKind::Table,
        estimated_rows: Some(3),
        comment: None,
        arguments: None,
        returns: None,
    }
}

#[test]
fn the_primary_key_addresses_a_row() {
    let table = TableStructure {
        columns: vec![column("id", false), column("email", false)],
        primary_key: Some(key("t_pkey", &["id"])),
        unique_keys: vec![key("t_email_key", &["email"])],
        ..TableStructure::default()
    };
    assert_eq!(table.row_key(), Some(&["id".to_owned()][..]));
}

#[test]
fn a_column_knows_the_keys_it_is_part_of() {
    let table = TableStructure {
        columns: vec![column("order_id", false), column("sku", false), column("note", true)],
        primary_key: Some(key("t_pkey", &["order_id", "sku"])),
        foreign_keys: vec![ForeignKey {
            name: "t_order_fkey".to_owned(),
            columns: vec!["order_id".to_owned()],
            table: ObjectRef::new(Some("public"), "t"),
            referenced_table: ObjectRef::new(Some("public"), "orders"),
            referenced_columns: vec!["id".to_owned()],
            on_update: ReferentialAction::NoAction,
            on_delete: ReferentialAction::NoAction,
        }],
        ..TableStructure::default()
    };
    let keys = |name| (table.in_primary_key(name), table.in_foreign_key(name));
    assert_eq!(keys("order_id"), (true, true));
    assert_eq!(keys("sku"), (true, false));
    assert_eq!(keys("note"), (false, false));
    assert_eq!(["order_id", "sku", "note"].map(|name| table.keys_of(name)), [2, 1, 0]);
}

#[test]
fn without_a_primary_key_a_unique_key_over_not_null_columns_addresses_a_row() {
    let table = TableStructure {
        columns: vec![column("a", true), column("b", false), column("c", false)],
        unique_keys: vec![key("t_a_key", &["a"]), key("t_b_c_key", &["b", "c"])],
        ..TableStructure::default()
    };
    assert_eq!(table.row_key(), Some(&["b".to_owned(), "c".to_owned()][..]));
}

#[test]
fn a_table_with_only_nullable_or_no_keys_has_no_row_key() {
    let nullable = TableStructure {
        columns: vec![column("a", true)],
        unique_keys: vec![key("t_a_key", &["a"]), key("empty", &[])],
        ..TableStructure::default()
    };
    assert_eq!(nullable.row_key(), None);
    assert_eq!(TableStructure::default().row_key(), None);
}

#[test]
fn identity_and_generated_columns_have_defaults_and_some_are_read_only() {
    let plain = column("plain", true);
    assert!(!plain.has_default() && plain.is_writable());
    let always = ColumnInfo {
        identity: Some(Identity::Always),
        ..column("id", false)
    };
    assert!(always.has_default() && !always.is_writable());
    let by_default = ColumnInfo {
        identity: Some(Identity::ByDefault),
        ..column("id", false)
    };
    assert!(by_default.has_default() && by_default.is_writable());
    let generated = ColumnInfo {
        generated: Some(Generated {
            expression: "(a * 2)".to_owned(),
            stored: true,
        }),
        ..column("twice", true)
    };
    assert!(generated.has_default() && !generated.is_writable());
    let defaulted = ColumnInfo {
        default: Some("now()".to_owned()),
        ..column("at", false)
    };
    assert!(defaulted.has_default() && defaulted.is_writable());
}

#[test]
fn object_kinds_say_what_a_tab_can_show() {
    let all = [
        ObjectKind::Table,
        ObjectKind::PartitionedTable,
        ObjectKind::ForeignTable,
        ObjectKind::View,
        ObjectKind::MaterializedView,
        ObjectKind::Function,
        ObjectKind::Procedure,
        ObjectKind::Sequence,
        ObjectKind::Enum,
        ObjectKind::Composite,
        ObjectKind::Domain,
        ObjectKind::Extension,
    ];
    let with_rows: Vec<ObjectKind> = all.iter().copied().filter(|k| k.has_rows()).collect();
    assert_eq!(
        with_rows,
        [
            ObjectKind::Table,
            ObjectKind::PartitionedTable,
            ObjectKind::ForeignTable,
            ObjectKind::View,
            ObjectKind::MaterializedView
        ]
    );
    assert!(all.iter().all(|k| k.has_structure() == k.has_rows()));
    let defined: Vec<ObjectKind> = all.iter().copied().filter(|k| k.has_definition()).collect();
    assert_eq!(
        defined,
        [
            ObjectKind::View,
            ObjectKind::MaterializedView,
            ObjectKind::Function,
            ObjectKind::Procedure
        ]
    );
}

#[test]
fn a_schema_object_becomes_a_sidebar_object() {
    let listed = object("public", "orders").to_db_object();
    assert_eq!(listed.object, ObjectRef::new(Some("public"), "orders"));
    assert_eq!(listed.kind, ObjectKind::Table);
    assert_eq!(listed.estimated_rows, Some(3));
}

#[test]
fn referential_actions_write_their_sql_words() {
    assert_eq!(ReferentialAction::default().sql(), "NO ACTION");
    assert_eq!(ReferentialAction::Cascade.sql(), "CASCADE");
    assert_eq!(ReferentialAction::SetNull.sql(), "SET NULL");
    assert_eq!(ReferentialAction::SetDefault.sql(), "SET DEFAULT");
    assert_eq!(ReferentialAction::Restrict.sql(), "RESTRICT");
}

#[test]
fn ddl_changes_the_schema_and_queries_do_not() {
    let pg = Flavor::Postgres;
    for sql in [
        "CREATE TABLE t (id int)",
        "alter table t add column x int",
        "  /* why */ DROP VIEW v",
        "COMMENT ON TABLE t IS 'x'",
        "IMPORT FOREIGN SCHEMA remote FROM SERVER s INTO local",
        "DO $$ BEGIN EXECUTE 'create table x ()'; END $$",
        "select 1; create index on t (id)",
    ] {
        assert!(changes_schema(sql, pg), "{sql}");
    }
    for sql in [
        "SELECT * FROM created",
        "insert into t values ('drop table x')",
        "UPDATE t SET altered = true",
        "-- create table t\nselect 1",
        "",
    ] {
        assert!(!changes_schema(sql, pg), "{sql}");
    }
    assert!(changes_schema("ALTER TABLE t RENAME TO u", Flavor::Sqlite));
}

#[test]
fn procedure_calls_and_explained_schema_changes_count() {
    let pg = Flavor::Postgres;
    for sql in [
        "CALL rebuild_partitions()",
        "EXPLAIN ANALYZE CREATE TABLE t AS SELECT 1",
        "explain analyse verbose create materialized view m as select 1",
        "EXPLAIN (ANALYZE, BUFFERS) CREATE TABLE t AS SELECT 1",
        "EXPLAIN VERBOSE ANALYZE CREATE TABLE t AS SELECT 1",
    ] {
        assert!(changes_schema(sql, pg), "{sql}");
    }
    for sql in [
        "EXPLAIN CREATE TABLE t AS SELECT 1",
        "EXPLAIN ANALYZE SELECT * FROM created",
        "EXPLAIN (COSTS OFF) CREATE TABLE t AS SELECT 1",
        "EXPLAIN",
    ] {
        assert!(!changes_schema(sql, pg), "{sql}");
    }
}

#[test]
fn each_piece_loads_once_until_it_fails() {
    let mut cache = SchemaCache::default();
    assert!(cache.schemas().is_none());
    let Some(ticket) = cache.load_schemas() else {
        panic!("a first load starts");
    };
    assert_eq!(cache.schemas(), Some(&Load::Loading));
    assert!(cache.load_schemas().is_none(), "a load in flight is not started twice");
    cache.store_schemas(ticket, Err(DbError::new("refused")));
    assert!(matches!(cache.schemas(), Some(Load::Failed(_))));
    let Some(retry) = cache.load_schemas() else {
        panic!("a failed load can start again");
    };
    let public = SchemaInfo {
        name: "public".to_owned(),
        owner: None,
        comment: None,
        search_order: None,
    };
    cache.store_schemas(retry, Ok(vec![public.clone()]));
    assert_eq!(cache.schemas().and_then(Load::loaded), Some(&vec![public]));
    assert!(cache.load_schemas().is_none());
}

#[test]
fn objects_load_per_schema() {
    let mut cache = SchemaCache::default();
    let Some(sales) = cache.load_objects(Some("sales")) else {
        panic!("sales loads");
    };
    assert!(cache.objects(Some("hr")).is_none(), "other schemas stay unloaded");
    cache.store_objects(sales, Some("sales"), Ok(vec![object("sales", "orders")]));
    assert_eq!(
        cache.objects(Some("sales")).and_then(Load::loaded).map(Vec::len),
        Some(1)
    );
    assert!(cache.load_objects(Some("sales")).is_none());
    assert!(cache.load_objects(Some("hr")).is_some());
    assert!(
        cache.load_objects(None).is_some(),
        "a database without schemas loads under None"
    );
}

#[test]
fn a_result_that_predates_a_refresh_is_dropped() {
    let mut cache = SchemaCache::default();
    let orders = ObjectRef::new(Some("public"), "orders");
    let Some(stale) = cache.load_structure(&orders) else {
        panic!("the structure loads");
    };
    cache.refresh();
    assert!(cache.structure(&orders).is_none());
    cache.store_structure(stale, &orders, Ok(TableStructure::default()));
    assert!(cache.structure(&orders).is_none(), "the stale answer is not kept");
    let Some(fresh) = cache.load_structure(&orders) else {
        panic!("it loads again after the refresh");
    };
    cache.store_structure(fresh, &orders, Ok(TableStructure::default()));
    assert!(cache.structure(&orders).and_then(Load::loaded).is_some());
}

#[test]
fn refreshing_one_schema_keeps_the_others_and_restarts_loads_in_flight() {
    let mut cache = SchemaCache::default();
    let loaded = |cache: &mut SchemaCache, schema: &str| {
        let Some(ticket) = cache.load_objects(Some(schema)) else {
            panic!("{schema} loads");
        };
        cache.store_objects(ticket, Some(schema), Ok(vec![object(schema, "t")]));
        let table = ObjectRef::new(Some(schema), "t");
        let Some(ticket) = cache.load_structure(&table) else {
            panic!("{schema}.t loads");
        };
        cache.store_structure(ticket, &table, Ok(TableStructure::default()));
    };
    loaded(&mut cache, "sales");
    loaded(&mut cache, "hr");
    let _in_flight = cache.load_objects(Some("ops"));
    cache.refresh_schema(Some("sales"));
    assert!(cache.objects(Some("sales")).is_none());
    assert!(cache.structure(&ObjectRef::new(Some("sales"), "t")).is_none());
    assert!(cache.objects(Some("hr")).and_then(Load::loaded).is_some());
    assert!(cache.structure(&ObjectRef::new(Some("hr"), "t")).is_some());
    assert!(cache.objects(Some("ops")).is_none());
    assert!(cache.load_objects(Some("ops")).is_some());
}

#[test]
fn only_what_failed_is_forgotten_with_the_failures() {
    let mut cache = SchemaCache::default();
    let Some(ticket) = cache.load_schemas() else {
        panic!("the schemas load");
    };
    cache.store_schemas(ticket, Err(DbError::new("refused")));
    for (schema, result) in [("sales", Ok(Vec::new())), ("hr", Err(DbError::new("refused")))] {
        let Some(ticket) = cache.load_objects(Some(schema)) else {
            panic!("{schema} loads");
        };
        cache.store_objects(ticket, Some(schema), result);
    }
    let Some(in_flight) = cache.load_objects(Some("ops")) else {
        panic!("ops loads");
    };
    cache.forget_failures();
    assert!(cache.schemas().is_none() && cache.objects(Some("hr")).is_none());
    assert!(cache.objects(Some("sales")).and_then(Load::loaded).is_some());
    cache.store_objects(in_flight, Some("ops"), Ok(Vec::new()));
    assert!(cache.objects(Some("ops")).and_then(Load::loaded).is_some());
}

#[test]
fn a_refresh_remembers_that_the_database_has_no_schemas() {
    let mut cache = SchemaCache::default();
    assert!(cache.has_schemas());
    cache.set_has_schemas(false);
    let Some(ticket) = cache.load_objects(None) else {
        panic!("the objects load");
    };
    cache.store_objects(ticket, None, Ok(Vec::new()));
    assert!(cache.objects(None).is_some());
    cache.refresh();
    assert!(!cache.has_schemas() && cache.objects(None).is_none());
}

#[test]
fn a_statement_that_changes_the_schema_refreshes_the_cache() {
    let mut cache = SchemaCache::default();
    let Some(ticket) = cache.load_schemas() else {
        panic!("the schemas load");
    };
    cache.store_schemas(ticket, Ok(Vec::new()));
    assert!(!cache.after_statement("SELECT 1", Flavor::Postgres));
    assert!(cache.schemas().is_some());
    assert!(cache.after_statement("CREATE SCHEMA hr", Flavor::Postgres));
    assert!(cache.schemas().is_none());
}

#[test]
fn a_failed_structure_is_loaded_again_only_once_it_is_forgotten() {
    let mut cache = SchemaCache::default();
    let table = ObjectRef::new(Some("public"), "orders");
    assert!(!cache.is_loading());
    let ticket = cache.load_structure(&table).expect("nothing loaded it yet");
    assert!(cache.is_loading());
    cache.forget_failed_structures();
    assert!(cache.is_loading(), "one on its way is kept");
    cache.store_structure(ticket, &table, Err(DbError::new("permission denied")));
    assert!(!cache.is_loading() && cache.structure(&table).is_some());
    cache.forget_failed_structures();
    assert!(cache.structure(&table).is_none());
}
