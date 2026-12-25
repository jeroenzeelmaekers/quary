use std::io::{self, Read};

use super::FLAVORS;
use super::property::Generator;
use crate::split::{Flavor, Piece, StatementReader, Syntax, split};

#[derive(Debug, PartialEq)]
struct Seen {
    offset: u64,
    text: String,
    keyword: Option<String>,
    verdicts: [bool; 4],
    rows: Option<String>,
}

fn streamed(sql: &str, flavor: Flavor, chunk: usize) -> Vec<Seen> {
    let mut reader = StatementReader::with_chunk_size(sql.as_bytes(), flavor, chunk);
    let mut seen: Vec<Seen> = Vec::new();
    while let Some(piece) = reader.next_piece().expect("memory is readable") {
        match piece {
            Piece::Statement(found) => {
                let text = found.text().expect("the script is UTF-8");
                let statement = &found.statement;
                assert_eq!(statement.text(text), text);
                seen.push(Seen {
                    offset: found.offset,
                    text: text.to_owned(),
                    keyword: statement.first_keyword(text).map(str::to_owned),
                    verdicts: [
                        statement.returns_rows,
                        statement.modifies_data,
                        statement.writes_every_row,
                        statement.unterminated,
                    ],
                    rows: statement.copy_data.as_ref().map(|_| String::new()),
                });
            }
            Piece::CopyData(rows) => {
                let copy = seen.last_mut().and_then(|statement| statement.rows.as_mut());
                let rows = std::str::from_utf8(rows).expect("rows end at a line");
                copy.expect("rows follow a copy").push_str(rows);
            }
        }
    }
    seen
}

fn whole(sql: &str, flavor: Flavor) -> Vec<Seen> {
    split(sql, flavor)
        .into_iter()
        .map(|statement| Seen {
            offset: statement.range.start as u64,
            text: statement.text(sql).to_owned(),
            keyword: statement.first_keyword(sql).map(str::to_owned),
            verdicts: [
                statement.returns_rows,
                statement.modifies_data,
                statement.writes_every_row,
                statement.unterminated,
            ],
            rows: statement
                .copy_data
                .map(|data| sql.get(data).unwrap_or_default().to_owned()),
        })
        .collect()
}

#[test]
fn a_streamed_script_splits_like_the_whole_one_whatever_the_chunks() {
    let scripts = [
        "",
        "select 1",
        "  -- a comment longer than one chunk of the reader; with a terminator\n select 1 ; ",
        "select $a_rather_long_tag_for_one_chunk$ ; $a_rather_long_tag_for_one_chunk$; select $a_word_and_no_tag; select 3",
        "delimiter 123456789012345\nselect 1; select 2 123456789012345 select 3",
        "delimiter x§\nselect 1 x§x§ select 2 x§ select 1x§x§",
        "create rule r as on delete to v do instead (delete from a; delete from b;); select 1",
        "delimiter $$\ncreate procedure p() begin select 'é;'; end$$\ndelimiter ;\nselect 2; # done",
        "copy t from stdin; -- rows\n1\tfirst\n2\tsecond\n\\.\n\\unrestrict abcdefghijklmnopqrstuvwxyz\nselect 1;",
        "select E'a' -- one; comment\n   -- and; another\r\n 'it\\'s; one' ; select 'b'\n'x\\'; select 3",
        "copy t from stdin;\r\n1\r\n\\.\r\ndelete from t",
        "/*!50003 create*/ /*!50003 trigger t begin set a = 1; end */; explain analyze delete from t;",
    ];
    for sql in scripts {
        for flavor in FLAVORS {
            for chunk in [1, 2, 7, 16, 17, 64, 4096] {
                assert_eq!(
                    streamed(sql, flavor, chunk),
                    whole(sql, flavor),
                    "{flavor:?}, {chunk}: {sql:?}"
                );
            }
        }
    }
}

#[test]
fn generated_scripts_split_the_same_streamed_and_whole() {
    let mut generator = Generator(0x1405_7b7e_f767_814f);
    for _ in 0..1_500 {
        let sql = generator.script();
        for flavor in FLAVORS {
            for chunk in [1, 13] {
                assert_eq!(
                    streamed(&sql, flavor, chunk),
                    whole(&sql, flavor),
                    "{flavor:?}, {chunk}: {sql:?}"
                );
            }
        }
    }
}

struct Repeated {
    block: &'static [u8],
    at: usize,
    left: usize,
}

impl Read for Repeated {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = buffer.len().min(self.left).min(self.block.len() - self.at);
        buffer[..count].copy_from_slice(&self.block[self.at..self.at + count]);
        self.at = (self.at + count) % self.block.len();
        self.left -= count;
        Ok(count)
    }
}

#[test]
fn a_long_script_is_read_in_a_buffer_that_stays_small() {
    let inputs: [(&'static [u8], &'static [u8]); 2] = [
        (b"", b"insert into t values (1, 'one; two');\n-- a note\n"),
        (b"copy t from stdin;\n", b"1042\tO'Brien; & sons\t19.99\n"),
    ];
    for (head, block) in inputs {
        let body = Repeated {
            block,
            at: 0,
            left: block.len() * 100_000,
        };
        let mut reader = StatementReader::new(head.chain(body), Flavor::Postgres);
        let mut bytes = 0;
        while let Some(piece) = reader.next_piece().expect("generated text is readable") {
            bytes += match piece {
                Piece::Statement(found) => found.bytes.len(),
                Piece::CopyData(rows) => rows.len(),
            };
        }
        assert!(bytes > 2_000_000, "{bytes}");
        assert!(reader.buffered() <= 256 * 1024, "{}", reader.buffered());
    }
}

#[test]
fn a_statement_that_is_not_utf_8_is_given_as_bytes() {
    let script = b"insert into t values (_binary '\xaa\\'\xff;'); select 1";
    let mut reader = StatementReader::new(&script[..], Flavor::MySql);
    let Some(Piece::Statement(found)) = reader.next_piece().expect("memory is readable") else {
        panic!("the script has a statement");
    };
    assert_eq!(found.bytes, &script[..script.len() - 10]);
    assert!(found.text().is_err());
}

#[test]
fn the_syntax_can_change_between_statements() {
    let script = r"set standard_conforming_strings = off; select 'a\'; b'; select 2";
    let mut reader = StatementReader::with_chunk_size(script.as_bytes(), Flavor::Postgres, 1);
    let mut texts = Vec::new();
    while let Some(piece) = reader.next_piece().expect("memory is readable") {
        if let Piece::Statement(found) = piece {
            texts.push(found.text().expect("the script is UTF-8").to_owned());
        }
        reader.set_syntax(Syntax {
            backslash_escapes: true,
            ..Flavor::Postgres.into()
        });
    }
    assert_eq!(
        texts,
        ["set standard_conforming_strings = off", r"select 'a\'; b'", "select 2"]
    );
}

#[test]
fn a_failing_read_is_reported() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("the disk is gone"))
        }
    }
    let head: &[u8] = b"select 1; ";
    let mut reader = StatementReader::new(head.chain(Broken), Flavor::Postgres);
    assert!(reader.next_piece().is_err());
}

#[test]
fn each_statement_and_its_rows_know_the_line_they_start_on() {
    let script = "-- one\nselect 1;\n\nselect\n 2; select 3;\ncopy t from stdin\n;\na\nb\n\\.\n\nselect 4";
    for chunk in [1, 7, 4096] {
        let mut reader = StatementReader::with_chunk_size(script.as_bytes(), Flavor::Postgres, chunk);
        let mut lines = Vec::new();
        let mut rows = Vec::new();
        while let Some(Piece::Statement(found)) = reader.next_piece().expect("memory is readable") {
            lines.push(found.line);
            if found.statement.copy_data.is_none() {
                continue;
            }
            while let Some(more) = reader.next_rows().expect("memory is readable") {
                let before = script[..more.offset as usize].matches('\n').count() as u64;
                assert_eq!(more.line, before + 1);
                rows.extend_from_slice(more.bytes);
            }
        }
        assert_eq!(lines, [2, 4, 5, 6, 12], "{chunk}");
        assert_eq!(rows, b"a\nb\n");
    }
}

#[test]
fn looking_for_rows_leaves_the_next_statement_where_it_is() {
    let mut reader = StatementReader::new(&b"select 1; select 2"[..], Flavor::Postgres);
    assert_eq!(reader.next_rows().expect("memory is readable"), None);
    assert_eq!(reader.next_rows().expect("memory is readable"), None);
    let mut texts = Vec::new();
    while let Some(Piece::Statement(found)) = reader.next_piece().expect("memory is readable") {
        texts.push(found.text().expect("the script is UTF-8").to_owned());
    }
    assert_eq!(texts, ["select 1", "select 2"]);
}

#[test]
fn a_statement_longer_than_the_limit_ends_the_reading_at_its_line() {
    let script = format!("select 1;\nselect 'open {}", "x".repeat(4096));
    let mut reader = StatementReader::with_chunk_size(script.as_bytes(), Flavor::Postgres, 64).with_limit(1024);
    assert!(reader.next_piece().is_ok_and(|piece| piece.is_some()));
    let error = reader.next_piece().expect_err("the statement is too long");
    assert!(error.to_string().contains("line 2"), "{error}");
}

#[test]
fn the_limit_holds_for_the_memory_a_statement_takes() {
    const LIMIT: usize = 1024;
    for length in [LIMIT / 2 + 1, LIMIT - 1, LIMIT, LIMIT + 1, LIMIT * 2 - 1] {
        let script = format!("'{}'", "x".repeat(length - 2));
        let mut reader = StatementReader::with_chunk_size(script.as_bytes(), Flavor::Postgres, 64).with_limit(LIMIT);
        let is_read = reader.next_piece().is_ok_and(|piece| piece.is_some());
        assert_eq!(is_read, length <= LIMIT, "{length}");
        assert!(reader.buffered() <= LIMIT, "{length} took {}", reader.buffered());
    }
}
