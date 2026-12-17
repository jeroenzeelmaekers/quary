//! Which [`TypeClass`] a Postgres type belongs to.

use postgres::types::{Kind, Type};
use quary_core::type_class::TypeClass;

/// Enums, arrays and domains are recognised by their kind, since their OIDs differ per database.
pub fn type_class(ty: &Type) -> TypeClass {
    match ty.kind() {
        Kind::Enum(_) => TypeClass::Enum,
        Kind::Array(_) => TypeClass::Array,
        Kind::Domain(base) => type_class(base),
        _ => oid_class(ty.oid()),
    }
}

/// The class of a built-in type by its OID in `pg_type`.
pub fn oid_class(oid: u32) -> TypeClass {
    const BOOL: u32 = 16;
    const BYTEA: u32 = 17;
    const CHAR: u32 = 18;
    const NAME: u32 = 19;
    const INT8: u32 = 20;
    const INT2: u32 = 21;
    const INT4: u32 = 23;
    const TEXT: u32 = 25;
    const OID: u32 = 26;
    const JSON: u32 = 114;
    const XML: u32 = 142;
    const FLOAT4: u32 = 700;
    const FLOAT8: u32 = 701;
    const MONEY: u32 = 790;
    const BPCHAR: u32 = 1042;
    const VARCHAR: u32 = 1043;
    const DATE: u32 = 1082;
    const TIME: u32 = 1083;
    const TIMESTAMP: u32 = 1114;
    const TIMESTAMPTZ: u32 = 1184;
    const INTERVAL: u32 = 1186;
    const TIMETZ: u32 = 1266;
    const NUMERIC: u32 = 1700;
    const UUID: u32 = 2950;
    const JSONB: u32 = 3802;
    match oid {
        INT2 | INT4 | INT8 | FLOAT4 | FLOAT8 | NUMERIC | OID | MONEY => TypeClass::Number,
        TEXT | VARCHAR | BPCHAR | CHAR | NAME | XML => TypeClass::Text,
        BOOL => TypeClass::Bool,
        DATE | TIME | TIMETZ | TIMESTAMP | TIMESTAMPTZ | INTERVAL => TypeClass::DateTime,
        JSON | JSONB => TypeClass::Json,
        BYTEA => TypeClass::Binary,
        UUID => TypeClass::Uuid,
        _ => TypeClass::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes(types: &[Type]) -> Vec<TypeClass> {
        types.iter().map(type_class).collect()
    }

    #[test]
    fn the_types_the_grid_used_to_right_align_are_numbers() {
        let numbers = [
            Type::INT2,
            Type::INT4,
            Type::INT8,
            Type::FLOAT4,
            Type::FLOAT8,
            Type::NUMERIC,
            Type::OID,
            Type::MONEY,
        ];
        assert!(classes(&numbers).iter().all(|c| *c == TypeClass::Number));
    }

    #[test]
    fn built_in_types_map_to_their_class() {
        let text = [
            Type::TEXT,
            Type::VARCHAR,
            Type::BPCHAR,
            Type::CHAR,
            Type::NAME,
            Type::XML,
        ];
        assert!(classes(&text).iter().all(|c| *c == TypeClass::Text));
        let moments = [
            Type::DATE,
            Type::TIME,
            Type::TIMETZ,
            Type::TIMESTAMP,
            Type::TIMESTAMPTZ,
            Type::INTERVAL,
        ];
        assert!(classes(&moments).iter().all(|c| *c == TypeClass::DateTime));
        assert_eq!(classes(&[Type::JSON, Type::JSONB]), [TypeClass::Json, TypeClass::Json]);
        assert_eq!(type_class(&Type::BOOL), TypeClass::Bool);
        assert_eq!(type_class(&Type::BYTEA), TypeClass::Binary);
        assert_eq!(type_class(&Type::UUID), TypeClass::Uuid);
    }

    #[test]
    fn oids_are_the_ones_in_the_catalog() {
        assert_eq!(oid_class(23), TypeClass::Number);
        assert_eq!(oid_class(25), TypeClass::Text);
        assert_eq!(oid_class(16), TypeClass::Bool);
        assert_eq!(oid_class(1184), TypeClass::DateTime);
        assert_eq!(oid_class(3802), TypeClass::Json);
        assert_eq!(oid_class(17), TypeClass::Binary);
        assert_eq!(oid_class(2950), TypeClass::Uuid);
    }

    #[test]
    fn unknown_and_unlisted_types_are_other() {
        assert_eq!(oid_class(0), TypeClass::Other);
        assert_eq!(oid_class(987_654), TypeClass::Other);
        assert_eq!(
            classes(&[Type::POINT, Type::INET, Type::INT4_RANGE, Type::TS_VECTOR, Type::BIT]),
            [TypeClass::Other; 5]
        );
    }

    #[test]
    fn arrays_enums_and_domains_are_recognised_by_kind() {
        assert_eq!(classes(&[Type::INT4_ARRAY, Type::TEXT_ARRAY]), [TypeClass::Array; 2]);
        let mood = Type::new(
            "mood".into(),
            90_001,
            Kind::Enum(vec!["sad".into(), "happy".into()]),
            "public".into(),
        );
        assert_eq!(type_class(&mood), TypeClass::Enum);
        let quantity = Type::new("quantity".into(), 90_002, Kind::Domain(Type::INT4), "public".into());
        assert_eq!(type_class(&quantity), TypeClass::Number);
        let moods = Type::new("_mood".into(), 90_003, Kind::Array(mood), "public".into());
        assert_eq!(type_class(&moods), TypeClass::Array);
    }
}
