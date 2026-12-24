use super::property::assert_well_formed;
use super::{FLAVORS, texts};
use crate::split::{Flavor, split};

const RICH: &str = "-- héader\r\nselect 'it''s; é', E'a\\'b', \"q;\"\"\", `b;``` /* c; /* d */ e */ from t where a = $1::int;\r\n\
    DELIMITER $$\r\ncreate procedure p() begin if a then select 1; end if; end$$\r\nDELIMITER ;\r\n\
    create trigger t after insert on x begin select case when 1 then '日本;' end; end;\n\
    select $fn$ body; $$ 😀 $fn$, [br;acket] # hash;\n; insert into t values (1) returning id; pragma x = 1; select 'open";

#[test]
fn every_prefix_of_a_script_is_split_without_panicking() {
    for (end, _) in RICH.char_indices().chain([(RICH.len(), ' ')]) {
        for flavor in FLAVORS {
            assert_well_formed(&RICH[..end], flavor);
        }
    }
}

#[test]
fn every_suffix_of_a_script_is_split_without_panicking() {
    for (start, _) in RICH.char_indices() {
        for flavor in FLAVORS {
            assert_well_formed(&RICH[start..], flavor);
        }
    }
}

#[test]
fn lone_openers_and_stray_closers_become_one_last_statement() {
    let inputs = [
        "'",
        "\"",
        "`",
        "$",
        "$$",
        "$a$",
        "$a",
        "$1",
        "E'",
        "e'\\",
        "'\\",
        "\\",
        "/*",
        "/*/",
        "/**",
        "*/",
        "--",
        "#",
        "[",
        "]",
        "(",
        ")",
        "::",
        ":",
        "=",
        "\0",
        "\u{feff}",
        "é",
        "$é",
        "$$$",
        "$$$$$",
        "$a$$a",
        "/*!",
        "/*M!",
        "DELIMITER",
        "DELIMITER ",
        "DELIMITER  \t",
        "delimiter ;",
        "delimiter ;;",
        "delimiter é",
        "delimiter é\né",
        "delimiter '\n'",
        "delimiter --\n--",
        "delimiter /*\n/*",
        "begin",
        "end",
        "case",
        "end end end;",
        "create",
        "create trigger",
        "create trigger begin",
        "create procedure begin begin case case",
        "end if",
        "begin atomic",
        "\\.",
        "\\restrict",
        "\\unrestrict x",
        "copy t from stdin",
        "copy t from stdin;",
        "copy t from stdin;\n",
        "copy t from stdin;\n\\.",
        "copy t from stdin;\n;",
    ];
    for sql in inputs {
        for flavor in FLAVORS {
            let statements = assert_well_formed(sql, flavor);
            assert!(statements.len() <= 2, "{flavor:?}: {sql:?}");
        }
    }
}

#[test]
fn an_unterminated_construct_takes_the_rest_of_the_script() {
    let openers = ["'", "\"", "/*"];
    for opener in openers {
        let sql = format!("select 1; select 2 {opener} ; select 3; -- x\n select 4;");
        for flavor in FLAVORS {
            let statements = assert_well_formed(&sql, flavor);
            assert_eq!(statements.len(), 2, "{flavor:?}: {sql:?}");
            assert!(!statements[0].unterminated);
            assert!(statements[1].unterminated);
            assert_eq!(statements[1].text(&sql), &sql[10..]);
        }
    }
}

#[test]
fn a_comment_left_open_alone_is_still_reported() {
    for flavor in FLAVORS {
        let sql = "select 1;\n/* never closed";
        let statements = assert_well_formed(sql, flavor);
        assert_eq!(statements.len(), 2);
        assert_eq!(statements[1].text(sql), "/* never closed");
        assert_eq!(statements[1].first_keyword(sql), None);
        assert!(statements[1].unterminated && !statements[1].returns_rows);
    }
}

#[test]
fn dollar_parameters_and_casts_are_not_dollar_quotes() {
    let sql = "select $1::text, $2 :: int[], a::b$c from t where x = $3; select '$$'::text, $4";
    assert_eq!(
        texts(sql, Flavor::Postgres),
        [
            "select $1::text, $2 :: int[], a::b$c from t where x = $3",
            "select '$$'::text, $4"
        ]
    );
    assert!(
        split(sql, Flavor::Postgres)
            .iter()
            .all(|statement| !statement.unterminated)
    );
}

#[test]
fn crlf_scripts_split_like_lf_scripts() {
    let lf = "-- a\nselect 1; -- b\nselect 'x\ny';\n/* c\n */\nselect 3 # d\n;\n";
    let crlf = lf.replace('\n', "\r\n");
    for flavor in FLAVORS {
        let expected: Vec<String> = texts(lf, flavor)
            .iter()
            .map(|text| text.replace('\n', "\r\n"))
            .collect();
        assert_eq!(texts(&crlf, flavor), expected, "{flavor:?}");
        assert_well_formed(&crlf, flavor);
    }
}

#[test]
fn pathological_repetition_stays_linear() {
    let repeated = [
        "$a ",
        "$a$",
        "$",
        "'",
        "''",
        "\\'",
        "/*",
        "*/",
        "/*/",
        "--",
        "-\n",
        "(",
        "begin ",
        "end ",
        "case ",
        "create trigger t begin ",
        "delimiter $$\n",
        "delimiter aaaaaaaa\naaaaaaa",
        "e'",
        "$1",
        ":",
        "\\.\n",
        "copy t from stdin;\n",
        "\\restrict x\n",
        "with a as (delete from t) ",
        "é",
        ";",
        "[",
        "$aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa$ $aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa ",
    ];
    for piece in repeated {
        let sql = piece.repeat(300_000 / piece.len());
        for flavor in FLAVORS {
            let statements = split(&sql, flavor);
            assert!(statements.len() <= sql.len(), "{flavor:?}: {piece:?}");
        }
    }
}
