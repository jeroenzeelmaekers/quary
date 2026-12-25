//! What can be typed at a place in a SQL script: names from the schema cache, columns of the
//! relations a statement reads, join conditions from foreign keys, functions and keywords.
//!
//! [`complete`] reads one statement, the text a
//! [`StatementFinder`](crate::split::StatementFinder) found around the caret, and never asks the
//! database: what the cache lacks it names in [`Completion::wanted`], for the caller to load.

mod fuzzy;
mod joins;
mod place;
mod scope;
mod statement;
mod words;

#[cfg(test)]
mod tests;

use std::ops::Range;
use std::rc::Rc;

use self::fuzzy::{Fit, Pattern};
use self::place::Place;
use self::scope::{Output, Relation, Scope, Source};
use self::statement::Statement;
pub use self::words::needs_quotes;
use crate::dialect::Dialect;
use crate::object::{ObjectKind, ObjectRef};
use crate::schema::{Load, SchemaCache, SchemaObject};

/// The most suggestions one completion holds; typing another letter narrows them down.
pub const MOST: usize = 200;

/// Where a completion is asked for.
#[derive(Clone)]
pub struct Request<'a> {
    pub sql: &'a str,
    /// The bytes of the statement around the caret.
    pub statement: Range<usize>,
    /// A byte offset into `sql`.
    pub caret: usize,
    /// Whether the user asked for suggestions, rather than typed a letter. Typing gives none
    /// before a word or a point is there, after a word that already is what would be inserted, and
    /// where a new name is as likely, before its second letter.
    pub asked: bool,
    /// Whether the script may have set another search path than the catalog knows, as
    /// [`mentions_search_path`] tells. Every object is then named with its schema.
    pub search_path_may_differ: bool,
    pub dialect: &'a dyn Dialect,
    pub catalog: &'a SchemaCache,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SuggestionKind {
    Schema,
    Object(ObjectKind),
    /// A name the statement gives a relation: an alias or a common table expression.
    Alias,
    Column,
    /// A function that is built in.
    Function,
    /// A join condition from a foreign key.
    Join,
    Keyword,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    /// The name alone, where the label puts a relation before it.
    pub name: String,
    /// The schema of an object.
    pub schema: Option<String>,
    /// The SQL that takes the place of [`Completion::replace`], quoted where it has to be, and with a
    /// space behind it when a word follows at once.
    pub insert: String,
    pub kind: SuggestionKind,
    /// A column's type, an object's schema or a function's arguments.
    pub detail: Option<String>,
}

impl Suggestion {
    /// Whether both stand for the same thing, even when what the catalog loaded in between changed
    /// how it is shown and inserted.
    pub fn means_the_same(&self, other: &Suggestion) -> bool {
        self.kind == other.kind && self.name == other.name && self.schema == other.schema && self.detail == other.detail
    }
}

/// A piece of the catalog that would give more suggestions here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// The objects of a schema, `None` for a database without schemas.
    Objects(Option<String>),
    Structure(ObjectRef),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The word at the caret, quotes included, or the empty range at the caret.
    pub replace: Range<usize>,
    /// The best suggestion first.
    pub items: Vec<Suggestion>,
    /// Whether the word at the caret is as likely a new name, such as an alias, as any of these.
    pub tentative: bool,
    /// Only what nothing has loaded or tried to load yet, so asking for it ends.
    pub wanted: Vec<Wanted>,
}

/// Whether `sql` names the `search_path` setting, so that running it may change which table a name
/// without a schema means.
pub fn mentions_search_path(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    sql.match_indices('_').any(|(at, _)| {
        let before = at.checked_sub("search".len()).and_then(|from| bytes.get(from..at));
        let after = bytes.get(at + 1..at + 1 + "path".len());
        before.is_some_and(|word| word.eq_ignore_ascii_case(b"search"))
            && after.is_some_and(|word| word.eq_ignore_ascii_case(b"path"))
    })
}

/// The suggestions for a caret, or `None` where there can be none, as in a string or a comment.
pub fn complete(request: &Request<'_>) -> Option<Completion> {
    let extent = request.statement.clone();
    let statement = Statement::read(request.sql, extent, request.caret, request.dialect.flavor())?;
    let qualifier = statement.qualifier()?;
    let typed = &statement.typed;
    if !request.asked && typed.text.is_empty() && qualifier.is_empty() && !typed.quoted {
        return None;
    }
    let scope = Scope::new(
        &statement,
        request.catalog,
        request.dialect,
        request.search_path_may_differ,
    );
    let place = place::at_caret(&scope, qualifier.len());
    let is_short = typed.text.chars().nth(1).is_none() && !typed.quoted;
    if !request.asked && is_short && qualifier.is_empty() && place.follows_a_word() {
        return None;
    }
    let mut offers = Offers {
        pattern: Pattern::new(&typed.text),
        quoted: typed.quoted,
        lower_case: !typed.text.is_empty() && !typed.text.contains(char::is_uppercase),
        found: Vec::new(),
    };
    if qualifier.is_empty() {
        unqualified(&scope, &place, &mut offers);
    } else {
        qualified(&scope, &place, &qualifier, &mut offers);
    }
    let mut items = offers.finish(&scope, !qualifier.is_empty());
    let written = request.sql.get(typed.range.clone()).unwrap_or_default();
    let is_written = |item: &Suggestion| {
        let is_inserted = match typed.quoted {
            true => item.insert == written,
            false => item.insert.eq_ignore_ascii_case(written),
        };
        is_inserted || is_accepted_as_written(&scope, item, written, !qualifier.is_empty())
    };
    let has_join = items.iter().any(|item| item.kind == SuggestionKind::Join);
    if !request.asked && !has_join && items.iter().any(is_written) {
        items.clear();
    }
    if touches_next_word(request, &typed.range) {
        for item in &mut items {
            item.insert.push(' ');
        }
    }
    Some(Completion {
        replace: typed.range.clone(),
        items,
        tentative: place.may_be_a_new_name(),
        wanted: scope.into_wanted(),
    })
}

/// Whether the server takes `written` for `item` although something else would be inserted: a keyword
/// it accepts as a name without quotes, or a name without its schema while the search path is not
/// known well enough to say that it means something else.
fn is_accepted_as_written(scope: &Scope<'_>, item: &Suggestion, written: &str, is_qualified: bool) -> bool {
    let quoted = scope.dialect.quote_ident(&item.label);
    let is_bare = item.label == written.to_ascii_lowercase()
        && (is_qualified || words::stands_bare(scope.dialect.flavor(), &item.label));
    let may_be_found = is_qualified
        || !matches!(item.kind, SuggestionKind::Object(_))
        || item.insert == quoted
        || item.insert == scope.dialect.ident(&item.label)
        || scope.is_search_path_unsure();
    may_be_found && (is_bare || quoted == written)
}

/// Whether what is inserted at the empty range `replace` would run into the word behind it.
fn touches_next_word(request: &Request<'_>, replace: &Range<usize>) -> bool {
    let next = request.sql.get(replace.end..).and_then(|rest| rest.chars().next());
    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '"' | '`');
    replace.is_empty() && next.is_some_and(is_name)
}

fn unqualified<'a>(scope: &Scope<'a>, place: &Place, offers: &mut Offers<'a>) {
    match place {
        Place::Nowhere | Place::Row => {}
        Place::Start(words) | Place::Words(words) => offers.keywords(scope, words),
        Place::Relation { query } => {
            for name in scope.cte_names() {
                offers.name(name, SuggestionKind::Alias, None);
            }
            for object in scope.all_objects().filter(|object| object.kind.has_rows()) {
                offers.object(object);
            }
            for schema in schema_names(scope) {
                offers.name(schema.to_owned(), SuggestionKind::Schema, None);
            }
            if *query {
                offers.keywords(scope, words::QUERY);
            }
        }
        Place::AfterRelation => {
            offers.joins(joins::conditions(scope), true);
            offers.keywords(scope, words::AFTER_RELATION);
        }
        Place::Operand { query, joins } => {
            if *joins {
                offers.joins(joins::conditions(scope), false);
            }
            columns_in_reach(scope, offers);
            for object in scope.all_objects().filter(|object| object.kind == ObjectKind::Function) {
                offers.object(object);
            }
            offers.functions(scope);
            offers.keywords(scope, words::OPERANDS);
            if *query {
                offers.keywords(scope, words::QUERY);
            }
        }
        Place::AfterTarget => offers.keywords(scope, words::AFTER_TARGET),
        Place::AfterOperand { next, .. } => {
            offers.keywords(scope, words::OPERATORS);
            offers.keywords(scope, next);
        }
        Place::TargetColumn(group) => {
            if let Some(target) = scope.target(group.clone()) {
                offers.columns(&scope.columns(&target));
            }
        }
        Place::SharedColumn => offers.columns(&joins::shared_columns(scope)),
        Place::Procedure => {
            for object in scope
                .all_objects()
                .filter(|object| object.kind == ObjectKind::Procedure)
            {
                offers.object(object);
            }
        }
    }
}

/// What a name before a point holds: the columns of a relation, or the objects of a schema.
fn qualified<'a>(scope: &Scope<'a>, place: &Place, path: &[String], offers: &mut Offers<'a>) {
    let kinds: fn(ObjectKind) -> bool = match place {
        Place::Nowhere | Place::Row | Place::Words(_) | Place::AfterRelation | Place::AfterTarget => return,
        Place::Relation { .. } => ObjectKind::has_rows,
        Place::Procedure => |kind: ObjectKind| kind == ObjectKind::Procedure,
        _ => |kind: ObjectKind| kind == ObjectKind::Function || kind.has_rows(),
    };
    let names_a_relation = !matches!(place, Place::Relation { .. } | Place::Procedure);
    if names_a_relation {
        let reach = scope.in_reach();
        let named = |relation: &&Relation| match path {
            [name] => relation.name == *name,
            path => match &relation.source {
                Source::Object(table) => relation.name == table.name && scope.find_object(path).as_ref() == Some(table),
                Source::Query(_) | Source::Unknown => false,
            },
        };
        if let Some(relation) = reach.iter().flatten().find(named) {
            offers.columns(&scope.columns(relation));
            return;
        }
        if let Some(table) = scope.find_object(path) {
            let source = Source::Object(table);
            let has_alias = reach.iter().flatten().any(|relation| relation.source == source);
            if let Source::Object(table) = &source
                && !has_alias
            {
                offers.columns(&scope.table_columns(table));
            }
            return;
        }
    }
    if let [schema] = path {
        for object in scope.objects(Some(schema)).iter().filter(|object| kinds(object.kind)) {
            offers.object(object);
        }
    }
}

fn schema_names<'a>(scope: &Scope<'a>) -> impl Iterator<Item = &'a str> {
    let catalog = scope.catalog;
    let schemas = catalog.schemas().and_then(Load::loaded);
    let schemas = schemas.filter(|_| catalog.has_schemas());
    schemas.into_iter().flatten().map(|schema| schema.name.as_str())
}

fn columns_in_reach(scope: &Scope<'_>, offers: &mut Offers<'_>) {
    let relations: Vec<Relation> = scope.in_reach().into_iter().flatten().collect();
    let lists: Vec<Rc<[Output]>> = relations.iter().map(|relation| scope.columns(relation)).collect();
    let columns: Vec<(&Relation, &Output)> = relations
        .iter()
        .zip(&lists)
        .flat_map(|(relation, list)| list.iter().map(move |column| (relation, column)))
        .collect();
    let mut names: Vec<&str> = columns.iter().map(|(_, column)| column.name.as_str()).collect();
    names.sort_unstable();
    for (relation, column) in &columns {
        let first = names.partition_point(|name| *name < column.name.as_str());
        let is_ambiguous = names.get(first + 1).is_some_and(|next| *next == column.name);
        let of = (relations.len() > 1).then_some(relation.name.as_str());
        offers.column(scope, column, of.filter(|name| !name.is_empty()), is_ambiguous);
    }
    for relation in relations.iter().filter(|relation| !relation.name.is_empty()) {
        offers.name(relation.name.clone(), SuggestionKind::Alias, None);
    }
}

/// How early a suggestion comes: by how well it fits, then by what it is, then the shorter name
/// once something is typed, then in the order it was found. Keywords keep their order, the likely
/// ones first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    fit: Fit,
    group: u8,
    length: usize,
}

enum Offer<'a> {
    Ready(Suggestion),
    Join(Suggestion),
    Name {
        name: String,
        kind: SuggestionKind,
        detail: Option<String>,
    },
    Object(&'a SchemaObject),
}

struct Offers<'a> {
    pattern: Pattern,
    quoted: bool,
    lower_case: bool,
    found: Vec<(Rank, Offer<'a>)>,
}

impl<'a> Offers<'a> {
    fn offer(&mut self, fit: Fit, group: u8, length: usize, offer: Offer<'a>) {
        let length = if self.pattern.is_empty() { 0 } else { length };
        self.found.push((Rank { fit, group, length }, offer));
    }

    /// The conditions of a join. `with_on` when the `ON` is still to be written: then what is typed
    /// is an alias, unless it starts that word.
    fn joins(&mut self, conditions: Vec<String>, with_on: bool) {
        if self.quoted || (with_on && !self.pattern.starts("on")) {
            return;
        }
        let on = if self.lower_case { "on " } else { "ON " };
        for condition in conditions {
            let condition = if with_on { format!("{on}{condition}") } else { condition };
            if let Some(fit) = self.pattern.fit(&condition) {
                let suggestion = Suggestion {
                    label: condition.clone(),
                    name: condition.clone(),
                    schema: None,
                    insert: condition,
                    kind: SuggestionKind::Join,
                    detail: Some("foreign key".to_owned()),
                };
                let fit = if with_on { Fit::Exact } else { fit };
                self.offer(fit, 0, 0, Offer::Join(suggestion));
            }
        }
    }

    fn column(&mut self, scope: &Scope<'_>, column: &Output, of: Option<&str>, is_ambiguous: bool) {
        let Some(fit) = self.pattern.fit(&column.name) else {
            return;
        };
        let type_name = column.type_name.clone();
        let detail = match (type_name, of) {
            (Some(type_name), Some(of)) => Some(format!("{type_name} · {of}")),
            (type_name, of) => type_name.or(of.map(str::to_owned)),
        };
        let length = column.name.len();
        let offer = match of.filter(|_| is_ambiguous) {
            Some(of) => Offer::Ready(Suggestion {
                label: format!("{of}.{}", column.name),
                name: column.name.clone(),
                schema: None,
                insert: format!(
                    "{}.{}",
                    scope.dialect.ident(of),
                    self.ident(scope.dialect, &column.name)
                ),
                kind: SuggestionKind::Column,
                detail,
            }),
            None => Offer::Name {
                name: column.name.clone(),
                kind: SuggestionKind::Column,
                detail,
            },
        };
        self.offer(fit, 1, length, offer);
    }

    fn columns(&mut self, columns: &[Output]) {
        for column in columns {
            if let Some(fit) = self.pattern.fit(&column.name) {
                let offer = Offer::Name {
                    name: column.name.clone(),
                    kind: SuggestionKind::Column,
                    detail: column.type_name.clone(),
                };
                self.offer(fit, 1, column.name.len(), offer);
            }
        }
    }

    fn name(&mut self, name: String, kind: SuggestionKind, detail: Option<String>) {
        let group = match kind {
            SuggestionKind::Alias => 2,
            _ => 4,
        };
        if let Some(fit) = self.pattern.fit(&name) {
            self.offer(fit, group, name.len(), Offer::Name { name, kind, detail });
        }
    }

    fn object(&mut self, object: &'a SchemaObject) {
        if let Some(fit) = self.pattern.fit(&object.object.name) {
            self.offer(fit, 3, object.object.name.len(), Offer::Object(object));
        }
    }

    fn functions(&mut self, scope: &Scope<'_>) {
        for name in words::functions(scope.dialect.flavor()) {
            self.ready(name.to_owned(), SuggestionKind::Function, 5, Fit::WordStart);
        }
    }

    fn keywords(&mut self, scope: &Scope<'_>, words: &[&str]) {
        let flavor = scope.dialect.flavor();
        for word in words.iter().filter(|word| words::speaks(flavor, word)) {
            let word = if self.lower_case {
                word.to_lowercase()
            } else {
                (*word).to_owned()
            };
            self.ready(word, SuggestionKind::Keyword, 6, Fit::Start);
        }
    }

    fn ready(&mut self, word: String, kind: SuggestionKind, group: u8, worst: Fit) {
        if self.quoted {
            return;
        }
        if let Some(fit) = self.pattern.fit(&word).filter(|fit| *fit <= worst) {
            let length = if kind == SuggestionKind::Keyword { 0 } else { word.len() };
            let suggestion = Suggestion {
                label: word.clone(),
                name: word.clone(),
                schema: None,
                insert: word,
                kind,
                detail: None,
            };
            self.offer(fit, group, length, Offer::Ready(suggestion));
        }
    }

    fn ident(&self, dialect: &dyn Dialect, name: &str) -> String {
        if self.quoted {
            dialect.quote_ident(name)
        } else {
            dialect.ident(name)
        }
    }

    /// The best suggestions. `is_qualified` when the schema of an object already stands before
    /// the caret.
    fn finish(mut self, scope: &Scope<'_>, is_qualified: bool) -> Vec<Suggestion> {
        let mut found = std::mem::take(&mut self.found);
        found.sort_by_key(|(rank, _)| *rank);
        let mut items: Vec<Suggestion> = Vec::new();
        for (_, offer) in found {
            if items.len() == MOST {
                break;
            }
            let item = match offer {
                Offer::Ready(suggestion) | Offer::Join(suggestion) => suggestion,
                Offer::Name { name, kind, detail } => Suggestion {
                    insert: self.ident(scope.dialect, &name),
                    label: name.clone(),
                    name,
                    schema: None,
                    kind,
                    detail,
                },
                Offer::Object(object) => self.object_suggestion(scope, object, is_qualified),
            };
            if !items.contains(&item) {
                items.push(item);
            }
        }
        items
    }

    fn object_suggestion(&self, scope: &Scope<'_>, object: &SchemaObject, is_qualified: bool) -> Suggestion {
        let name = self.ident(scope.dialect, &object.object.name);
        let schema = object.object.schema.as_deref();
        let insert = match schema {
            Some(schema) if !is_qualified && !scope.finds_unqualified(schema, &object.object.name) => {
                format!("{}.{name}", scope.dialect.ident(schema))
            }
            _ => name,
        };
        Suggestion {
            label: object.object.name.clone(),
            name: object.object.name.clone(),
            schema: object.object.schema.clone(),
            insert,
            kind: SuggestionKind::Object(object.kind),
            detail: object.arguments.clone().or_else(|| schema.map(str::to_owned)),
        }
    }
}
