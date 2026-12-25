use super::word::Word;
use super::{Flavor, Syntax};

pub(super) struct Rules {
    pub flavor: Flavor,
    pub backslash_escapes: bool,
    pub double_quoted_strings: bool,
    pub escape_prefix: bool,
    pub backticks: bool,
    pub brackets: bool,
    pub dollar_quotes: bool,
    pub nested_comments: bool,
    pub hash_comments: bool,
    pub comments_end_at_return: bool,
    pub dashes_need_space: bool,
    pub executable_comments: bool,
    pub delimiter_directive: bool,
    pub psql_restrict: bool,
    pub inline_copy_data: bool,
    pub rules_hold_statements: bool,
    pub begin_needs_atomic: bool,
    pub compound_ends: bool,
    pub replace_writes: bool,
    pub bodies_end_after_terminator: bool,
    routines: &'static [Word],
}

impl Rules {
    pub fn of(syntax: Syntax) -> Rules {
        let flavor = syntax.flavor;
        let generic = flavor == Flavor::Generic;
        let postgres = flavor == Flavor::Postgres;
        let mysql = flavor == Flavor::MySql;
        let duckdb = flavor == Flavor::DuckDb;
        let postgres_strings = postgres || duckdb;
        Rules {
            flavor,
            backslash_escapes: syntax.backslash_escapes,
            double_quoted_strings: !syntax.ansi_quotes,
            escape_prefix: postgres_strings,
            backticks: !postgres_strings,
            brackets: flavor == Flavor::Sqlite,
            dollar_quotes: postgres_strings,
            nested_comments: postgres_strings,
            hash_comments: mysql,
            comments_end_at_return: postgres_strings,
            dashes_need_space: mysql,
            executable_comments: mysql,
            delimiter_directive: mysql,
            psql_restrict: postgres,
            inline_copy_data: postgres,
            rules_hold_statements: postgres,
            begin_needs_atomic: postgres,
            compound_ends: mysql || generic,
            replace_writes: mysql || flavor == Flavor::Sqlite,
            bodies_end_after_terminator: !generic,
            routines: match flavor {
                Flavor::Generic => &[Word::Function, Word::Procedure, Word::Trigger],
                Flavor::Postgres => &[Word::Function, Word::Procedure],
                Flavor::MySql => &[Word::Function, Word::Procedure, Word::Trigger, Word::Event],
                Flavor::Sqlite => &[Word::Trigger],
                Flavor::DuckDb => &[],
            },
        }
    }

    pub fn has_body(&self, object: Word) -> bool {
        self.routines.contains(&object)
    }
}
