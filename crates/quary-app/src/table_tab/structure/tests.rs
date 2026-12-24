use quary_core::dialect::AnsiDialect;
use quary_core::object::ObjectRef;

use super::scenes::{orders_details, show, view_details};
use super::sections::{Text, Tone, shown};
use super::view::{bytes, facts};
use super::*;
use crate::source::Source;
use crate::workspace::{Workspace, WorkspaceId};

const HERE: TabId = TabId(7);

fn demo(kind: ObjectKind, name: &str) -> Workspace {
    let mut w = Workspace::new(WorkspaceId(0), Source::demo(), None);
    w.connect();
    w.open_object(kind, &ObjectRef::new(Some("public"), name));
    w
}

fn tab(kind: ObjectKind) -> TableTab {
    TableTab::new(kind, ObjectRef::new(Some("public"), "orders"), &AnsiDialect, 2)
}

fn active(w: &Workspace) -> &TableTab {
    w.active_table().expect("a table tab is active")
}

fn read(t: &mut TableTab, result: Result<session::Details, DbError>) {
    let job = t.show_structure(HERE).expect("the first look reads the structure");
    t.detailed(job.job, result);
}

fn cell(section: Section, index: usize, id: &str) -> Text {
    section.cell(&orders_details().structure, index, id)
}

fn said(section: Section, index: usize, id: &str) -> String {
    cell(section, index, id).text
}

#[test]
fn showing_the_structure_reads_it_and_the_rows_stay_behind_it() {
    let mut w = demo(ObjectKind::Table, "orders");
    w.active_structure_do(TableTab::show_structure);
    let t = active(&w);
    assert!(t.shows_structure());
    assert_eq!(t.pane.phase, Phase::Ready);
    let details = t.pane.details.as_ref().expect("the demo described the table");
    assert_eq!(details.structure.columns.len(), 14);
    assert_eq!(details.definition, Definition::Absent);
    assert_eq!(t.grid.len(), 1_000);
    w.active_structure_do(|t, _| {
        t.show_data();
        None
    });
    assert!(!active(&w).shows_structure());
    assert!(active(&w).pane.was_shown());
}

#[test]
fn a_structure_that_cannot_be_read_says_why_and_is_read_again_on_refresh() {
    let mut w = demo(ObjectKind::View, "order_totals");
    w.active_structure_do(TableTab::show_structure);
    let error = active(&w).pane.phase.error().map(str::to_owned);
    assert_eq!(error.as_deref(), Some("relation \"order_totals\" does not exist"));
    let before = active(&w).pane.seq;
    w.active_structure_do(TableTab::refresh_structure);
    assert_ne!(active(&w).pane.seq, before);
}

#[test]
fn what_the_tab_already_read_shows_until_the_rest_arrives() {
    let mut t = tab(ObjectKind::View);
    t.structure = Some(view_details().structure);
    let job = t.show_structure(HERE).expect("the first look reads the structure");
    assert_eq!(job.object.kind, ObjectKind::View);
    let details = t.pane.details.as_ref().expect("the columns show at once");
    assert_eq!(details.definition, Definition::Loading);
    assert_eq!(t.create_sql(), None, "a view cannot be created without its definition");
    t.detailed(job.job, Ok(view_details()));
    let sql = t.create_sql().expect("the definition arrived");
    assert!(
        sql.starts_with("CREATE VIEW \"public\".\"order_totals\" AS\n SELECT order_id"),
        "{sql}"
    );
}

#[test]
fn an_answer_to_a_read_that_was_replaced_changes_nothing() {
    let mut t = tab(ObjectKind::Table);
    let first = t.show_structure(HERE).expect("the first look reads the structure");
    let second = t.refresh_structure(HERE).expect("a refresh reads it again");
    t.detailed(first.job, Ok(view_details()));
    assert_eq!(t.pane.details, None);
    t.detailed(second.job, Ok(orders_details()));
    let details = t.pane.details.as_ref().expect("the second read is shown");
    assert_eq!(details.structure, orders_details().structure);
}

#[test]
fn a_refresh_that_fails_keeps_what_was_read_for_the_next_one() {
    let mut t = tab(ObjectKind::Table);
    read(&mut t, Ok(orders_details()));
    let job = t.refresh_structure(HERE).expect("a refresh reads it again");
    t.detailed(job.job, Err(DbError::new("timeout")));
    assert_eq!(t.pane.phase.error(), Some("timeout"));
    assert!(t.pane.details.is_some());
}

#[test]
fn a_worker_that_could_not_start_fails_the_read() {
    let mut t = tab(ObjectKind::Table);
    t.show_structure(HERE);
    t.structure_worker_failed("no threads");
    assert_eq!(
        t.pane.phase.error(),
        Some("could not start a worker thread: no threads")
    );
}

#[test]
fn a_definition_that_failed_leaves_the_columns_shown() {
    let mut t = tab(ObjectKind::View);
    read(
        &mut t,
        Ok(session::Details {
            definition: Some(Err("permission denied".to_owned())),
            ..view_details()
        }),
    );
    let details = t.pane.details.as_ref().expect("the columns arrived");
    assert_eq!(details.definition, Definition::Failed("permission denied".to_owned()));
    assert_eq!(details.structure.columns.len(), 3);
    assert!(!t.has_create_sql());
}

#[test]
fn the_create_statement_is_given_for_tables_and_views_quary_reads_whole() {
    for (kind, given) in [
        (ObjectKind::Table, true),
        (ObjectKind::PartitionedTable, false),
        (ObjectKind::ForeignTable, false),
    ] {
        let mut t = tab(kind);
        read(&mut t, Ok(orders_details()));
        assert_eq!(t.has_create_sql(), given, "{kind:?}");
        assert_eq!(t.create_sql().is_some(), given, "{kind:?}");
        t.show_data();
        assert!(!t.has_create_sql(), "{kind:?}");
    }
}

#[test]
fn a_definition_is_drawn_line_by_line_with_its_tabs_as_spaces() {
    let definition = Definition::of(Some(Ok("CREATE VIEW v AS\n\n\tSELECT 1;".to_owned())));
    let Definition::Text { text, lines } = definition else {
        panic!("the text was read");
    };
    assert_eq!(lines, ["CREATE VIEW v AS", "", "    SELECT 1;"]);
    assert!(text.contains('\t'), "the copied text keeps its tabs");
}

#[test]
fn refresh_reads_the_side_that_is_shown() {
    let mut w = demo(ObjectKind::Table, "orders");
    assert_eq!(active(&w).refresh_command(), crate::table_tab::REFRESH);
    show(&mut w, Some(Ok(orders_details())));
    assert_eq!(active(&w).refresh_command(), REFRESH);
}

#[test]
fn a_table_shows_every_section_and_a_view_only_what_it_has() {
    let bare = TableStructure::default();
    assert_eq!(
        shown(&bare, ObjectKind::Table),
        [
            Section::Columns,
            Section::Indexes,
            Section::ForeignKeys,
            Section::Checks,
            Section::Triggers
        ]
    );
    assert_eq!(shown(&bare, ObjectKind::View), [Section::Columns]);
    assert_eq!(shown(&orders_details().structure, ObjectKind::Table), Section::ALL);
    let indexed = TableStructure {
        indexes: orders_details().structure.indexes,
        ..TableStructure::default()
    };
    assert_eq!(
        shown(&indexed, ObjectKind::MaterializedView),
        [Section::Columns, Section::Indexes]
    );
}

#[test]
fn a_column_says_its_default_its_keys_and_whether_it_may_be_null() {
    assert_eq!(said(Section::Columns, 0, "default"), "identity, always");
    assert_eq!(said(Section::Columns, 0, "key"), "primary");
    assert_eq!(said(Section::Columns, 0, "nullable"), "no");
    assert_eq!(said(Section::Columns, 1, "key"), "foreign");
    assert_eq!(said(Section::Columns, 2, "default"), "'open'::order_status");
    assert_eq!(said(Section::Columns, 2, "comment"), "Where the order stands.");
    assert_eq!(said(Section::Columns, 3, "key"), "unique");
    assert_eq!(said(Section::Columns, 4, "default"), "generated as (net + vat) stored");
    assert_eq!(said(Section::Columns, 4, "nullable"), "yes");
}

#[test]
fn an_index_whose_build_failed_is_marked_and_explained() {
    let invalid = cell(Section::Indexes, 2, "kind");
    assert_eq!(
        (invalid.text.as_str(), invalid.tone),
        ("unique, invalid", Tone::Warning)
    );
    assert_eq!(said(Section::Indexes, 1, "kind"), "primary");
    assert_eq!(said(Section::Indexes, 0, "condition"), "status = 'open'::order_status");
    let mut structure = orders_details().structure;
    assert!(Section::Indexes.note(&structure).is_some());
    structure.indexes.retain(|index| index.valid);
    assert_eq!(Section::Indexes.note(&structure), None);
}

#[test]
fn a_foreign_key_and_a_trigger_read_as_words() {
    assert_eq!(said(Section::ForeignKeys, 0, "references"), "public.customers (id)");
    assert_eq!(said(Section::ForeignKeys, 0, "on-delete"), "cascade");
    assert_eq!(said(Section::ReferencedBy, 0, "table"), "public.order_lines");
    assert_eq!(said(Section::Triggers, 0, "fires"), "before update");
    assert_eq!(said(Section::Triggers, 0, "function"), "public.touch_updated_at");
}

#[test]
fn a_row_that_is_gone_is_blank() {
    assert_eq!(said(Section::Checks, 9, "name"), "");
    assert_eq!(Section::Checks.row_id(&TableStructure::default(), 9), "9");
}

#[test]
fn the_header_counts_rows_size_and_columns() {
    assert_eq!(
        facts(&orders_details().structure, ObjectKind::Table),
        "Table · ~25,000 rows · 4.2 MB · 6 columns"
    );
    assert_eq!(facts(&TableStructure::default(), ObjectKind::View), "View · 0 columns");
    for (size, text) in [
        (0, "0 bytes"),
        (1_023, "1023 bytes"),
        (8_192, "8.0 kB"),
        (98_304, "96 kB"),
        (3 << 40, "3.0 TB"),
    ] {
        assert_eq!(bytes(size), text);
    }
}
