use super::Flavor;
use super::word::Word;

pub(super) struct Shape {
    pub first: Word,
    pub main_verb: Word,
    pub returning: bool,
    pub into: bool,
    pub assigns: bool,
    pub writes_in_with: bool,
    pub reads: bool,
    pub recovers: bool,
    pub analyzes: bool,
    pub creates: Word,
}

impl Shape {
    pub fn is_definition(&self) -> bool {
        matches!(
            self.creates,
            Word::Function | Word::Procedure | Word::Trigger | Word::Event | Word::Rule | Word::Policy
        )
    }

    pub fn explains(&self) -> bool {
        matches!(self.first, Word::Explain | Word::Describe | Word::Desc)
    }

    pub fn runs_its_writes(&self) -> bool {
        let names_them_only = matches!(self.first, Word::Grant | Word::Revoke | Word::Alter);
        !names_them_only && !self.is_definition() && (!self.explains() || self.analyzes)
    }
}

pub(super) fn returns_rows(shape: &Shape, flavor: Flavor) -> bool {
    let verb = match shape.first {
        Word::With if shape.main_verb == Word::Other => Word::Select,
        Word::With => shape.main_verb,
        first => first,
    };
    let postgres = flavor == Flavor::Postgres;
    let mysql = flavor == Flavor::MySql;
    let sqlite = flavor == Flavor::Sqlite;
    let duckdb = flavor == Flavor::DuckDb;
    match verb {
        Word::Select => !(shape.into && (postgres || mysql)),
        Word::Values | Word::Explain => true,
        Word::Table | Word::Show => !sqlite,
        Word::Describe | Word::Desc => mysql || duckdb || flavor == Flavor::Generic,
        Word::From | Word::Summarize | Word::Pivot | Word::Unpivot => duckdb,
        Word::Call | Word::Execute => postgres || mysql || duckdb,
        Word::Handler => mysql && shape.reads,
        Word::Help => mysql,
        Word::Xa => mysql && shape.recovers,
        Word::Pragma => (sqlite || duckdb) && !shape.assigns,
        Word::Fetch => postgres,
        Word::Analyze | Word::Check | Word::Checksum | Word::Optimize | Word::Repair => mysql,
        Word::Insert | Word::Delete => shape.returning,
        Word::Update => shape.returning && !mysql,
        Word::Replace => shape.returning && (mysql || sqlite),
        Word::Merge => shape.returning && (postgres || duckdb || flavor == Flavor::Generic),
        _ => false,
    }
}

pub(super) fn modifies_data(shape: &Shape, mentions_write: bool, replace_writes: bool) -> bool {
    let is_query = matches!(
        shape.first,
        Word::Select | Word::From | Word::Values | Word::Table | Word::With
    );
    shape.writes_in_with
        || (mentions_write && !is_query && shape.runs_its_writes())
        || matches!(shape.first, Word::Insert | Word::Update | Word::Delete | Word::Merge)
        || (replace_writes && shape.first == Word::Replace)
}
