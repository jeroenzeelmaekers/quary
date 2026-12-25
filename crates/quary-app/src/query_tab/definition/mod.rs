//! A query tab that holds the definition of a view, a routine or a trigger, or the template of a new
//! one. Its SQL runs like any other, only when the user asks. A run that would overwrite a definition
//! changed by someone else, or do more than replace the one opened, is held back until the user says
//! to go on; the session's [`Guard`] finds that out.

mod commands;
pub mod scenes;
mod view;

#[cfg(test)]
mod tests;

use std::ops::Range;

use quary_core::driver::Transaction;
use quary_core::error::DbError;
use quary_core::object::ObjectKind;
use quary_core::schema::{DefinitionTarget, EditableDefinition, changes_schema};
use quary_core::split::{Flavor, RunScope, run_range, split};
use quary_core::sql::{TransactionEnd, transaction_end};
use rune::TextEdit;
use rune::machine::Seq;

use crate::session::{Concern, DefinitionJob, DefinitionUpdate, Guard, Guarded, Held, RunJob};
use crate::table_tab::structure::load::{self, Effect, Phase};
use crate::ui::icons::Icon;
use crate::workspace::TabId;

use super::QueryTab;

pub use commands::{COMMANDS, NEW_FUNCTION, NEW_VIEW, SAVE};
pub use view::{editor_height, strip};

/// What the tab's SQL defines.
#[derive(Clone, Debug, PartialEq)]
pub enum Subject {
    Existing(DefinitionTarget),
    /// A new object of this kind, which has no definition on the server to compare with.
    New(ObjectKind),
}

/// A run held back, and what it would have run.
#[derive(Clone, Debug, PartialEq)]
struct Hold {
    ran: Range<usize>,
    /// The whole SQL of the editor, which the run was judged by.
    text: String,
    held: Held,
}

/// The run in flight.
struct Running {
    ran: Range<usize>,
    text: String,
    /// It runs all the editor holds.
    whole: bool,
    changes_schema: bool,
    /// It takes back what it changed itself, or some of it.
    undoes_itself: bool,
}

/// What runs changed in the transaction that is still open.
struct Uncommitted {
    /// What was expected and known of the definition when the first of them ran, which a rollback
    /// brings back.
    expected: Vec<Option<String>>,
    opened: Option<EditableDefinition>,
    /// What the server holds once it is committed, `None` when it was not read.
    latest: Option<Option<String>>,
    /// The save that a commit settles.
    save: Option<Save>,
}

/// A run of all the editor held, which every statement of it came through.
struct Save {
    ran: String,
    /// The object it created, and its definition.
    created: Option<(DefinitionTarget, EditableDefinition)>,
}

/// What a run takes back of the changes to the schema that came before, as far as its words tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Undoing {
    Nothing,
    /// Changes of earlier runs in the open transaction, or some of them.
    Earlier,
    /// Changes of its own too.
    Itself,
}

impl Undoing {
    /// Looks for a `ROLLBACK` of any kind, also to a savepoint, and for a `PREPARE TRANSACTION`, whose
    /// changes hold only once another session or statement commits them.
    fn of(sql: &str, flavor: Flavor) -> Undoing {
        let mut has_changed = false;
        let mut undoing = Undoing::Nothing;
        for statement in split(sql, flavor) {
            let text = statement.text(sql);
            let is_first = |word: &str| {
                statement
                    .first_keyword(sql)
                    .is_some_and(|first| first.eq_ignore_ascii_case(word))
            };
            let is_prepared = is_first("prepare") && transaction_end(text, flavor) == Some(TransactionEnd::Saves);
            if is_first("rollback") || is_first("abort") || is_prepared {
                if has_changed {
                    return Undoing::Itself;
                }
                undoing = Undoing::Earlier;
            }
            has_changed |= changes_schema(text, flavor);
        }
        undoing
    }
}

/// How the transaction around a tab's runs ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ending {
    Saved,
    Undone,
    /// The server did not say.
    Unknown,
}

/// What a query tab knows of the definition it holds.
pub struct DefinitionTab {
    subject: Subject,
    seq: Seq,
    phase: Phase,
    /// The definition as the server last gave it to this tab.
    opened: Option<EditableDefinition>,
    /// What the server can hold as far as the user knows, as [`Guarded::Existing`] has it.
    expected: Vec<Option<String>>,
    /// The last run that could change it was stopped, or lost its connection.
    interrupted: bool,
    /// What the open transaction would change of [`Self::expected`].
    uncommitted: Option<Uncommitted>,
    /// The statement in flight ended the transaction, by saving it or not, unless it fails.
    leaving: Option<bool>,
    /// The tab let go of its session, and the user was not told that the next run is on another.
    reopened: bool,
    /// The tab has had a session, on which the user can have made settings.
    has_run: bool,
    /// The editor holds the user's own text of an object that the tab created.
    is_own_text: bool,
    /// Holds what the server had when another tab's save was held back.
    is_server_version: bool,
    hold: Option<Hold>,
    /// The editor's SQL that the server could not replace the object with.
    refused: Option<String>,
    /// VoiceOver has still to say why the last run was held back or refused.
    is_unsaid: bool,
    /// What the run in flight created.
    created: Option<(DefinitionTarget, EditableDefinition)>,
    running: Option<Running>,
    /// A run changed the schema, and the catalog was not read again since.
    schema_changed: bool,
}

impl DefinitionTab {
    fn new(subject: Subject) -> DefinitionTab {
        DefinitionTab {
            subject,
            seq: Seq::default(),
            phase: Phase::Idle,
            opened: None,
            expected: Vec::new(),
            interrupted: false,
            uncommitted: None,
            leaving: None,
            reopened: false,
            has_run: false,
            is_own_text: false,
            is_server_version: false,
            hold: None,
            refused: None,
            is_unsaid: false,
            created: None,
            running: None,
            schema_changed: false,
        }
    }

    /// What the tab edits, `None` for a new object.
    pub fn target(&self) -> Option<&DefinitionTarget> {
        match &self.subject {
            Subject::Existing(target) => Some(target),
            Subject::New(_) => None,
        }
    }

    /// Whether it was opened to show what the server has beside an edited one.
    pub fn is_server_version(&self) -> bool {
        self.is_server_version
    }

    pub fn icon(&self) -> Icon {
        match &self.subject {
            Subject::Existing(DefinitionTarget::Object(object)) => Icon::of_kind(object.kind),
            Subject::Existing(DefinitionTarget::Trigger { .. }) => Icon::Trigger,
            Subject::New(kind) => Icon::of_kind(*kind),
        }
    }

    /// Whether the editor waits for the definition, which arrives in place of what it holds.
    pub fn is_unread(&self) -> bool {
        self.target().is_some() && self.opened.is_none()
    }

    pub fn error(&self) -> Option<&str> {
        self.phase.error()
    }

    /// The tab as closing it leaves it, to open again: without its run, its read or its transaction.
    pub fn closed(mut self) -> DefinitionTab {
        self.transaction_ended(Ending::Undone);
        DefinitionTab {
            seq: self.seq,
            phase: if self.opened.is_some() {
                Phase::Ready
            } else {
                Phase::Idle
            },
            opened: self.opened,
            expected: self.expected,
            interrupted: self.interrupted,
            reopened: self.reopened || self.has_run,
            is_own_text: self.is_own_text,
            is_server_version: self.is_server_version,
            ..DefinitionTab::new(self.subject)
        }
    }

    /// What a run is checked for, `None` before the definition was read.
    fn guard(&self, confirmed: bool) -> Option<Box<Guard>> {
        let subject = match &self.subject {
            Subject::New(_) => Guarded::New,
            Subject::Existing(target) => Guarded::Existing {
                target: target.clone(),
                opened: self.opened.as_ref()?.sql.clone(),
                expected: self.expected.clone(),
                interrupted: self.interrupted,
            },
        };
        Some(Box::new(Guard {
            subject,
            confirmed,
            reopened: self.reopened,
        }))
    }

    /// Notes that `ran` of the editor's `text` starts running, and says what to check first.
    pub(super) fn begin(
        &mut self,
        ran: &Range<usize>,
        text: &str,
        flavor: Flavor,
        confirmed: bool,
    ) -> Option<Box<Guard>> {
        self.interrupt();
        self.hold = None;
        self.refused = None;
        self.is_unsaid = false;
        self.leaving = None;
        self.has_run = true;
        let sql = text.get(ran.clone()).unwrap_or_default();
        let undoing = Undoing::of(sql, flavor);
        if undoing != Undoing::Nothing
            && let Some(uncommitted) = &mut self.uncommitted
        {
            uncommitted.latest = None;
            uncommitted.save = None;
        }
        self.running = Some(Running {
            ran: ran.clone(),
            text: text.to_owned(),
            whole: run_range(text, flavor, RunScope::All, 0..0).as_ref() == Some(ran),
            changes_schema: changes_schema(sql, flavor),
            undoes_itself: undoing == Undoing::Itself,
        });
        self.guard(confirmed)
    }

    /// The run in flight was stopped: what it changed before that is not known.
    pub(super) fn interrupt(&mut self) {
        self.created = None;
        if let Some(running) = self.running.take() {
            self.interrupted |= running.changes_schema;
            self.schema_changed |= running.changes_schema;
        }
    }

    /// Takes what the run in flight found out about the definition, `in_transaction` when what it
    /// changed can still be rolled back.
    pub(super) fn update(&mut self, update: DefinitionUpdate, in_transaction: bool) {
        match update {
            DefinitionUpdate::Held(held) => {
                self.reopened &= !held.concerns.contains(&Concern::Reconnected);
                self.is_unsaid = true;
                self.hold = self.running.take().map(|running| Hold {
                    ran: running.ran,
                    text: running.text,
                    held,
                });
            }
            DefinitionUpdate::Refused => {
                self.is_unsaid = true;
                self.refused = self.running.as_ref().map(|running| running.text.clone());
            }
            DefinitionUpdate::Created(target, definition) => self.created = Some((target, definition)),
            DefinitionUpdate::Now(now) => {
                self.interrupted = false;
                let holds = now.as_ref().map(|definition| definition.sql.clone());
                if in_transaction {
                    self.uncommitted().latest = Some(holds.clone());
                } else {
                    self.uncommitted = None;
                    self.expected.clear();
                }
                if !self.expected.contains(&holds) {
                    self.expected.push(holds);
                }
                if now.is_some() {
                    self.opened = now;
                }
            }
        }
    }

    /// The run in flight returned.
    ///
    /// Returns what the editor held when that is saved now. A run that changes no schema saves nothing.
    pub(super) fn ended(&mut self, end: End) -> Option<String> {
        let created = self.created.take();
        let running = self.running.take()?;
        if !running.changes_schema {
            return None;
        }
        self.schema_changed = true;
        self.interrupted |= end == End::CutShort;
        let save = (running.whole && !running.undoes_itself).then_some(Save {
            ran: running.text,
            created,
        });
        match end {
            End::Succeeded => self.settle(save?),
            End::Uncommitted => {
                let uncommitted = self.uncommitted();
                let before = uncommitted.save.take().and_then(|save| save.created);
                uncommitted.save = save.map(|save| Save {
                    created: save.created.or(before),
                    ..save
                });
                None
            }
            End::Failed | End::CutShort => None,
        }
    }

    fn uncommitted(&mut self) -> &mut Uncommitted {
        let (expected, opened) = (&self.expected, &self.opened);
        self.uncommitted.get_or_insert_with(|| Uncommitted {
            expected: expected.clone(),
            opened: opened.clone(),
            latest: None,
            save: None,
        })
    }

    /// The transaction the last runs were in ended: what the server holds is one of two texts no
    /// longer. Returns what the editor held when that is saved now.
    fn transaction_ended(&mut self, ending: Ending) -> Option<String> {
        self.leaving = None;
        let uncommitted = self.uncommitted.take()?;
        match ending {
            Ending::Saved => {
                if let Some(latest) = uncommitted.latest {
                    self.expected = vec![latest];
                }
                self.settle(uncommitted.save?)
            }
            Ending::Undone => {
                self.expected = uncommitted.expected;
                self.opened = uncommitted.opened;
                None
            }
            Ending::Unknown => {
                self.interrupted = true;
                None
            }
        }
    }

    /// Takes `save` as what the server has for good.
    fn settle(&mut self, save: Save) -> Option<String> {
        self.is_own_text = save.created.is_some();
        if let Some((target, definition)) = save.created {
            self.adopt(target, definition);
        }
        Some(save.ran)
    }

    /// The tab let go of its session: the next run is on another.
    pub(super) fn session_changed(&mut self) {
        self.reopened = true;
    }

    /// The new object is on the server: from here on the tab edits `target`.
    fn adopt(&mut self, target: DefinitionTarget, definition: EditableDefinition) {
        self.subject = Subject::Existing(target);
        self.phase = Phase::Ready;
        self.schema_changed = true;
        self.expected = vec![Some(definition.sql.clone())];
        self.opened = Some(definition);
    }

    /// Whether the server refused to replace the object with `text`.
    fn is_refused(&self, text: &str) -> bool {
        self.refused.as_deref() == Some(text)
    }

    /// What held the last run back, while the editor still holds `text`, which it was judged by.
    fn held(&self, text: &str) -> Option<&Held> {
        self.hold
            .as_ref()
            .filter(|hold| hold.text == text)
            .map(|hold| &hold.held)
    }
}

/// How a run in a definition's tab ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    /// Every statement ran, and no transaction can take that back.
    Succeeded,
    /// Every statement ran, in a transaction that is still open.
    Uncommitted,
    /// A statement failed.
    Failed,
    /// It was stopped or its connection was lost, so what it changed is not known.
    CutShort,
}

/// `sql` in an editor with the caret at its start, so that a long text shows its first lines.
fn editor(sql: &str) -> TextEdit {
    let mut edit = TextEdit::new(sql);
    edit.set_caret(0);
    edit
}

impl QueryTab {
    /// A tab that edits `target`, whose definition is still to be read.
    pub fn editing(target: DefinitionTarget) -> QueryTab {
        QueryTab {
            definition: Some(Box::new(DefinitionTab::new(Subject::Existing(target)))),
            ..QueryTab::default()
        }
    }

    /// A tab that shows the definition of `target` as the server has it, beside an edited one.
    pub fn server_version(target: DefinitionTarget) -> QueryTab {
        let mut definition = DefinitionTab::new(Subject::Existing(target));
        definition.is_server_version = true;
        QueryTab {
            definition: Some(Box::new(definition)),
            ..QueryTab::default()
        }
    }

    /// A tab that holds `template`, the statement of a new object of `kind`.
    pub fn creating(kind: ObjectKind, template: String) -> QueryTab {
        QueryTab {
            definition: Some(Box::new(DefinitionTab::new(Subject::New(kind)))),
            sql: editor(&template),
            saved: template,
            ..QueryTab::default()
        }
    }

    /// Reads the definition when it was not read yet, or failed to be.
    pub fn read_definition(&mut self, tab: TabId) -> Option<DefinitionJob> {
        self.read(tab, load::Event::Show)
    }

    /// Whether the server's version can take the place of the text in the editor: not while a
    /// transaction is open, which holds what other sessions do not see yet.
    pub fn can_reload_definition(&self) -> bool {
        let is_read = |d: &DefinitionTab| d.target().is_some() && d.opened.is_some() && d.phase.loading().is_none();
        !self.is_running() && self.transaction == Transaction::Idle && self.definition.as_deref().is_some_and(is_read)
    }

    /// Reads the definition again, which then replaces the text in the editor as one undo step.
    pub fn reload_definition(&mut self, tab: TabId) -> Option<DefinitionJob> {
        if !self.can_reload_definition() {
            return None;
        }
        self.read(tab, load::Event::Refresh)
    }

    fn read(&mut self, tab: TabId, why: load::Event) -> Option<DefinitionJob> {
        let definition = self.definition.as_deref_mut()?;
        let target = definition.target()?.clone();
        let effects = load::step(&mut definition.seq, &mut definition.phase, why);
        let Effect::Read { attempt } = effects.into_iter().next()?;
        Some(DefinitionJob {
            tab,
            job: u64::from(attempt.0),
            target,
        })
    }

    /// Takes the definition read as `job` into the editor.
    pub fn definition_read(&mut self, job: u64, result: Result<Option<EditableDefinition>, DbError>) {
        let Some(definition) = self.definition.as_deref_mut() else {
            return;
        };
        let Some(attempt) = definition.phase.loading().filter(|a| u64::from(a.0) == job) else {
            return;
        };
        let error = match result {
            Ok(Some(read)) => {
                self.saved.clone_from(&read.sql);
                if definition.opened.is_some() {
                    self.sql.undo_group(|sql| {
                        sql.set_selection(0, sql.text.len());
                        sql.insert(&read.sql);
                        sql.set_caret(0);
                    });
                } else {
                    self.sql = editor(&read.sql);
                }
                definition.hold = None;
                definition.refused = None;
                definition.interrupted = false;
                definition.is_own_text = false;
                definition.expected = vec![Some(read.sql.clone())];
                definition.opened = Some(read);
                None
            }
            Ok(None) => Some("It is no longer on the server under this name.".to_owned()),
            Err(err) => Some(err.message),
        };
        load::step(
            &mut definition.seq,
            &mut definition.phase,
            load::Event::Loaded { attempt, error },
        );
    }

    /// Shows that the thread the read needed could not be started.
    pub fn definition_worker_failed(&mut self, err: impl std::fmt::Display) {
        self.fail_reading(format!("could not start a worker thread: {err}"));
    }

    /// The sessions are let go of, with the read they were asked for.
    pub fn lose_definition_read(&mut self) {
        self.fail_reading("The connection was closed before it was read.".to_owned());
    }

    fn fail_reading(&mut self, why: String) {
        let job = self.definition.as_ref().and_then(|d| d.phase.loading());
        if let Some(attempt) = job {
            self.definition_read(u64::from(attempt.0), Err(DbError::new(why)));
        }
    }

    /// What held the last run back, until the SQL changes or runs again.
    pub fn held(&self) -> Option<&Held> {
        self.definition.as_deref()?.held(&self.sql.text)
    }

    /// Runs what was held back, now that the user has read why. It is held again when the
    /// definition changed once more.
    pub fn run_anyway(&mut self, tab: TabId, flavor: Flavor) -> Option<RunJob> {
        if !self.can_start() || !self.held()?.waits_for_an_answer() {
            return None;
        }
        let definition = self.definition.as_deref_mut()?;
        let hold = definition.hold.take()?;
        definition.interrupted = false;
        definition.expected = hold.held.seen;
        self.begin(tab, hold.ran, flavor, true)
    }

    /// The definition's run ended: marks what it saved. The editor keeps the user's text.
    pub(super) fn definition_ended(&mut self, end: End) {
        if let Some(ran) = self.definition.as_deref_mut().and_then(|d| d.ended(end)) {
            self.saved = ran;
        }
    }

    /// The run in flight is stopped, and what it still sends is ignored.
    pub(super) fn interrupt_definition(&mut self) {
        if let Some(definition) = self.definition.as_deref_mut() {
            definition.interrupt();
        }
    }

    /// The statement in flight left the transaction, which stood at `before`, as it stands now. A
    /// commit the app sent [settles](Self::settle_definition) with its answer.
    pub(super) fn definition_transaction(&mut self, before: Transaction) {
        if self.is_committing() {
            return;
        }
        let statement = self.phase.running_statement();
        let saves = statement.is_some_and(|at| self.saving.contains(&at));
        let ends = before != Transaction::Idle && self.transaction == Transaction::Idle;
        if let Some(definition) = self.definition.as_deref_mut() {
            definition.leaving = (saves || ends).then_some(saves);
        }
    }

    /// The statement in flight returned, and `worked` when it did what it says.
    pub(super) fn definition_statement(&mut self, worked: bool) {
        let leaving = self.definition.as_deref_mut().and_then(|d| d.leaving.take());
        match leaving {
            Some(true) if worked => self.settle_definition(Ending::Saved),
            Some(_) if self.transaction == Transaction::Idle => self.settle_definition(Ending::Undone),
            _ => {}
        }
    }

    /// The transaction the tab's runs were in ended as `ending`.
    pub(super) fn settle_definition(&mut self, ending: Ending) {
        if let Some(ran) = self.definition.as_deref_mut().and_then(|d| d.transaction_ended(ending)) {
            self.saved = ran;
        }
    }

    /// Why the last run was held back or refused, for VoiceOver to say, told once.
    pub fn take_unsaid(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.definition.as_deref_mut()?.is_unsaid) {
            return None;
        }
        view::words(self, self.definition.as_deref()?).spoken()
    }

    /// Whether a run changed the schema for every session to see, told once.
    pub fn take_schema_change(&mut self) -> bool {
        self.transaction == Transaction::Idle
            && self
                .definition
                .as_deref_mut()
                .is_some_and(|definition| std::mem::take(&mut definition.schema_changed))
    }
}
