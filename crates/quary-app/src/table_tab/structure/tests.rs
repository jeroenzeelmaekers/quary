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
    assert_eq!(t.create_sql(), None, "what stands in is not what the server says now");
    assert_eq!(t.create_blocked().as_deref(), Some("The structure is still loading"));
    t.detailed(job.job, Ok(view_details()));
    assert_eq!(t.create_sql(), Some("CREATE order_totals"));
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
    let job = t.refresh_structure(HERE).expect("a retry reads it again");
    assert_eq!(t.create_sql(), None, "a refresh is on its way");
    t.detailed(job.job, Ok(orders_details()));
    assert_eq!(t.create_sql(), Some("CREATE orders"));
}

#[test]
fn a_statement_read_before_a_failed_refresh_is_not_copied() {
    let mut t = tab(ObjectKind::Table);
    read(&mut t, Ok(orders_details()));
    assert_eq!(t.create_blocked(), None);
    let job = t.refresh_structure(HERE).expect("a refresh reads it again");
    t.detailed(job.job, Err(DbError::new("timeout")));
    assert_eq!(t.create_sql(), None);
    assert_eq!(
        t.create_blocked().as_deref(),
        Some("The structure could not be read, so it may have changed")
    );
}

#[test]
fn what_stood_in_goes_when_the_first_read_fails() {
    let mut t = tab(ObjectKind::View);
    t.structure = Some(view_details().structure);
    read(&mut t, Err(DbError::new("timeout")));
    assert_eq!(t.pane.details, None);
    assert_eq!(t.pane.phase.error(), Some("timeout"));
}

#[test]
fn a_statement_that_could_not_be_read_says_why_it_cannot_be_copied() {
    let mut t = tab(ObjectKind::Table);
    read(
        &mut t,
        Ok(session::Details {
            create: Some(Err("permission denied".to_owned())),
            ..orders_details()
        }),
    );
    assert_eq!(t.create_sql(), None);
    assert_eq!(
        t.create_blocked().as_deref(),
        Some("It could not be read: permission denied")
    );
}

#[test]
fn a_demo_table_gives_its_create_statement() {
    let mut w = demo(ObjectKind::Table, "orders");
    w.active_structure_do(TableTab::show_structure);
    let sql = active(&w).create_sql().expect("the demo writes the statement");
    assert!(
        sql.starts_with("CREATE TABLE \"public\".\"orders\" (\n    \"id\" "),
        "{sql}"
    );
    assert!(
        sql.ends_with("CONSTRAINT \"orders_pkey\" PRIMARY KEY (id)\n);"),
        "{sql}"
    );
}

#[test]
fn the_commands_for_the_rows_are_off_while_the_structure_is_shown() {
    use crate::commands::{invoke, is_enabled};
    use crate::table_tab::commands::{COPY_SQL, COUNT, NEXT, OPEN_SQL, PREVIOUS, REFRESH as REFRESH_ROWS};

    let mut s = crate::state::AppState::new(None);
    crate::windows::open_workspace(&mut s, Source::demo());
    if let Some(w) = s.current_mut() {
        w.open_object(ObjectKind::Table, &ObjectRef::new(Some("public"), "orders"));
    }
    let tx = &mut rune::Tx::default();
    assert!(invoke(&mut s, NEXT, tx));
    let of_rows = [PREVIOUS, NEXT, REFRESH_ROWS, COUNT, COPY_SQL, OPEN_SQL];
    for id in of_rows {
        assert!(is_enabled(&s, id), "{id} acts on the rows");
    }
    assert!(!is_enabled(&s, REFRESH));
    assert!(invoke(&mut s, SHOW, tx));
    for id in of_rows {
        assert!(!is_enabled(&s, id), "{id} acts on rows out of sight");
    }
    assert!(is_enabled(&s, REFRESH));
    assert!(invoke(&mut s, SHOW_DATA, tx));
    assert!(is_enabled(&s, COUNT) && !is_enabled(&s, REFRESH));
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
        assert_eq!(t.create_sql().is_some(), given, "{kind:?}");
        assert_eq!(t.create_blocked().is_none(), given, "{kind:?}");
        t.show_data();
        assert_eq!(t.create_sql(), None, "{kind:?}");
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
fn a_cell_with_nothing_to_say_is_blank_and_a_long_text_stays_on_one_line() {
    assert_eq!(said(Section::Columns, 1, "default"), "");
    let mut structure = orders_details().structure;
    structure.checks[0].definition = format!("CHECK (true\n{})", "x".repeat(300));
    let shown = Section::Checks.cell(&structure, 0, "definition");
    assert!(shown.text.starts_with("CHECK (true↵x"), "{}", shown.text);
    assert!(shown.text.ends_with('…'), "{}", shown.text);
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
    let note = |structure: &TableStructure, kind| Section::Indexes.note(structure, kind).unwrap_or_default();
    assert!(note(&structure, ObjectKind::Table).contains("its build failed"));
    assert!(note(&structure, ObjectKind::PartitionedTable).contains("every partition"));
    structure.indexes.retain(|index| index.valid);
    assert_eq!(note(&structure, ObjectKind::Table), "");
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

#[test]
fn a_view_replaced_by_a_materialized_view_shows_and_pages_as_one() {
    let orders = ObjectRef::new(Some("public"), "orders");
    let mut t = TableTab::new(ObjectKind::View, orders, &quary_pg::PgDialect, 2);
    t.structure = Some(view_details().structure);
    assert!(!t.order_is_stable(), "a view gives its rows no place");
    let job = t.show_structure(HERE).expect("the first look reads the structure");
    let mut now = view_details();
    now.structure.kind = Some(ObjectKind::MaterializedView);
    t.detailed(job.job, Ok(now.clone()));
    assert_eq!(t.kind, ObjectKind::MaterializedView);
    assert_eq!(t.structure.as_ref(), Some(&now.structure));
    assert!(t.order_is_stable(), "a materialized view's rows have one");
    assert!(t.pane.phase.error().is_none());
}

#[test]
fn a_view_replaced_by_a_table_takes_edits_as_one() {
    let mut t = tab(ObjectKind::View);
    let view = view_details().structure;
    t.prepare_edits(&view);
    t.structure = Some(view);
    assert!(t.query.identity.is_none() && t.edits.staged().is_none());
    let job = t.show_structure(HERE).expect("the first look reads the structure");
    let mut now = orders_details();
    now.structure.kind = Some(ObjectKind::Table);
    t.detailed(job.job, Ok(now));
    assert!(t.query.identity.is_some() && t.edits.staged().is_some());
    assert!(!t.is_editable(), "the rows shown are of the view");
    t.show_data();
    assert!(t.is_due_again());
}

#[test]
fn a_table_replaced_by_a_view_takes_no_edits_any_more() {
    let mut t = tab(ObjectKind::Table);
    let orders = orders_details();
    t.prepare_edits(&orders.structure);
    t.structure = Some(orders.structure);
    assert!(t.edits.staged().is_some());
    let job = t.show_structure(HERE).expect("the first look reads the structure");
    let mut now = view_details();
    now.structure.kind = Some(ObjectKind::View);
    t.detailed(job.job, Ok(now));
    assert!(t.query.identity.is_none() && t.edits.staged().is_none());
    assert!(!t.is_editable());
}

#[test]
fn a_view_or_the_trigger_under_the_cursor_can_be_edited() {
    let mut t = tab(ObjectKind::Table);
    read(&mut t, Ok(orders_details()));
    assert_eq!((t.view_target(), t.trigger_target()), (None, None));
    let first = orders_details().structure.triggers[0].name.clone();
    t.pane.grid_mut(Section::Triggers).select(format!("trigger/{first}"));
    assert_eq!(
        t.trigger_target(),
        Some(DefinitionTarget::Trigger {
            table: ObjectRef::new(Some("public"), "orders"),
            name: first,
        })
    );
    t.show_data();
    assert_eq!(t.trigger_target(), None);
    let view = tab(ObjectKind::View).view_target().expect("a view has a definition");
    assert_eq!(view.label(), "public.orders");
}
