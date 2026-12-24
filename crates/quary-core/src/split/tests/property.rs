use super::FLAVORS;
use crate::split::{Flavor, Statement, index_at, split};

pub(super) fn assert_well_formed(sql: &str, flavor: Flavor) -> Vec<Statement> {
    let statements = split(sql, flavor);
    let bytes = sql.as_bytes();
    let mut previous_end = 0;
    for (index, statement) in statements.iter().enumerate() {
        let context = format!("{flavor:?}: {sql:?} statement {index} {statement:?}");
        let range = statement.range.clone();
        assert!(range.start < range.end && range.end <= sql.len(), "{context}");
        assert!(previous_end <= range.start, "{context}");
        assert!(
            sql.is_char_boundary(range.start) && sql.is_char_boundary(range.end),
            "{context}"
        );
        assert!(!bytes[range.start].is_ascii_whitespace(), "{context}");
        assert!(
            statement.unterminated || !bytes[range.end - 1].is_ascii_whitespace(),
            "{context}"
        );
        let keyword = statement.keyword.clone();
        if !keyword.is_empty() {
            assert!(range.start <= keyword.start && keyword.end <= range.end, "{context}");
            assert!(
                sql.is_char_boundary(keyword.start) && sql.is_char_boundary(keyword.end),
                "{context}"
            );
            assert_eq!(statement.first_keyword(sql), sql.get(keyword), "{context}");
        }
        if statement.unterminated {
            assert_eq!(index, statements.len() - 1, "{context}");
        }
        let extent = statement.extent();
        assert!(range.end <= extent.end && extent.end <= sql.len(), "{context}");
        if let Some(data) = &statement.copy_data {
            assert_eq!(flavor, Flavor::Postgres, "{context}");
            assert!(range.end <= data.start && data.end == extent.end, "{context}");
            assert!(
                sql.is_char_boundary(data.start) && sql.is_char_boundary(data.end),
                "{context}"
            );
        }
        previous_end = extent.end;
    }
    let mut previous_index = 0;
    for offset in 0..=sql.len() + 1 {
        match index_at(&statements, sql, offset) {
            Some(index) => {
                assert!(
                    previous_index <= index && index < statements.len(),
                    "{flavor:?}: {sql:?} at {offset}"
                );
                previous_index = index;
            }
            None => assert!(statements.is_empty(), "{flavor:?}: {sql:?} at {offset}"),
        }
    }
    statements
}

const FRAGMENTS: &[&str] = &[
    "'",
    "'",
    "''",
    "\"",
    "`",
    "\\",
    "\\'",
    "$",
    "$$",
    "$a$",
    "$é$",
    "$1",
    "E'",
    "e'",
    "--",
    "-- ",
    "#",
    "/*",
    "*/",
    "/*!",
    ";",
    ";",
    ";;",
    "\n",
    "\r\n",
    " ",
    "\t",
    "(",
    ")",
    "[",
    "]",
    "=",
    "::",
    "//",
    ",",
    "select",
    "SELECT 1",
    "with",
    "insert into t",
    "returning",
    "create trigger t",
    "create procedure p()",
    "create function f()",
    "begin",
    "BEGIN",
    "atomic",
    "end",
    "END",
    "case",
    "if",
    "loop",
    "while",
    "repeat",
    "delimiter //",
    "DELIMITER ;",
    "DELIMITER $$",
    "delimiter é",
    "delimiter go\n",
    "go",
    "copy t from stdin",
    "copy t from stdin;\n",
    "\\.",
    "\n\\.\n",
    "\\restrict k",
    "delete from t",
    "create rule r as on delete to v do instead (",
    "delimiter x§\n",
    "x§",
    "where",
    ":",
    "pragma",
    "x",
    "e",
    "1",
    "é",
    "日本",
    "😀",
    "\u{a0}",
    "\u{2028}",
    "\0",
];

pub(super) struct Generator(pub u64);

impl Generator {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize
    }

    pub(super) fn script(&mut self) -> String {
        let length = self.next() % 40;
        (0..length).map(|_| FRAGMENTS[self.next() % FRAGMENTS.len()]).collect()
    }
}

#[test]
fn generated_scripts_split_into_ordered_spans_on_char_boundaries() {
    let mut generator = Generator(0x9e37_79b9_7f4a_7c15);
    for _ in 0..4_000 {
        let sql = generator.script();
        for flavor in FLAVORS {
            assert_well_formed(&sql, flavor);
        }
    }
}

#[test]
fn generated_scripts_without_openers_keep_every_terminated_piece() {
    let words = ["select 1", "x", "é", "(a)", "1 = 2", "日本", " ", "\n", ";", ";"];
    let mut generator = Generator(0x2545_f491_4f6c_dd1d);
    for _ in 0..2_000 {
        let length = generator.next() % 30;
        let sql: String = (0..length).map(|_| words[generator.next() % words.len()]).collect();
        let expected: Vec<&str> = sql
            .split(';')
            .map(str::trim)
            .filter(|piece| !piece.is_empty())
            .collect();
        for flavor in FLAVORS {
            let statements = assert_well_formed(&sql, flavor);
            let texts: Vec<&str> = statements.iter().map(|statement| statement.text(&sql)).collect();
            assert_eq!(texts, expected, "{flavor:?}: {sql:?}");
        }
    }
}
