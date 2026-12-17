use super::Flavor;
use super::word::Word;

pub(super) struct Rules {
    pub backslash_escapes: bool,
    pub escape_prefix: bool,
    pub backticks: bool,
    pub brackets: bool,
    pub dollar_quotes: bool,
    pub nested_comments: bool,
    pub hash_comments: bool,
    pub dashes_need_space: bool,
    pub executable_comments: bool,
    pub delimiter_directive: bool,
    pub begin_needs_atomic: bool,
    pub compound_ends: bool,
    routines: &'static [Word],
}

impl Rules {
    pub fn of(flavor: Flavor) -> Rules {
        let postgres = flavor == Flavor::Postgres;
        let mysql = flavor == Flavor::MySql;
        Rules {
            backslash_escapes: mysql,
            escape_prefix: postgres,
            backticks: !postgres,
            brackets: flavor == Flavor::Sqlite,
            dollar_quotes: postgres,
            nested_comments: postgres,
            hash_comments: mysql,
            dashes_need_space: mysql,
            executable_comments: mysql,
            delimiter_directive: mysql,
            begin_needs_atomic: postgres,
            compound_ends: mysql,
            routines: match flavor {
                Flavor::Generic => &[Word::Function, Word::Procedure, Word::Trigger],
                Flavor::Postgres => &[Word::Function, Word::Procedure],
                Flavor::MySql => &[Word::Function, Word::Procedure, Word::Trigger, Word::Event],
                Flavor::Sqlite => &[Word::Trigger],
            },
        }
    }

    pub fn has_body(&self, object: Word) -> bool {
        self.routines.contains(&object)
    }
}
