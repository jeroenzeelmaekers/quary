//! The editor open on a cell: what it opens with, and the values it lists.

use quary_core::changes::{AnyRow, ChangeError};
use quary_core::display::CellValue;
use quary_core::form::Form;
use quary_core::grid::Column;
use quary_core::selection::CellAt;
use quary_core::type_class::TypeClass;
use rune::TextEdit;

use crate::commit::sentence;
use crate::grid::Growth;
use crate::table_tab::TableTab;

use super::choices::Choices;
use super::large::{self, Apart};
use super::reference::Reference;
use super::typed::{Outcome, typed};
use super::{CellState, NOT_LOADED, Then};

/// The most bytes of a value a cell opens to edit: a longer one is slow to lay out in a cell.
pub(super) const MAX_BYTES: usize = 32 * 1024;

/// The editor open on a cell. It holds the row it was opened on, which the page may have lost by
/// the time it closes.
pub struct Field {
    pub id: u64,
    /// Where its row was when it opened, which stays the row's key: see [`TableTab::row_key`].
    pub(super) opened_at: usize,
    /// Whether its cell is on screen, and so the list of its values.
    pub(super) seen: bool,
    /// The place it was last fitted to and which way it grows there.
    pub(super) fitted: Option<(CellAt, Growth)>,
    /// Why the column cannot hold empty text, when it cannot.
    pub(super) never_empty: Option<String>,
    /// How the column's values are written, which its text is checked against.
    pub(super) form: Form,
    pub(super) class: TypeClass,
    /// The values the column can have, when they are few enough to list.
    pub(super) choices: Option<Choices>,
    /// The rows the column can point at, when it is a foreign key.
    pub(super) reference: Option<Reference>,
    /// Whether it is the larger editor, and not the one in the cell.
    pub(super) large: bool,
    /// What became of the page under a larger editor that stayed open with its text.
    pub(super) apart: Option<Apart>,
    pub(super) row: AnyRow,
    pub(super) column: String,
    /// The text the cell had, empty when it had none. Leaving it so is no edit, which keeps a
    /// `NULL` that was looked at a `NULL`.
    pub(super) before: String,
    /// The word shown while the editor is empty, for what the cell then becomes or stays.
    pub word: &'static str,
    pub text: TextEdit,
}

impl Field {
    /// Whether it holds something else than the cell.
    pub(super) fn is_changed(&self) -> bool {
        let is_kept = matches!(self.outcome(false), Ok(Outcome::Keep));
        self.text.is_composing() || self.typed().is_some() || !is_kept
    }

    /// Which way the editor grows from its cell.
    pub(super) fn growth(&self) -> Growth {
        self.fitted.map(|(_, growth)| growth).unwrap_or_default()
    }
}

/// What the editor opens with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Begin {
    /// The value of the cell.
    Value,
    /// This text in its place, which was typed on the grid.
    Typed(String),
    /// The value of the cell, or what its editor holds, in the larger editor.
    Large,
}

/// Why a value of `class` and `type_name` cannot be empty text, and the way out of an editor that
/// was emptied.
fn never_empty(class: TypeClass, type_name: &str, nullable: bool) -> String {
    let subject = match class {
        TypeClass::Number => "A number".to_owned(),
        TypeClass::Bool => "A boolean".to_owned(),
        TypeClass::DateTime => "A date or time".to_owned(),
        TypeClass::Json => "A JSON value".to_owned(),
        TypeClass::Uuid => "A UUID".to_owned(),
        _ => format!("A value of the type {type_name}"),
    };
    let instead = if nullable {
        "Use Set NULL."
    } else {
        "Press Escape to keep the value before."
    };
    format!("{subject} cannot be empty. {instead}")
}

impl TableTab {
    /// Whether the column `column` of the page takes empty text: a domain only when the type behind
    /// it, which is the one the page names, does.
    pub(super) fn takes_empty_text(&self, column: &Column) -> bool {
        let own = self.column_info(&column.name).map_or(&column.ty, |c| &c.type_name);
        let takes = |type_name: &str| self.dialect.takes_empty_text(type_name, column.class);
        takes(own) && takes(&column.ty)
    }

    /// The editor for the cell `at`, or why its value cannot be edited in place.
    pub(super) fn field(&self, at: CellAt, begin: Begin) -> Result<Field, String> {
        self.check_column(at.column)?;
        let state = self.cell(at.row, at.column);
        if matches!(state, CellState::Deleted(_)) {
            return Err(sentence(ChangeError::RowDeleted));
        }
        let column = self.grid.shown_columns().get(at.column).ok_or(NOT_LOADED)?;
        let info = self.column_info(&column.name);
        let type_name = info.map_or(&column.ty, |c| &c.type_name);
        let nullable = info.is_none_or(|c| c.nullable);
        let takes_empty = self.takes_empty_text(column);
        let row = self.any_rows(at.row..at.row + 1)?.pop().ok_or(NOT_LOADED)?;
        let value = state.value();
        let (before, word) = match value {
            CellValue::Null => ("", "NULL"),
            CellValue::Default => ("", "DEFAULT"),
            CellValue::Text(text) => (text, "EMPTY"),
        };
        let form = self.form(column);
        let labels = info.map(|c| c.enum_values.as_slice()).unwrap_or_default();
        let mut choices = Choices::new(form, labels, nullable);
        let listed = choices.as_mut().and_then(|choices| match value {
            CellValue::Text(text) => choices.hold(Some(text)).map(str::to_owned),
            CellValue::Null => choices.hold(None).map(str::to_owned),
            CellValue::Default => None,
        });
        let reference = match (&choices, &self.structure) {
            (None, Some(structure)) => Reference::of(structure, &column.name),
            _ => None,
        };
        let can_be_large = choices.is_none() && reference.is_none() && large::is_long(column.class);
        let shown = match &begin {
            Begin::Typed(typed) => typed.len(),
            Begin::Value | Begin::Large => before.len(),
        };
        let large = begin == Begin::Large || (can_be_large && shown > MAX_BYTES);
        if large && !can_be_large {
            return Err(large::NONE.to_owned());
        }
        let limit = if can_be_large { large::MAX_BYTES } else { MAX_BYTES };
        if before.len() > limit {
            return Err(format!(
                "The value is too large to edit here: {} KB",
                before.len().div_ceil(1024)
            ));
        }
        let before = listed.unwrap_or_else(|| before.to_owned());
        let mut text = TextEdit::new(match begin {
            Begin::Value | Begin::Large => before.clone(),
            Begin::Typed(typed) => typed,
        });
        if choices.is_some() && text.text == before {
            text.set_selection(0, before.len());
        }
        text.focused = true;
        Ok(Field {
            id: self.edits.opened + 1,
            opened_at: at.row,
            seen: true,
            fitted: None,
            never_empty: (!takes_empty).then(|| never_empty(column.class, type_name, nullable)),
            form,
            class: column.class,
            choices,
            reference,
            large,
            apart: None,
            row,
            column: column.name.clone(),
            before,
            word,
            text,
        })
    }

    /// Closes the editor with the value `id` of its list, for a click on it: the place of a choice, or
    /// the key of a row.
    pub fn choose(&mut self, id: &str) -> Result<bool, String> {
        if let Some(field) = &mut self.edits.field {
            field.text.finish_composition();
            let typed = typed(&field.text, &field.before);
            if let Some(choices) = &mut field.choices {
                if let Ok(at) = id.parse() {
                    choices.go_to(at, typed);
                }
            } else if let Some(reference) = &mut field.reference {
                reference.choose(id);
            }
        }
        self.finish_edit(Then::Stay)
    }

    /// Marks the next value the editor lists, or the one before; `false` when it lists none.
    pub fn step_choice(&mut self, down: bool) -> bool {
        let Some(field) = &mut self.edits.field else {
            return false;
        };
        let typed = typed(&field.text, &field.before);
        if let Some(choices) = &mut field.choices {
            choices.step(down, typed);
        } else if let Some(reference) = &mut field.reference {
            reference.step(down, typed, field.form);
        } else {
            return false;
        }
        true
    }
}
