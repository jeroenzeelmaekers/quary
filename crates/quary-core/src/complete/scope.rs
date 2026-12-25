use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use super::Wanted;
use super::statement::Statement;
use super::words::needs_quotes;
use crate::dialect::Dialect;
use crate::object::ObjectRef;
use crate::schema::{Load, SchemaCache, SchemaObject, TableStructure};
use crate::split::TokenKind;

const DEEPEST: usize = 8;
const MOST_RELATIONS: usize = 256;

const SET_OPERATORS: &[&str] = &["UNION", "INTERSECT", "EXCEPT"];

const AFTER_FROM: &[&str] = &[
    "WHERE",
    "GROUP",
    "HAVING",
    "ORDER",
    "LIMIT",
    "OFFSET",
    "FETCH",
    "FOR",
    "WINDOW",
    "RETURNING",
    "SET",
    "WHEN",
];

/// A column a relation in scope has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Output {
    pub name: String,
    pub type_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Object(ObjectRef),
    /// A common table expression or a subquery, with what its query returns.
    Query(Rc<[Output]>),
    Unknown,
}

/// Something a query reads from or writes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Relation {
    /// Its alias, or the name of its table.
    pub name: String,
    pub source: Source,
    /// The token its name or its parenthesis is at.
    pub at: usize,
}

#[derive(Clone)]
struct Cte {
    name: String,
    columns: Vec<String>,
    body: Range<usize>,
}

/// Resolves the names of a statement against the catalog, and notes what the catalog lacks.
pub(super) struct Scope<'a> {
    pub statement: &'a Statement<'a>,
    pub catalog: &'a SchemaCache,
    pub dialect: &'a dyn Dialect,
    /// The schemas a name without one is looked up in, in order.
    search_path: Vec<&'a str>,
    /// Whether the script may have set another search path.
    path_may_differ: bool,
    /// Where in the search path each name is found first.
    first_in_path: OnceCell<HashMap<&'a str, usize>>,
    tables: RefCell<HashMap<ObjectRef, Rc<[Output]>>>,
    wanted: RefCell<Vec<Wanted>>,
    resolved: Cell<usize>,
    /// How many columns were taken out of the catalog.
    #[cfg(test)]
    pub(super) listed: Cell<usize>,
}

impl<'a> Scope<'a> {
    pub fn new(
        statement: &'a Statement<'a>,
        catalog: &'a SchemaCache,
        dialect: &'a dyn Dialect,
        path_may_differ: bool,
    ) -> Scope<'a> {
        let schemas = catalog
            .schemas()
            .and_then(Load::loaded)
            .filter(|_| catalog.has_schemas());
        let mut path: Vec<(u32, &str)> = schemas
            .into_iter()
            .flatten()
            .filter_map(|schema| Some((schema.search_order?, schema.name.as_str())))
            .collect();
        path.sort_unstable();
        Scope {
            statement,
            catalog,
            dialect,
            search_path: path.into_iter().map(|(_, name)| name).collect(),
            path_may_differ,
            first_in_path: OnceCell::new(),
            tables: RefCell::default(),
            wanted: RefCell::default(),
            resolved: Cell::new(0),
            #[cfg(test)]
            listed: Cell::new(0),
        }
    }

    pub fn into_wanted(self) -> Vec<Wanted> {
        self.wanted.into_inner()
    }

    fn want(&self, wanted: Wanted) {
        let mut all = self.wanted.borrow_mut();
        if !all.contains(&wanted) {
            all.push(wanted);
        }
    }

    /// Whether `name` without a schema means the one in `schema`: the search path has the schema, and
    /// no schema before it, all of them read, has the name.
    pub fn finds_unqualified(&self, schema: &str, name: &str) -> bool {
        if self.path_may_differ {
            return false;
        }
        let Some(at) = self.search_path.iter().position(|other| *other == schema) else {
            return false;
        };
        let is_read = |schema: &&str| self.is_read(schema);
        at == 0 || (self.search_path[..at].iter().all(is_read) && self.first_in_path().get(name) == Some(&at))
    }

    fn is_read(&self, schema: &str) -> bool {
        matches!(self.catalog.objects(Some(schema)), Some(Load::Loaded(_)))
    }

    /// Whether a name without a schema may mean something the catalog does not hold: the script may
    /// have set another search path, or a schema of the path is not read or cannot be.
    pub fn is_search_path_unsure(&self) -> bool {
        self.path_may_differ || self.search_path.iter().any(|schema| !self.is_read(schema))
    }

    fn first_in_path(&self) -> &HashMap<&'a str, usize> {
        self.first_in_path.get_or_init(|| {
            let catalog = self.catalog;
            let mut first = HashMap::new();
            for (at, schema) in self.search_path.iter().enumerate() {
                let objects = catalog.objects(Some(schema)).and_then(Load::loaded);
                for object in objects.into_iter().flatten() {
                    first.entry(object.object.name.as_str()).or_insert(at);
                }
            }
            first
        })
    }

    pub fn has_schema(&self, name: &str) -> bool {
        let schemas = self.catalog.schemas().and_then(Load::loaded);
        self.catalog.has_schemas() && schemas.is_some_and(|all| all.iter().any(|schema| schema.name == name))
    }

    /// The loaded objects of `schema`, which is asked for when nothing has loaded it yet. One that
    /// failed to load is not asked for again.
    pub fn objects(&self, schema: Option<&str>) -> &'a [SchemaObject] {
        match self.catalog.objects(schema) {
            Some(load) => load.loaded().map(Vec::as_slice).unwrap_or_default(),
            None => {
                if schema.is_none_or(|name| self.has_schema(name)) && schema.is_none() != self.catalog.has_schemas() {
                    self.want(Wanted::Objects(schema.map(str::to_owned)));
                }
                &[]
            }
        }
    }

    /// Every loaded object, those of the search path first and in its order.
    pub fn all_objects(&self) -> impl Iterator<Item = &'a SchemaObject> {
        let catalog = self.catalog;
        let path = self.search_path.clone();
        let first: Vec<&'a [SchemaObject]> = if catalog.has_schemas() {
            path.iter().map(|schema| self.objects(Some(schema))).collect()
        } else {
            vec![self.objects(None)]
        };
        let schemas = catalog.schemas().and_then(Load::loaded);
        let others = schemas
            .filter(|_| catalog.has_schemas())
            .into_iter()
            .flatten()
            .filter(move |schema| !path.contains(&schema.name.as_str()))
            .filter_map(move |schema| catalog.objects(Some(&schema.name))?.loaded())
            .flatten();
        first.into_iter().flatten().chain(others)
    }

    pub fn structure(&self, table: &ObjectRef) -> Option<&'a TableStructure> {
        match self.catalog.structure(table) {
            Some(load) => load.loaded(),
            None => {
                self.want(Wanted::Structure(table.clone()));
                None
            }
        }
    }

    /// The table or view a dotted name in the script means. `None` when no loaded schema has it.
    pub fn find_object(&self, path: &[String]) -> Option<ObjectRef> {
        let with_rows = |object: &&SchemaObject| object.kind.has_rows();
        let found = match path {
            [] => None,
            [name] => self.all_objects().filter(with_rows).find(|o| o.object.name == *name),
            [.., schema, name] => self
                .objects(Some(schema))
                .iter()
                .filter(with_rows)
                .find(|o| o.object.name == *name),
        };
        found.map(|object| object.object.clone())
    }

    pub fn columns(&self, relation: &Relation) -> Rc<[Output]> {
        match &relation.source {
            Source::Object(table) => self.table_columns(table),
            Source::Query(outputs) => outputs.clone(),
            Source::Unknown => Rc::from(Vec::new()),
        }
    }

    /// The columns of `table`, taken out of the catalog once however often they are asked for.
    pub fn table_columns(&self, table: &ObjectRef) -> Rc<[Output]> {
        if let Some(listed) = self.tables.borrow().get(table) {
            return listed.clone();
        }
        let structure = self.structure(table);
        let columns: Rc<[Output]> = structure
            .map(|structure| structure.columns.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|column| Output {
                name: column.name.clone(),
                type_name: Some(column.type_name.clone()),
            })
            .collect();
        #[cfg(test)]
        self.listed.set(self.listed.get() + columns.len());
        self.tables.borrow_mut().insert(table.clone(), columns.clone());
        columns
    }

    /// The relations the caret can name: those of the query around it, and behind them those of
    /// the queries around that one. A query in a `FROM` clause does not see what stands beside it,
    /// unless it is `LATERAL`.
    pub fn in_reach(&self) -> Vec<Vec<Relation>> {
        let around = self.statement.around_caret();
        let mut reach = Vec::new();
        for (n, group) in around.iter().enumerate() {
            let is_query = n + 1 == around.len() || self.statement.starts_query(group.start);
            if !is_query {
                continue;
            }
            let at = around[..n].last().map_or(self.statement.caret, |inner| inner.start - 1);
            let ctes = self.ctes_of(&around[n..]);
            let block = self.block(group.clone(), at);
            let mut relations = self.relations(block, &ctes, 0);
            let is_beside = |inner: &Range<usize>| {
                let open = inner.start - 1;
                let is_lateral = open > 0 && self.statement.is(open - 1, "LATERAL");
                !is_lateral && relations.iter().any(|relation| relation.at == open)
            };
            if around[..n].iter().any(is_beside) {
                relations.clear();
            }
            reach.push(relations);
        }
        reach
    }

    /// The names of the common table expressions the caret can read from.
    pub fn cte_names(&self) -> Vec<String> {
        let ctes = self.ctes_of(&self.statement.around_caret());
        ctes.into_iter().map(|cte| cte.name).collect()
    }

    /// The relation that `INSERT INTO`, `UPDATE` or `MERGE INTO` in `group` writes to.
    pub fn target(&self, group: Range<usize>) -> Option<Relation> {
        let st = self.statement;
        let level: Vec<usize> = st.level(group.clone()).collect();
        let verb = level
            .iter()
            .position(|&at| st.is(at, "INTO") || self.is_update_verb(at))?;
        let after = level.get(verb + 1).copied()?;
        let after = if st.is(after, "ONLY") { after + 1 } else { after };
        self.relation(after, group.end, &[], 0).map(|(relation, _)| relation)
    }

    pub fn is_update_verb(&self, at: usize) -> bool {
        let st = self.statement;
        st.is(at, "UPDATE") && !(at > 0 && st.is_any(at - 1, &["FOR", "DO", "ON", "KEY", "THEN"]))
    }

    /// The part of `group` that is one `SELECT` or one writing statement, around the token `at`.
    pub fn block(&self, group: Range<usize>, at: usize) -> Range<usize> {
        let st = self.statement;
        let (mut start, mut end) = (group.start, group.end);
        for token in st.level(group) {
            if st.is(token, "SELECT") || st.is_any(token, SET_OPERATORS) {
                if token >= at {
                    end = token;
                    break;
                }
                start = token;
            }
        }
        start..end
    }

    fn ctes_of(&self, groups: &[Range<usize>]) -> Vec<Cte> {
        groups.iter().flat_map(|group| self.ctes(group.clone())).collect()
    }

    fn ctes(&self, group: Range<usize>) -> Vec<Cte> {
        let st = self.statement;
        let mut found = Vec::new();
        for with in st.level(group.clone()).filter(|&at| st.is(at, "WITH")) {
            let mut at = with + 1;
            if st.is(at, "RECURSIVE") {
                at += 1;
            }
            while at < group.end
                && let Some(name) = st.name(at)
            {
                at += 1;
                let mut columns = Vec::new();
                if st.symbol(at) == "("
                    && let Some(list) = st.inside(at)
                {
                    columns = self.name_list(list);
                    at = st.next(at);
                }
                if !st.is(at, "AS") {
                    break;
                }
                at += 1;
                while st.is_any(at, &["NOT", "MATERIALIZED"]) {
                    at += 1;
                }
                let Some(body) = st.inside(at) else { break };
                at = st.next(at);
                found.push(Cte { name, columns, body });
                while at < group.end && st.symbol(at) != "," && !st.starts_query(at) {
                    at = st.next(at);
                }
                if st.symbol(at) != "," {
                    break;
                }
                at += 1;
            }
        }
        found
    }

    fn name_list(&self, list: Range<usize>) -> Vec<String> {
        self.statement
            .level(list)
            .filter_map(|at| self.statement.name(at))
            .collect()
    }

    fn relations(&self, block: Range<usize>, ctes: &[Cte], depth: usize) -> Vec<Relation> {
        let st = self.statement;
        let mut found = Vec::new();
        let mut in_from = false;
        let deletes = st.is_any(block.start, &["DELETE", "MERGE"])
            || st.level(block.clone()).any(|at| st.is_any(at, &["DELETE", "MERGE"]));
        for at in st.level(block.clone()) {
            let names_next = if st.is(at, "FROM") {
                in_from = !(at > 0 && st.is(at - 1, "DISTINCT"));
                in_from
            } else if st.is(at, "JOIN") {
                in_from = true;
                true
            } else if st.is(at, "USING") {
                in_from |= deletes;
                deletes && st.symbol(at + 1) != "("
            } else if st.is_any(at, AFTER_FROM) {
                in_from = false;
                false
            } else {
                st.is(at, "INTO") || self.is_update_verb(at) || (in_from && st.symbol(at) == ",")
            };
            if !names_next {
                continue;
            }
            let mut start = at + 1;
            while st.is_any(start, &["ONLY", "LATERAL"]) {
                start += 1;
            }
            let is_join = st.symbol(start) == "(" && !st.starts_query(start + 1);
            if is_join && let Some(inside) = st.inside(start) {
                if depth < DEEPEST {
                    found.extend(self.joined_group(inside, ctes, depth + 1));
                }
            } else if let Some((relation, _)) = self.relation(start, block.end, ctes, depth) {
                found.push(relation);
            }
        }
        found
    }

    fn joined_group(&self, group: Range<usize>, ctes: &[Cte], depth: usize) -> Vec<Relation> {
        let first = self.relation(group.start, group.end, ctes, depth);
        let mut found: Vec<Relation> = first.map(|(relation, _)| relation).into_iter().collect();
        found.extend(self.relations(group, ctes, depth));
        found
    }

    /// The relation written at `at`, with its alias, and the token after them.
    pub fn relation_at(&self, at: usize, end: usize) -> Option<(Relation, usize)> {
        let ctes = self.ctes_of(&self.statement.around_caret());
        self.relation(at, end, &ctes, 0)
    }

    fn relation(&self, at: usize, end: usize, ctes: &[Cte], depth: usize) -> Option<(Relation, usize)> {
        let st = self.statement;
        if at >= end || needs_quotes(st.word(at)) || st.is(at, "SET") {
            return None;
        }
        let (name, source, after) = if st.symbol(at) == "(" {
            let body = st.inside(at)?;
            (
                None,
                Source::Query(self.outputs(body, ctes, depth + 1).into()),
                st.next(at),
            )
        } else {
            let (path, after) = st.path(at, end);
            let name = path.last()?.clone();
            if st.symbol(after) == "(" && !self.follows_into(at) {
                (Some(name), Source::Unknown, st.next(after))
            } else {
                (Some(name), self.source(&path, ctes, depth), after)
            }
        };
        let (alias, after) = self.alias(after, end);
        let mut source = source;
        let mut after = after;
        if alias.is_some()
            && after < end
            && st.symbol(after) == "("
            && !self.follows_into(at)
            && let Some(list) = st.inside(after)
        {
            rename(&mut source, self.name_list(list));
            after = st.next(after);
        }
        let name = alias.or(name).unwrap_or_default();
        Some((Relation { name, source, at }, after))
    }

    fn follows_into(&self, at: usize) -> bool {
        at > 0 && self.statement.is(at - 1, "INTO")
    }

    fn alias(&self, at: usize, end: usize) -> (Option<String>, usize) {
        let st = self.statement;
        if at >= end {
            return (None, at);
        }
        if st.is(at, "AS") {
            return match st.name(at + 1).filter(|_| at + 1 < end) {
                Some(alias) => (Some(alias), at + 2),
                None => (None, at + 1),
            };
        }
        if needs_quotes(st.word(at)) || st.is(at, "SET") {
            return (None, at);
        }
        match st.name(at) {
            Some(alias) => (Some(alias), at + 1),
            None => (None, at),
        }
    }

    fn source(&self, path: &[String], ctes: &[Cte], depth: usize) -> Source {
        if let [name] = path
            && let Some(cte) = ctes.iter().find(|cte| cte.name == *name)
        {
            let mut source = Source::Query(self.outputs(cte.body.clone(), ctes, depth + 1).into());
            rename(&mut source, cte.columns.clone());
            return source;
        }
        self.find_object(path).map_or(Source::Unknown, Source::Object)
    }

    /// The columns the query in `body` returns, as far as their names can be told. Queries nested
    /// too deep, or too many of them, return none.
    fn outputs(&self, body: Range<usize>, ctes: &[Cte], depth: usize) -> Vec<Output> {
        let st = self.statement;
        self.resolved.set(self.resolved.get() + 1);
        if depth > DEEPEST || self.resolved.get() > MOST_RELATIONS {
            return Vec::new();
        }
        let mut visible = self.ctes(body.clone());
        visible.extend_from_slice(ctes);
        let verb = st
            .level(body.clone())
            .find(|&at| st.is(at, "SELECT") || st.is(at, "RETURNING"));
        let Some(verb) = verb else {
            return Vec::new();
        };
        let block = self.block(body, verb + 1);
        let mut first = verb + 1;
        while st.is_any(first, &["ALL", "DISTINCT", "ON"]) {
            first += 1;
            if st.is(first - 1, "ON") {
                first = st.next(first);
            }
        }
        let ends = |at: &usize| {
            let is_from = st.is(*at, "FROM") && !st.is(at.saturating_sub(1), "DISTINCT");
            is_from || st.is(*at, "INTO") || (st.is_any(*at, AFTER_FROM) && !st.is(*at, "SET"))
        };
        let end = st.level(first..block.end).find(ends).unwrap_or(block.end);
        let read = Read {
            relations: self.relations(block, &visible, depth),
            columns: OnceCell::new(),
            by_name: OnceCell::new(),
        };
        let commas: Vec<usize> = st.level(first..end).filter(|&at| st.symbol(at) == ",").collect();
        let starts = std::iter::once(first).chain(commas.iter().map(|&comma| comma + 1));
        let stops = commas.iter().copied().chain(std::iter::once(end));
        starts
            .zip(stops)
            .flat_map(|(start, stop)| self.output(start..stop, &read))
            .collect()
    }

    fn output(&self, item: Range<usize>, read: &Read) -> Vec<Output> {
        let st = self.statement;
        let level: Vec<usize> = st.level(item.clone()).collect();
        let Some(&last) = level.last() else {
            return Vec::new();
        };
        let named = |name: Option<String>| {
            let untyped = |name| Output { name, type_name: None };
            name.map(untyped).into_iter().collect()
        };
        let before = level.len().checked_sub(2).map(|n| level[n]);
        if st.symbol(last) == "*" {
            let of = before.filter(|&at| st.symbol(at) == ".").map(|at| st.name(at - 1));
            let is_meant = |relation: &Relation| match &of {
                None => true,
                Some(of) => of.as_ref() == Some(&relation.name),
            };
            return read
                .relations
                .iter()
                .zip(read.columns(self))
                .filter(|(relation, _)| is_meant(relation))
                .flat_map(|(_, columns)| columns.iter().cloned())
                .collect();
        }
        let is_alias = before.is_some_and(|at| {
            let ends_operand = matches!(st.symbol(at), "" | "(" | "]") && !is_operator(st.word(at));
            st.is(at, "AS") || (ends_operand && !needs_quotes(st.word(last)))
        });
        if is_alias && st.name(last).is_some() {
            return named(st.name(last));
        }
        let cast = level.iter().copied().find(|&at| st.symbol(at) == "::");
        let end = cast.unwrap_or(item.end);
        let (path, after) = st.path(item.start, end);
        let is_call = after < end && st.symbol(after) == "(" && st.next(after) == end;
        if is_call {
            return named(path.last().cloned());
        }
        if after != end || needs_quotes(st.word(item.start)) {
            return Vec::new();
        }
        let Some((name, of)) = path.split_last() else {
            return Vec::new();
        };
        let type_name = match cast {
            None => read.type_of(self, name, of.last()),
            Some(_) => None,
        };
        vec![Output {
            name: name.clone(),
            type_name,
        }]
    }

    /// Whether the token at `at` ends an operand, so an operator or a clause comes next.
    pub fn is_operand(&self, at: usize) -> bool {
        let st = self.statement;
        match st.kind(at) {
            Some(TokenKind::Word) => !is_operator(st.word(at)),
            Some(TokenKind::Symbol) => {
                let closes = matches!(st.symbol(at), ")" | "]");
                let is_all = st.symbol(at) == "*"
                    && (at == 0 || matches!(st.symbol(at - 1), "." | "," | "(") || is_operator(st.word(at - 1)));
                closes || is_all
            }
            Some(_) => true,
            None => false,
        }
    }
}

/// The relations one query reads from. Their columns are collected once, when the first item of its
/// select list needs them, and shared by the others.
struct Read {
    relations: Vec<Relation>,
    columns: OnceCell<Vec<Rc<[Output]>>>,
    /// The place of every column among [`Self::columns`], as its relation and its number there,
    /// ordered by name.
    by_name: OnceCell<Vec<(usize, usize)>>,
}

impl Read {
    fn columns(&self, scope: &Scope<'_>) -> &[Rc<[Output]>] {
        self.columns
            .get_or_init(|| self.relations.iter().map(|relation| scope.columns(relation)).collect())
    }

    /// The type of the column `name` of the relation called `of`, or of the first that has one.
    fn type_of(&self, scope: &Scope<'_>, name: &str, of: Option<&String>) -> Option<String> {
        let columns = self.columns(scope);
        let named = |&(relation, column): &(usize, usize)| columns[relation][column].name.as_str();
        let by_name = self.by_name.get_or_init(|| {
            let numbers = |(relation, columns): (usize, &Rc<[Output]>)| {
                (0..columns.len())
                    .map(move |column| (relation, column))
                    .collect::<Vec<_>>()
            };
            let mut places: Vec<(usize, usize)> = columns.iter().enumerate().flat_map(numbers).collect();
            places.sort_by(|a, b| named(a).cmp(named(b)));
            places
        });
        let first = by_name.partition_point(|place| named(place) < name);
        by_name[first..]
            .iter()
            .take_while(|place| named(place) == name)
            .find(|(relation, _)| of.is_none_or(|of| *of == self.relations[*relation].name))
            .and_then(|&(relation, column)| columns[relation][column].type_name.clone())
    }
}

fn rename(source: &mut Source, names: Vec<String>) {
    if names.is_empty() {
        return;
    }
    let types: &[Output] = match source {
        Source::Query(outputs) => outputs,
        Source::Object(_) | Source::Unknown => &[],
    };
    let renamed = names.into_iter().enumerate().map(|(at, name)| Output {
        name,
        type_name: types.get(at).and_then(|output| output.type_name.clone()),
    });
    let renamed: Rc<[Output]> = renamed.collect();
    *source = Source::Query(renamed);
}

/// Whether an operand comes after `word`.
fn is_operator(word: &str) -> bool {
    const OPERATORS: &[&str] = &[
        "SELECT",
        "DISTINCT",
        "ALL",
        "ANY",
        "SOME",
        "EXISTS",
        "WHERE",
        "HAVING",
        "ON",
        "BY",
        "AND",
        "OR",
        "NOT",
        "IN",
        "LIKE",
        "ILIKE",
        "BETWEEN",
        "IS",
        "CASE",
        "WHEN",
        "THEN",
        "ELSE",
        "RETURNING",
        "SET",
        "USING",
        "FROM",
        "FILTER",
        "VALUES",
    ];
    OPERATORS.iter().any(|other| word.eq_ignore_ascii_case(other))
}
