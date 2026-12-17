use quary_core::object::ObjectKind;
use quary_core::schema::{Generated, Identity, ReferentialAction, TriggerEvent, TriggerTiming};
use quary_core::type_class::TypeClass;

use crate::types::oid_class;

/// The kind behind a code the object list writes: the catalog it came from (`r` relation, `p`
/// routine, `t` type, `x` extension) then that catalog's own kind letter.
pub fn object_kind(code: &str) -> Option<ObjectKind> {
    Some(match code {
        "rr" => ObjectKind::Table,
        "rp" => ObjectKind::PartitionedTable,
        "rf" => ObjectKind::ForeignTable,
        "rv" => ObjectKind::View,
        "rm" => ObjectKind::MaterializedView,
        "rS" => ObjectKind::Sequence,
        "pf" => ObjectKind::Function,
        "pp" => ObjectKind::Procedure,
        "te" => ObjectKind::Enum,
        "tc" => ObjectKind::Composite,
        "td" => ObjectKind::Domain,
        "x" => ObjectKind::Extension,
        _ => return None,
    })
}

/// The `relkind` a view's definition is looked up by.
pub fn view_relkind(kind: ObjectKind) -> Option<&'static str> {
    match kind {
        ObjectKind::View => Some("v"),
        ObjectKind::MaterializedView => Some("m"),
        _ => None,
    }
}

/// A column's class from its type, a domain's base type standing in for the domain.
pub fn column_class(oid: u32, category: &str) -> TypeClass {
    match category {
        "A" => TypeClass::Array,
        "E" => TypeClass::Enum,
        _ => oid_class(oid),
    }
}

/// Whether `ORDER BY` can sort a column of `class` whose type, or whose array's element type,
/// `has_btree` says has a default btree operator class. `json` has none but is compared as
/// `jsonb`.
pub fn orderable(class: TypeClass, has_btree: bool) -> bool {
    has_btree || class == TypeClass::Json
}

pub fn identity(code: &str) -> Option<Identity> {
    match code {
        "a" => Some(Identity::Always),
        "d" => Some(Identity::ByDefault),
        _ => None,
    }
}

/// The generation of a column whose `attgenerated` is `code`, computed by `expression`.
pub fn generated(code: &str, expression: Option<&str>) -> Option<Generated> {
    let stored = match code {
        "s" => true,
        "v" => false,
        _ => return None,
    };
    Some(Generated {
        expression: expression.unwrap_or_default().to_owned(),
        stored,
    })
}

pub fn referential_action(code: &str) -> ReferentialAction {
    match code {
        "r" => ReferentialAction::Restrict,
        "c" => ReferentialAction::Cascade,
        "n" => ReferentialAction::SetNull,
        "d" => ReferentialAction::SetDefault,
        _ => ReferentialAction::NoAction,
    }
}

const ROW: i32 = 1 << 0;
const BEFORE: i32 = 1 << 1;
const INSERT: i32 = 1 << 2;
const DELETE: i32 = 1 << 3;
const UPDATE: i32 = 1 << 4;
const TRUNCATE: i32 = 1 << 5;
const INSTEAD: i32 = 1 << 6;

/// A trigger's `tgtype` bits, as `pg_trigger.h` defines them: when it fires, on what, and
/// whether once per row.
pub fn trigger_type(bits: i32) -> (TriggerTiming, Vec<TriggerEvent>, bool) {
    let timing = if bits & INSTEAD != 0 {
        TriggerTiming::InsteadOf
    } else if bits & BEFORE != 0 {
        TriggerTiming::Before
    } else {
        TriggerTiming::After
    };
    let events = [
        (INSERT, TriggerEvent::Insert),
        (UPDATE, TriggerEvent::Update),
        (DELETE, TriggerEvent::Delete),
        (TRUNCATE, TriggerEvent::Truncate),
    ]
    .into_iter()
    .filter(|(bit, _)| bits & bit != 0)
    .map(|(_, event)| event)
    .collect();
    (timing, events, bits & ROW != 0)
}

/// Whether a trigger whose `tgenabled` is `code` fires; `D` is disabled.
pub fn trigger_enabled(code: &str) -> bool {
    code != "D"
}

/// A count the server reports as a signed number, `None` when it is negative or absent.
pub fn count(value: Option<i64>) -> Option<u64> {
    value.and_then(|n| u64::try_from(n).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_code_names_its_kind() {
        let codes = [
            ("rr", ObjectKind::Table),
            ("rp", ObjectKind::PartitionedTable),
            ("rf", ObjectKind::ForeignTable),
            ("rv", ObjectKind::View),
            ("rm", ObjectKind::MaterializedView),
            ("rS", ObjectKind::Sequence),
            ("pf", ObjectKind::Function),
            ("pp", ObjectKind::Procedure),
            ("te", ObjectKind::Enum),
            ("tc", ObjectKind::Composite),
            ("td", ObjectKind::Domain),
            ("x", ObjectKind::Extension),
        ];
        for (code, kind) in codes {
            assert_eq!(object_kind(code), Some(kind), "{code}");
        }
        for unknown in ["", "r", "ri", "pa", "tb", "rs"] {
            assert_eq!(object_kind(unknown), None, "{unknown}");
        }
    }

    #[test]
    fn only_views_have_a_view_definition() {
        assert_eq!(view_relkind(ObjectKind::View), Some("v"));
        assert_eq!(view_relkind(ObjectKind::MaterializedView), Some("m"));
        assert_eq!(view_relkind(ObjectKind::Function), None);
        assert_eq!(view_relkind(ObjectKind::Table), None);
    }

    #[test]
    fn arrays_and_enums_are_known_by_category_and_the_rest_by_oid() {
        assert_eq!(column_class(1007, "A"), TypeClass::Array);
        assert_eq!(column_class(90_001, "E"), TypeClass::Enum);
        assert_eq!(column_class(23, "N"), TypeClass::Number);
        assert_eq!(column_class(1043, "S"), TypeClass::Text);
        assert_eq!(column_class(600, "G"), TypeClass::Other);
    }

    #[test]
    fn identity_and_generation_codes() {
        assert_eq!(identity("a"), Some(Identity::Always));
        assert_eq!(identity("d"), Some(Identity::ByDefault));
        assert_eq!(identity(""), None);
        assert_eq!(
            generated("s", Some("(a * 2)")),
            Some(Generated {
                expression: "(a * 2)".to_owned(),
                stored: true
            })
        );
        assert_eq!(generated("v", None).map(|g| g.stored), Some(false));
        assert_eq!(generated("", Some("now()")), None);
    }

    #[test]
    fn referential_action_codes() {
        assert_eq!(referential_action("a"), ReferentialAction::NoAction);
        assert_eq!(referential_action("r"), ReferentialAction::Restrict);
        assert_eq!(referential_action("c"), ReferentialAction::Cascade);
        assert_eq!(referential_action("n"), ReferentialAction::SetNull);
        assert_eq!(referential_action("d"), ReferentialAction::SetDefault);
        assert_eq!(referential_action(" "), ReferentialAction::NoAction);
    }

    #[test]
    fn trigger_bits_decode_as_postgres_defines_them() {
        assert_eq!(
            trigger_type(ROW | BEFORE | UPDATE),
            (TriggerTiming::Before, vec![TriggerEvent::Update], true)
        );
        assert_eq!(
            trigger_type(INSERT | DELETE | TRUNCATE),
            (
                TriggerTiming::After,
                vec![TriggerEvent::Insert, TriggerEvent::Delete, TriggerEvent::Truncate],
                false
            )
        );
        assert_eq!(
            trigger_type(ROW | INSTEAD | INSERT | UPDATE),
            (
                TriggerTiming::InsteadOf,
                vec![TriggerEvent::Insert, TriggerEvent::Update],
                true
            )
        );
        assert!(trigger_enabled("O") && trigger_enabled("A") && trigger_enabled("R"));
        assert!(!trigger_enabled("D"));
    }

    #[test]
    fn negative_or_missing_counts_are_unknown() {
        assert_eq!(count(Some(42)), Some(42));
        assert_eq!(count(Some(0)), Some(0));
        assert_eq!(count(Some(-1)), None);
        assert_eq!(count(None), None);
    }
}
