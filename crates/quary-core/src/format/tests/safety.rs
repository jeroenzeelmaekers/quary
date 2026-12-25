use super::{FORMAT, assert_format, assert_minified, assert_rewrites, whole};
use crate::format::{KeywordCase, Rewrite, rewrite};
use crate::split::{Flavor, TokenKind, split, tokens};

const FLAVORS: [Flavor; 5] = [
    Flavor::Generic,
    Flavor::Postgres,
    Flavor::MySql,
    Flavor::Sqlite,
    Flavor::DuckDb,
];
const REWRITES: [Rewrite; 4] = [
    FORMAT,
    Rewrite::Format(KeywordCase::Lower),
    Rewrite::UppercaseKeywords,
    Rewrite::Minify,
];

#[test]
fn text_a_server_reads_by_its_spacing_is_left_alone() {
    assert_format(Flavor::Postgres, "select 'a'\n'b'", "SELECT 'a'\n  'b'");
    assert_format(
        Flavor::MySql,
        "select count (*), max(a)",
        "SELECT\n  count (*),\n  max(a)",
    );
    assert_format(Flavor::Postgres, "select a < -1, b <-1", "SELECT\n  a < -1,\n  b <-1");
    assert_format(Flavor::MySql, "select 5 --\n1", "SELECT 5 --\n  1");
}

#[test]
fn a_string_that_goes_on_after_a_line_comment_stays_one_string() {
    let sql = "select 'a' -- c\n -- d\n\n'b' as  v";
    assert_format(Flavor::Postgres, sql, "SELECT 'a' -- c\n  -- d\n  'b' AS v");
    assert_minified(Flavor::Postgres, sql, "select 'a' -- c\n -- d\n'b' as v");
    assert_minified(
        Flavor::Postgres,
        "select 'a' /* c */\n'b' as  v",
        "select 'a' /* c */ 'b' as v",
    );
}

#[test]
fn the_later_part_of_an_escape_string_is_not_touched() {
    let sql = "select E'a'\n'x\\'y' as p, 'z  Select  from  w' as q -- it's";
    assert_format(
        Flavor::Postgres,
        sql,
        "SELECT\n  E'a'\n    'x\\'y' AS p,\n  'z  Select  from  w' AS q -- it's",
    );
    assert_minified(
        Flavor::Postgres,
        sql,
        "select E'a'\n'x\\'y' as p, 'z  Select  from  w' as q /* it's */",
    );
    assert_rewrites(
        Flavor::Postgres,
        Rewrite::UppercaseKeywords,
        sql,
        "SELECT E'a'\n'x\\'y' AS p, 'z  Select  from  w' AS q -- it's",
    );
}

#[test]
fn a_carriage_return_ends_a_line_comment_in_postgres() {
    assert_minified(
        Flavor::Postgres,
        "select 1 as a -- one\r, 2 as b\n, 3 as c",
        "select 1 as a /* one */, 2 as b, 3 as c",
    );
}

#[test]
fn a_mysql_routine_in_another_language_is_left_alone() {
    let routine = "create function g(a int) returns int language javascript as $$\n  // the default\n  \
                   let b = 1;\n  switch  (a) { case 1: return b }\n  return a\n$$";
    let sql = format!("{routine};\nselect a,b from t");
    for how in REWRITES {
        assert_eq!(whole(routine, Flavor::MySql, how), None, "{how:?}");
    }
    assert_format(Flavor::MySql, &sql, &format!("{routine};\nSELECT\n  a,\n  b\nFROM t"));
}

#[test]
fn a_line_comment_cannot_close_the_block_comment_it_becomes() {
    assert_minified(
        Flavor::Postgres,
        "select 1 -- a */ b /* c\n+ 2",
        "select 1 /* a * / b / * c */ + 2",
    );
}

#[test]
fn copied_rows_and_client_commands_are_not_touched() {
    let sql = "copy t from stdin;\n1\t a  b\n\\.\nselect a,b from t;";
    assert_format(
        Flavor::Postgres,
        sql,
        "COPY t FROM stdin;\n1\t a  b\n\\.\nSELECT\n  a,\n  b\nFROM t;",
    );
    assert_minified(
        Flavor::Postgres,
        sql,
        "copy t from stdin;\n1\t a  b\n\\.\nselect a, b from t;",
    );
    assert_eq!(whole("\\connect a\nselect  1", Flavor::Postgres, FORMAT), None);
}

#[test]
fn an_open_string_stops_its_statement_only() {
    assert_format(
        Flavor::Postgres,
        "select a from t; select  'b from t",
        "SELECT a\nFROM t;\nselect  'b from t",
    );
}

const FRAGMENTS: &[&str] = &[
    "select ",
    "select ",
    "from ",
    "from ",
    "where ",
    "a",
    "b ",
    "t ",
    ",",
    ", ",
    "(",
    " (",
    ")",
    ") ",
    "with ",
    "x as (",
    "as ",
    "union ",
    "all ",
    "and ",
    "or ",
    "between ",
    "case ",
    "when ",
    "then ",
    "else ",
    "end ",
    "order by ",
    "group by ",
    "desc ",
    "limit ",
    "offset ",
    "1 ",
    "2",
    ".",
    "*",
    "=",
    "< ",
    ">",
    "-",
    "- ",
    "+",
    "'a'",
    "'b' ",
    "\n'c'",
    "\n-- c\n",
    " -- d\n",
    "/* e */",
    "\n/* f */ ",
    " /* g */\n",
    "/*! h */",
    "\n",
    "insert into ",
    "values ",
    "set ",
    "update ",
    "delete ",
    "returning ",
    "on conflict ",
    "on duplicate key update ",
    "do update ",
    "left ",
    "join ",
    "on ",
    "using ",
    "create ",
    "table ",
    "view ",
    "index ",
    "if ",
    "not ",
    "exists ",
    "null ",
    "x",
    "E",
    "over ",
    "rows ",
    "row ",
    "merge into ",
    "matched ",
    "[",
    "]",
    "`q`",
    "\"q\"",
    "$1",
    "$$ z $$",
    "E'a\\'' ",
    "\n'x\\'y' ",
    "\r",
    " -- r\r",
    "window ",
    "w as (",
    "fetch first ",
    "lateral ",
    "a_rather_long_column_name, a_rather_long_column_name, ",
    ":",
    ":=",
    "::",
    "@",
    "?",
    "||",
    "#",
    "explain ",
    "like ",
    "replace ",
    "for ",
    "distinct ",
    "key ",
    "recursive ",
    "is ",
    "prepare ",
    ";",
    "; ",
    "select 1",
    "\\",
    "  ",
    "\t",
    "é",
];

struct Generator(u64);

impl Generator {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % below
    }

    fn script(&mut self) -> String {
        let length = 1 + self.next(24);
        (0..length).map(|_| FRAGMENTS[self.next(FRAGMENTS.len())]).collect()
    }
}

fn meaning(sql: &str, flavor: Flavor) -> Vec<(TokenKind, String)> {
    tokens(sql, flavor)
        .filter(|token| token.kind != TokenKind::Comment)
        .map(|token| (token.kind, token.text(sql).to_owned()))
        .map(|(kind, text)| match kind {
            TokenKind::Word => (kind, text.to_ascii_lowercase()),
            _ => (kind, text),
        })
        .collect()
}

#[test]
fn no_rewrite_of_any_text_changes_its_tokens_or_the_result_of_another_pass() {
    let mut generator = Generator(0x9e37_79b9_7f4a_7c15);
    let mut changed = 0;
    for _ in 0..4_000 {
        let sql = generator.script();
        for flavor in FLAVORS {
            for how in REWRITES {
                let Some(new) = whole(&sql, flavor, how) else {
                    continue;
                };
                changed += 1;
                assert_eq!(
                    meaning(&new, flavor),
                    meaning(&sql, flavor),
                    "{flavor:?} {how:?}: {sql:?}"
                );
                assert_eq!(
                    split(&new, flavor).len(),
                    split(&sql, flavor).len(),
                    "{flavor:?} {how:?}: {sql:?}"
                );
                assert_eq!(
                    whole(&new, flavor, how),
                    None,
                    "{flavor:?} {how:?}: {sql:?} became {new:?}"
                );
            }
        }
    }
    assert!(changed > 30_000, "only {changed} texts changed");
}

#[test]
fn any_selection_keeps_the_tokens_of_the_whole_script() {
    let mut generator = Generator(0x2545_f491_4f6c_dd1d);
    for _ in 0..4_000 {
        let sql = generator.script();
        let start = sql.floor_char_boundary(generator.next(sql.len() + 1));
        let end = sql.floor_char_boundary(start + generator.next(sql.len() - start + 1));
        for flavor in FLAVORS {
            for how in REWRITES {
                let Some(new) = rewrite(&sql, flavor, start..end, how) else {
                    continue;
                };
                let after = [&sql[..start], new.as_str(), &sql[end..]].concat();
                assert_eq!(
                    meaning(&after, flavor),
                    meaning(&sql, flavor),
                    "{flavor:?} {how:?}: {sql:?} {start}..{end}"
                );
            }
        }
    }
}

#[test]
fn deep_nesting_does_not_run_out_of_stack() {
    let sql = format!("{}select 1{}", "select (".repeat(500), ")".repeat(500));
    let new = whole(&sql, Flavor::Postgres, Rewrite::Minify);
    assert_eq!(new, None);
    assert!(whole(&sql, Flavor::Postgres, FORMAT).is_some_and(|new| new.lines().count() > 1_000));
}
