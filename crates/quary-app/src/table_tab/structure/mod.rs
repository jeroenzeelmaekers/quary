//! The structure side of a table tab: how the table or view is built, read-only. Its sections
//! list the columns, indexes, keys, checks and triggers, and a view shows its definition.

mod commands;
mod load;
pub mod scenes;
mod sections;
mod view;

#[cfg(test)]
mod tests;

use quary_core::error::DbError;
use quary_core::object::ObjectKind;
use quary_core::schema::{SchemaObject, TableStructure, create_table_sql, create_view_sql};
use rune::machine::Seq;
use rune_kit::TableState;

use crate::session::{self, DetailsJob};
use crate::workspace::TabId;

use super::TableTab;

pub use commands::{COMMANDS, COPY_CREATE, REFRESH, SHOW, SHOW_DATA};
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

/// What the structure side shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub structure: TableStructure,
    pub definition: Definition,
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
}

impl Default for StructurePane {
    fn default() -> StructurePane {
        StructurePane {
            shown: false,
            seq: Seq::default(),
            phase: Phase::Idle,
            details: None,
            grids: Section::ALL.map(|section| TableState::new().key(section.key()).multi_select(true)),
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
                });
                None
            }
            Err(error) => Some(error),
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
        self.pane.shown = true;
        if self.pane.details.is_none() {
            self.pane.details = self.structure.clone().map(|structure| Details {
                structure,
                definition: if self.kind.has_definition() {
                    Definition::Loading
                } else {
                    Definition::Absent
                },
            });
        }
        self.read_structure(tab, load::Event::Show)
    }

    pub fn show_data(&mut self) {
        self.pane.shown = false;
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
            object: SchemaObject {
                object: self.object.clone(),
                kind: self.kind,
                estimated_rows: None,
                comment: None,
                arguments: None,
            },
        })
    }

    /// Takes the structure read as `job`.
    pub fn detailed(&mut self, job: u64, result: Result<session::Details, DbError>) {
        self.pane.finish(job, result.map_err(|err| err.message));
    }

    /// Shows that the thread the read needed could not be started.
    pub fn structure_worker_failed(&mut self, err: impl std::fmt::Display) {
        if let Some(attempt) = self.pane.phase.loading() {
            let error = format!("could not start a worker thread: {err}");
            self.pane.finish(u64::from(attempt.0), Err(error));
        }
    }

    /// Whether [`TableTab::create_sql`] has a statement to give.
    pub fn has_create_sql(&self) -> bool {
        self.pane.shown
            && self.pane.details.as_ref().is_some_and(|details| match self.kind {
                ObjectKind::Table => true,
                ObjectKind::View | ObjectKind::MaterializedView => {
                    matches!(details.definition, Definition::Text { .. })
                }
                _ => false,
            })
    }

    /// The statements that create the table or view again, while its structure is shown. `None`
    /// for a partitioned or foreign table, whose partition key or server is not read.
    pub fn create_sql(&self) -> Option<String> {
        if !self.has_create_sql() {
            return None;
        }
        let details = self.pane.details.as_ref()?;
        Some(match &details.definition {
            Definition::Text { text, .. } => {
                create_view_sql(&self.object, self.kind, text, &details.structure, self.dialect)
            }
            _ => create_table_sql(&self.object, &details.structure, self.dialect),
        })
    }
}
