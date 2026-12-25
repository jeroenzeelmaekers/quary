//! The structure side of a table tab: how the table or view is built, read-only. Its sections
//! list the columns, indexes, keys, checks and triggers, and a view shows its definition.

mod commands;
pub mod load;
pub mod scenes;
mod scroll;
mod sections;
mod view;

#[cfg(test)]
mod tests;

use quary_core::error::DbError;
use quary_core::object::ObjectKind;
use quary_core::query::page::{query_columns, stable_order};
use quary_core::schema::{DefinitionTarget, SchemaObject, TableStructure};
use rune::machine::Seq;
use rune_kit::TableState;

use crate::session::{self, DetailsJob};
use crate::workspace::TabId;

use super::TableTab;

pub use commands::{COMMANDS, COPY_CREATE, EDIT_DEFINITION, EDIT_TRIGGER, REFRESH, SHOW, SHOW_DATA};
pub use view::{bar, switch, view};

use load::{Effect, Phase};
use sections::Section;

/// The spaces a tab in a definition shows as, which a text element has no stops for.
const TAB: &str = "    ";

/// The text that creates a view, which arrives after the structure the tab already had.
#[derive(Clone, Debug, PartialEq)]
pub enum Definition {
    /// The server keeps none: the object is a table.
    Absent,
    Loading,
    Text {
        text: String,
        /// The lines of `text` as they are drawn.
        lines: Vec<String>,
    },
    Failed(String),
}

impl Definition {
    fn of(read: Option<Result<String, String>>) -> Definition {
        match read {
            None => Definition::Absent,
            Some(Ok(text)) => Definition::Text {
                lines: text.lines().map(|line| line.replace('\t', TAB)).collect(),
                text,
            },
            Some(Err(error)) => Definition::Failed(error),
        }
    }
}

/// The statements that create the table or view again.
#[derive(Clone, Debug, PartialEq)]
enum Create {
    /// Not read yet: what the tab had already stands in for the rest.
    Loading,
    Text(String),
    Failed(String),
    /// The driver writes none for this kind of object.
    Absent,
}

impl Create {
    fn of(read: Option<Result<String, String>>) -> Create {
        match read {
            None => Create::Absent,
            Some(Ok(text)) => Create::Text(text),
            Some(Err(error)) => Create::Failed(error),
        }
    }
}

/// What the structure side shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub structure: TableStructure,
    pub definition: Definition,
    create: Create,
}

/// The state of a table tab's structure side.
pub struct StructurePane {
    /// Whether the tab shows this side in place of its rows.
    shown: bool,
    seq: Seq,
    phase: Phase,
    details: Option<Details>,
    /// The scroll, column widths and selected rows of each section's grid, as [`Section::ALL`]
    /// orders them.
    grids: [TableState; Section::ALL.len()],
    /// How tall the part of the page on screen is, which its page keys move by.
    height: f32,
}

impl Default for StructurePane {
    fn default() -> StructurePane {
        StructurePane {
            shown: false,
            seq: Seq::default(),
            phase: Phase::Idle,
            details: None,
            grids: Section::ALL.map(|section| TableState::new().key(section.key()).multi_select(true)),
            height: 0.0,
        }
    }
}

impl StructurePane {
    /// Whether the side has ever been shown, so it holds something to keep.
    pub fn was_shown(&self) -> bool {
        self.phase != Phase::Idle
    }

    fn grid(&self, section: Section) -> &TableState {
        &self.grids[section as usize]
    }

    fn grid_mut(&mut self, section: Section) -> &mut TableState {
        &mut self.grids[section as usize]
    }

    fn is_loading(&self) -> bool {
        self.phase.loading().is_some()
    }

    fn finish(&mut self, job: u64, result: Result<session::Details, String>) {
        let Some(attempt) = self.phase.loading().filter(|a| u64::from(a.0) == job) else {
            return;
        };
        let error = match result {
            Ok(read) => {
                self.details = Some(Details {
                    structure: read.structure,
                    definition: Definition::of(read.definition),
                    create: Create::of(read.create),
                });
                None
            }
            Err(error) => {
                self.details = self.details.take().filter(|kept| kept.create != Create::Loading);
                Some(error)
            }
        };
        load::step(&mut self.seq, &mut self.phase, load::Event::Loaded { attempt, error });
    }
}

impl TableTab {
    /// Whether the tab shows how the table is built in place of its rows.
    pub fn shows_structure(&self) -> bool {
        self.pane.shown
    }

    /// The command that reads again the side the tab shows.
    pub fn refresh_command(&self) -> &'static str {
        if self.pane.shown { REFRESH } else { super::REFRESH }
    }

    /// Shows how the table is built. The first time, what the tab already read to page through
    /// it stands in until the rest arrives.
    pub fn show_structure(&mut self, tab: TabId) -> Option<DetailsJob> {
        self.ui.forget_menu();
        self.pane.shown = true;
        if self.pane.details.is_none() {
            self.pane.details = self.structure.clone().map(|structure| Details {
                structure,
                definition: if self.kind.has_definition() {
                    Definition::Loading
                } else {
                    Definition::Absent
                },
                create: Create::Loading,
            });
        }
        self.read_structure(tab, load::Event::Show)
    }

    pub fn show_data(&mut self) {
        self.pane.shown = false;
    }

    /// The table was altered since its structure was read: reads it again the next time this side is
    /// shown. While it is in front it stays until it is refreshed.
    pub fn structure_outdated(&mut self) {
        if !self.pane.shown {
            load::step(&mut self.pane.seq, &mut self.pane.phase, load::Event::Outdated);
        }
    }

    /// Reads the structure again; what is shown stays until it arrives.
    pub fn refresh_structure(&mut self, tab: TabId) -> Option<DetailsJob> {
        self.read_structure(tab, load::Event::Refresh)
    }

    fn read_structure(&mut self, tab: TabId, event: load::Event) -> Option<DetailsJob> {
        let effects = load::step(&mut self.pane.seq, &mut self.pane.phase, event);
        let Effect::Read { attempt } = effects.into_iter().next()?;
        Some(DetailsJob {
            tab,
            job: u64::from(attempt.0),
            object: self.listed(),
        })
    }

    /// The table or view as a schema lists it.
    fn listed(&self) -> SchemaObject {
        SchemaObject {
            object: self.object.clone(),
            kind: self.kind,
            estimated_rows: None,
            comment: None,
            arguments: None,
            returns: None,
        }
    }

    /// The view the tab shows, whose definition can be edited; `None` for a table.
    pub fn view_target(&self) -> Option<DefinitionTarget> {
        self.kind
            .has_definition()
            .then(|| DefinitionTarget::Object(self.listed()))
    }

    /// The trigger the cursor is on, while the structure is shown.
    pub fn trigger_target(&self) -> Option<DefinitionTarget> {
        let structure = &self.pane.details.as_ref().filter(|_| self.pane.shown)?.structure;
        let row = Section::Triggers.position(structure, self.pane.grid(Section::Triggers).cursor()?)?;
        Some(DefinitionTarget::Trigger {
            table: self.object.clone(),
            name: structure.triggers.get(row)?.name.clone(),
        })
    }

    /// Takes the structure read as `job`.
    pub fn detailed(&mut self, job: u64, result: Result<session::Details, DbError>) {
        if let Ok(read) = &result
            && self.pane.phase.loading().is_some_and(|a| u64::from(a.0) == job)
        {
            self.adopt_kind(&read.structure);
        }
        self.pane.finish(job, result.map_err(|err| err.message));
    }

    /// An object replaced by another kind since the tab opened, such as a view by a materialized
    /// view, shows, pages and takes edits as what it is now, once its rows are read again.
    fn adopt_kind(&mut self, structure: &TableStructure) {
        let Some(kind) = structure.kind.filter(|kind| *kind != self.kind) else {
            return;
        };
        self.kind = kind;
        if self.structure.is_some() {
            self.query.columns = query_columns(structure);
            self.stable = stable_order(structure, kind, self.dialect);
            self.prepare_edits(structure);
            self.structure = Some(structure.clone());
            self.rows_outdated();
        }
    }

    /// Shows that the thread the read needed could not be started.
    pub fn structure_worker_failed(&mut self, err: impl std::fmt::Display) {
        self.structure_failed(format!("could not start a worker thread: {err}"));
    }

    /// Ends the read in flight, if any, with `error`.
    pub(super) fn structure_failed(&mut self, error: String) {
        if let Some(attempt) = self.pane.phase.loading() {
            self.pane.finish(u64::from(attempt.0), Err(error));
        }
    }

    /// Why the `CREATE` statement cannot be copied now, `None` when it can. One read before the
    /// structure on the server may have changed is not given.
    pub fn create_blocked(&self) -> Option<String> {
        match self.kind {
            ObjectKind::PartitionedTable => return Some("Quary does not read how the table is partitioned".to_owned()),
            ObjectKind::ForeignTable => return Some("Quary does not read which server holds the table".to_owned()),
            _ => {}
        }
        let blocked = match (&self.pane.phase, self.pane.details.as_ref().map(|d| &d.create)) {
            (Phase::Ready, Some(Create::Text(_))) => return None,
            (Phase::Ready, Some(Create::Failed(error))) => return Some(format!("It could not be read: {error}")),
            (Phase::Failed { .. }, _) => "The structure could not be read, so it may have changed",
            (Phase::Ready, _) => "Quary cannot write it for this database",
            (Phase::Idle | Phase::Loading { .. }, _) => "The structure is still loading",
        };
        Some(blocked.to_owned())
    }

    /// The statements that create the table or view again, while its structure is shown and is
    /// what the server last said.
    pub fn create_sql(&self) -> Option<&str> {
        if !self.pane.shown || self.create_blocked().is_some() {
            return None;
        }
        match &self.pane.details.as_ref()?.create {
            Create::Text(sql) => Some(sql),
            _ => None,
        }
    }
}
