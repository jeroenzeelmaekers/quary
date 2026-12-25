//! Preferences and remembered interface state, as two versioned JSON documents.
//!
//! [`Settings`] holds what the user chooses (page size, row cap, the grid's density and stripes,
//! the editor's font size and typing aids, appearance, accent, keymap overrides). [`UiState`]
//! holds what the interface remembers per connection (column widths, hidden columns and column
//! order per table, pinned and recent objects, sidebar expansion).
//!
//! Both are read leniently by [`decode`]: a missing or mistyped value takes its default on its
//! own, numbers are clamped to their range, unknown keys are kept and written back by
//! [`encode`], and an older version is upgraded through the document's [`Migration`] steps.
//! [`encode_onto`] writes only what changed over what was read, so a value this build cannot read
//! stays in the file until it is set. Only bytes that are not a JSON object at all are refused, and
//! [`load`] then asks the [`Storage`] to set them aside instead of overwriting them.
//!
//! Nothing here starts a thread or names a folder: [`Storage`] is the one seam to the disk, and
//! [`Debounce`] and [`Backoff`] take the time as an argument.
//!
//! [`Storage`]: crate::storage::Storage

mod backoff;
mod debounce;
mod document;
mod settings;
mod store;
mod ui_state;

pub use backoff::Backoff;
pub use debounce::Debounce;
pub use document::{
    Decoded, Document, Fields, Migration, NotADocument, Object, Stored, decode, encode, encode_onto, rebase,
};
pub use settings::{Accent, Appearance, Density, Settings};
pub use store::{Loaded, Origin, load, save};
pub use ui_state::{ConnectionState, TableState, UiState};
