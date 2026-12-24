use super::{Splits, assert_splits, only};
use crate::split::Flavor;

const CASES: &Splits = &[
    ("select 'a\\'; select 2", &["select 'a\\'", "select 2"]),
    ("select E'a\\';b'; select 2", &["select E'a\\';b'", "select 2"]),
    ("select e'\\\\'; select 2", &["select e'\\\\'", "select 2"]),
    ("select E'it''s;'; select 2", &["select E'it''s;'", "select 2"]),
    (
        "select E'a'\n'x\\'; y'; select 2",
        &["select E'a'\n'x\\'; y'", "select 2"],
    ),
    (
        "select e'a' -- b\r\n -- c\n 'b'\r'x\\'; y'; select 2",
        &["select e'a' -- b\r\n -- c\n 'b'\r'x\\'; y'", "select 2"],
    ),
    ("select 'a'\n'x\\'; select 2", &["select 'a'\n'x\\'", "select 2"]),
    ("select E'a' 'x\\'; select 2", &["select E'a' 'x\\'", "select 2"]),
    ("select E'a', \n'x\\'; select 2", &["select E'a', \n'x\\'", "select 2"]),
    (
        "select E'a' /* b */\n'x\\'; select 2",
        &["select E'a' /* b */\n'x\\'", "select 2"],
    ),
    ("select E'a';\n'x\\'; select 2", &["select E'a'", "'x\\'", "select 2"]),
    ("select 1 -- a; b\r; select 2", &["select 1", "select 2"]),
    ("select E 'a\\'; select 2", &["select E 'a\\'", "select 2"]),
    ("select fee'a\\'; select 2", &["select fee'a\\'", "select 2"]),
    (
        "select note'a\\'; select _e'b\\'; select 3",
        &["select note'a\\'", "select _e'b\\'", "select 3"],
    ),
    (
        "select U&'d\\0061t\\+000061;'; select 2",
        &["select U&'d\\0061t\\+000061;'", "select 2"],
    ),
    ("select $$a;b$$; select 2", &["select $$a;b$$", "select 2"]),
    (
        "select $fn$a;$$;b$fn$; select 2",
        &["select $fn$a;$$;b$fn$", "select 2"],
    ),
    (
        "select $a$ $b$ ; $b$ ; $a$; select 2",
        &["select $a$ $b$ ; $b$ ; $a$", "select 2"],
    ),
    (
        "select $é$ ; $é$; select $_1$;$_1$",
        &["select $é$ ; $é$", "select $_1$;$_1$"],
    ),
    (
        "select $$'$$; select $q$it's; \"$q$",
        &["select $$'$$", "select $q$it's; \"$q$"],
    ),
    (
        "select $$ -- not a comment; $$; select $$/*$$",
        &["select $$ -- not a comment; $$", "select $$/*$$"],
    ),
    (
        "create function f() returns int as $body$ begin return 1; end; $body$ language plpgsql; select f()",
        &[
            "create function f() returns int as $body$ begin return 1; end; $body$ language plpgsql",
            "select f()",
        ],
    ),
    (
        "do $$ begin perform 1; end $$; select 1",
        &["do $$ begin perform 1; end $$", "select 1"],
    ),
    ("select $1; select $2 + $3", &["select $1", "select $2 + $3"]),
    ("select $1, '$'; select 2", &["select $1, '$'", "select 2"]),
    ("select $; select 2", &["select $", "select 2"]),
    ("select $ $; select 2", &["select $ $", "select 2"]),
    ("select $1$; select $2$", &["select $1$", "select $2$"]),
    (
        "select a$b$ from t; select $b$;$b$",
        &["select a$b$ from t", "select $b$;$b$"],
    ),
    ("select $a b$; select 2", &["select $a b$", "select 2"]),
    (
        "select '1'::int; select a::text from t",
        &["select '1'::int", "select a::text from t"],
    ),
    (
        "select ';'::text::bytea; select 2",
        &["select ';'::text::bytea", "select 2"],
    ),
    ("select 1 /* a /* b; */ c; */; select 2", &["select 1", "select 2"]),
    ("/* /* /* ; */ */ */ select 1; select 2", &["select 1", "select 2"]),
    ("select 1 /* a */ ; */; select 2", &["select 1", "*/", "select 2"]),
    ("select 1 # 2; select 3", &["select 1 # 2", "select 3"]),
    ("select 1--1; select 2", &["select 1"]),
    ("select `; select 2", &["select `", "select 2"]),
    ("select a[1;2]; select 2", &["select a[1", "2]", "select 2"]),
    (
        "delimiter //\nselect 1; select 2//",
        &["delimiter //\nselect 1", "select 2//"],
    ),
    (
        "create function f() returns int language sql begin atomic select 1; select 2; end; select 3",
        &[
            "create function f() returns int language sql begin atomic select 1; select 2; end",
            "select 3",
        ],
    ),
    (
        "create or replace procedure p() begin atomic select case when a then 1 else 2 end; insert into t values (1); end; select 1",
        &[
            "create or replace procedure p() begin atomic select case when a then 1 else 2 end; insert into t values (1); end",
            "select 1",
        ],
    ),
    (
        "create function f() returns numeric begin atomic select case when a then 1. end; end; select 2",
        &[
            "create function f() returns numeric begin atomic select case when a then 1. end; end",
            "select 2",
        ],
    ),
    (
        "create or replace rule r as on delete to v do instead ( delete from a; delete from b where (c); ); delete from d",
        &[
            "create or replace rule r as on delete to v do instead ( delete from a; delete from b where (c); )",
            "delete from d",
        ],
    ),
    (
        "create rule r as on insert to v do instead nothing; create table rule (a int; select 1",
        &[
            "create rule r as on insert to v do instead nothing",
            "create table rule (a int",
            "select 1",
        ],
    ),
    (
        "begin; update t set a = 1; end; select 1",
        &["begin", "update t set a = 1", "end", "select 1"],
    ),
    (
        "create function f() returns int return 1; begin; select 1; end",
        &["create function f() returns int return 1", "begin", "select 1", "end"],
    ),
    (
        "create table function_log (atomic int); begin; select 1",
        &["create table function_log (atomic int)", "begin", "select 1"],
    ),
    (
        "create trigger t before insert on x for each row execute function f(); select 1",
        &[
            "create trigger t before insert on x for each row execute function f()",
            "select 1",
        ],
    ),
];

#[test]
fn postgres_constructs() {
    assert_splits(Flavor::Postgres, CASES);
}

#[test]
fn postgres_flags_what_the_script_leaves_open() {
    let cases = [
        "select 'abc; select 2",
        "select \"abc; select 2",
        "select E'abc\\'; select 2",
        "select $$ abc; select 2",
        "select $tag$ abc; $ta$ $tag select 2",
        "select 1 /* a /* b */ ; select 2",
        "/* open; select 2",
        "create rule r as on delete to v do instead (delete from a; select 2",
    ];
    for sql in cases {
        let statement = only(sql, Flavor::Postgres);
        assert_eq!(statement.text(sql), sql);
        assert!(statement.unterminated, "{sql:?}");
    }
    assert!(!only("select $$a$$ -- fine", Flavor::Postgres).unterminated);
}
