//! What SQLite makes of a declared type. A column's type is only a preference: any column holds
//! integers, reals, text, blobs and `NULL` side by side, but for one of a `STRICT` table.

use quary_core::type_class::TypeClass;

/// The type a column turns a value into when nothing is lost by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Affinity {
    Text,
    /// Integers and reals, `REAL` columns included.
    Numeric,
    /// Every value stays as it was given.
    None,
}

impl Affinity {
    /// By the rules of <https://www.sqlite.org/datatype3.html#determination_of_column_affinity>, but
    /// `ANY` counts as none, which it is in a `STRICT` table, and so does a type that is not known.
    pub fn of(declared: &str) -> Affinity {
        let declared = declared.to_ascii_uppercase();
        let has = |words: &[&str]| words.iter().any(|word| declared.contains(word));
        if has(&["INT"]) {
            Affinity::Numeric
        } else if has(&["CHAR", "CLOB", "TEXT"]) {
            Affinity::Text
        } else if has(&["BLOB"]) || declared.trim().is_empty() || declared.trim() == "ANY" {
            Affinity::None
        } else {
            Affinity::Numeric
        }
    }
}

/// What a column declared as `declared` is meant to hold. It says how the grid shows the column and
/// what a filter may be given, never what a value is.
pub fn type_class(declared: &str) -> TypeClass {
    let upper = declared.to_ascii_uppercase();
    let has = |words: &[&str]| words.iter().any(|word| upper.contains(word));
    if has(&["BOOL"]) {
        TypeClass::Bool
    } else if has(&["DATE", "TIME"]) {
        TypeClass::DateTime
    } else if has(&["JSON"]) {
        TypeClass::Json
    } else if has(&["INT"]) {
        TypeClass::Number
    } else if has(&["CHAR", "CLOB", "TEXT"]) {
        TypeClass::Text
    } else if has(&["BLOB"]) {
        TypeClass::Binary
    } else if has(&["REAL", "FLOA", "DOUB", "DEC", "NUM", "MONEY"]) {
        TypeClass::Number
    } else {
        TypeClass::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declared_type_has_the_affinity_sqlite_gives_it() {
        for (declared, affinity) in [
            ("INTEGER", Affinity::Numeric),
            ("unsigned big int", Affinity::Numeric),
            ("CHARINT", Affinity::Numeric),
            ("varchar(40)", Affinity::Text),
            ("Text", Affinity::Text),
            ("BLOB", Affinity::None),
            ("", Affinity::None),
            ("ANY", Affinity::None),
            ("double precision", Affinity::Numeric),
            ("decimal(10, 2)", Affinity::Numeric),
            ("DATETIME", Affinity::Numeric),
            ("uuid", Affinity::Numeric),
        ] {
            assert_eq!(Affinity::of(declared), affinity, "{declared}");
        }
    }

    #[test]
    fn a_declared_type_has_the_class_its_name_suggests() {
        for (declared, class) in [
            ("BIGINT", TypeClass::Number),
            ("double precision", TypeClass::Number),
            ("NUMERIC(12, 4)", TypeClass::Number),
            ("nvarchar(100)", TypeClass::Text),
            ("BOOLEAN", TypeClass::Bool),
            ("datetime", TypeClass::DateTime),
            ("TIMESTAMP", TypeClass::DateTime),
            ("json", TypeClass::Json),
            ("BLOB", TypeClass::Binary),
            ("", TypeClass::Other),
            ("ANY", TypeClass::Other),
            ("uuid", TypeClass::Other),
        ] {
            assert_eq!(type_class(declared), class, "{declared}");
        }
    }
}
