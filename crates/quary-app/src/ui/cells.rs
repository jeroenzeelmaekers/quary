//! How a grid cell shows a value the server sent: `NULL` told apart from text, numbers in the
//! monospaced face, and each type class in its own colour.

use quary_core::grid;
use quary_core::type_class::TypeClass;
use rune_kit::Cell;

use super::theme::TypeColors;

/// The word a `NULL` cell shows.
pub const NULL: &str = "NULL";

/// The cell for `value`, from a column of `class`; `None` is SQL `NULL`.
pub fn value(colors: &TypeColors, class: TypeClass, value: Option<&str>) -> Cell {
    match value {
        None => Cell::text(NULL).color(colors.null),
        Some(v) if class == TypeClass::Number => Cell::text(v).mono().color(colors.number),
        Some(v) => Cell::text(grid::display(v)).color(colors.of(class)),
    }
}
