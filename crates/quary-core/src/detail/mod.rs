//! One row of a grid with every value in full, as the row detail panel lists it: fields narrowed by
//! a search, each with its value in pieces. Only laying out JSON and searching read values through,
//! and both stop at a fixed number of bytes for a row.

mod json;
mod value;

use std::ops::Range;
use std::sync::Arc;

use crate::grid::{Column, Row};
use crate::type_class::TypeClass;

pub use json::Token;
use value::Found;
pub use value::{Layout, Piece, Place, is_long, size};

/// The bytes of a row's JSON that are laid out.
const LAID_OUT: usize = 1 << 18;
/// The bytes of a row's values that are searched.
const SEARCHED: usize = 1 << 19;

/// A column of the row.
#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub ty: String,
    pub class: TypeClass,
    /// `None` for `NULL`.
    layout: Option<Layout>,
}

impl Field {
    /// Whether its JSON is shown as it was sent, because it is too large, or nested too deep, to lay
    /// out.
    pub fn is_too_large(&self) -> bool {
        self.layout.as_ref().is_some_and(Layout::is_too_large)
    }
}

/// A row, which it shares with its grid.
#[derive(Clone, Debug)]
pub struct RowDetail {
    row: Arc<Row>,
    pub fields: Vec<Field>,
}

impl RowDetail {
    pub fn new(row: Arc<Row>, columns: &[Column]) -> RowDetail {
        let mut budget = LAID_OUT;
        let fields = columns
            .iter()
            .enumerate()
            .map(|(c, column)| Field {
                name: column.name.clone(),
                ty: column.ty.clone(),
                class: column.class,
                layout: row
                    .get(c)
                    .and_then(|value| value.as_deref())
                    .map(|value| Layout::new(value, column.class, &mut budget)),
            })
            .collect();
        RowDetail { row, fields }
    }

    /// The value of the field `field` as the server sent it.
    pub fn value(&self, field: usize) -> Option<&str> {
        self.row.get(field)?.as_deref()
    }

    /// The piece `index` of a value; `None` for `NULL`.
    pub fn piece(&self, field: usize, index: usize) -> Option<Piece> {
        let f = self.fields.get(field)?;
        Some(f.layout.as_ref()?.piece(self.value(field)?, f.class, index))
    }

    /// How many pieces the value of the field has; none for `NULL`.
    pub fn pieces(&self, field: usize) -> usize {
        let layout = self.fields.get(field).and_then(|f| f.layout.as_ref());
        let pieces = layout.zip(self.value(field));
        pieces.map_or(0, |(layout, value)| layout.pieces(value))
    }

    /// How many lines the pieces `wanted` of a value take before any of them wraps, where that is
    /// known without reading it through.
    pub fn lines(&self, field: usize, wanted: Range<usize>) -> Option<usize> {
        let layout = self.fields.get(field)?.layout.as_ref()?;
        layout.lines(self.value(field)?, wanted)
    }

    /// What the value of the field holds between two places of what is shown of it: all of it as
    /// the server sent it, and part of it without the marks.
    pub fn copied(&self, field: usize, from: Place, to: Place) -> Option<String> {
        let f = self.fields.get(field)?;
        Some(f.layout.as_ref()?.copied(self.value(field)?, f.class, from, to))
    }

    /// The fields whose name or value holds `query`, ignoring case; all of them for an empty one.
    /// The shortest values are searched first, so that a long one keeps no other from it.
    pub fn listing(&self, query: &str) -> Listing {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Listing {
                fields: (0..self.fields.len()).collect(),
                is_partial: false,
            };
        }
        let mut by_length: Vec<usize> = (0..self.fields.len()).collect();
        by_length.sort_by_key(|field| self.value(*field).map_or(0, str::len));
        let mut listing = Listing::default();
        let mut left = SEARCHED;
        for field in by_length {
            match self.find(field, &query, &mut left) {
                Found::Yes => listing.fields.push(field),
                Found::No => {}
                Found::NotAllRead => listing.is_partial = true,
            }
        }
        listing.fields.sort_unstable();
        listing
    }

    fn find(&self, field: usize, query: &str, left: &mut usize) -> Found {
        let f = &self.fields[field];
        if f.name.to_lowercase().contains(query) {
            return Found::Yes;
        }
        match f.layout.as_ref().zip(self.value(field)) {
            Some((layout, value)) => layout.find(value, f.class, query, left),
            None if query == "null" => Found::Yes,
            None => Found::No,
        }
    }
}

/// The fields a search kept, by their columns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub fields: Vec<usize>,
    /// Whether a long value was not searched, or not to its end.
    pub is_partial: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::Grid;

    fn grid(columns: &[(&str, TypeClass)], rows: &[&[Option<&str>]]) -> Grid {
        let mut grid = Grid::default();
        let columns = columns.iter().enumerate();
        grid.begin(
            columns
                .map(|(i, (name, class))| Column::new(i, name, "type", *class))
                .collect(),
        );
        let rows: Vec<Row> = rows
            .iter()
            .map(|row| row.iter().map(|value| value.map(Box::from)).collect())
            .collect();
        grid.push(rows);
        grid
    }

    fn detail(columns: &[(&str, TypeClass)], values: &[Option<&str>]) -> RowDetail {
        let grid = grid(columns, &[values]);
        RowDetail::new(grid.shared_row(0).expect("it has a row"), &grid.columns)
    }

    fn order() -> RowDetail {
        let log = "entry\n".repeat(800);
        detail(
            &[
                ("Name", TypeClass::Text),
                ("note", TypeClass::Text),
                ("paid", TypeClass::Bool),
                ("log", TypeClass::Text),
            ],
            &[Some("Walnut Desk"), None, Some("t"), Some(log.as_str())],
        )
    }

    #[test]
    fn every_field_is_listed_and_has_the_pieces_of_its_value() {
        let detail = order();
        assert_eq!(detail.listing("").fields, [0, 1, 2, 3]);
        let pieces: Vec<usize> = (0..5).map(|field| detail.pieces(field)).collect();
        assert_eq!(pieces, [1, 0, 1, 3, 0]);
    }

    #[test]
    fn a_search_looks_in_names_and_values_whatever_their_case() {
        let detail = order();
        let found = |query: &str| detail.listing(query).fields;
        assert_eq!(found("NAME"), [0]);
        assert_eq!(found("walnut"), [0]);
        assert_eq!(found(" desk "), [0]);
        assert_eq!(found("true"), [2]);
        assert_eq!(found("Null"), [1]);
        assert_eq!(found("no"), [1]);
        assert_eq!(found("entry"), [3]);
        assert_eq!(found("a"), [0, 2]);
        assert!(found("absent").is_empty());
    }

    #[test]
    fn a_search_says_when_it_did_not_read_a_long_value_to_its_end() {
        let long = format!("{}needle", "a".repeat(SEARCHED));
        let columns = [("a", TypeClass::Text), ("b", TypeClass::Text)];
        let detail = detail(&columns, &[Some(long.as_str()), Some("x")]);
        let listing = detail.listing("needle");
        assert!(listing.fields.is_empty() && listing.is_partial);
        assert!(!detail.listing("a").is_partial);
    }

    #[test]
    fn a_long_value_does_not_keep_a_short_one_from_the_search() {
        let long = "a".repeat(SEARCHED + 1);
        let columns = [("long", TypeClass::Text), ("state", TypeClass::Text)];
        let listing = detail(&columns, &[Some(long.as_str()), Some("paid")]).listing("paid");
        assert_eq!(listing.fields, [1]);
        assert!(listing.is_partial);
    }

    #[test]
    fn a_search_reads_values_as_they_are_shown() {
        let columns = [("data", TypeClass::Json), ("file", TypeClass::Binary)];
        let detail = detail(&columns, &[Some(r#"{"a":1}"#), Some("\\x89504e47")]);
        assert_eq!(detail.listing(r#""a": 1"#).fields, [0]);
        assert_eq!(detail.listing("89 50").fields, [1]);
        assert_eq!(detail.listing("PNG").fields, [1]);
    }

    #[test]
    fn null_and_empty_text_are_told_apart() {
        let detail = detail(&[("a", TypeClass::Text), ("b", TypeClass::Text)], &[None, Some("")]);
        assert_eq!(detail.piece(0, 0), None);
        assert_eq!(detail.piece(1, 0), Some(Piece::default()));
    }
}
