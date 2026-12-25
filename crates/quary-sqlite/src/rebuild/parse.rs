//! Reads the whole of a `CREATE TABLE`, and gives up at the first token it does not know: a table made
//! again from a text that was only half understood could lose a part of it.

use std::ops::Range;

use quary_core::split::TokenKind;

use crate::ddl::Text;

/// A `CREATE TABLE` by the places of its tokens.
#[derive(Debug)]
pub struct Table {
    pub name: usize,
    pub columns: Vec<Column>,
    pub constraints: Vec<Constraint>,
    pub without_row_id: bool,
}

#[derive(Debug)]
pub struct Column {
    pub name: String,
    /// The column with everything about it. Its name is the first token.
    pub tokens: Range<usize>,
    /// Empty for a column without a type.
    pub type_name: Range<usize>,
    pub constraints: Vec<Constraint>,
}

#[derive(Debug)]
pub struct Constraint {
    pub kind: Kind,
    /// Empty without one.
    pub name: String,
    /// With its name.
    pub tokens: Range<usize>,
    /// The columns of a key, on the side of this table.
    pub columns: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    PrimaryKey { autoincrement: bool, descending: bool },
    NotNull,
    Null,
    Unique,
    Check,
    Default,
    Collate,
    ForeignKey,
    Generated,
}

impl Kind {
    pub fn is_primary_key(self) -> bool {
        matches!(self, Kind::PrimaryKey { .. })
    }
}

impl Column {
    pub fn has(&self, kind: Kind) -> bool {
        self.constraints.iter().any(|constraint| constraint.kind == kind)
    }
}

impl Table {
    /// The primary key, on a column or on the table.
    pub fn primary_key(&self) -> Option<&Constraint> {
        self.every_constraint()
            .find(|constraint| constraint.kind.is_primary_key())
    }

    /// Every constraint in the order they are written.
    pub fn every_constraint(&self) -> impl Iterator<Item = &Constraint> {
        let of_columns = self.columns.iter().flat_map(|column| &column.constraints);
        of_columns.chain(&self.constraints)
    }

    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns
            .iter()
            .find(|column| column.name.eq_ignore_ascii_case(name))
    }

    pub fn is_autoincrement(&self) -> bool {
        let kind = self.primary_key().map(|key| key.kind);
        matches!(
            kind,
            Some(Kind::PrimaryKey {
                autoincrement: true,
                ..
            })
        )
    }

    /// The column that is another name for the row's number: the only one of a primary key, with the
    /// type `INTEGER`. `INTEGER PRIMARY KEY DESC` on the column itself is not one.
    pub fn row_id(&self, text: &Text<'_>) -> Option<&Column> {
        let key = self.primary_key().filter(|_| !self.without_row_id)?;
        let [only] = key.columns.as_slice() else { return None };
        let column = self.column(only)?;
        let on_the_column = self
            .constraints
            .iter()
            .all(|constraint| !constraint.kind.is_primary_key());
        let descending = matches!(key.kind, Kind::PrimaryKey { descending: true, .. });
        let is_integer =
            column.type_name.len() == 1 && text.name(column.type_name.start).eq_ignore_ascii_case("INTEGER");
        (is_integer && !(on_the_column && descending)).then_some(column)
    }
}

/// The table `text` creates, or the place of the token that is not understood.
pub fn table(text: &Text<'_>) -> Result<Table, usize> {
    let mut reader = Reader { text, at: 0 };
    reader.expect("CREATE")?;
    reader.expect("TABLE")?;
    let name = reader.name()?;
    reader.symbol("(")?;
    let mut columns = Vec::new();
    let mut constraints = Vec::new();
    loop {
        if reader.starts_constraint() {
            break;
        }
        columns.push(reader.column()?);
        if !reader.take_symbol(",") {
            break;
        }
    }
    while !text.is_symbol(reader.at, ")") {
        if columns.is_empty() || !reader.starts_constraint() {
            return Err(reader.at);
        }
        constraints.push(reader.table_constraint()?);
        reader.take_symbol(",");
    }
    reader.symbol(")")?;
    let mut without_row_id = false;
    while reader.at < text.tokens.len() {
        if reader.take("WITHOUT") {
            reader.expect("ROWID")?;
            without_row_id = true;
        } else {
            reader.expect("STRICT")?;
        }
        if reader.at < text.tokens.len() {
            reader.symbol(",")?;
        }
    }
    Ok(Table {
        name,
        columns,
        constraints,
        without_row_id,
    })
}

struct Reader<'a, 't> {
    text: &'t Text<'a>,
    at: usize,
}

impl Reader<'_, '_> {
    fn is(&self, word: &str) -> bool {
        self.text.word(self.at) == word
    }

    fn take(&mut self, word: &str) -> bool {
        let is = self.is(word);
        self.at += usize::from(is);
        is
    }

    fn take_symbol(&mut self, symbol: &str) -> bool {
        let is = self.text.is_symbol(self.at, symbol);
        self.at += usize::from(is);
        is
    }

    fn expect(&mut self, word: &str) -> Result<(), usize> {
        if self.take(word) { Ok(()) } else { Err(self.at) }
    }

    fn one_of(&mut self, words: &[&str]) -> Result<(), usize> {
        if words.iter().any(|word| self.take(word)) {
            Ok(())
        } else {
            Err(self.at)
        }
    }

    fn symbol(&mut self, symbol: &str) -> Result<(), usize> {
        if self.take_symbol(symbol) { Ok(()) } else { Err(self.at) }
    }

    fn is_name(&self) -> bool {
        self.text.tokens.get(self.at).is_some_and(|token| {
            let names = matches!(
                token.kind,
                TokenKind::Word | TokenKind::QuotedIdentifier | TokenKind::String
            );
            names && token.closed
        })
    }

    /// The place of a name, which is passed.
    fn name(&mut self) -> Result<usize, usize> {
        if !self.is_name() {
            return Err(self.at);
        }
        self.at += 1;
        Ok(self.at - 1)
    }

    /// Passes everything between parentheses, and gives the place of the first.
    fn parentheses(&mut self) -> Result<usize, usize> {
        let open = self.at;
        self.symbol("(")?;
        let close = self.text.close(open);
        if close >= self.text.tokens.len() {
            return Err(open);
        }
        self.at = close + 1;
        Ok(open)
    }

    /// Whether a constraint of the table starts here, and not a column.
    fn starts_constraint(&self) -> bool {
        ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"]
            .iter()
            .any(|word| self.is(word))
    }

    fn column(&mut self) -> Result<Column, usize> {
        let start = self.name()?;
        let name = self.text.name(start);
        let type_name = self.type_name()?;
        let mut constraints = Vec::new();
        while !self.text.is_symbol(self.at, ",") && !self.text.is_symbol(self.at, ")") {
            constraints.push(self.column_constraint(&name)?);
        }
        Ok(Column {
            name,
            tokens: start..self.at,
            type_name,
            constraints,
        })
    }

    fn type_name(&mut self) -> Result<Range<usize>, usize> {
        const AFTER: [&str; 11] = [
            "CONSTRAINT",
            "PRIMARY",
            "NOT",
            "NULL",
            "UNIQUE",
            "CHECK",
            "DEFAULT",
            "COLLATE",
            "REFERENCES",
            "AS",
            "ON",
        ];
        let start = self.at;
        while self.is_name() {
            let computed = self.is("GENERATED") && self.text.word(self.at + 1) == "ALWAYS";
            if computed || AFTER.iter().any(|word| self.is(word)) {
                break;
            }
            self.at += 1;
        }
        if self.at > start && self.text.is_symbol(self.at, "(") {
            self.parentheses()?;
        }
        Ok(start..self.at)
    }

    fn constraint_name(&mut self) -> Result<String, usize> {
        if !self.take("CONSTRAINT") {
            return Ok(String::new());
        }
        let name = self.name()?;
        Ok(self.text.name(name))
    }

    fn column_constraint(&mut self, column: &str) -> Result<Constraint, usize> {
        let start = self.at;
        let name = self.constraint_name()?;
        let kind = if self.take("PRIMARY") {
            self.expect("KEY")?;
            let descending = self.take("DESC");
            self.take("ASC");
            self.on_conflict()?;
            Kind::PrimaryKey {
                autoincrement: self.take("AUTOINCREMENT"),
                descending,
            }
        } else if self.take("NOT") {
            self.expect("NULL")?;
            self.on_conflict()?;
            Kind::NotNull
        } else if self.take("NULL") {
            self.on_conflict()?;
            Kind::Null
        } else if self.take("UNIQUE") {
            self.on_conflict()?;
            Kind::Unique
        } else if self.take("CHECK") {
            self.parentheses()?;
            Kind::Check
        } else if self.take("DEFAULT") {
            self.default_value()?;
            Kind::Default
        } else if self.take("COLLATE") {
            self.name()?;
            Kind::Collate
        } else if self.is("REFERENCES") {
            self.references()?;
            Kind::ForeignKey
        } else {
            if self.take("GENERATED") {
                self.expect("ALWAYS")?;
            }
            self.expect("AS")?;
            self.parentheses()?;
            let _ = self.one_of(&["STORED", "VIRTUAL"]);
            Kind::Generated
        };
        Ok(Constraint {
            kind,
            name,
            tokens: start..self.at,
            columns: vec![column.to_owned()],
        })
    }

    fn table_constraint(&mut self) -> Result<Constraint, usize> {
        let start = self.at;
        let name = self.constraint_name()?;
        let mut columns = Vec::new();
        let kind = if self.take("PRIMARY") {
            self.expect("KEY")?;
            let open = self.parentheses()?;
            let autoincrement = self.text.word(self.at - 2) == "AUTOINCREMENT";
            columns = self.columns_at(open);
            self.on_conflict()?;
            Kind::PrimaryKey {
                autoincrement,
                descending: false,
            }
        } else if self.take("UNIQUE") {
            let open = self.parentheses()?;
            columns = self.columns_at(open);
            self.on_conflict()?;
            Kind::Unique
        } else if self.take("CHECK") {
            self.parentheses()?;
            self.on_conflict()?;
            Kind::Check
        } else {
            self.expect("FOREIGN")?;
            self.expect("KEY")?;
            let open = self.parentheses()?;
            columns = self.columns_at(open);
            self.references()?;
            Kind::ForeignKey
        };
        Ok(Constraint {
            kind,
            name,
            tokens: start..self.at,
            columns,
        })
    }

    fn columns_at(&self, open: usize) -> Vec<String> {
        let items = self.text.items(open);
        items.into_iter().map(|item| self.text.name(item.start)).collect()
    }

    fn on_conflict(&mut self) -> Result<(), usize> {
        if self.take("ON") {
            self.expect("CONFLICT")?;
            self.one_of(&["ROLLBACK", "ABORT", "FAIL", "IGNORE", "REPLACE"])?;
        }
        Ok(())
    }

    fn default_value(&mut self) -> Result<(), usize> {
        if self.text.is_symbol(self.at, "(") {
            return self.parentheses().map(drop);
        }
        let signed = self.take_symbol("-") || self.take_symbol("+");
        if let Some(end) = self.text.literal(self.at) {
            self.at = end;
            return Ok(());
        }
        if signed { Err(self.at) } else { self.name().map(drop) }
    }

    fn references(&mut self) -> Result<(), usize> {
        self.expect("REFERENCES")?;
        self.name()?;
        if self.text.is_symbol(self.at, "(") {
            self.parentheses()?;
        }
        loop {
            if self.take("MATCH") {
                self.name()?;
            } else if self.take("ON") {
                self.one_of(&["DELETE", "UPDATE", "INSERT"])?;
                if self.take("SET") {
                    self.one_of(&["NULL", "DEFAULT"])?;
                } else if self.take("NO") {
                    self.expect("ACTION")?;
                } else {
                    self.one_of(&["CASCADE", "RESTRICT"])?;
                }
            } else {
                break;
            }
        }
        if self.is("NOT") && self.text.word(self.at + 1) == "DEFERRABLE" {
            self.at += 1;
        }
        if self.take("DEFERRABLE") && self.take("INITIALLY") {
            self.one_of(&["DEFERRED", "IMMEDIATE"])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(sql: &str) -> Table {
        let text = Text::of(sql);
        match table(&text) {
            Ok(table) => table,
            Err(at) => panic!("not understood at {:?}: {sql}", text.text(at)),
        }
    }

    #[test]
    fn every_clause_of_a_table_is_understood() {
        let sql = "CREATE TABLE 'q 1'(id INTEGER CONSTRAINT pk PRIMARY KEY ASC ON CONFLICT ABORT AUTOINCREMENT,\n\
             [a b] \"my type\"(3, -2) UNIQUE ON CONFLICT IGNORE DEFAULT -5.5e-1 NOT NULL ON CONFLICT FAIL COLLATE nocase,\n\
             c DEFAULT foo NULL, `d` double precision DEFAULT X'00' CHECK (d <> ')'),\n\
             e DEFAULT (1 + 2) REFERENCES p, f varchar(20) REFERENCES p (a, b) ON DELETE SET NULL MATCH FULL ON UPDATE \
             NO ACTION NOT DEFERRABLE INITIALLY IMMEDIATE, g GENERATED ALWAYS AS (id * 2) STORED, h int AS (1),\n\
             i generated DEFAULT \"x\", -- a comment, with a (\n\
             CONSTRAINT u UNIQUE (c, `d` COLLATE nocase DESC) CHECK (c > 0) ON CONFLICT ROLLBACK,\n\
             CONSTRAINT \"f k\" FOREIGN KEY (c, [a b]) REFERENCES p DEFERRABLE) STRICT";
        let table = read(sql);
        let names: Vec<&str> = table.columns.iter().map(|column| column.name.as_str()).collect();
        assert_eq!(names, ["id", "a b", "c", "d", "e", "f", "g", "h", "i"]);
        let text = Text::of(sql);
        let types: Vec<&str> = table.columns.iter().map(|c| text.slice(c.type_name.clone())).collect();
        assert_eq!(
            types,
            [
                "INTEGER",
                "\"my type\"(3, -2)",
                "",
                "double precision",
                "",
                "varchar(20)",
                "",
                "int",
                "generated"
            ]
        );
        assert!(table.is_autoincrement() && !table.without_row_id);
        assert_eq!(table.row_id(&text).map(|column| column.name.as_str()), Some("id"));
        assert_eq!(
            table.columns[1].constraints.iter().map(|c| c.kind).collect::<Vec<_>>(),
            [Kind::Unique, Kind::Default, Kind::NotNull, Kind::Collate]
        );
        assert!(table.columns[6].has(Kind::Generated) && table.columns[7].has(Kind::Generated));
        let keys: Vec<(&str, usize)> = table
            .constraints
            .iter()
            .map(|constraint| (constraint.name.as_str(), constraint.columns.len()))
            .collect();
        assert_eq!(keys, [("u", 2), ("", 0), ("f k", 2)]);
        assert_eq!(table.constraints[2].columns, ["c", "a b"]);
    }

    #[test]
    fn the_options_after_the_table_are_read() {
        assert!(read("CREATE TABLE t (a PRIMARY KEY) WITHOUT ROWID, STRICT").without_row_id);
        assert!(!read("CREATE TABLE t (a) STRICT").without_row_id);
        assert!(read("CREATE TABLE t (a integer, PRIMARY KEY (a AUTOINCREMENT))").is_autoincrement());
    }

    #[test]
    fn only_an_integer_that_is_the_whole_key_is_the_number_of_the_row() {
        for (sql, expected) in [
            ("CREATE TABLE t (a integer, PRIMARY KEY (a DESC))", true),
            ("CREATE TABLE t (a \"INTEGER\" PRIMARY KEY)", true),
            ("CREATE TABLE t (a integer PRIMARY KEY DESC)", false),
            ("CREATE TABLE t (a int PRIMARY KEY)", false),
            ("CREATE TABLE t (a integer PRIMARY KEY) WITHOUT ROWID", false),
            ("CREATE TABLE t (a integer, b, PRIMARY KEY (a, b))", false),
            ("CREATE TABLE t (a integer)", false),
        ] {
            assert_eq!(read(sql).row_id(&Text::of(sql)).is_some(), expected, "{sql}");
        }
    }

    #[test]
    fn what_is_not_understood_is_never_passed_over() {
        for (sql, near) in [
            ("CREATE VIRTUAL TABLE t USING fts5(a)", "VIRTUAL"),
            ("CREATE TABLE t (a, b SOON) LATER", "LATER"),
            ("CREATE TABLE t (a PRIMARY KEY) WITHOUT ROWID FAST", "FAST"),
            ("CREATE TABLE t (a UNIQUE NULLS FIRST)", "NULLS"),
            ("CREATE TABLE t (a, UNIQUE (a) ENFORCED)", "ENFORCED"),
            ("CREATE TABLE t (a CONSTRAINT lone, b)", ","),
            ("CREATE TABLE t (a REFERENCES p ON DELETE EXPLODE)", "EXPLODE"),
            ("CREATE TABLE t (a DEFAULT - x)", "x"),
            ("CREATE TABLE t (a CHECK (a", "("),
            ("CREATE TABLE t (UNIQUE (a))", "UNIQUE"),
            ("CREATE TABLE t", ""),
        ] {
            let text = Text::of(sql);
            match table(&text) {
                Ok(table) => panic!("{sql} was read as {table:?}"),
                Err(at) => assert_eq!(text.text(at), near, "{sql}"),
            }
        }
    }
}
