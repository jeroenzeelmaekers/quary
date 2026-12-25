//! Quary's icon set: one [`Icon`] for every object kind, action, type class and state the
//! interface draws. Each is a 16 pt outline with a 1.2 pt stroke in `currentColor`, drawn by
//! Rune's vector renderer, so it takes the colour its element gives it and stays sharp at any
//! scale. `docs/design.md` ("Icons") says why the set is drawn here rather than taken from
//! SF Symbols. Native menus and type-class headers are still to come, so some of it goes unread
//! for now.

#![allow(dead_code)]

use quary_core::object::ObjectKind;
use quary_core::type_class::TypeClass;
use rune::{El, icon};

use super::Theme;

/// Which part of the interface an icon belongs to, for the gallery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    Objects,
    Actions,
    Types,
    States,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::Objects, Group::Actions, Group::Types, Group::States];

    pub fn title(self) -> &'static str {
        match self {
            Group::Objects => "Objects",
            Group::Actions => "Actions",
            Group::Types => "Types",
            Group::States => "States",
        }
    }
}

macro_rules! icon_set {
    (@body raw $body:literal) => { $body };
    (@body stroked $body:literal) => {
        concat!(
            r#"<g fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            "</g>"
        )
    };
    ($($variant:ident $group:ident $label:literal $symbol:literal $style:ident $body:literal;)*) => {
        /// An icon the interface draws.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon {
            $($variant,)*
        }

        impl Icon {
            /// Every icon, grouped as the gallery shows them.
            pub const ALL: &'static [Icon] = &[$(Icon::$variant,)*];

            /// The vector drawing, for components that take a `&'static rune::Icon`.
            pub fn svg(self) -> &'static rune::Icon {
                match self {
                    $(Icon::$variant => {
                        static SVG: rune::Icon = rune::Icon {
                            name: concat!("quary-", stringify!($variant)),
                            view: 16.0,
                            body: icon_set!(@body $style $body),
                        };
                        &SVG
                    })*
                }
            }

            /// What VoiceOver reads for the icon.
            pub fn label(self) -> &'static str {
                match self {
                    $(Icon::$variant => $label,)*
                }
            }

            /// The SF Symbol that means the same, for native menus, which draw with the system's
            /// symbols.
            pub fn sf_symbol(self) -> &'static str {
                match self {
                    $(Icon::$variant => $symbol,)*
                }
            }

            pub fn group(self) -> Group {
                match self {
                    $(Icon::$variant => Group::$group,)*
                }
            }
        }
    };
}

icon_set! {
    Database Objects "Database" "cylinder" raw
        r#"<ellipse cx="8" cy="4" rx="5" ry="1.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M3 4V12C3 13 5.2 13.8 8 13.8S13 13 13 12V4M3 8C3 9 5.2 9.8 8 9.8S13 9 13 8" stroke="currentColor" stroke-width="1.2" fill="none"/>"#;
    Schema Objects "Schema" "folder" stroked
        r#"<path d="M2 4.5C2 3.7 2.7 3 3.5 3H6.2L7.7 4.5H12.5C13.3 4.5 14 5.2 14 6V11.5C14 12.3 13.3 13 12.5 13H3.5C2.7 13 2 12.3 2 11.5Z"/>"#;
    Table Objects "Table" "tablecells" raw
        r#"<rect x="2.5" y="3" width="11" height="10" rx="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M2.5 6.5H13.5M6.5 6.5V13" stroke="currentColor" stroke-width="1.2"/>"#;
    View Objects "View" "eye" raw
        r#"<path d="M1.5 8C3 5 5.3 3.5 8 3.5S13 5 14.5 8C13 11 10.7 12.5 8 12.5S3 11 1.5 8Z" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="8" cy="8" r="2" stroke="currentColor" stroke-width="1.2" fill="none"/>"#;
    MaterializedView Objects "Materialized view" "eye.square" stroked
        r#"<rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M4.25 8C5.1 6.5 6.4 5.75 8 5.75S10.9 6.5 11.75 8C10.9 9.5 9.6 10.25 8 10.25S5.1 9.5 4.25 8Z"/><circle cx="8" cy="8" r="0.9"/>"#;
    Column Objects "Column" "rectangle.split.3x1" stroked
        r#"<rect x="2.5" y="3" width="11" height="10" rx="1.5"/><path d="M6.25 3V13M9.75 3V13"/>"#;
    Index Objects "Index" "list.bullet.indent" stroked
        r#"<path d="M6 4.5H13M6 8H13M6 11.5H13"/><circle cx="3.25" cy="4.5" r="0.5"/><circle cx="3.25" cy="8" r="0.5"/><circle cx="3.25" cy="11.5" r="0.5"/>"#;
    Trigger Objects "Trigger" "bolt" stroked
        r#"<path d="M9 1.75L3.75 9H8L7 14.25L12.25 7H8Z"/>"#;
    Function Objects "Function" "function" stroked
        r#"<path d="M11 3.25C9.5 2.6 8.2 3.2 7.9 4.75L6.1 11.25C5.8 12.8 4.5 13.4 3 12.75M5 7H10.5"/>"#;
    Procedure Objects "Procedure" "doc.text" stroked
        r#"<path d="M4 2.5H9.75L12.25 5V13.5H4Z"/><path d="M6 7.5H10.25M6 9.75H10.25M6 12H8.75"/>"#;
    Sequence Objects "Sequence" "chart.bar" stroked
        r#"<path d="M3.5 13V10M8 13V6.5M12.5 13V3"/>"#;
    Type Objects "Type" "t.square" stroked
        r#"<rect x="2.5" y="2.5" width="11" height="11" rx="2"/><path d="M5.5 5.75H10.5M8 5.75V10.75"/>"#;
    Extension Objects "Extension" "puzzlepiece.extension" stroked
        r#"<path d="M3 5.5H6V4.75A1.75 1.75 0 0 1 9.5 4.75V5.5H12.5V8.25H11.75A1.75 1.75 0 0 0 11.75 11.75H12.5V13.5H3Z"/>"#;
    Run Actions "Run" "play" stroked
        r#"<path d="M5 3.25V12.75L12.75 8Z"/>"#;
    Stop Actions "Stop" "stop" stroked
        r#"<rect x="3.5" y="3.5" width="9" height="9" rx="1.5"/>"#;
    Refresh Actions "Refresh" "arrow.clockwise" stroked
        r#"<path d="M13 8A5 5 0 1 1 11.54 4.46M11.75 1.75V4.75H8.75"/>"#;
    Filter Actions "Filter" "line.3.horizontal.decrease" stroked
        r#"<path d="M2.5 4.5H13.5M4.5 8H11.5M6.5 11.5H9.5"/>"#;
    SortAscending Actions "Sort ascending" "arrow.up" stroked
        r#"<path d="M5 13V3M2.5 5.5L5 3L7.5 5.5M9.5 5H11M9.5 8.5H12.5M9.5 12H14"/>"#;
    SortDescending Actions "Sort descending" "arrow.down" stroked
        r#"<path d="M5 3V13M2.5 10.5L5 13L7.5 10.5M9.5 4H14M9.5 7.5H12.5M9.5 11H11"/>"#;
    Add Actions "Add" "plus" stroked
        r#"<path d="M8 3V13M3 8H13"/>"#;
    Remove Actions "Remove" "minus" stroked
        r#"<path d="M3 8H13"/>"#;
    AddRow Actions "Add row" "plus.rectangle" stroked
        r#"<rect x="2.5" y="2.5" width="11" height="5" rx="1.25"/><path d="M8 9.5V14.25M5.6 11.9H10.4"/>"#;
    DeleteRow Actions "Delete row" "minus.rectangle" stroked
        r#"<rect x="2.5" y="2.5" width="11" height="5" rx="1.25"/><path d="M5.6 11.9H10.4"/>"#;
    Commit Actions "Commit" "checkmark" stroked
        r#"<path d="M3 8.5L6.5 12L13 4.5"/>"#;
    Discard Actions "Discard" "arrow.uturn.backward" stroked
        r#"<path d="M6 3.5L3 6.5L6 9.5M3 6.5H10A3 3 0 0 1 10 12.5H7"/>"#;
    Connect Actions "Connect" "powerplug" stroked
        r#"<path d="M5.75 2.5V5.5M10.25 2.5V5.5M3.75 5.5H12.25V7.75A4.25 4.25 0 0 1 3.75 7.75ZM8 12V14.5"/>"#;
    Disconnect Actions "Disconnect" "eject" stroked
        r#"<path d="M8 3.25L13 9.25H3ZM3 12.5H13"/>"#;
    Copy Actions "Copy" "doc.on.doc" stroked
        r#"<rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 3.5A1 1 0 0 0 9.5 2.5H3.5A1 1 0 0 0 2.5 3.5V9.5A1 1 0 0 0 3.5 10.5"/>"#;
    Export Actions "Export" "square.and.arrow.up" stroked
        r#"<path d="M8 9.5V2.25M5.25 5L8 2.25L10.75 5M5.5 7.25H4A1 1 0 0 0 3 8.25V13A1 1 0 0 0 4 14H12A1 1 0 0 0 13 13V8.25A1 1 0 0 0 12 7.25H10.5"/>"#;
    Import Actions "Import" "square.and.arrow.down" stroked
        r#"<path d="M8 2.25V9.5M5.25 6.75L8 9.5L10.75 6.75M5.5 7.25H4A1 1 0 0 0 3 8.25V13A1 1 0 0 0 4 14H12A1 1 0 0 0 13 13V8.25A1 1 0 0 0 12 7.25H10.5"/>"#;
    Pin Actions "Pin" "pin" stroked
        r#"<path d="M5.75 2.5H10.25M6.75 2.5V6.25L4.5 9.25H11.5L9.25 6.25V2.5M8 9.25V14"/>"#;
    Search Actions "Search" "magnifyingglass" stroked
        r#"<circle cx="7" cy="7" r="4.25"/><path d="M10.1 10.1L13.5 13.5"/>"#;
    Settings Actions "Settings" "gearshape" stroked
        r#"<circle cx="8" cy="8" r="4.25"/><circle cx="8" cy="8" r="1.75"/><path d="M8 1.75V3.75M8 12.25V14.25M1.75 8H3.75M12.25 8H14.25M3.58 3.58L5 5M11 11L12.42 12.42M3.58 12.42L5 11M11 5L12.42 3.58"/>"#;
    Sidebar Actions "Sidebar" "sidebar.left" stroked
        r#"<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="M6 3V13"/>"#;
    RowDetail Actions "Row detail" "sidebar.right" stroked
        r#"<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="M10 3V13"/>"#;
    Panel Actions "Panel" "rectangle.bottomthird.inset.filled" stroked
        r#"<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="M2 9.5H14"/>"#;
    Console Actions "Console" "terminal" stroked
        r#"<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="M4.75 6.25L6.75 8L4.75 9.75M8.25 10H11.25"/>"#;
    Text Types "Text" "text.alignleft" stroked
        r#"<path d="M3 4.5H13M3 8H13M3 11.5H9.5"/>"#;
    Number Types "Number" "number" stroked
        r#"<path d="M6.5 2.5L5.5 13.5M10.5 2.5L9.5 13.5M3 6H13.5M2.5 10H13"/>"#;
    Bool Types "Boolean" "switch.2" stroked
        r#"<rect x="1.75" y="4.5" width="12.5" height="7" rx="3.5"/><circle cx="10.75" cy="8" r="1.75"/>"#;
    Date Types "Date and time" "calendar" stroked
        r#"<rect x="2.5" y="3.5" width="11" height="10" rx="1.5"/><path d="M2.5 6.75H13.5M5.5 2V4.5M10.5 2V4.5"/>"#;
    Json Types "JSON" "curlybraces" stroked
        r#"<path d="M5.5 2.75C4.25 2.75 4 3.4 4 4.5V6.5C4 7.4 3.5 8 2.5 8C3.5 8 4 8.6 4 9.5V11.5C4 12.6 4.25 13.25 5.5 13.25M10.5 2.75C11.75 2.75 12 3.4 12 4.5V6.5C12 7.4 12.5 8 13.5 8C12.5 8 12 8.6 12 9.5V11.5C12 12.6 11.75 13.25 10.5 13.25"/>"#;
    Binary Types "Binary" "memorychip" stroked
        r#"<rect x="3" y="4" width="3.5" height="8" rx="1.75"/><path d="M10.5 4V12M9 5.5L10.5 4"/>"#;
    Uuid Types "UUID" "barcode" stroked
        r#"<path d="M2.5 3.5V12.5M4.75 3.5V12.5M7.5 3.5V12.5M9.5 3.5V12.5M12.25 3.5V12.5M13.75 3.5V12.5"/>"#;
    Array Types "Array" "square.stack" stroked
        r#"<path d="M5.5 3H3.5V13H5.5M10.5 3H12.5V13H10.5"/>"#;
    Warning States "Warning" "exclamationmark.triangle" stroked
        r#"<path d="M8 2.5L14 13.25H2ZM8 6.5V9.5"/><circle cx="8" cy="11.4" r="0.35"/>"#;
    Error States "Error" "xmark.circle" stroked
        r#"<circle cx="8" cy="8" r="5.75"/><path d="M5.9 5.9L10.1 10.1M10.1 5.9L5.9 10.1"/>"#;
    Key States "Primary key" "key" stroked
        r#"<circle cx="5" cy="8" r="2.75"/><path d="M7.75 8H14M11.5 8V10.5M13.5 8V10"/>"#;
    ForeignKey States "Foreign key" "arrow.up.right.square" stroked
        r#"<circle cx="4.5" cy="5.5" r="2.25"/><path d="M6.75 5.5H12.5M10.75 5.5V7.25M5.5 12H13M11 10L13 12L11 14"/>"#;
    Null States "Null" "circle.slash" stroked
        r#"<circle cx="8" cy="8" r="5.5"/><path d="M4.1 11.9L11.9 4.1"/>"#;
    Lock States "Locked" "lock" stroked
        r#"<rect x="3.5" y="7" width="9" height="6.5" rx="1.5"/><path d="M5.5 7V5A2.5 2.5 0 0 1 10.5 5V7"/>"#;
    Link States "Link" "link" stroked
        r#"<path d="M7 9A2.5 2.5 0 0 0 10.5 9L12.5 7A2.5 2.5 0 0 0 9 3.5L8.25 4.25M9 7A2.5 2.5 0 0 0 5.5 7L3.5 9A2.5 2.5 0 0 0 7 12.5L7.75 11.75"/>"#;
}

impl Icon {
    /// The icon the sidebar and tabs show for an object.
    pub fn of_kind(kind: ObjectKind) -> Icon {
        match kind {
            ObjectKind::Table | ObjectKind::PartitionedTable | ObjectKind::ForeignTable => Icon::Table,
            ObjectKind::View => Icon::View,
            ObjectKind::MaterializedView => Icon::MaterializedView,
            ObjectKind::Function => Icon::Function,
            ObjectKind::Procedure => Icon::Procedure,
            ObjectKind::Sequence => Icon::Sequence,
            ObjectKind::Enum | ObjectKind::Composite | ObjectKind::Domain => Icon::Type,
            ObjectKind::Extension => Icon::Extension,
        }
    }

    /// The icon a column header shows for the class of its values.
    pub fn of_type(class: TypeClass) -> Icon {
        match class {
            TypeClass::Text => Icon::Text,
            TypeClass::Number => Icon::Number,
            TypeClass::Bool => Icon::Bool,
            TypeClass::DateTime => Icon::Date,
            TypeClass::Json => Icon::Json,
            TypeClass::Binary => Icon::Binary,
            TypeClass::Uuid => Icon::Uuid,
            TypeClass::Array => Icon::Array,
            TypeClass::Enum | TypeClass::Other => Icon::Type,
        }
    }

    /// The colour the icon draws in: the kit's status colours for a warning and an error, the
    /// kit's icon colour for everything else.
    pub fn tint(self, t: &Theme) -> rune::Color {
        match self {
            Icon::Warning => t.kit.c.warning.icon,
            Icon::Error => t.kit.c.danger.icon,
            _ => t.kit.c.icon_base,
        }
    }

    /// The icon at the theme's icon size and in its tint, labelled for VoiceOver.
    pub fn view(self, t: &Theme) -> El {
        icon(self.svg(), t.size.icon)
            .color(self.tint(t))
            .label_static(self.label())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_icon_has_its_own_name_label_and_symbol() {
        let names: HashSet<_> = Icon::ALL.iter().map(|i| i.svg().name).collect();
        let labels: HashSet<_> = Icon::ALL.iter().map(|i| i.label()).collect();
        let symbols: HashSet<_> = Icon::ALL.iter().map(|i| i.sf_symbol()).collect();
        assert_eq!(names.len(), Icon::ALL.len());
        assert_eq!(labels.len(), Icon::ALL.len());
        assert_eq!(symbols.len(), Icon::ALL.len());
        assert!(Icon::ALL.iter().all(|i| !i.label().is_empty()));
    }

    #[test]
    fn every_icon_is_a_16_point_drawing_in_the_current_colour() {
        for i in Icon::ALL {
            let svg = i.svg();
            assert_eq!(svg.view, 16.0, "{i:?}");
            assert!(svg.body.contains("currentColor"), "{i:?}");
            assert!(!svg.body.contains('#'), "{i:?} names its own colour");
        }
    }

    #[test]
    fn every_group_has_icons_and_the_set_lists_them_group_by_group() {
        let groups: Vec<Group> = Icon::ALL.iter().map(|i| i.group()).collect();
        let mut seen = groups.clone();
        seen.dedup();
        assert_eq!(seen, Group::ALL);
    }

    #[test]
    fn every_object_kind_and_type_class_has_an_icon() {
        let kinds = [
            ObjectKind::Table,
            ObjectKind::PartitionedTable,
            ObjectKind::ForeignTable,
            ObjectKind::View,
            ObjectKind::MaterializedView,
            ObjectKind::Function,
            ObjectKind::Procedure,
            ObjectKind::Sequence,
            ObjectKind::Enum,
            ObjectKind::Composite,
            ObjectKind::Domain,
            ObjectKind::Extension,
        ];
        for kind in kinds {
            assert_eq!(Icon::of_kind(kind).group(), Group::Objects, "{kind:?}");
        }
        assert_eq!(Icon::of_kind(ObjectKind::ForeignTable), Icon::Table);
        assert_eq!(Icon::of_kind(ObjectKind::View), Icon::View);
        assert_eq!(Icon::of_type(TypeClass::DateTime), Icon::Date);
        assert_eq!(Icon::of_type(TypeClass::Uuid), Icon::Uuid);
    }

    #[test]
    fn warnings_and_errors_draw_in_their_status_colours() {
        let t = Theme::new(false, rune::Color::WHITE);
        assert_eq!(Icon::Warning.tint(&t), t.kit.c.warning.icon);
        assert_eq!(Icon::Error.tint(&t), t.kit.c.danger.icon);
        assert_eq!(Icon::Table.tint(&t), t.kit.c.icon_base);
    }
}
