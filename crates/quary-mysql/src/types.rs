//! What the servers' types are to Quary, and their values as text.

use std::fmt::Write;

use quary_core::type_class::TypeClass;

use crate::wire::{BINARY, Column, ColumnFlags, ColumnType};

/// The class and the name of a result column's type.
pub(crate) fn of_result(column: &Column) -> (TypeClass, String) {
    if let Some(name) = &column.type_name
        && let Some(class) = named(name)
    {
        return (class, name.clone());
    }
    let is_text = column.charset != BINARY;
    let either = |text: &'static str, bytes: &'static str| {
        if is_text {
            (TypeClass::Text, text)
        } else {
            (TypeClass::Binary, bytes)
        }
    };
    let (class, name) = match column.kind {
        _ if column.flags.contains(ColumnFlags::ENUM_FLAG) => (TypeClass::Enum, "enum"),
        _ if column.flags.contains(ColumnFlags::SET_FLAG) => (TypeClass::Other, "set"),
        ColumnType::MYSQL_TYPE_TINY => (TypeClass::Number, "tinyint"),
        ColumnType::MYSQL_TYPE_SHORT => (TypeClass::Number, "smallint"),
        ColumnType::MYSQL_TYPE_INT24 => (TypeClass::Number, "mediumint"),
        ColumnType::MYSQL_TYPE_LONG => (TypeClass::Number, "int"),
        ColumnType::MYSQL_TYPE_LONGLONG => (TypeClass::Number, "bigint"),
        ColumnType::MYSQL_TYPE_FLOAT => (TypeClass::Number, "float"),
        ColumnType::MYSQL_TYPE_DOUBLE => (TypeClass::Number, "double"),
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => (TypeClass::Number, "decimal"),
        ColumnType::MYSQL_TYPE_BIT => (TypeClass::Number, "bit"),
        ColumnType::MYSQL_TYPE_DATE => (TypeClass::DateTime, "date"),
        ColumnType::MYSQL_TYPE_TIME => (TypeClass::DateTime, "time"),
        ColumnType::MYSQL_TYPE_DATETIME => (TypeClass::DateTime, "datetime"),
        ColumnType::MYSQL_TYPE_TIMESTAMP => (TypeClass::DateTime, "timestamp"),
        ColumnType::MYSQL_TYPE_YEAR => (TypeClass::DateTime, "year"),
        ColumnType::MYSQL_TYPE_JSON => (TypeClass::Json, "json"),
        ColumnType::MYSQL_TYPE_GEOMETRY => (TypeClass::Binary, "geometry"),
        ColumnType::MYSQL_TYPE_VECTOR => (TypeClass::Binary, "vector"),
        ColumnType::MYSQL_TYPE_STRING => either("char", "binary"),
        ColumnType::MYSQL_TYPE_VAR_STRING | ColumnType::MYSQL_TYPE_VARCHAR => either("varchar", "varbinary"),
        ColumnType::MYSQL_TYPE_TINY_BLOB
        | ColumnType::MYSQL_TYPE_BLOB
        | ColumnType::MYSQL_TYPE_MEDIUM_BLOB
        | ColumnType::MYSQL_TYPE_LONG_BLOB => either("text", "blob"),
        _ => (TypeClass::Other, ""),
    };
    let is_unsigned = class == TypeClass::Number && column.flags.contains(ColumnFlags::UNSIGNED_FLAG) && name != "bit";
    let name = if is_unsigned {
        format!("{name} unsigned")
    } else {
        name.to_owned()
    };
    (class, name)
}

/// The class of a type that only its name tells: MariaDB sends these as strings.
fn named(name: &str) -> Option<TypeClass> {
    match name {
        "json" => Some(TypeClass::Json),
        "uuid" => Some(TypeClass::Uuid),
        "inet4" | "inet6" => Some(TypeClass::Other),
        "vector" => Some(TypeClass::Binary),
        _ => None,
    }
}

/// The class of a column whose type `information_schema` calls `data_type`.
pub(crate) fn of_column(data_type: &str) -> TypeClass {
    match data_type {
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "decimal" | "float" | "double" | "bit" => {
            TypeClass::Number
        }
        "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" => TypeClass::Text,
        "date" | "time" | "datetime" | "timestamp" | "year" => TypeClass::DateTime,
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" | "geometry" | "point"
        | "linestring" | "polygon" | "multipoint" | "multilinestring" | "multipolygon" | "geomcollection"
        | "geometrycollection" => TypeClass::Binary,
        "enum" => TypeClass::Enum,
        name => named(name).unwrap_or(TypeClass::Other),
    }
}

/// The text a grid shows for a value: bytes as hexadecimal digits, the bits of a `BIT` as the number
/// they make, and everything else as the server printed it.
pub(crate) fn shown(value: &[u8], class: TypeClass, is_bit: bool) -> Box<str> {
    if is_bit {
        let number = value
            .iter()
            .fold(0_u64, |number, byte| (number << 8) | u64::from(*byte));
        return number.to_string().into();
    }
    if class == TypeClass::Binary {
        let mut hex = String::with_capacity(2 + value.len() * 2);
        hex.push_str("0x");
        for byte in value {
            let _ = write!(hex, "{byte:02x}");
        }
        return hex.into();
    }
    String::from_utf8_lossy(value).into()
}

/// The labels of `enum('a','b''c')`, as the catalog writes the type.
pub(crate) fn enum_values(column_type: &str) -> Vec<String> {
    let mut labels = Vec::new();
    let Some(list) = column_type.strip_prefix("enum(") else {
        return labels;
    };
    let mut chars = list.chars().peekable();
    while chars.by_ref().any(|c| c == '\'') {
        let mut label = String::new();
        loop {
            match chars.next() {
                Some('\'') if chars.next_if_eq(&'\'').is_some() => label.push('\''),
                Some('\'') | None => break,
                Some('\\') => label.extend(chars.next()),
                Some(c) => label.push(c),
            }
        }
        labels.push(label);
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    const UTF8MB4: u16 = 255;

    fn column(kind: ColumnType, flags: ColumnFlags, charset: u16) -> Column {
        Column {
            name: "c".to_owned(),
            kind,
            flags,
            charset,
            length: 0,
            type_name: None,
        }
    }

    fn read(kind: ColumnType, flags: ColumnFlags, charset: u16) -> (TypeClass, String) {
        of_result(&column(kind, flags, charset))
    }

    #[test]
    fn the_same_kind_is_text_or_bytes_by_its_character_set() {
        let none = ColumnFlags::empty();
        for (kind, text, bytes) in [
            (ColumnType::MYSQL_TYPE_VAR_STRING, "varchar", "varbinary"),
            (ColumnType::MYSQL_TYPE_STRING, "char", "binary"),
            (ColumnType::MYSQL_TYPE_BLOB, "text", "blob"),
        ] {
            assert_eq!(read(kind, none, UTF8MB4), (TypeClass::Text, text.to_owned()));
            assert_eq!(read(kind, none, BINARY), (TypeClass::Binary, bytes.to_owned()));
        }
    }

    #[test]
    fn an_enum_and_a_set_are_told_by_their_flags() {
        let kind = ColumnType::MYSQL_TYPE_STRING;
        assert_eq!(read(kind, ColumnFlags::ENUM_FLAG, UTF8MB4).0, TypeClass::Enum);
        assert_eq!(
            read(kind, ColumnFlags::SET_FLAG, UTF8MB4),
            (TypeClass::Other, "set".to_owned())
        );
    }

    #[test]
    fn a_number_says_whether_it_has_a_sign() {
        let kind = ColumnType::MYSQL_TYPE_LONGLONG;
        assert_eq!(read(kind, ColumnFlags::UNSIGNED_FLAG, BINARY).1, "bigint unsigned");
        assert_eq!(read(kind, ColumnFlags::empty(), BINARY).1, "bigint");
        assert_eq!(
            read(ColumnType::MYSQL_TYPE_BIT, ColumnFlags::UNSIGNED_FLAG, BINARY).1,
            "bit"
        );
    }

    #[test]
    fn what_mariadb_calls_a_type_comes_first() {
        for (name, class) in [
            ("uuid", TypeClass::Uuid),
            ("json", TypeClass::Json),
            ("inet6", TypeClass::Other),
        ] {
            let named = Column {
                type_name: Some(name.to_owned()),
                ..column(ColumnType::MYSQL_TYPE_STRING, ColumnFlags::empty(), UTF8MB4)
            };
            assert_eq!(of_result(&named), (class, name.to_owned()));
        }
    }

    #[test]
    fn a_result_and_the_catalog_agree_on_the_class() {
        let none = ColumnFlags::empty();
        for (kind, charset) in [
            (ColumnType::MYSQL_TYPE_TINY, BINARY),
            (ColumnType::MYSQL_TYPE_INT24, BINARY),
            (ColumnType::MYSQL_TYPE_NEWDECIMAL, BINARY),
            (ColumnType::MYSQL_TYPE_FLOAT, BINARY),
            (ColumnType::MYSQL_TYPE_BIT, BINARY),
            (ColumnType::MYSQL_TYPE_YEAR, BINARY),
            (ColumnType::MYSQL_TYPE_TIMESTAMP, BINARY),
            (ColumnType::MYSQL_TYPE_JSON, BINARY),
            (ColumnType::MYSQL_TYPE_GEOMETRY, BINARY),
            (ColumnType::MYSQL_TYPE_BLOB, UTF8MB4),
            (ColumnType::MYSQL_TYPE_VAR_STRING, BINARY),
        ] {
            let (class, name) = read(kind, none, charset);
            assert_eq!(of_column(&name), class, "{name}");
        }
    }

    #[test]
    fn a_value_is_shown_whole() {
        assert_eq!(&*shown(&[0xAA], TypeClass::Number, true), "170");
        assert_eq!(&*shown(&[0xFF; 8], TypeClass::Number, true), "18446744073709551615");
        assert_eq!(&*shown(&[0, 0xFF], TypeClass::Binary, false), "0x00ff");
        assert_eq!(&*shown(b"", TypeClass::Binary, false), "0x");
        assert_eq!(&*shown("é".as_bytes(), TypeClass::Text, false), "é");
    }

    #[test]
    fn the_labels_of_an_enum_are_read_from_its_type() {
        assert_eq!(
            enum_values(r"enum('a','b''c','d\\e','f,g','')"),
            ["a", "b'c", r"d\e", "f,g", ""]
        );
        assert!(enum_values("set('a')").is_empty());
    }
}
