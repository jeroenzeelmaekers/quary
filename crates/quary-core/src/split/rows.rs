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
    match verb {
        Word::Select => !(shape.into && (postgres || mysql)),
        Word::Values | Word::Explain => true,
        Word::Table | Word::Show => !sqlite,
        Word::Describe | Word::Desc => mysql || flavor == Flavor::Generic,
        Word::Call | Word::Execute => postgres || mysql,
        Word::Handler => mysql && shape.reads,
        Word::Help => mysql,
        Word::Xa => mysql && shape.recovers,
        Word::Pragma => sqlite && !shape.assigns,
        Word::Fetch => postgres,
        Word::Analyze | Word::Check | Word::Checksum | Word::Optimize | Word::Repair => mysql,
        Word::Insert | Word::Delete => shape.returning,
        Word::Update => shape.returning && !mysql,
        Word::Replace => shape.returning && (mysql || sqlite),
        Word::Merge => shape.returning && (postgres || flavor == Flavor::Generic),
        _ => false,
    }
}

pub(super) fn modifies_data(shape: &Shape, flavor: Flavor) -> bool {
    let replaces = matches!(flavor, Flavor::MySql | Flavor::Sqlite);
    shape.writes_in_with
        || matches!(shape.first, Word::Insert | Word::Update | Word::Delete | Word::Merge)
        || (replaces && shape.first == Word::Replace)
}
