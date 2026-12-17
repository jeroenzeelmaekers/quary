//! Preferences and remembered interface state, as two versioned JSON documents.
//!
//! [`Settings`] holds what the user chooses (page size, row cap, density, font size, appearance,
//! keymap overrides). [`UiState`] holds what the interface remembers per connection (column
//! widths, hidden columns and column order per table, pinned and recent objects, sidebar
//! expansion).
//!
//! Both are read leniently by [`decode`]: a missing or mistyped value takes its default on its
//! own, numbers are clamped to their range, unknown keys are kept and written back by
//! [`encode`], and an older version is upgraded through the document's [`Migration`] steps. Only
//! bytes that are not a JSON object at all are refused, and [`load`] then asks the [`Storage`]
//! to set them aside instead of overwriting them.
//!
//! Nothing here starts a thread or names a folder: [`Storage`] is the one seam to the disk and
//! [`Debounce`] takes the time as an argument.

mod debounce;
mod document;
mod settings;
mod storage;
mod store;
mod ui_state;

pub use debounce::Debounce;
pub use document::{Decoded, Document, Fields, Migration, NotADocument, Object, decode, encode, rebase};
pub use settings::{Appearance, Density, Settings};
pub use storage::{FileStorage, MemoryStorage, Storage, StorageError};
pub use store::{Loaded, Origin, load, save};
pub use ui_state::{ConnectionState, TableState, UiState};
