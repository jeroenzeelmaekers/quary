use quary_core::changes::{Change, script};
use quary_core::grid::Row;
use quary_core::object::{ObjectKind, ObjectRef};
use quary_core::selection::Selection;
use quary_pg::PgDialect;
use rune::{App, AppSpec, Env, Key, KeyEvent, Mods, Runtime, TextEdit};

use super::*;
use crate::session::RunUpdate;
use crate::session::fake::{Server, items};
use crate::source::Source;
use crate::state::AppState;
use crate::table_tab::edit::Walk;
use crate::table_tab::edit::tests::{TAB, answer, at, columns, described, edit, row, run_of, showing};
use crate::table_tab::structure::SHOW_DATA;
use crate::windows;
use crate::workspace::Question;

pub(super) fn apply_of(jobs: &[TabJob]) -> &ApplyJob {
    match jobs {
        [TabJob::Apply(apply)] => apply,
        _ => panic!("a commit and nothing else was asked for"),
    }
}

/// Two rows edited: the name of the first and the number of the second.
pub(super) fn edited() -> TableTab {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    edit(&mut t, at(1, 2), "7");
    t
}

/// [`edited`], sent to the server as the job returned.
fn sent() -> (TableTab, u64) {
    let mut t = edited();
    let job = apply_of(&t.start_commit(TAB).expect("there is something to commit")).job;
    (t, job)
}

pub(super) fn failed(error: ApplyError) -> Result<(), CommitError> {
    Err(CommitError::Failed(error))
}

fn unconfirmed() -> Result<(), CommitError> {
    failed(ApplyError::Unconfirmed(Box::new(DbError::new("connection closed"))))
}

pub(super) fn refused(index: usize, error: DbError) -> Result<(), CommitError> {
    failed(ApplyError::Refused {
        index,
        error: Box::new(error),
        updates_wait: false,
    })
}

#[test]
fn a_commit_sends_the_statements_the_preview_shows() {
    let mut t = edited();
    t.open_preview().expect("the edits can be written");
    let shown = t.preview_mut().expect("the preview is open").text.text.clone();
    let jobs = t.start_commit(TAB).expect("there is something to commit");
    let commit = &apply_of(&jobs).commit;
    assert_eq!(shown, script(&commit.statements));
    assert_eq!(commit.statements.len(), 2);
    assert!(shown.contains("'grace'") && shown.starts_with("BEGIN;"), "{shown}");
    assert!(t.is_committing() && !t.has_sheet());
    assert_eq!(t.commit_line().as_deref(), Some("Committing: 2 rows changed…"));
}

#[test]
fn a_long_preview_shows_the_first_statements_and_copies_all() {
    let key = |t: &TableTab| t.edits.staged().expect("it can be edited").staged_rows().remove(0);
    let RowRef::Read(key) = key(&edited()) else {
        panic!("the row is of the table")
    };
    let statement = Statement {
        sql: "x".repeat(32 * 1024),
        change: Change::Update(key),
        rows: Some(1),
    };
    let statements: Vec<Statement> = std::iter::repeat_n(statement, 5).collect();
    let preview = Preview::new(&statements);
    assert_eq!((preview.shown, preview.statements), (2, 5));
    assert!(preview.sql.len() > 2 * preview.text.text.len());
    assert!(!preview.text.text.contains("COMMIT"));
}

#[test]
fn an_open_editor_is_committed_with_the_rest_and_a_refused_text_holds_it_back() {
    let mut t = showing();
    t.edit_cell(at(0, 1), crate::table_tab::edit::Begin::Typed("grace".into()))
        .expect("the cell can be edited");
    assert_eq!(
        apply_of(&t.start_commit(TAB).expect("the text is staged"))
            .commit
            .statements
            .len(),
        1
    );
    let mut t = edited();
    t.edit_cell(at(0, 2), crate::table_tab::edit::Begin::Value)
        .expect("the cell can be edited");
    *t.editor_mut().expect("the editor is open") = TextEdit::new("");
    let why = t.start_commit(TAB).err().expect("a number cannot be empty");
    assert!(why.starts_with("A number cannot be empty"), "{why}");
    assert!(t.editing().is_some() && !t.is_committing());
    assert_eq!(t.commit_answer(), Some(&Err(format!("Not committed: {why}"))));
}

#[test]
fn nothing_is_edited_or_sent_again_while_a_commit_runs() {
    let (mut t, _) = sent();
    let running = "A commit is running";
    assert!(!t.is_editable() && !t.can_commit() && !t.can_discard());
    assert_eq!(t.start_commit(TAB).err().as_deref(), Some(running));
    let begin = crate::table_tab::edit::Begin::Value;
    assert_eq!(t.edit_cell(at(0, 1), begin), Err(running.to_owned()));
    let rows = t.edits.staged().expect("it can be edited").staged_rows();
    assert_eq!(t.revert_rows(&rows), Err(running.to_owned()));
    assert!(t.discard(TAB).is_empty());
    assert_eq!(t.edited_rows(), 2);
}

#[test]
fn a_commit_that_went_through_shows_its_values_and_reads_the_page_again() {
    let (mut t, job) = sent();
    t.ui.select(Selection::cell(at(1, 2)));
    let jobs = t.applied(TAB, job, Ok(()));
    assert_eq!((t.edited_rows(), t.commit_line()), (0, None));
    assert_eq!((t.grid.value(0, 1), t.grid.value(1, 2)), (Some("grace"), Some("7")));
    assert_eq!(t.commit_answer(), Some(&Ok(())));
    assert_eq!(t.take_news().as_deref(), Some("Committed: 2 rows changed"));
    assert!(
        !t.is_editable(),
        "the keys of the rows are not known until the page is there"
    );
    let mut second = row("2", None);
    second[2] = Some("7".into());
    let rows = vec![second, row("1", Some("grace"))];
    answer(&mut t, run_of(&jobs).0, columns(&[]), rows);
    assert!(t.is_editable());
    let active = t.ui.selection().map(|s| s.active());
    assert_eq!(active, Some(at(0, 2)), "the selection goes along with its row");
}

#[test]
fn the_selection_goes_along_with_a_row_the_commit_gave_another_place() {
    let placed = |place: [&str; 2], id: &str, name: Option<&str>| -> Row {
        let hidden = ["16384", place[0], place[1], "16384"].map(|value| Some(Box::from(value)));
        row(id, name).into_vec().into_iter().chain(hidden).collect()
    };
    let hidden = ["tableoid", "ctid", "xmin", "quary_filenode"];
    let (mut t, jobs) = described(ObjectKind::Table, &PgDialect, false);
    let rows = vec![
        placed(["(0,1)", "700"], "1", Some("ada")),
        placed(["(0,2)", "700"], "2", None),
    ];
    answer(&mut t, run_of(&jobs).0, columns(&hidden), rows);
    edit(&mut t, at(1, 1), "grace");
    t.ui.select(Selection::cell(at(1, 1)));
    let job = apply_of(&t.start_commit(TAB).expect("there is something to commit")).job;
    let jobs = t.applied(TAB, job, Ok(()));
    let rows = vec![
        placed(["(0,3)", "701"], "2", Some("grace")),
        placed(["(0,1)", "700"], "1", Some("ada")),
    ];
    answer(&mut t, run_of(&jobs).0, columns(&hidden), rows);
    assert_eq!(t.ui.selection().map(|s| s.active()), Some(at(0, 1)));
}

#[test]
fn a_refused_value_keeps_the_edits_and_names_its_row_and_cell() {
    let (mut t, job) = sent();
    let error = DbError {
        detail: Some("It is out of range.".into()),
        sqlstate: Some("22003".into()),
        ..DbError::new("value \"7\" is out of range")
    };
    assert!(t.applied(TAB, job, refused(1, error)).is_empty());
    assert_eq!(t.edited_rows(), 2);
    let line = t.commit_line().expect("the tab says why");
    assert_eq!(
        line,
        "Nothing was committed. id 2, \"total\": Value \"7\" is out of range"
    );
    let details = t.commits.flow.failure().map(|failure| failure.details.len());
    assert_eq!(details, Some(1));
    assert!(t.is_failed_cell(1, 2) && t.is_failed_row(1));
    assert!(!t.is_failed_cell(1, 1) && !t.is_failed_row(0));
    assert_eq!(t.failed_cell(), Some(at(1, 2)));
    assert!(t.can_commit());
    edit(&mut t, at(1, 2), "6");
    assert_eq!(t.commit_line(), None, "it was about the value before");
    assert!(!t.is_failed_row(1));
}

#[test]
fn an_unconfirmed_commit_is_never_sent_again_before_the_rows_were_compared() {
    let (mut t, job) = sent();
    assert!(t.applied(TAB, job, unconfirmed()).is_empty());
    assert!(t.is_commit_unconfirmed() && !t.is_editable() && t.holds_edits());
    assert_eq!(t.start_commit(TAB).err().as_deref(), Some(ROWS.locked));
    let answer = t.commit_answer().cloned();
    assert!(answer.is_some_and(|a| a.is_err_and(|why| why.starts_with("Commit not confirmed"))));
    let compare = |t: &mut TableTab| match t.compare(TAB).expect("the rows can be asked about").as_slice() {
        [TabJob::Compare(compare)] => (compare.job, compare.checks.queries.iter().map(|c| c.rows).sum::<u64>()),
        _ => panic!("the rows are compared"),
    };
    let (job, rows) = compare(&mut t);
    assert_eq!(rows, 2);
    assert!(t.compared(TAB, job, Err(DbError::new("refused"))).is_empty());
    assert!(
        t.commit_line()
            .is_some_and(|line| line.contains("could not be compared: refused."))
    );
    let (again, _) = compare(&mut t);
    assert!(
        t.compared(TAB, job, Ok(Standing::AsRead)).is_empty(),
        "that answer is late"
    );
    run_of(&t.compared(TAB, again, Ok(Standing::AsRead)));
    assert!(t.can_commit());
    assert!(t.start_commit(TAB).is_ok());
}

#[test]
fn new_rows_nobody_can_find_again_are_only_discarded() {
    let (mut t, job) = sent();
    t.applied(TAB, job, unconfirmed());
    let jobs = t.compare(TAB).expect("the rows can be asked about");
    let Some(TabJob::Compare(asked)) = jobs.first() else {
        panic!("the rows are compared")
    };
    t.compared(TAB, asked.job, Ok(Standing::Unknown));
    assert!(!t.can_commit() && t.can_discard());
    assert_eq!(t.start_commit(TAB).err().as_deref(), Some(ROWS.locked_unknown));
    run_of(&t.discard(TAB));
    assert_eq!((t.edited_rows(), t.commit_line()), (0, None));
}

#[test]
fn a_table_that_was_altered_is_read_again_once_the_edits_are_gone() {
    let (mut t, job) = sent();
    let changes = vec!["column \"note\" is new".to_owned()];
    t.applied(TAB, job, Err(CommitError::Altered(changes)));
    let line = t.commit_line().expect("the tab says why");
    assert!(line.contains("column \"note\" is new"), "{line}");
    assert!(line.ends_with("Discard the edits to read the table again."), "{line}");
    assert_eq!(t.edited_rows(), 2);
    assert!(matches!(t.discard(TAB).as_slice(), [TabJob::Structure(_)]));
    assert!(!t.is_editable());
}

#[test]
fn a_table_that_was_altered_is_read_again_once_every_edit_is_taken_back() {
    let altered = || {
        let (mut t, job) = sent();
        let changes = vec!["column \"note\" is new".to_owned()];
        t.applied(TAB, job, Err(CommitError::Altered(changes)));
        t.take_news();
        t
    };
    let mut t = altered();
    t.walk(Walk::Undo);
    assert!(!t.is_due_again(), "an edit is left");
    t.walk(Walk::Undo);
    assert!(t.is_due_again());
    assert!(matches!(t.read_outdated(TAB).as_slice(), [TabJob::Structure(_)]));
    let news = t.take_news().expect("it is said aloud");
    assert!(news.starts_with("Undone: ") && news.ends_with("read again."), "{news}");
    assert!(!t.is_due_again() && !t.is_editable());

    let mut t = altered();
    t.walk(Walk::Undo);
    assert!(matches!(t.discard(TAB).as_slice(), [TabJob::Structure(_)]));

    let mut t = altered();
    let rows = t.edits.staged().expect("two rows are staged").staged_rows();
    t.revert_rows(&rows).expect("nothing holds the edits");
    assert!(t.is_due_again());
}

/// The next page misses a column, so Retry reads the structure first: the job that does.
fn misses_a_column(t: &mut TableTab) -> u64 {
    let missing = DbError {
        sqlstate: Some("42703".to_owned()),
        ..DbError::new("column \"name\" does not exist")
    };
    let page = run_of(&t.refresh(TAB)).0;
    t.apply(TAB, page, RunUpdate::Ended(Err(missing)));
    match t.retry(TAB).as_slice() {
        [TabJob::Structure(read)] => read.job,
        _ => panic!("the structure is read first"),
    }
}

/// Reads the table again after its column `name` went.
fn read_without_names(t: &mut TableTab) {
    let read = misses_a_column(t);
    let mut now = t.structure.clone().expect("the table is read");
    now.columns.retain(|column| column.name != "name");
    let page = run_of(&t.described(TAB, read, Ok(now.clone()))).0;
    let (mut kept, mut first) = (columns(&[]), row("1", None).into_vec());
    kept.remove(1);
    first.remove(1);
    answer(t, page, kept, vec![first.into_boxed_slice()]);
    assert_eq!(t.structure.as_ref(), Some(&now));
}

/// Reads the structure again after `total` became the key: the job for the page.
fn read_with_another_key(t: &mut TableTab) -> u64 {
    let read = misses_a_column(t);
    let mut now = t.structure.clone().expect("the table is read");
    now.columns[2].nullable = false;
    now.primary_key.as_mut().expect("it has a key").columns = vec!["total".to_owned()];
    run_of(&t.described(TAB, read, Ok(now))).0
}

/// The rows `1` and `2`, whose totals are `first` and `second`.
fn with_totals(first: &str, second: &str) -> Vec<Row> {
    let (mut one, mut two) = (row("1", Some("ada")), row("2", None));
    one[2] = Some(first.into());
    two[2] = Some(second.into());
    vec![one, two]
}

#[test]
fn a_commit_checked_against_an_older_structure_reads_the_table_again() {
    let mut t = edited();
    let before = t.structure.clone().expect("the table is read");
    read_without_names(&mut t);
    let job = apply_of(&t.start_commit(TAB).expect("there is something to commit")).job;
    let jobs = t.applied(TAB, job, Ok(()));
    let [TabJob::Structure(read)] = jobs.as_slice() else {
        panic!("the structure is read again, and nothing else")
    };
    let news = t.take_news().expect("it is said aloud");
    assert!(
        news.starts_with("Committed: 2 rows changed. ") && news.ends_with("read again."),
        "{news}"
    );
    assert!(!t.is_editable() && !t.is_due_again());
    let page = run_of(&t.described(TAB, read.job, Ok(before.clone()))).0;
    answer(&mut t, page, columns(&[]), vec![row("1", Some("grace"))]);
    edit(&mut t, at(0, 1), "ada");
    let jobs = t.start_commit(TAB).expect("there is something to commit");
    assert_eq!(apply_of(&jobs).commit.structure, before);
}

#[test]
fn rows_read_before_the_key_became_another_column_take_no_edits() {
    let mut t = showing();
    let page = read_with_another_key(&mut t);
    let not_loaded = Some("The rows are not loaded");
    let begin = crate::table_tab::edit::Begin::Typed("grace".into());
    assert_eq!(t.edit_cell(at(0, 1), begin).err().as_deref(), not_loaded);
    t.ui.select(Selection::row(0));
    assert_eq!(t.delete_rows().err().as_deref(), not_loaded);
    assert_eq!(t.edited_rows(), 0);
    answer(&mut t, page, columns(&[]), with_totals("7", "8"));
    edit(&mut t, at(0, 1), "grace");
    let rows = t.edits.staged().expect("it can be edited").staged_rows();
    assert_eq!(rows.iter().map(|row| t.name_of(row)).collect::<Vec<_>>(), ["total 7"]);
}

#[test]
fn an_edit_staged_before_the_key_became_another_column_stays_with_its_row() {
    let mut t = showing();
    edit(&mut t, at(0, 1), "grace");
    let page = read_with_another_key(&mut t);
    assert!(
        t.changed(0, 1).is_some(),
        "the rows shown keep the key they were read with"
    );
    answer(&mut t, page, columns(&[]), with_totals("2", "1"));
    assert!(t.changed(0, 1).is_some() && t.changed(1, 1).is_none());
    edit(&mut t, at(1, 1), "alan");
    let rows = t.edits.staged().expect("it can be edited").staged_rows();
    assert_eq!(
        rows.iter().map(|row| t.name_of(row)).collect::<Vec<_>>(),
        ["id 1", "id 2"]
    );
}

#[test]
fn edits_from_before_a_column_went_are_checked_against_the_table_they_were_staged_on() {
    let mut t = edited();
    let before = t.structure.clone().expect("the table is read");
    read_without_names(&mut t);
    assert_eq!(t.edited_rows(), 2);
    let jobs = t.start_commit(TAB).expect("there is something to commit");
    let apply = apply_of(&jobs);
    assert_eq!(
        apply.commit.structure, before,
        "so that the commit finds the difference"
    );
    let gone = vec!["column \"name\" is gone".to_owned()];
    t.applied(TAB, apply.job, Err(CommitError::Altered(gone)));
    assert!(matches!(t.discard(TAB).as_slice(), [TabJob::Structure(_)]));
}

#[test]
fn a_structure_shown_before_the_table_was_altered_is_read_again_when_shown() {
    let (mut t, job) = sent();
    assert!(t.show_structure(TAB).is_some(), "the first look reads it");
    t.show_data();
    assert!(t.show_structure(TAB).is_none(), "it is on its way");
    t.show_data();
    let changes = vec!["column \"note\" is new".to_owned()];
    t.applied(TAB, job, Err(CommitError::Altered(changes)));
    assert!(t.show_structure(TAB).is_some(), "to see what changed");
    let rows = t.edits.staged().expect("two rows are staged").staged_rows();
    t.revert_rows(&rows).expect("nothing holds the edits");
    assert!(!t.is_due_again(), "the rows are not in front");
    t.show_data();
    assert!(t.is_due_again());
    t.read_outdated(TAB);
    assert!(t.show_structure(TAB).is_some());
}

#[test]
fn a_session_let_go_of_during_a_commit_leaves_the_outcome_unknown() {
    let (mut t, job) = sent();
    t.let_commit_go();
    assert!(t.is_commit_unconfirmed());
    assert!(t.applied(TAB, job, Ok(())).is_empty(), "nobody waits for it");
    assert_eq!(t.edited_rows(), 2);
}

#[test]
fn stopping_asks_the_server_and_keeps_the_edits() {
    let mut t = edited();
    let jobs = t.start_commit(TAB).expect("there is something to commit");
    let apply = apply_of(&jobs);
    t.stop_commit();
    assert!(apply.stop.is_requested() && t.is_stopping_commit());
    let job = apply.job;
    t.applied(TAB, job, failed(ApplyError::Cancelled));
    assert_eq!((t.edited_rows(), t.can_commit()), (2, true));
}

#[test]
fn edits_on_rows_the_page_no_longer_has_are_listed_first_and_can_be_reverted() {
    let mut t = edited();
    let jobs = t.refresh(TAB);
    answer(&mut t, run_of(&jobs).0, columns(&[]), vec![row("1", Some("ada"))]);
    let listed = t.listed_rows();
    let told: Vec<(&str, Option<&str>, &[String])> = listed
        .iter()
        .map(|r| (r.name.as_str(), r.place, r.what.as_slice()))
        .collect();
    assert_eq!(
        told,
        [
            ("id 2", Some("Not on this page"), &["total: 5 → 7".to_owned()][..]),
            ("id 1", None, &["name: ada → grace".to_owned()][..]),
        ]
    );
    t.ask_discard();
    assert_eq!(t.revert_listed(listed[0].id).as_deref(), Some("Reverted id 2"));
    assert_eq!((t.edited_rows(), t.has_sheet()), (1, true));
    assert_eq!(t.revert_listed(listed[0].id), None, "it is no longer listed");
    assert_eq!(t.revert_listed(listed[1].id).as_deref(), Some("Reverted id 1"));
    assert_eq!((t.edited_rows(), t.has_sheet()), (0, false));
    assert_eq!(t.changed(0, 1), None);
}

#[test]
fn a_page_that_fails_after_a_commit_keeps_the_table_read_only() {
    let (mut t, job) = sent();
    let jobs = t.applied(TAB, job, Ok(()));
    let ended = RunUpdate::Ended(Err(DbError::new("connection closed")));
    t.apply(TAB, run_of(&jobs).0, ended);
    assert!(t.error().is_some() && !t.is_editable());
}

/// A window of `size` that shows `s` and hears the app's shortcuts.
pub fn window(s: AppState, size: (f32, f32)) -> Runtime<AppState> {
    let mut spec = AppSpec::new("Quary", size, || AppState::new(None), crate::view::view);
    spec.on_key = Some(crate::commands::on_key);
    let mut rt = App::new(spec).headless_runtime(size, Env::new(false, 2.0));
    rt.state = s;
    settle(&mut rt);
    rt
}

/// A window of `size` on the table `order_lines` of the demo, as `prepare` leaves it.
fn drawn(size: (f32, f32), prepare: impl FnOnce(&mut AppState)) -> Runtime<AppState> {
    let mut s = AppState::new(None);
    let id = s.open(Source::demo());
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    let w = s.workspace_mut(id).expect("the workspace was just opened");
    w.connect();
    let lines = w.tables.iter().find(|t| t.object.name == "order_lines").cloned();
    let lines = lines.expect("the demo has order lines");
    w.open_object_in_new_tab(lines.kind, &lines.object);
    prepare(&mut s);
    window(s, size)
}

fn demo() -> Runtime<AppState> {
    drawn((1200.0, 800.0), |s| {
        let table = s.current_mut().and_then(|w| w.active_table_mut());
        edit(table.expect("a table is shown"), at(2, 3), "Standing desk");
    })
}

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

fn press(rt: &mut Runtime<AppState>, key: Key, shift: bool) {
    let mods = Mods {
        cmd: true,
        shift,
        ..Mods::NONE
    };
    rt.key(KeyEvent { key, mods });
    settle(rt);
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    let elements = rt.elements();
    let found = elements.iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
    let [x, y, width, height] = found.unwrap_or_else(|| panic!("{key} is not drawn")).rect;
    let (x, y) = (x + width / 2.0, y + height / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn is_drawn(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn table(rt: &Runtime<AppState>) -> &TableTab {
    let table = rt.state.current().and_then(|w| w.active_table());
    table.expect("a table is shown")
}

#[test]
fn the_keys_open_the_sheets_and_commit() {
    let mut rt = demo();
    press(&mut rt, Key::Command('p'), true);
    assert!(is_drawn(&rt, "preview/sql"));
    click(&mut rt, "preview/cancel");
    assert!(!is_drawn(&rt, "preview/sql"));
    press(&mut rt, Key::Backspace, true);
    assert!(is_drawn(&rt, "discard/row-1"));
    click(&mut rt, "discard/cancel");
    assert_eq!(table(&rt).edited_rows(), 1);
    press(&mut rt, Key::Command('s'), false);
    assert!(is_drawn(&rt, "commit-strip") && is_drawn(&rt, "refused-row"));
    let line = table(&rt).commit_line();
    assert!(line.is_some_and(|line| line.ends_with("The demo's data cannot be changed")));
    press(&mut rt, Key::Backspace, true);
    click(&mut rt, "discard/all");
    assert_eq!(table(&rt).edited_rows(), 0);
    assert!(!is_drawn(&rt, "commit-strip"));
}

#[test]
fn closing_the_tab_asks_and_a_commit_that_fails_keeps_it_open() {
    let mut rt = demo();
    press(&mut rt, Key::Command('w'), false);
    let question = |rt: &Runtime<AppState>| rt.state.current().and_then(|w| w.question());
    assert!(matches!(question(&rt), Some(Question::Tab(_))));
    click(&mut rt, "confirm/commit");
    assert!(question(&rt).is_some(), "it says what was not committed");
    assert_eq!(table(&rt).edited_rows(), 1);
    rt.update(|s, _| {
        let _ = s.current_mut().and_then(|w| w.cancel_close());
    });
    press(&mut rt, Key::Command('w'), false);
    click(&mut rt, "confirm/close");
    let tables = rt
        .state
        .current()
        .map(|w| w.tabs.iter().filter(|t| t.as_table().is_some()).count());
    assert_eq!(tables, Some(0));
}

#[test]
fn return_never_discards_and_escape_closes_both_sheets() {
    let plain = |key| KeyEvent { key, mods: Mods::NONE };
    let mut rt = demo();
    press(&mut rt, Key::Backspace, true);
    rt.key(plain(Key::Enter));
    settle(&mut rt);
    assert!(!is_drawn(&rt, "discard/all") && table(&rt).edited_rows() == 1);
    for (open, sheet) in [(Key::Backspace, "discard/all"), (Key::Command('p'), "preview/commit")] {
        press(&mut rt, open, true);
        assert!(is_drawn(&rt, sheet));
        rt.key(plain(Key::Escape));
        settle(&mut rt);
        assert!(!is_drawn(&rt, sheet) && table(&rt).edited_rows() == 1, "{sheet}");
    }
    assert_eq!(table(&rt).commit_line(), None, "nothing was sent");
}

#[test]
fn a_second_click_on_revert_does_not_take_back_the_next_row() {
    let mut rt = drawn((1200.0, 800.0), scenes::discard);
    let before = table(&rt).edited_rows();
    click(&mut rt, "discard/revert-1");
    assert_eq!(table(&rt).edited_rows(), before - 1);
    assert!(!is_drawn(&rt, "discard/revert-1") && is_drawn(&rt, "discard/revert-2"));
    let focused = KeyEvent {
        key: Key::Enter,
        mods: Mods::NONE,
    };
    rt.key(focused);
    settle(&mut rt);
    assert!(!is_drawn(&rt, "discard/all"));
    assert_eq!(table(&rt).edited_rows(), before - 1);
}

type SceneKeys<'a> = (fn(&mut AppState), &'a [&'a str]);

#[test]
fn what_can_be_done_stays_in_sight_in_the_smallest_window() {
    let cases: [SceneKeys; 5] = [
        (scenes::preview, &["preview/copy", "preview/cancel", "preview/commit"]),
        (scenes::discard, &["discard/cancel", "discard/all"]),
        (scenes::refused, &["table.show_refused", "table.discard"]),
        (scenes::unknown, &["table.compare", "table.discard"]),
        (
            scenes::conflict,
            &[
                "table.keep_mine",
                "table.use_theirs",
                "table.show_refused",
                "table.discard",
            ],
        ),
    ];
    for (scene, keys) in cases {
        let rt = drawn(windows::MIN_SIZE, scene);
        let elements = rt.elements();
        for key in keys {
            let found = elements.iter().find(|e| !e.exiting && e.key.as_deref() == Some(*key));
            let element = found.unwrap_or_else(|| panic!("{key} is not drawn"));
            let cut = element
                .rect
                .iter()
                .zip(element.visible)
                .any(|(a, b)| (a - b).abs() > 0.5);
            assert!(!cut, "{key} is cut: {:?} of {:?}", element.visible, element.rect);
        }
    }
}

fn show_structure(rt: &mut Runtime<AppState>) {
    rt.update(|s, _| {
        if let Some(w) = s.current_mut() {
            w.active_structure_do(TableTab::show_structure);
        }
    });
    settle(rt);
}

#[test]
fn the_strip_over_the_structure_leads_back_to_the_rows() {
    let mut rt = demo();
    rt.update(|s, _| {
        let Some(w) = s.current_mut() else { return };
        w.active_table_do(|table, tab| {
            let jobs = table.start_commit(tab).expect("a row is edited");
            table.applied(tab, apply_of(&jobs).job, unconfirmed())
        });
    });
    settle(&mut rt);
    let on_rows = ["table.compare", "table.discard"];
    assert!(on_rows.iter().all(|key| is_drawn(&rt, key)) && !is_drawn(&rt, SHOW_DATA));
    show_structure(&mut rt);
    assert!(is_drawn(&rt, "commit-line") && !on_rows.iter().any(|key| is_drawn(&rt, key)));
    click(&mut rt, SHOW_DATA);
    assert!(!table(&rt).shows_structure() && on_rows.iter().all(|key| is_drawn(&rt, key)));
}

#[test]
fn the_toolbar_offers_to_commit_only_over_the_rows() {
    let mut rt = demo();
    assert!(is_drawn(&rt, "commit"));
    show_structure(&mut rt);
    assert!(!is_drawn(&rt, "commit"));
}

#[test]
fn a_commit_from_the_closing_question_closes_the_tab_once_it_is_saved() {
    let server = std::sync::Arc::new(Server::default());
    server.state().structure = Some(items());
    let mut s = AppState::new(None);
    let id = s.open(server.source());
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    let w = s.workspace_mut(id).expect("the workspace was just opened");
    w.connect();
    w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("public"), "items"));
    edit(w.active_table_mut().expect("a table is shown"), at(0, 1), "grace");
    let mut rt = window(s, (1200.0, 800.0));
    press(&mut rt, Key::Command('w'), false);
    click(&mut rt, "confirm/commit");
    assert_eq!(server.state().saved.len(), 1);
    let w = rt.state.workspace(id).expect("the test keeps the workspace");
    assert!(w.tabs.iter().all(|tab| tab.as_table().is_none()));
}

#[test]
fn the_production_tag_stays_whole_beside_the_commit_button() {
    let toolbar = |size| {
        let rt = drawn(size, |s| {
            let w = s.current_mut().expect("the demo is open");
            crate::workspace::scenes::long_name(w);
            w.sidebar.pane.set_width(320.0);
            edit(
                w.active_table_mut().expect("a table is shown"),
                at(2, 3),
                "Standing desk",
            );
        });
        let elements = rt.elements();
        ["connection/environment", "commit"].map(|key| {
            let found = elements.iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
            let element = found.unwrap_or_else(|| panic!("{key} is not drawn"));
            let cut = element
                .rect
                .iter()
                .zip(element.visible)
                .any(|(a, b)| (a - b).abs() > 0.5);
            assert!(!cut, "{key} is cut: {:?} of {:?}", element.visible, element.rect);
            element.rect[2]
        })
    };
    let [whole, with_title] = toolbar((1200.0, 800.0));
    for (width, is_icon) in [(windows::MIN_SIZE.0, true), (1_060.0, false)] {
        let [tag, commit] = toolbar((width, windows::MIN_SIZE.1));
        assert!(
            (tag - whole).abs() < 0.5,
            "at {width} the tag is {tag} wide, not {whole}"
        );
        assert_eq!(
            commit < with_title - 0.5,
            is_icon,
            "at {width}: {commit} of {with_title}"
        );
    }
}
