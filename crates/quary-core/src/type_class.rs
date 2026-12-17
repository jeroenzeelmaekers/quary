//! What kind of value a column holds, whatever its database calls the type.

/// Drives alignment, rendering, editors and how a literal is written back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TypeClass {
    Number,
    Text,
    Bool,
    DateTime,
    Json,
    Binary,
    Uuid,
    Enum,
    Array,
    /// Anything else, and every column whose type the server did not report.
    #[default]
    Other,
}
