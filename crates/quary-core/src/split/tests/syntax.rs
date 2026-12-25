use crate::split::{Flavor, Statement, Syntax, TokenKind, split, split_in_turns, statement_at, tokens};

#[test]
fn a_script_is_read_in_another_way_from_a_statement_on() {
    let escapes_off = Syntax {
        backslash_escapes: false,
        ..Syntax::from(Flavor::MySql)
    };
    let sql = "DELIMITER $$\nSET a$$ SELECT 'C:\\'$$ SELECT 'b;$$'$$ SELECT 3$$";
    let texts = |turns: &[(usize, Syntax)]| -> Vec<&str> {
        let statements = split_in_turns(sql, Flavor::MySql, turns);
        statements.iter().map(|statement| statement.text(sql)).collect()
    };
    assert_eq!(
        texts(&[(1, escapes_off)]),
        ["SET a", "SELECT 'C:\\'", "SELECT 'b;$$'", "SELECT 3"]
    );
    assert_eq!(texts(&[]).len(), split(sql, Flavor::MySql).len());
    assert_ne!(texts(&[]), texts(&[(1, escapes_off)]));
}

fn texts(sql: &str, syntax: Syntax) -> Vec<&str> {
    split(sql, syntax).iter().map(|statement| statement.text(sql)).collect()
}

const MYSQL: Syntax = Syntax {
    flavor: Flavor::MySql,
    backslash_escapes: true,
    ansi_quotes: false,
};

#[test]
fn a_flavor_stands_for_its_servers_default_settings() {
    assert_eq!(Syntax::from(Flavor::MySql), MYSQL);
    for flavor in [Flavor::Generic, Flavor::Postgres, Flavor::Sqlite] {
        let syntax = Syntax::from(flavor);
        assert!(!syntax.backslash_escapes && syntax.ansi_quotes, "{flavor:?}");
    }
}

#[test]
fn postgres_without_standard_conforming_strings_escapes_in_plain_strings_only() {
    let off = Syntax {
        backslash_escapes: true,
        ..Flavor::Postgres.into()
    };
    let sql = r"select 'a\'; b'; select 2";
    assert_eq!(texts(sql, off), [r"select 'a\'; b'", "select 2"]);
    assert_eq!(texts(sql, Flavor::Postgres.into()), [r"select 'a\'", "b'; select 2"]);
    let sql = r#"select "a\"; select E'\';'; select $$\$$; select 4"#;
    let expected = [r#"select "a\""#, r"select E'\';'", r"select $$\$$", "select 4"];
    assert_eq!(texts(sql, off), expected);
    assert_eq!(texts(sql, Flavor::Postgres.into()), expected);
}

#[test]
fn mysql_no_backslash_escapes_leaves_backslashes_alone() {
    let plain = Syntax {
        backslash_escapes: false,
        ..MYSQL
    };
    let sql = r#"select 'a\'; select "b\"; select 3"#;
    assert_eq!(texts(sql, plain), [r"select 'a\'", r#"select "b\""#, "select 3"]);
    assert_eq!(split(sql, MYSQL).len(), 1);
}

#[test]
fn mysql_ansi_quotes_makes_double_quotes_names_without_escapes() {
    let ansi = Syntax {
        ansi_quotes: true,
        ..MYSQL
    };
    let sql = r#"select "a\"; select 'b\';'; select 3"#;
    assert_eq!(texts(sql, ansi), [r#"select "a\""#, r"select 'b\';'", "select 3"]);
    let kind = |syntax| tokens("\"a\"", syntax).next().map(|token| token.kind);
    assert_eq!(kind(ansi), Some(TokenKind::QuotedIdentifier));
    assert_eq!(kind(MYSQL), Some(TokenKind::String));
}

#[test]
fn the_statement_at_a_cursor_follows_the_settings_too() {
    let plain = Syntax {
        backslash_escapes: false,
        ..MYSQL
    };
    let sql = r"select 'a\'; select 2";
    let at = |syntax| statement_at(sql, syntax, sql.len()).map(|statement: Statement| statement.range.start);
    assert_eq!(at(plain), Some(13));
    assert_eq!(at(MYSQL), Some(0));
}
