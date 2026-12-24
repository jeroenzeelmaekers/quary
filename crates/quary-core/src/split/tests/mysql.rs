use super::{Splits, assert_splits, only};
use crate::split::Flavor;

const CASES: &Splits = &[
    ("select 'a\\'; b'; select 2", &["select 'a\\'; b'", "select 2"]),
    ("select 'a\\\\'; select 2", &["select 'a\\\\'", "select 2"]),
    ("select \"a\\\"; b\"; select 2", &["select \"a\\\"; b\"", "select 2"]),
    (
        "select 'a''b;'; select \"c\"\";\"",
        &["select 'a''b;'", "select \"c\"\";\""],
    ),
    ("select E'a\\'; b'; select 2", &["select E'a\\'; b'", "select 2"]),
    ("select `a;b` from t; select 2", &["select `a;b` from t", "select 2"]),
    ("select `a``;b`; select 2", &["select `a``;b`", "select 2"]),
    ("select `a\\`; select 2", &["select `a\\`", "select 2"]),
    ("select 1 # c; d\n; select 2", &["select 1", "select 2"]),
    ("# only; a comment\nselect 1", &["select 1"]),
    ("select '#'; select 2 #", &["select '#'", "select 2"]),
    ("select 1 -- c;\n; select 2", &["select 1", "select 2"]),
    ("select 1 --\n; select 2", &["select 1", "select 2"]),
    ("select 1 --\tc;\n; select 2", &["select 1", "select 2"]),
    ("select 1--1; select 2", &["select 1--1", "select 2"]),
    ("select 1 --", &["select 1"]),
    ("select 1 /* a /* b */; select 2 /* c */", &["select 1", "select 2"]),
    ("/* a /* b */ c */; select 2", &["c */", "select 2"]),
    (
        "/*!40101 SET NAMES utf8 */; select 1",
        &["/*!40101 SET NAMES utf8 */", "select 1"],
    ),
    (
        "/*M!100100 set x = 1; */; select 1",
        &["/*M!100100 set x = 1; */", "select 1"],
    ),
    (
        "select /*+ NO_MERGE(t) */ 1; /* plain */",
        &["select /*+ NO_MERGE(t) */ 1"],
    ),
    ("select $$; select 2", &["select $$", "select 2"]),
    ("select [1;2]", &["select [1", "2]"]),
    (
        "DELIMITER $$\nCREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END$$\nDELIMITER ;\nSELECT 3;",
        &["CREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END", "SELECT 3"],
    ),
    (
        "delimiter //\r\nselect 1; select 2//\r\nselect 3 //\r\ndelimiter ;\r\nselect 4; select 5",
        &["select 1; select 2", "select 3", "select 4", "select 5"],
    ),
    (
        "DELIMITER ;;\nselect 1; select 2;;\nselect 3;;;;",
        &["select 1; select 2", "select 3"],
    ),
    (
        "delimiter go\nselect 1; select 2 go select 3 go",
        &["select 1; select 2", "select 3"],
    ),
    (
        "delimiter go\nselect category, go_on, ergo from cargo; select 3go go\nselect 'go' go",
        &["select category, go_on, ergo from cargo; select 3go", "select 'go'"],
    ),
    (
        "delimiter $go\nselect 1$go select a$gone $go select 2",
        &["select 1", "select a$gone", "select 2"],
    ),
    (
        "delimiter go\nselect * from emp$go; select go$ from t go\nselect 2",
        &["select * from emp$go; select go$ from t", "select 2"],
    ),
    ("delimiter x§\nselect 1 x§x§ select 2 x§", &["select 1", "select 2"]),
    ("delimiter é\nselect café é select 2", &["select café", "select 2"]),
    ("delimiter §§\nselect a§§ select 2§§", &["select a", "select 2"]),
    (
        "create procedure p() begin select a as end from t; select a end, t.end from t; set @end = 1; select end from t; end; select 2",
        &[
            "create procedure p() begin select a as end from t; select a end, t.end from t; set @end = 1; select end from t; end",
            "select 2",
        ],
    ),
    (
        "create procedure p() begin select case when t.end > 1 then 2 end as end from t; end; select 2",
        &[
            "create procedure p() begin select case when t.end > 1 then 2 end as end from t; end",
            "select 2",
        ],
    ),
    (
        "create trigger t before insert on x for each row begin set new.a = case when new.b then 1. end; set new.c = case when new.b then {d '2026-01-01'} end; end; select 2",
        &[
            "create trigger t before insert on x for each row begin set new.a = case when new.b then 1. end; set new.c = case when new.b then {d '2026-01-01'} end; end",
            "select 2",
        ],
    ),
    (
        "create procedure p() begin select a as begin from t; select begin from t; select a begin from t; if a then begin select 1; end; else begin select 2; end; end if; l: begin select 3; end l; end; select 4",
        &[
            "create procedure p() begin select a as begin from t; select begin from t; select a begin from t; if a then begin select 1; end; else begin select 2; end; end if; l: begin select 3; end l; end",
            "select 4",
        ],
    ),
    (
        "create procedure p() begin declare continue handler for not found begin set a = 1; end; declare b int; while a do begin select 1; end; end while; end; select 2",
        &[
            "create procedure p() begin declare continue handler for not found begin set a = 1; end; declare b int; while a do begin select 1; end; end while; end",
            "select 2",
        ],
    ),
    (
        "create procedure p() begin case x when 1 then repeat set y = 1; until y end repeat; end case; end; select 2",
        &[
            "create procedure p() begin case x when 1 then repeat set y = 1; until y end repeat; end case; end",
            "select 2",
        ],
    ),
    (
        "create procedure p() begin for i in 1..3 do select i; end for; declare exit handler for sqlexception begin end; end; select 2",
        &[
            "create procedure p() begin for i in 1..3 do select i; end for; declare exit handler for sqlexception begin end; end",
            "select 2",
        ],
    ),
    (
        "create trigger t before insert on x for each row begin set new.begin = 1; /*!50000 set new.a = 1; */ end; select 2",
        &[
            "create trigger t before insert on x for each row begin set new.begin = 1; /*!50000 set new.a = 1; */ end",
            "select 2",
        ],
    ),
    (
        "delimiter //\nselect '//'; select `//` -- //\n// select 2",
        &["select '//'; select `//`", "select 2"],
    ),
    ("delimiter\t$$\nselect 1$$ select 2", &["select 1", "select 2"]),
    (
        "delimiter $$ ignored words\nselect 1$$ select 2",
        &["select 1", "select 2"],
    ),
    ("delimiter \nselect 1; select 2", &["select 1", "select 2"]),
    ("delimiter", &["delimiter"]),
    ("delimiter;\nselect 1", &["delimiter", "select 1"]),
    (
        "select 'DELIMITER $$'; select 2",
        &["select 'DELIMITER $$'", "select 2"],
    ),
    (
        "select 1;\nselect '\nDELIMITER //\n'; select 2",
        &["select 1", "select '\nDELIMITER //\n'", "select 2"],
    ),
    ("/* \nDELIMITER //\n */ select 1; select 2", &["select 1", "select 2"]),
    (
        "select delimiter from t; select 2",
        &["select delimiter from t", "select 2"],
    ),
    (
        "select 1; -- note\nDELIMITER //\nselect 2; select 3",
        &["select 1", "select 2; select 3"],
    ),
    (
        "CREATE PROCEDURE p() BEGIN IF a THEN SELECT 1; END IF; WHILE x DO SET x = x - 1; END WHILE; END; SELECT 2",
        &[
            "CREATE PROCEDURE p() BEGIN IF a THEN SELECT 1; END IF; WHILE x DO SET x = x - 1; END WHILE; END",
            "SELECT 2",
        ],
    ),
    (
        "create procedure p() begin l: loop leave l; end loop; repeat set x = 1; until x end repeat; end; select 2",
        &[
            "create procedure p() begin l: loop leave l; end loop; repeat set x = 1; until x end repeat; end",
            "select 2",
        ],
    ),
    (
        "create procedure p() begin case x when 1 then select 1; else select 2; end case; select 3; end; select 4",
        &[
            "create procedure p() begin case x when 1 then select 1; else select 2; end case; select 3; end",
            "select 4",
        ],
    ),
    (
        "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.a = CASE WHEN NEW.a IS NULL THEN 0 ELSE NEW.a END; SET NEW.b = 1; END; SELECT 1",
        &[
            "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW BEGIN SET NEW.a = CASE WHEN NEW.a IS NULL THEN 0 ELSE NEW.a END; SET NEW.b = 1; END",
            "SELECT 1",
        ],
    ),
    (
        "create function f() returns int begin outer_block: begin declare x int; begin set x = 1; end; end outer_block; return 1; end; select 1",
        &[
            "create function f() returns int begin outer_block: begin declare x int; begin set x = 1; end; end outer_block; return 1; end",
            "select 1",
        ],
    ),
    (
        "CREATE DEFINER=`root`@`localhost` EVENT e ON SCHEDULE EVERY 1 DAY DO BEGIN DELETE FROM t; END; SELECT 1",
        &[
            "CREATE DEFINER=`root`@`localhost` EVENT e ON SCHEDULE EVERY 1 DAY DO BEGIN DELETE FROM t; END",
            "SELECT 1",
        ],
    ),
    (
        "create procedure p() begin select 'end;'; /* end; */ select `end`; end; select 1",
        &[
            "create procedure p() begin select 'end;'; /* end; */ select `end`; end",
            "select 1",
        ],
    ),
    (
        "create procedure p() select 1; select 2",
        &["create procedure p() select 1", "select 2"],
    ),
    (
        "create or replace definer = root@localhost procedure p() begin select 1; end; create definer=current_user() trigger t before insert on x for each row begin set new.a = 1; end; select 1",
        &[
            "create or replace definer = root@localhost procedure p() begin select 1; end",
            "create definer=current_user() trigger t before insert on x for each row begin set new.a = 1; end",
            "select 1",
        ],
    ),
    (
        "create definer = event@function aggregate function event() returns int begin return 1; end; select 1",
        &[
            "create definer = event@function aggregate function event() returns int begin return 1; end",
            "select 1",
        ],
    ),
    (
        "BEGIN; UPDATE t SET a = 1; COMMIT;",
        &["BEGIN", "UPDATE t SET a = 1", "COMMIT"],
    ),
    (
        "create table t (`begin` int, `trigger` int); select 1",
        &["create table t (`begin` int, `trigger` int)", "select 1"],
    ),
    (
        "select if(a, 1, 2); select repeat('a', 3); end",
        &["select if(a, 1, 2)", "select repeat('a', 3)", "end"],
    ),
];

#[test]
fn mysql_constructs() {
    assert_splits(Flavor::MySql, CASES);
}

#[test]
fn mysql_flags_what_the_script_leaves_open() {
    let cases = [
        "select 'abc; select 2",
        "select 'abc\\'; select 2",
        "select 'abc\\",
        "select \"abc; select 2",
        "select `abc; select 2",
        "select 1 /* a /* b ; select 2",
        "/*! open; select 2",
        "delimiter //\nselect 'abc// select 2",
    ];
    for sql in cases {
        let statements = super::texts(sql, Flavor::MySql);
        assert_eq!(statements.len(), 1, "{sql:?}");
        assert!(sql.ends_with(statements[0]), "{sql:?}");
        assert!(crate::split::split(sql, Flavor::MySql)[0].unterminated, "{sql:?}");
    }
    assert!(!only("select 'a\\'' # fine", Flavor::MySql).unterminated);
    let closed = "delimiter //\ncreate procedure p() begin select 1; if a then select 2; end if; end";
    assert!(!only(closed, Flavor::MySql).unterminated);
}

#[test]
fn a_delimiter_longer_than_the_mysql_client_accepts_is_ordinary_sql() {
    let sql = "delimiter 123456789012345\nselect 1; select 2 123456789012345 select 3";
    assert_eq!(super::texts(sql, Flavor::MySql), ["select 1; select 2", "select 3"]);
    let sql = "delimiter 1234567890123456\nselect 1; select 2";
    assert_eq!(
        super::texts(sql, Flavor::MySql),
        ["delimiter 1234567890123456\nselect 1", "select 2"]
    );
}

#[test]
fn a_delimiter_closes_a_routine_body_without_flagging_it() {
    let sql =
        "delimiter //\ncreate procedure p() begin select 1; end//\ncreate procedure q() begin select 1; //\nselect 2//";
    let statements = crate::split::split(sql, Flavor::MySql);
    assert_eq!(statements.len(), 3);
    assert!(statements.iter().all(|statement| !statement.unterminated));
}
