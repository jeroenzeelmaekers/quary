use super::texts;
use crate::split::{Flavor, Syntax, split};

#[test]
fn pg_dump_output_splits_without_its_psql_commands() {
    let sql = "--\n-- PostgreSQL database dump\n--\n\n\\restrict Nb4Hk7M9CSe8y391lZzEkmzJ\n\n-- Dumped by pg_dump version 19.0\n\n\
        SET standard_conforming_strings = on;\nSELECT pg_catalog.set_config('search_path', '', false);\n\n\
        CREATE FUNCTION public.touch_updated_at() RETURNS trigger\n    LANGUAGE plpgsql\n    AS $$\nBEGIN\n    NEW.updated_at := now();\n    RETURN NEW;\nEND\n$$;\n\n\
        --\n-- Data for Name: Mixed Case \"Quoted\" Table; Type: TABLE DATA; Schema: public; Owner: quary\n--\n\n\
        COPY public.\"Mixed Case \"\"Quoted\"\" Table\" (\"Id\", \"semi;colon--\") FROM stdin;\n1\thostile\n\\.\n\n\n\
        --\n-- PostgreSQL database dump complete\n--\n\n\\unrestrict Nb4Hk7M9CSe8y391lZzEkmzJ\n\n";
    let statements = split(sql, Flavor::Postgres);
    let keywords: Vec<_> = statements.iter().map(|s| s.first_keyword(sql)).collect();
    assert_eq!(keywords, [Some("SET"), Some("SELECT"), Some("CREATE"), Some("COPY")]);
    let rows = statements[3].copy_data.clone().and_then(|data| sql.get(data));
    assert_eq!(rows, Some("1\thostile\n"));
}

#[test]
fn other_psql_commands_are_left_for_the_server_to_refuse() {
    assert_eq!(
        texts("\\connect other\nselect 1; select 2", Flavor::Postgres),
        ["\\connect other\nselect 1", "select 2"]
    );
    assert_eq!(
        texts("\\restricted\nselect 1", Flavor::Postgres),
        ["\\restricted\nselect 1"]
    );
    assert_eq!(texts("\\restrict", Flavor::Postgres), [""; 0]);
    assert_eq!(
        texts("select 1 \\restrict x\n; select 2", Flavor::Postgres),
        ["select 1 \\restrict x", "select 2"]
    );
}

#[test]
fn mysqldump_output_splits_into_its_statements() {
    let sql = "-- MySQL dump 10.13  Distrib 8.4.13, for Linux (aarch64)\n--\n\
        /*!40101 SET @OLD_SQL_MODE=@@SQL_MODE, SQL_MODE='NO_AUTO_VALUE_ON_ZERO' */;\n\
        INSERT INTO `t` VALUES (1,'O\\'Brien','line one\\nline two');\n\
        /*!50003 SET sql_mode              = 'ONLY_FULL_GROUP_BY' */ ;\nDELIMITER ;;\n\
        /*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `touch` BEFORE UPDATE ON `orders` FOR EACH ROW BEGIN\n    SET NEW.a = 1;\nEND */;;\n\
        DELIMITER ;\nDELIMITER ;;\nCREATE DEFINER=`root`@`localhost` PROCEDURE `refresh`()\nBEGIN\n    DELETE FROM a;\n    DELETE FROM b;\nEND ;;\nDELIMITER ;\n\
        /*!50001 CREATE ALGORITHM=UNDEFINED */\n/*!50013 DEFINER=`root`@`localhost` SQL SECURITY DEFINER */\n/*!50001 VIEW `v` AS select 1 */;\n";
    let found = texts(sql, Flavor::MySql);
    assert_eq!(found.len(), 6);
    assert!(found[3].starts_with("/*!50003 CREATE*/") && found[3].ends_with("END */"));
    assert!(found[4].starts_with("CREATE DEFINER") && found[4].ends_with("END"));
    assert!(found[5].starts_with("/*!50001 CREATE") && found[5].ends_with("select 1 */"));
    assert!(split(sql, Flavor::MySql).iter().all(|s| !s.unterminated));
}

#[test]
fn a_mariadb_dump_opens_with_a_comment_that_joins_its_first_statement() {
    let sql = "/*M!999999\\- enable the sandbox mode */ \n-- MariaDB dump\n/*!40101 SET NAMES utf8mb4 */;\nSELECT 1;\n";
    let found = texts(sql, Flavor::MySql);
    assert_eq!(found.len(), 2);
    assert!(found[0].ends_with("/*!40101 SET NAMES utf8mb4 */"));
}

#[test]
fn an_ansi_mysqldump_splits_with_double_quoted_names() {
    let ansi = Syntax {
        ansi_quotes: true,
        ..Flavor::MySql.into()
    };
    let sql = "CREATE TABLE \"Mixed Case \"\"Quoted\"\" `Table`\" (\n  \"back\\\" int,\n  \"semi;colon--\" text\n);\nINSERT INTO \"t\" VALUES ('O\\'Brien;');\n";
    assert_eq!(split(sql, ansi).len(), 2);
}
