use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use quary_core::capabilities::Capabilities;
use quary_core::dialect::{AnsiDialect, Dialect};
use quary_core::driver::{
    Cancel, ConnectionTarget, Driver, DriverKind, Event, Finish, RunOptions, ServerInfo, Session,
};
use quary_core::object::{DbObject, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject};
use quary_core::session::Stop;
use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime, Tx};

use super::view::{Tone, words};
use super::*;
use crate::commands as registry;
use crate::demo::DemoDriver;
use crate::session::{Report, Sessions, TabJob};
use crate::source::Source;
use crate::state::AppState;
use crate::windows;
use crate::workspace::{Tab, Workspace, WorkspaceId};

const VIEW: &str = "CREATE OR REPLACE VIEW public.v AS SELECT 1;";
const EDITED: &str = "CREATE OR REPLACE VIEW public.v AS SELECT 2;";
const THEIRS: &str = "CREATE OR REPLACE VIEW public.v AS SELECT 3;";

/// A server that holds one view, and takes every statement in the order it was sent.
#[derive(Default)]
struct Server {
    held: Mutex<Option<String>>,
    sent: Mutex<Vec<String>>,
    schema_reads: Mutex<usize>,
    /// It gives no definition.
    denies: AtomicBool,
    /// It cannot replace the view.
    refuses: AtomicBool,
    /// What it held when the open transaction began.
    before: Mutex<Option<String>>,
    /// The next read of the definition finds the connection closed.
    drops_connection: AtomicBool,
    /// Its transactions read what was there when they began.
    keeps_snapshots: AtomicBool,
    /// The next `RELEASE` fails, and the transaction with it.
    fails_release: AtomicBool,
    /// The connection closes under the next `COMMIT`.
    drops_commit: AtomicBool,
    /// It takes no new connection the next time it is asked for one.
    refuses_connection: AtomicBool,
    /// What it says of a definition is as long as it gets.
    is_wordy: AtomicBool,
    /// Asked to stop by the next read of the definition.
    stops: Mutex<Option<Arc<Stop>>>,
}

impl Server {
    fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
        value.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn holds(&self, sql: Option<&str>) {
        *Server::lock(&self.held) = sql.map(str::to_owned);
    }

    fn held(&self) -> Option<String> {
        Server::lock(&self.held).clone()
    }

    fn sent(&self) -> Vec<String> {
        Server::lock(&self.sent).clone()
    }

    fn schema_reads(&self) -> usize {
        *Server::lock(&self.schema_reads)
    }
}

struct Fake(Arc<Server>);

struct FakeSession {
    server: Arc<Server>,
    transaction: Transaction,
    closed: bool,
}

impl Driver for Fake {
    fn kind(&self) -> DriverKind {
        DriverKind::Demo
    }

    fn dialect(&self) -> &'static dyn Dialect {
        &AnsiDialect
    }

    fn capabilities(&self) -> Capabilities {
        DemoDriver.capabilities()
    }

    fn connect(&self, _target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        if self.0.refuses_connection.swap(false, Ordering::Relaxed) {
            return Err(DbError::new("connection refused"));
        }
        Ok(Box::new(FakeSession {
            server: self.0.clone(),
            transaction: Transaction::Idle,
            closed: false,
        }))
    }

    fn refuses_replace(&self, err: &DbError) -> bool {
        err.message == "cannot drop columns from view"
    }
}

impl Session for FakeSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo::default())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        *Server::lock(&self.server.schema_reads) += 1;
        Ok(["audit", "public"]
            .map(|name| SchemaInfo {
                name: name.to_owned(),
                owner: None,
                comment: None,
                search_order: None,
            })
            .to_vec())
    }

    fn schema_objects(&mut self, _schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        Ok(Vec::new())
    }

    fn editable_definition(&mut self, _target: &DefinitionTarget) -> Result<Option<EditableDefinition>, DbError> {
        if self.server.drops_connection.swap(false, Ordering::Relaxed) {
            self.closed = true;
            return Err(DbError::new("connection closed"));
        }
        if let Some(stop) = Server::lock(&self.server.stops).take() {
            stop.request();
        }
        if self.server.denies.load(Ordering::Relaxed) {
            return Err(DbError::new("canceling statement due to lock timeout"));
        }
        Ok(self.server.held().map(|sql| EditableDefinition {
            sql,
            about: "Saving replaces the view.".repeat(if self.server.is_wordy.load(Ordering::Relaxed) {
                120
            } else {
                1
            }),
            recreate: "Creating it again would lose its rights.".to_owned(),
            notes: vec!["It belongs to someone else.".to_owned()],
            as_of_transaction: self.transaction != Transaction::Idle
                && self.server.keeps_snapshots.load(Ordering::Relaxed),
        }))
    }

    fn named(&mut self, object: &ObjectRef, _kind: ObjectKind) -> Result<Vec<SchemaObject>, DbError> {
        let is_there = object.name == "v" && self.server.held().is_some();
        Ok(is_there.then(listed).into_iter().collect())
    }

    fn run(&mut self, sql: &str, _options: &RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError> {
        Server::lock(&self.server.sent).push(sql.to_owned());
        match sql.trim_end_matches(';') {
            "BEGIN" => {
                self.transaction = Transaction::Open;
                *Server::lock(&self.server.before) = self.server.held();
            }
            "COMMIT" if self.server.drops_commit.swap(false, Ordering::Relaxed) => {
                self.closed = true;
                return Err(DbError::new("connection closed"));
            }
            "COMMIT" => self.transaction = Transaction::Idle,
            "RELEASE SAVEPOINT quary_save" if self.server.fails_release.swap(false, Ordering::Relaxed) => {
                self.transaction = Transaction::Failed;
                sink(Event::Transaction(self.transaction));
                return Err(DbError::new("canceling statement due to statement timeout"));
            }
            "ROLLBACK" | "ROLLBACK AND CHAIN" => {
                self.transaction = if sql.contains("CHAIN") {
                    Transaction::Open
                } else {
                    Transaction::Idle
                };
                self.server.holds(Server::lock(&self.server.before).as_deref());
            }
            "ROLLBACK TO SAVEPOINT quary_save" | "ROLLBACK TO s" => {
                self.transaction = Transaction::Open;
                self.server.holds(Server::lock(&self.server.before).as_deref());
            }
            "FAIL" => return Err(DbError::new("must be owner of table o")),
            sql if sql.starts_with("CREATE VIEW v ") => {
                let body = sql.trim_start_matches("CREATE VIEW v ");
                self.server
                    .holds(Some(&format!("CREATE OR REPLACE VIEW public.v {body};")));
            }
            sql if sql.starts_with("CREATE OR REPLACE VIEW public.v") => {
                if self.server.refuses.load(Ordering::Relaxed) {
                    return Err(DbError::new("cannot drop columns from view"));
                }
                self.server.holds(Some(&format!("{sql};")));
            }
            _ => {}
        }
        sink(Event::Transaction(self.transaction));
        sink(Event::Finished(Finish::Changed(0, Duration::ZERO)));
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(Ignored)
    }

    fn transaction_state(&self) -> Transaction {
        self.transaction
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

struct Ignored;

impl Cancel for Ignored {
    fn cancel(&self) {}
}

fn listed() -> SchemaObject {
    SchemaObject {
        object: ObjectRef::new(Some("public"), "v"),
        kind: ObjectKind::View,
        estimated_rows: None,
        comment: None,
        arguments: None,
        returns: None,
    }
}

fn view() -> DefinitionTarget {
    DefinitionTarget::Object(listed())
}

/// A server that holds [`VIEW`].
fn fake() -> (Source, Arc<Server>) {
    let server = Arc::new(Server::default());
    server.holds(Some(VIEW));
    let source = Source::direct(Arc::new(Fake(server.clone())), ConnectionTarget::default(), "Fake");
    (source, server)
}

/// A window on a server that holds [`VIEW`].
fn connected() -> (Workspace, Arc<Server>) {
    let (source, server) = fake();
    let mut w = Workspace::new(WorkspaceId(0), source, None);
    w.connect();
    (w, server)
}

/// [`connected`], with the view's definition open.
fn opened() -> (Workspace, Arc<Server>) {
    let (mut w, server) = connected();
    w.open_definition(view());
    (w, server)
}

fn active(w: &Workspace) -> &QueryTab {
    w.active_query().expect("a query tab is active")
}

fn write(w: &mut Workspace, sql: &str) {
    w.active_query_mut().expect("a query tab is active").sql = TextEdit::new(sql);
}

fn save(w: &mut Workspace, sql: &str) {
    write(w, sql);
    w.run_active(RunScope::All);
}

fn concerns(w: &Workspace) -> Vec<Concern> {
    active(w).held().map(|held| held.concerns.clone()).unwrap_or_default()
}

fn said(w: &Workspace) -> view::Words {
    let q = active(w);
    words(q, q.definition.as_deref().expect("the tab holds a definition"))
}

#[test]
fn a_definition_opens_in_a_query_tab_and_is_shown_again_rather_than_opened_twice() {
    let (mut w, server) = opened();
    assert_eq!(w.tabs.len(), 1, "it takes the place of the empty tab");
    assert_eq!(w.active().map(|t| t.title.as_str()), Some("v"));
    assert_eq!(active(&w).sql.text, VIEW);
    assert!(!active(&w).is_dirty() && server.sent().is_empty());
    let first = w.active_tab;
    write(&mut w, EDITED);
    w.open_query_tab();
    w.open_definition(view());
    assert_eq!((w.active_tab, w.tabs.len()), (first, 2));
    assert_eq!(active(&w).sql.text, EDITED, "what was edited is still there");
}

#[test]
fn saving_replaces_the_definition_and_reads_the_catalog_again() {
    let (mut w, server) = opened();
    let reads = server.schema_reads();
    write(&mut w, EDITED);
    assert!(
        active(&w).is_dirty() && server.sent().is_empty(),
        "an edit changes nothing"
    );
    w.run_active(RunScope::All);
    assert_eq!(server.held().as_deref(), Some(EDITED));
    assert!(!active(&w).is_dirty());
    assert_eq!(server.schema_reads(), reads + 1);
    save(&mut w, VIEW);
    assert_eq!(server.held().as_deref(), Some(VIEW), "its own change is no surprise");
}

#[test]
fn a_definition_changed_by_someone_else_is_not_overwritten_unasked() {
    let (mut w, server) = opened();
    server.holds(Some(THEIRS));
    let reads = server.schema_reads();
    save(&mut w, EDITED);
    assert_eq!(concerns(&w), [Concern::Changed]);
    assert_eq!(server.held().as_deref(), Some(THEIRS));
    assert!(server.sent().is_empty() && active(&w).is_dirty() && !active(&w).is_running());
    assert_eq!(server.schema_reads(), reads);
    assert_eq!(said(&w).tone, Tone::Warning);
    save(&mut w, EDITED);
    assert_eq!(concerns(&w), [Concern::Changed], "saving again is not saying yes");
    w.run_anyway();
    assert_eq!(server.held().as_deref(), Some(EDITED));
    assert!(concerns(&w).is_empty() && !active(&w).is_dirty());
}

#[test]
fn a_change_after_the_warning_holds_the_run_back_again() {
    let (mut w, server) = opened();
    server.holds(Some(THEIRS));
    save(&mut w, EDITED);
    server.holds(Some("CREATE OR REPLACE VIEW public.v AS SELECT 4;"));
    w.run_anyway();
    assert_eq!(concerns(&w), [Concern::Changed]);
    assert!(server.sent().is_empty());
    w.run_anyway();
    assert_eq!(server.held().as_deref(), Some(EDITED));
}

#[test]
fn a_warning_goes_with_the_text_it_was_about() {
    let (mut w, server) = opened();
    server.holds(Some(THEIRS));
    save(&mut w, EDITED);
    write(&mut w, "CREATE OR REPLACE VIEW public.v AS SELECT 5;");
    assert!(concerns(&w).is_empty());
    w.run_anyway();
    assert!(server.sent().is_empty(), "nobody read a warning about this text");
}

#[test]
fn the_server_s_version_opens_beside_the_edited_one() {
    let (mut w, server) = opened();
    server.holds(Some(THEIRS));
    save(&mut w, EDITED);
    let edited = w.active_tab;
    w.open_server_definition();
    assert_eq!(active(&w).sql.text, THEIRS);
    assert_ne!(w.active_tab, edited);
    assert_eq!(w.active().map(|t| t.title.as_str()), Some("v (server)"));
    assert_eq!(said(&w).title, "public.v (server)");
    let shown = w.active_tab;
    w.active_tab = edited;
    server.holds(Some("CREATE OR REPLACE VIEW public.v AS SELECT 4;"));
    w.open_server_definition();
    assert_eq!((w.active_tab, w.tabs.len()), (shown, 2), "the same tab shows it again");
    assert!(active(&w).sql.text.ends_with("SELECT 4;"));
    w.open_definition(view());
    assert_eq!(w.active_tab, edited, "the edited one is what the sidebar opens");
    let kept = edited.and_then(|id| w.tab(id)).and_then(Tab::as_query);
    assert_eq!(kept.map(|q| q.sql.text.as_str()), Some(EDITED));
}

#[test]
fn a_dropped_view_is_not_created_again_unasked() {
    let (mut w, server) = opened();
    server.holds(None);
    save(&mut w, EDITED);
    assert_eq!(concerns(&w), [Concern::Gone]);
    assert!(server.sent().is_empty());
    w.run_anyway();
    assert_eq!(server.held().as_deref(), Some(EDITED));
}

#[test]
fn another_object_or_a_drop_is_asked_about_first() {
    let (mut w, server) = opened();
    save(&mut w, "CREATE OR REPLACE VIEW v AS SELECT 2");
    assert_eq!(
        concerns(&w),
        [Concern::Another],
        "without its schema it can land anywhere"
    );
    save(&mut w, "DROP VIEW public.v; CREATE VIEW public.v AS SELECT 'a'");
    assert_eq!(concerns(&w), [Concern::Drops]);
    assert!(
        said(&w).details[0].contains("would lose its rights"),
        "{:?}",
        said(&w).details
    );
    assert!(server.sent().is_empty());
    w.run_anyway();
    assert_eq!(server.sent().len(), 2);
}

#[test]
fn a_definition_that_cannot_be_checked_is_not_overwritten_unasked() {
    let (mut w, server) = opened();
    server.denies.store(true, Ordering::Relaxed);
    save(&mut w, EDITED);
    assert_eq!(
        concerns(&w),
        [Concern::Unchecked("canceling statement due to lock timeout".to_owned())]
    );
    assert!(server.sent().is_empty());
    w.run_anyway();
    assert_eq!(server.held().as_deref(), Some(EDITED));
}

#[test]
fn a_query_in_the_same_tab_runs_unchecked() {
    let (mut w, server) = opened();
    server.holds(Some(THEIRS));
    save(&mut w, "SELECT 1");
    assert_eq!(server.sent(), ["SELECT 1"]);
    assert!(concerns(&w).is_empty());
    assert!(active(&w).is_dirty(), "the definition was not saved");
}

#[test]
fn a_refused_replace_says_what_creating_it_again_would_lose_and_drops_nothing() {
    let (mut w, server) = opened();
    server.refuses.store(true, Ordering::Relaxed);
    save(&mut w, EDITED);
    let words = said(&w);
    assert_eq!(words.tone, Tone::Danger);
    assert!(
        words.details[0].contains("would lose its rights"),
        "{:?}",
        words.details
    );
    assert_eq!(server.sent().len(), 1);
    assert!(active(&w).is_dirty());
    write(&mut w, VIEW);
    assert_eq!(said(&w).tone, Tone::Plain, "the refusal was about the other text");
    write(&mut w, EDITED);
    server.refuses.store(false, Ordering::Relaxed);
    w.run_active(RunScope::All);
    assert_eq!(said(&w).tone, Tone::Plain);
    assert!(!active(&w).is_dirty());
}

#[test]
fn a_change_in_an_open_transaction_is_not_saved_and_shows_once_it_is_committed() {
    let (mut w, server) = opened();
    let reads = server.schema_reads();
    let script = format!("BEGIN; {EDITED}");
    save(&mut w, &script);
    assert_eq!(active(&w).transaction, Transaction::Open);
    assert!(active(&w).is_dirty());
    assert_eq!(server.schema_reads(), reads);
    save(&mut w, "COMMIT");
    assert_eq!(server.schema_reads(), reads + 1);
}

#[test]
fn a_reopened_definition_is_still_compared_with_the_one_that_was_edited() {
    let (mut w, server) = opened();
    write(&mut w, EDITED);
    let id = w.active_tab.expect("the definition's tab is active");
    w.close_tab(id);
    server.holds(Some(THEIRS));
    w.reopen_closed();
    assert_eq!(active(&w).sql.text, EDITED);
    w.run_active(RunScope::All);
    assert_eq!(concerns(&w), [Concern::Changed]);
}

#[test]
fn a_definition_that_cannot_be_read_says_why_and_is_read_again_on_retry() {
    let (mut w, server) = connected();
    server.holds(None);
    w.open_definition(view());
    assert_eq!(said(&w).tone, Tone::Danger);
    assert!(said(&w).details[0].contains("no longer on the server"));
    server.denies.store(true, Ordering::Relaxed);
    w.retry_definition();
    assert_eq!(said(&w).details, ["canceling statement due to lock timeout"]);
    server.denies.store(false, Ordering::Relaxed);
    server.holds(Some(VIEW));
    w.retry_definition();
    assert_eq!(active(&w).sql.text, VIEW);
    let said = said(&w);
    assert_eq!(said.title, "public.v");
    assert_eq!(
        said.details,
        ["Saving replaces the view.", "It belongs to someone else."]
    );
}

#[test]
fn a_new_view_starts_from_a_template_in_the_schema_of_the_sidebar_s_row() {
    let (mut w, server) = connected();
    w.new_definition(ObjectKind::View);
    assert!(active(&w).sql.text.starts_with("CREATE VIEW \"public\".\"new_view\""));
    assert!(!active(&w).is_dirty(), "closing an untouched template loses nothing");
    w.sidebar.tree.select("schema/audit");
    w.new_definition(ObjectKind::View);
    assert_eq!(w.tabs.len(), 2);
    assert!(active(&w).sql.text.starts_with("CREATE VIEW \"audit\".\"new_view\""));
    let reads = server.schema_reads();
    w.run_active(RunScope::All);
    assert_eq!(server.sent().len(), 1);
    assert_eq!(server.schema_reads(), reads + 1);
    assert!(
        !w.can_create(ObjectKind::Function),
        "standard SQL has no template of one"
    );
}

#[test]
fn a_new_view_becomes_the_tab_of_the_view_once_it_is_created() {
    let (mut w, server) = connected();
    server.holds(None);
    w.new_definition(ObjectKind::View);
    let template = active(&w).sql.text.clone();
    save(&mut w, "SELECT 1");
    assert_eq!(active(&w).definition.as_deref().and_then(DefinitionTab::target), None);
    save(&mut w, "CREATE VIEW v AS SELECT 7");
    let q = active(&w);
    assert_eq!(q.definition.as_deref().and_then(DefinitionTab::target), Some(&view()));
    assert_eq!(q.sql.text, "CREATE VIEW v AS SELECT 7", "what the user wrote stays");
    assert!(!q.is_dirty() && q.sql.text != template);
    assert_eq!(said(&w).others, [commands::LOAD_SERVER]);
    assert_eq!(w.active().map(|t| t.title.as_str()), Some("v"));
    let created = w.active_tab;
    w.open_definition(view());
    assert_eq!(w.active_tab, created);
    server.holds(Some(THEIRS));
    save(&mut w, EDITED);
    assert_eq!(concerns(&w), [Concern::Changed], "it is checked like any other");
}

#[test]
fn the_server_s_version_takes_the_place_of_the_text_when_asked_and_is_undone_in_one_step() {
    let (mut w, server) = connected();
    server.holds(None);
    w.new_definition(ObjectKind::View);
    let written = "CREATE VIEW v AS SELECT 7 /* why */ + 1";
    save(&mut w, written);
    assert_eq!(active(&w).sql.text, written);
    w.load_server_definition();
    let theirs = "CREATE OR REPLACE VIEW public.v AS SELECT 7 /* why */ + 1;";
    assert_eq!(active(&w).sql.text, theirs);
    assert!(!active(&w).is_dirty() && said(&w).others.is_empty());
    let q = w.active_query_mut().expect("a query tab is active");
    q.sql.undo();
    assert_eq!(q.sql.text, written);
    save(&mut w, "BEGIN");
    assert!(
        !active(&w).can_reload_definition(),
        "other sessions do not see what the transaction changed"
    );
}

#[test]
fn a_view_created_in_a_transaction_is_the_tab_s_once_that_is_committed() {
    let (mut w, server) = connected();
    server.holds(None);
    w.new_definition(ObjectKind::View);
    let target = |w: &Workspace| active(w).definition.as_deref().and_then(DefinitionTab::target).cloned();
    save(&mut w, "BEGIN; CREATE VIEW v AS SELECT 7");
    assert_eq!(target(&w), None, "a rollback would take it away");
    save(&mut w, "ROLLBACK");
    assert_eq!(target(&w), None);
    save(&mut w, "BEGIN; CREATE VIEW v AS SELECT 7");
    save(&mut w, "COMMIT");
    assert_eq!(target(&w), Some(view()));
    assert_eq!(w.active().map(|t| t.title.as_str()), Some("v"));
}

#[test]
fn a_replace_typed_in_a_template_asks_before_it_overwrites_what_is_there() {
    let (mut w, server) = connected();
    w.new_definition(ObjectKind::View);
    save(&mut w, EDITED);
    assert_eq!(concerns(&w), [Concern::Exists("public.v".to_owned())]);
    assert_eq!(said(&w).tone, Tone::Warning);
    assert!(server.sent().is_empty());
    w.run_anyway();
    assert_eq!(server.held().as_deref(), Some(EDITED));
}

#[test]
fn a_change_the_user_rolled_back_is_not_taken_for_someone_else_s() {
    let (mut w, server) = opened();
    save(&mut w, &format!("BEGIN; {EDITED}"));
    save(&mut w, "ROLLBACK");
    assert_eq!(server.held().as_deref(), Some(VIEW));
    save(&mut w, EDITED);
    assert!(concerns(&w).is_empty());
    assert_eq!(server.held().as_deref(), Some(EDITED));
    server.holds(Some(VIEW));
    save(&mut w, EDITED);
    assert_eq!(
        concerns(&w),
        [Concern::Changed],
        "a saved change replaces what was known"
    );
}

#[test]
fn after_a_commit_only_what_was_saved_is_known() {
    let (mut w, server) = opened();
    save(&mut w, &format!("BEGIN; {EDITED}"));
    save(&mut w, "COMMIT");
    server.holds(Some(VIEW));
    save(&mut w, THEIRS);
    assert_eq!(
        concerns(&w),
        [Concern::Changed],
        "someone else put the old definition back"
    );
}

#[test]
fn text_that_was_rolled_back_is_not_marked_as_saved() {
    for undo in ["ROLLBACK TO s", "ROLLBACK AND CHAIN"] {
        let (mut w, server) = opened();
        save(&mut w, "BEGIN; SAVEPOINT s");
        save(&mut w, EDITED);
        save(&mut w, undo);
        save(&mut w, "COMMIT");
        write(&mut w, EDITED);
        assert_eq!(server.held().as_deref(), Some(VIEW));
        assert!(active(&w).is_dirty(), "{undo}");
        w.run_active(RunScope::All);
        assert!(concerns(&w).is_empty(), "nobody else changed it: {undo}");
        assert_eq!(server.held().as_deref(), Some(EDITED));
        assert!(!active(&w).is_dirty());
    }
}

#[test]
fn a_change_after_the_rollback_is_saved_with_the_commit() {
    let (mut w, server) = opened();
    save(&mut w, "BEGIN; SAVEPOINT s");
    save(&mut w, EDITED);
    save(&mut w, "ROLLBACK TO s");
    save(&mut w, THEIRS);
    save(&mut w, "COMMIT");
    write(&mut w, THEIRS);
    assert_eq!(server.held().as_deref(), Some(THEIRS));
    assert!(!active(&w).is_dirty());
}

#[test]
fn a_dry_run_saves_nothing() {
    let (mut w, server) = opened();
    save(&mut w, &format!("BEGIN; {EDITED} ROLLBACK;"));
    assert_eq!(server.held().as_deref(), Some(VIEW));
    assert_eq!(active(&w).transaction, Transaction::Idle);
    assert!(!active(&w).output.has_failure() && active(&w).is_dirty());
    save(&mut w, &format!("BEGIN; {EDITED} COMMIT;"));
    assert!(!active(&w).is_dirty());
}

#[test]
fn what_a_run_takes_back_is_told_by_its_words() {
    let of = |sql: &str| Undoing::of(sql, Flavor::Postgres);
    for sql in [
        EDITED,
        "BEGIN; COMMIT",
        "PREPARE q AS SELECT 1",
        "SELECT 'ROLLBACK'",
        "",
    ] {
        assert_eq!(of(sql), Undoing::Nothing, "{sql}");
    }
    for sql in ["rollback", "ROLLBACK TO s", "ABORT", "PREPARE TRANSACTION 'a'"] {
        assert_eq!(of(sql), Undoing::Earlier, "{sql}");
        assert_eq!(of(&format!("{sql}; {EDITED}")), Undoing::Earlier, "{sql}");
        assert_eq!(of(&format!("BEGIN; {EDITED} {sql}")), Undoing::Itself, "{sql}");
    }
}

#[test]
fn a_tab_opened_again_after_a_run_says_that_its_settings_are_gone() {
    let (mut w, server) = opened();
    save(&mut w, "SET search_path = audit");
    write(&mut w, EDITED);
    for _ in 0..2 {
        let id = w.active_tab.expect("the definition's tab is active");
        w.close_tab(id);
        w.reopen_closed();
    }
    w.run_active(RunScope::All);
    assert_eq!(concerns(&w), [Concern::Reconnected]);
    w.run_active(RunScope::All);
    assert_eq!(server.held().as_deref(), Some(EDITED));
}

/// A tab on sessions of its own, for what happens while a run is in flight.
struct Bench {
    q: QueryTab,
    sessions: Sessions,
    server: Arc<Server>,
}

const TAB: TabId = TabId(1);

impl Bench {
    /// A tab that edits a view the server holds as `held`.
    fn new(held: &str) -> Bench {
        let (source, server) = fake();
        server.holds(Some(held));
        let mut q = QueryTab::editing(view());
        let read = q.read_definition(TAB).expect("the definition is read first");
        let mut sessions = Sessions::new(source, None, WorkspaceId(0));
        sessions.definition(read).expect("runs in place");
        let mut bench = Bench { q, sessions, server };
        bench.hear();
        bench
    }

    fn start(&mut self, sql: &str) -> RunJob {
        self.q.sql = TextEdit::new(sql);
        self.q
            .start(TAB, RunScope::All, Flavor::Postgres)
            .expect("the run starts")
    }

    fn run(&mut self, sql: &str) {
        let job = self.start(sql);
        self.send(TabJob::Run(job));
        self.hear();
    }

    fn send(&mut self, job: TabJob) {
        self.sessions.submit(job).expect("runs in place");
    }

    fn hear(&mut self) {
        for report in self.sessions.drain() {
            match report {
                Report::Run { job, update, .. } => self.q.apply(job, update),
                Report::Committed { job, result, .. } => self.q.committed(job, result),
                Report::Definition { job, result, .. } => self.q.definition_read(job, result),
                _ => {}
            }
        }
    }

    fn concerns(&self) -> Vec<Concern> {
        self.q.held().map(|held| held.concerns.clone()).unwrap_or_default()
    }
}

const TWO_EDITED: &str = "CREATE OR REPLACE VIEW public.v AS SELECT 2; ALTER o";

#[test]
fn a_save_after_a_stopped_check_neither_commits_nor_undoes_the_user_s_transaction() {
    let mut b = Bench::new(TWO);
    b.run("BEGIN");
    b.run("UPDATE mine");
    let job = b.start(TWO_EDITED);
    *Server::lock(&b.server.stops) = Some(job.stop.clone());
    b.send(TabJob::Run(job));
    b.q.cancel();
    b.hear();
    assert_eq!(b.server.sent(), ["BEGIN", "UPDATE mine"], "the check was stopped");
    assert!(!b.q.is_running());
    assert_eq!(b.q.transaction, Transaction::Open);

    b.q.transaction = Transaction::Idle;
    b.run("CREATE OR REPLACE VIEW public.v AS SELECT 3; FAIL");
    assert_eq!(
        b.q.transaction,
        Transaction::Open,
        "the session knows better than the tab"
    );
    b.q.transaction = Transaction::Idle;
    b.run(TWO_EDITED);
    assert_eq!(b.q.transaction, Transaction::Open);
    assert_eq!(
        b.server.sent()[2..],
        [
            "SAVEPOINT quary_save",
            "CREATE OR REPLACE VIEW public.v AS SELECT 3",
            "FAIL",
            "ROLLBACK TO SAVEPOINT quary_save",
            "RELEASE SAVEPOINT quary_save",
            "SAVEPOINT quary_save",
            "CREATE OR REPLACE VIEW public.v AS SELECT 2",
            "ALTER o",
            "RELEASE SAVEPOINT quary_save"
        ]
    );
}

#[test]
fn the_commit_button_settles_what_was_saved() {
    let mut b = Bench::new(VIEW);
    b.run("BEGIN");
    b.run(EDITED);
    assert!(b.q.is_dirty(), "a rollback would undo it");
    let commit = b.q.start_commit(TAB).expect("a transaction is open");
    b.send(TabJob::Commit(commit));
    b.hear();
    assert_eq!(b.q.commit_outcome(), Some(&Ok(())));
    assert!(!b.q.is_dirty());
    b.server.holds(Some(VIEW));
    b.run(THEIRS);
    assert_eq!(b.concerns(), [Concern::Changed]);
}

#[test]
fn a_savepoint_that_cannot_be_released_is_rolled_back_to() {
    let mut b = Bench::new(TWO);
    b.run("BEGIN");
    b.server.fails_release.store(true, Ordering::Relaxed);
    b.run(TWO_EDITED);
    assert_eq!(
        b.server.sent()[4..],
        [
            "RELEASE SAVEPOINT quary_save",
            "ROLLBACK TO SAVEPOINT quary_save",
            "RELEASE SAVEPOINT quary_save"
        ]
    );
    assert_eq!(b.server.held().as_deref(), Some(TWO));
    assert_eq!(b.q.transaction, Transaction::Open, "the user's work is still there");
    assert!(b.q.output.has_failure() && b.q.is_dirty());
}

#[test]
fn a_connection_lost_under_the_commit_leaves_open_whether_it_was_saved() {
    let mut b = Bench::new(TWO);
    b.server.drops_commit.store(true, Ordering::Relaxed);
    b.server.refuses_connection.store(true, Ordering::Relaxed);
    b.run(TWO_EDITED);
    let (_, failure) = b.q.output.failures().next().expect("the run failed");
    let message = &failure.error.message;
    assert!(
        message.contains("unknown whether the definition was saved"),
        "{message}"
    );
    assert!(b.q.is_dirty());
    b.run(TWO_EDITED);
    assert_eq!(b.concerns(), [Concern::Reconnected, Concern::ChangedOrInterrupted]);
}

#[test]
fn a_tab_that_let_go_of_its_session_says_so_before_the_next_save() {
    let mut b = Bench::new(VIEW);
    b.run("SELECT 1");
    b.q.let_go();
    b.run(EDITED);
    assert_eq!(b.concerns(), [Concern::Reconnected]);
    b.run(EDITED);
    assert_eq!(b.server.held().as_deref(), Some(EDITED), "it is said once");
}

#[test]
fn a_transaction_lost_with_its_connection_takes_its_change_along() {
    for (may_be_saved, expected) in [(false, vec![VIEW]), (true, vec![VIEW, EDITED])] {
        let mut b = Bench::new(VIEW);
        b.run("BEGIN");
        b.run(EDITED);
        b.q.lose_transaction(may_be_saved);
        assert!(b.q.is_dirty(), "nobody knows that it was saved");
        let definition = b.q.definition.as_deref().expect("the tab holds a definition");
        let known: Vec<&str> = definition.expected.iter().flatten().map(String::as_str).collect();
        assert_eq!(known, expected);
        assert_eq!(definition.interrupted, may_be_saved);
    }
}

#[test]
fn a_read_lost_with_its_session_says_so_and_can_be_asked_for_again() {
    let mut q = QueryTab::editing(view());
    let lost = q.read_definition(TAB).expect("the definition is read first");
    q.lose_definition_read();
    let error = |q: &QueryTab| {
        q.definition
            .as_deref()
            .and_then(DefinitionTab::error)
            .map(str::to_owned)
    };
    assert!(error(&q).is_some_and(|why| why.contains("closed before it was read")));
    let again = q.read_definition(TAB).expect("a failed read is asked for again");
    assert_ne!(again.job, lost.job, "a late answer to the first is not taken");
    q.lose_definition_read();
    q.lose_definition_read();
    assert!(error(&q).is_some());
}

#[test]
fn after_a_stopped_save_the_change_may_be_the_user_s_own() {
    let (mut w, server) = opened();
    write(&mut w, EDITED);
    let tab = w.active_tab.expect("the definition's tab is active");
    let reads = server.schema_reads();
    let q = w.active_query_mut().expect("a query tab is active");
    assert!(q.start(tab, RunScope::All, Flavor::Postgres).is_some());
    w.cancel_active();
    assert_eq!(server.schema_reads(), reads + 1, "it may have run");
    w.run_active(RunScope::All);
    assert!(concerns(&w).is_empty(), "the server still holds what was opened");

    let q = w.active_query_mut().expect("a query tab is active");
    assert!(q.start(tab, RunScope::All, Flavor::Postgres).is_some());
    w.cancel_active();
    server.holds(Some(THEIRS));
    w.run_active(RunScope::All);
    assert_eq!(concerns(&w), [Concern::ChangedOrInterrupted]);
    assert_eq!(said(&w).others.len(), 2);
}

#[test]
fn a_save_is_never_sent_by_itself_on_a_new_connection() {
    let (mut w, server) = opened();
    server.drops_connection.store(true, Ordering::Relaxed);
    save(&mut w, EDITED);
    assert_eq!(concerns(&w), [Concern::Reconnected]);
    assert!(server.sent().is_empty() && active(&w).is_dirty());
    let words = said(&w);
    assert!(words.details[0].contains("search path and the role are the defaults"));
    assert_eq!(words.details.last().map(String::as_str), Some("Save again to go on."));
    assert!(words.others.is_empty());
    w.run_anyway();
    assert!(
        server.sent().is_empty(),
        "there is nothing to answer, only to save again"
    );
    w.run_active(RunScope::All);
    assert_eq!(server.held().as_deref(), Some(EDITED));

    save(&mut w, "BEGIN");
    server.drops_connection.store(true, Ordering::Relaxed);
    save(&mut w, VIEW);
    assert!(
        active(&w).output.has_failure(),
        "the transaction it was to join is gone with the connection"
    );
    save(&mut w, VIEW);
    assert_eq!(concerns(&w), [Concern::Reconnected]);
    assert_eq!(server.held().as_deref(), Some(EDITED));
}

#[test]
fn a_new_connection_does_not_hide_that_the_definition_changed() {
    let (mut w, server) = opened();
    server.drops_connection.store(true, Ordering::Relaxed);
    server.holds(Some(THEIRS));
    save(&mut w, EDITED);
    assert_eq!(concerns(&w), [Concern::Reconnected, Concern::Changed]);
    assert_eq!(said(&w).others.len(), 2);
    w.run_anyway();
    assert_eq!(server.held().as_deref(), Some(EDITED));
}

#[test]
fn an_open_transaction_that_does_not_see_other_changes_says_so() {
    let (mut w, server) = opened();
    server.keeps_snapshots.store(true, Ordering::Relaxed);
    save(&mut w, "BEGIN");
    save(&mut w, EDITED);
    assert_eq!(concerns(&w), [Concern::Unseen]);
    assert_eq!(server.sent(), ["BEGIN"]);
    w.run_anyway();
    assert_eq!(server.held().as_deref(), Some(EDITED));
}

/// A definition that takes two statements, as a trigger's that does not fire like a new one.
const TWO: &str = "CREATE OR REPLACE VIEW public.v AS SELECT 1; ALTER o;";

#[test]
fn the_statements_of_one_definition_all_hold_or_none_does() {
    let (mut w, server) = connected();
    server.holds(Some(TWO));
    w.open_definition(view());
    save(&mut w, "CREATE OR REPLACE VIEW public.v AS SELECT 2; FAIL");
    assert_eq!(
        server.sent(),
        [
            "BEGIN",
            "CREATE OR REPLACE VIEW public.v AS SELECT 2",
            "FAIL",
            "ROLLBACK"
        ]
    );
    assert_eq!(server.held().as_deref(), Some(TWO));
    assert!(active(&w).output.has_failure() && active(&w).is_dirty());
    assert_eq!(active(&w).transaction, Transaction::Idle);
    let notices = active(&w).output.statements[1].notices.join(" ");
    assert!(notices.contains("Nothing was saved"), "{notices}");

    save(&mut w, "CREATE OR REPLACE VIEW public.v AS SELECT 2; ALTER o");
    assert_eq!(server.sent().last().map(String::as_str), Some("COMMIT"));
    assert!(!active(&w).is_dirty() && !active(&w).output.has_failure());
}

#[test]
fn inside_the_user_s_transaction_they_are_a_savepoint_that_leaves_it_open() {
    let (mut w, server) = connected();
    server.holds(Some(TWO));
    w.open_definition(view());
    save(&mut w, "BEGIN");
    save(&mut w, "CREATE OR REPLACE VIEW public.v AS SELECT 2; FAIL");
    assert_eq!(active(&w).transaction, Transaction::Open);
    assert_eq!(
        server.sent()[4..],
        ["ROLLBACK TO SAVEPOINT quary_save", "RELEASE SAVEPOINT quary_save"]
    );
    assert_eq!(server.held().as_deref(), Some(TWO));
    save(&mut w, "CREATE OR REPLACE VIEW public.v AS SELECT 2; ALTER o");
    let sent = server.sent();
    assert_eq!(sent[6], "SAVEPOINT quary_save");
    assert_eq!(sent.last().map(String::as_str), Some("RELEASE SAVEPOINT quary_save"));
    assert_eq!(active(&w).transaction, Transaction::Open);
}

#[test]
fn a_definition_opens_with_the_caret_at_its_start() {
    let (mut w, _) = opened();
    assert_eq!(active(&w).sql.range(), (0, 0));
    w.new_definition(ObjectKind::View);
    assert_eq!(active(&w).sql.range(), (0, 0));
}

#[test]
fn why_a_save_did_not_happen_is_said_once() {
    let (mut w, server) = opened();
    server.holds(Some(THEIRS));
    save(&mut w, EDITED);
    let q = w.active_query_mut().expect("a query tab is active");
    let said = q.take_unsaid().expect("the save was held back");
    assert!(said.starts_with("Not saved yet. It changed on the server"), "{said}");
    assert_eq!(q.take_unsaid(), None);
    server.refuses.store(true, Ordering::Relaxed);
    w.run_anyway();
    let q = w.active_query_mut().expect("a query tab is active");
    let said = q.take_unsaid().expect("the save was refused");
    assert!(said.starts_with("The server cannot replace public.v"), "{said}");
    server.refuses.store(false, Ordering::Relaxed);
    w.run_active(RunScope::All);
    let q = w.active_query_mut().expect("a query tab is active");
    assert_eq!(q.take_unsaid(), None, "a save that went through shows");
}

/// An app whose window shows the view's definition with [`EDITED`] in the editor.
fn app() -> (AppState, Arc<Server>) {
    let (source, server) = fake();
    let mut s = AppState::new(None);
    let id = windows::open_workspace(&mut s, source);
    s.windows.opened(windows::MAIN, windows::Role::Workspace(id));
    let w = s.current_mut().expect("the window shows the workspace");
    w.open_definition(view());
    write(w, EDITED);
    (s, server)
}

#[test]
fn command_s_saves_a_definition_and_runs_nothing_in_a_plain_query_tab() {
    let (mut s, server) = app();
    let command_s = KeyEvent {
        key: Key::Command('s'),
        mods: Mods::CMD,
    };
    assert!(registry::on_key(&mut s, &command_s, &mut Tx::default()));
    assert_eq!(server.held().as_deref(), Some(EDITED));
    let w = s.current_mut().expect("the window shows the workspace");
    w.open_query_tab();
    write(w, THEIRS);
    let sent = server.sent().len();
    registry::on_key(&mut s, &command_s, &mut Tx::default());
    assert_eq!(server.sent().len(), sent);
}

/// The app drawn in a window of `size`.
fn drawn(s: AppState, size: (f32, f32)) -> Vec<ElementInfo> {
    let mut rt = Runtime::new(s, crate::view::view, size, Env::new(false, 2.0));
    rt.frame(0.0);
    rt.frame(1.0);
    rt.elements()
}

/// Where the element `key` is, the inmost of several: the tab over the messages has their key too.
fn place(elements: &[ElementInfo], key: &str) -> Option<[f32; 4]> {
    elements
        .iter()
        .rfind(|element| element.key.as_deref() == Some(key))
        .map(|element| element.rect)
}

fn overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

#[test]
fn a_second_click_on_save_never_lands_on_what_goes_on_without_an_answer() {
    for size in [windows::SIZE, windows::MIN_SIZE] {
        let before = drawn(app().0, size);
        let (mut s, server) = app();
        server.holds(Some(THEIRS));
        s.current_mut()
            .expect("the window shows the workspace")
            .run_active(RunScope::All);
        let held = drawn(s, size);
        let save = place(&before, commands::SAVE).expect("Save is drawn");
        assert_eq!(place(&held, commands::SAVE), Some(save), "Save stays where it was");
        for other in [commands::RUN_ANYWAY, commands::OPEN_SERVER] {
            assert_eq!(place(&before, other), None);
            let other = place(&held, other).expect("the button is drawn");
            assert!(!overlap(save, other), "{other:?} is under {save:?}");
        }
    }
}

/// The app after a save of `sql`, on a server that holds someone else's change when `changed`.
fn after_saving(sql: &str, changed: bool) -> AppState {
    let (mut s, server) = app();
    if changed {
        server.holds(Some(THEIRS));
    }
    let w = s.current_mut().expect("the window shows the workspace");
    save(w, sql);
    s
}

/// The app with an explanation that is far longer than the strip shows.
fn wordy() -> AppState {
    let (mut s, server) = app();
    server.is_wordy.store(true, Ordering::Relaxed);
    let w = s.current_mut().expect("the window shows the workspace");
    w.load_server_definition();
    write(w, EDITED);
    w.run_active(RunScope::All);
    s
}

/// Another object, a drop and a change by someone else at once.
const MANY_CONCERNS: &str = "DROP VIEW v; CREATE VIEW v AS SELECT 2";

#[test]
fn every_state_fits_the_strip_the_editor_the_messages_and_the_status_line() {
    type State = fn() -> AppState;
    let states: [(&str, State, usize); 4] = [
        ("saved", || after_saving(EDITED, false), 0),
        ("held", || after_saving(EDITED, true), 2),
        ("held for much", || after_saving(MANY_CONCERNS, true), 2),
        ("with a long explanation", wordy, 0),
    ];
    for (size, (name, state, others)) in [windows::SIZE, windows::MIN_SIZE]
        .into_iter()
        .flat_map(|size| states.map(|state| (size, state)))
    {
        let (width, height) = size;
        let elements = drawn(state(), size);
        let mut parts = vec!["definition", "sql", "result-bar", "messages", "status", commands::SAVE];
        parts.extend([commands::RUN_ANYWAY, commands::OPEN_SERVER].iter().take(others));
        for key in parts {
            let [x, y, w, h] = place(&elements, key).unwrap_or_else(|| panic!("{key} is drawn ({name})"));
            assert!(
                x >= 0.0 && x + w <= width + 0.5 && y >= 0.0 && y + h <= height + 0.5 && h > 0.0,
                "{key} at {x}, {y}, {w} wide and {h} tall leaves the window of {size:?} ({name})"
            );
        }
        let bottom = |key: &str| place(&elements, key).map_or(0.0, |[_, y, _, h]| y + h);
        let top = |key: &str| place(&elements, key).map_or(0.0, |[_, y, ..]| y);
        for (above, below) in [("definition", "sql"), ("sql", "result-bar"), ("messages", "status")] {
            assert!(
                bottom(above) <= top(below) + 0.5,
                "{above} runs into {below} ({name}, {size:?})"
            );
        }
        assert!(
            bottom("messages") - top("messages") >= 26.0,
            "a line of the messages shows ({name}, {size:?})"
        );
    }
}

#[test]
fn a_long_explanation_scrolls_instead_of_growing() {
    for (size, most) in [(windows::SIZE, 144.0), (windows::MIN_SIZE, 48.0)] {
        for state in [wordy(), after_saving(MANY_CONCERNS, true)] {
            let elements = drawn(state, size);
            let [_, _, _, height] = place(&elements, "definition-details").expect("the explanation is drawn");
            assert!(height <= most + 0.5, "{height} is taller than {most} at {size:?}");
        }
        let elements = drawn(wordy(), size);
        let [_, _, _, text] = place(&elements, "definition-detail-0").expect("the explanation is drawn");
        assert!(text > most, "{text} is not longer than what shows, {most}");
    }
}
