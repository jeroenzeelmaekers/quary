//! The statement that defines a view, a routine or a trigger, as a tab edits it and runs it again:
//! what it is the definition of, what running it changes, and whether an edited one still defines
//! the same object.

use crate::object::{ObjectKind, ObjectRef};
use crate::split::{Syntax, Token, TokenKind, split, tokens};

use super::SchemaObject;

/// What a definition defines.
#[derive(Clone, Debug, PartialEq)]
pub enum DefinitionTarget {
    /// A view, materialized view, function or procedure.
    Object(SchemaObject),
    /// A trigger, which is named within its table.
    Trigger { table: ObjectRef, name: String },
}

impl DefinitionTarget {
    pub fn name(&self) -> &str {
        match self {
            DefinitionTarget::Object(object) => &object.object.name,
            DefinitionTarget::Trigger { name, .. } => name,
        }
    }

    pub fn schema(&self) -> Option<&str> {
        match self {
            DefinitionTarget::Object(object) => object.object.schema.as_deref(),
            DefinitionTarget::Trigger { table, .. } => table.schema.as_deref(),
        }
    }

    /// The whole name as a reader knows it, unquoted: a routine with its arguments, a trigger with
    /// its table.
    pub fn label(&self) -> String {
        let qualified = |object: &ObjectRef| match &object.schema {
            Some(schema) => format!("{schema}.{}", object.name),
            None => object.name.clone(),
        };
        match self {
            DefinitionTarget::Object(object) => match &object.arguments {
                Some(arguments) => format!("{}({arguments})", qualified(&object.object)),
                None => qualified(&object.object),
            },
            DefinitionTarget::Trigger { table, name } => format!("{name} on {}", qualified(table)),
        }
    }

    /// Whether both name the same object, whatever else is known of it.
    pub fn is_same(&self, other: &DefinitionTarget) -> bool {
        match (self, other) {
            (DefinitionTarget::Object(a), DefinitionTarget::Object(b)) => {
                a.object == b.object
                    && a.arguments == b.arguments
                    && (a.kind == b.kind || (a.kind.is_view() && b.kind.is_view()))
            }
            (a, b) => a == b,
        }
    }
}

impl ObjectKind {
    pub fn is_view(self) -> bool {
        matches!(self, ObjectKind::View | ObjectKind::MaterializedView)
    }

    pub fn is_routine(self) -> bool {
        matches!(self, ObjectKind::Function | ObjectKind::Procedure)
    }
}

/// A definition as the server has it now, to edit and run again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditableDefinition {
    /// The statement, which replaces the object where the database can, and any statement needed
    /// after it to keep what a replace would reset.
    pub sql: String,
    /// What running it does to the object, and what a replace cannot change.
    pub about: String,
    /// What is lost when the object is dropped and created again instead.
    pub recreate: String,
    /// What else to know before changing this one.
    pub notes: Vec<String>,
    /// It was read as it stood when the session's open transaction began, so a change someone else
    /// made since does not show.
    pub as_of_transaction: bool,
}

/// What a `CREATE` statement of a view, a routine or a trigger creates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    kind: &'static str,
    /// The parts of its name.
    name: Vec<String>,
    /// A routine's arguments without their defaults, or a trigger's table.
    of: Vec<String>,
    /// `CREATE OR REPLACE`, which replaces what already has the name.
    pub replaces: bool,
    temporary: bool,
}

impl Created {
    /// The view or routine it creates and which of the two it is, `None` for a trigger and for a
    /// temporary view, which no schema lists.
    pub fn object(&self) -> Option<(ObjectRef, ObjectKind)> {
        let kind = match self.kind {
            _ if self.temporary => return None,
            "view" => ObjectKind::View,
            "materialized view" => ObjectKind::MaterializedView,
            "function" => ObjectKind::Function,
            "procedure" => ObjectKind::Procedure,
            _ => return None,
        };
        let (name, qualifiers) = self.name.split_last()?;
        let schema = qualifiers.last().map(String::as_str);
        Some((ObjectRef::new(schema, name.as_str()), kind))
    }

    fn is_same(&self, other: &Created) -> bool {
        (self.kind, &self.name, &self.of) == (other.kind, &other.name, &other.of)
    }
}

/// Whether running `sql` may create or replace something other than `opened` did: its name, schema or
/// arguments are written differently, or it leaves the schema out. The usual names of one type, such
/// as `int` and `integer`, are the same; when unsure of an argument it says so.
pub fn creates_another(opened: &str, sql: &str, syntax: impl Into<Syntax>) -> bool {
    let syntax = syntax.into();
    let Some(opened) = created(opened, syntax).into_iter().next() else {
        return false;
    };
    created(sql, syntax).iter().any(|other| !other.is_same(&opened))
}

/// Whether `sql` holds a `DROP` statement.
pub fn drops(sql: &str, syntax: impl Into<Syntax>) -> bool {
    split(sql, syntax).iter().any(|statement| {
        statement
            .first_keyword(sql)
            .is_some_and(|word| word.eq_ignore_ascii_case("drop"))
    })
}

/// What the statements of `sql` create, as far as they are views, routines and triggers.
pub fn created(sql: &str, syntax: impl Into<Syntax>) -> Vec<Created> {
    let syntax = syntax.into();
    split(sql, syntax)
        .iter()
        .filter_map(|statement| Created::of(statement.text(sql), syntax))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    /// An unquoted word, in lower case.
    Word(String),
    Quoted(String),
    Other(String),
}

impl Part {
    fn of(token: &Token, sql: &str) -> Part {
        let text = token.text(sql);
        match token.kind {
            TokenKind::Word => Part::Word(text.to_lowercase()),
            TokenKind::QuotedIdentifier => {
                let mut inside = text.chars();
                let quote = inside.next().unwrap_or('"');
                inside.next_back();
                let doubled = format!("{quote}{quote}");
                Part::Quoted(inside.as_str().replace(&doubled, &quote.to_string()))
            }
            _ => Part::Other(text.to_owned()),
        }
    }

    fn is(&self, word: &str) -> bool {
        matches!(self, Part::Word(own) if own == word)
    }

    fn is_symbol(&self, symbol: &str) -> bool {
        matches!(self, Part::Other(own) if own == symbol)
    }

    fn name(&self) -> Option<&str> {
        match self {
            Part::Word(name) | Part::Quoted(name) => Some(name),
            Part::Other(_) => None,
        }
    }

    fn text(&self) -> &str {
        match self {
            Part::Word(text) | Part::Quoted(text) | Part::Other(text) => text,
        }
    }
}

/// The words that may stand between `CREATE` and the kind of what it creates.
const BEFORE_KIND: [&str; 9] = [
    "or",
    "replace",
    "temp",
    "temporary",
    "local",
    "global",
    "unlogged",
    "recursive",
    "constraint",
];

impl Created {
    fn of(statement: &str, syntax: Syntax) -> Option<Created> {
        let parts: Vec<Part> = tokens(statement, syntax)
            .filter(|token| token.kind != TokenKind::Comment)
            .map(|token| Part::of(&token, statement))
            .collect();
        let mut rest = parts.strip_prefix(&[Part::Word("create".to_owned())][..])?;
        let (mut replaces, mut temporary) = (false, false);
        while let Some((first, after)) = rest.split_first()
            && BEFORE_KIND.iter().any(|word| first.is(word))
        {
            replaces |= first.is("replace");
            temporary |= first.is("temp") || first.is("temporary");
            rest = after;
        }
        let (first, mut rest) = rest.split_first()?;
        let kind = if first.is("materialized") {
            rest = rest.split_first()?.1;
            "materialized view"
        } else {
            ["view", "function", "procedure", "trigger"]
                .into_iter()
                .find(|kind| first.is(kind))?
        };
        let (name, rest) = path(rest);
        let of = match kind {
            "function" | "procedure" => arguments(rest),
            "trigger" => {
                let on = rest.iter().position(|part| part.is("on"))?;
                path(&rest[on + 1..]).0
            }
            _ => Vec::new(),
        };
        Some(Created {
            kind,
            name,
            of,
            replaces,
            temporary,
        })
    }
}

/// The dotted name `parts` start with, and what follows it.
fn path(mut parts: &[Part]) -> (Vec<String>, &[Part]) {
    let mut names = Vec::new();
    while let Some((name, rest)) = parts
        .split_first()
        .and_then(|(first, rest)| Some((first.name()?, rest)))
    {
        names.push(name.to_owned());
        parts = rest;
        match rest.split_first() {
            Some((dot, after)) if dot.is_symbol(".") => parts = after,
            _ => break,
        }
    }
    (names, parts)
}

/// The arguments in the parentheses `parts` start with, each without its default and without the
/// `IN` that is there or not without a difference.
fn arguments(parts: &[Part]) -> Vec<String> {
    let mut found = Vec::new();
    let mut argument: Vec<&str> = Vec::new();
    let mut depth = 0_usize;
    let mut in_default = false;
    for part in parts {
        let nested = depth > 1;
        if part.is_symbol("(") {
            depth += 1;
            if depth == 1 {
                continue;
            }
        } else if part.is_symbol(")") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                break;
            }
        } else if depth == 0 {
            break;
        } else if part.is_symbol(",") && !nested {
            found.push(spelled(&argument));
            argument.clear();
            in_default = false;
            continue;
        } else if !nested && (part.is("default") || part.is_symbol("=") || part.is_symbol(":=")) {
            in_default = true;
        }
        if !in_default && !(argument.is_empty() && part.is("in")) {
            argument.push(match part {
                Part::Word(word) => type_name(word),
                other => other.text(),
            });
        }
    }
    if !argument.is_empty() {
        found.push(spelled(&argument));
    }
    found
}

/// The words of an argument as the server spells them.
fn spelled(words: &[&str]) -> String {
    words.join(" ").replace(" without time zone", "")
}

/// The name Postgres writes for a type known by several, or `word` itself.
fn type_name(word: &str) -> &str {
    match word {
        "int" | "int4" => "integer",
        "int8" => "bigint",
        "int2" => "smallint",
        "bool" => "boolean",
        "decimal" => "numeric",
        "float4" => "real",
        "float8" => "double precision",
        "char" => "character",
        "varchar" => "character varying",
        "varbit" => "bit varying",
        "timestamptz" => "timestamp with time zone",
        "timetz" => "time with time zone",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::split::Flavor;

    const PG: Flavor = Flavor::Postgres;

    fn routine(arguments: &str) -> SchemaObject {
        SchemaObject {
            object: ObjectRef::new(Some("shop"), "total"),
            kind: ObjectKind::Function,
            estimated_rows: None,
            comment: None,
            arguments: Some(arguments.to_owned()),
            returns: Some("numeric".to_owned()),
        }
    }

    #[test]
    fn a_target_is_labelled_so_overloads_and_triggers_of_one_name_differ() {
        let target = DefinitionTarget::Object(routine("wanted bigint"));
        assert_eq!(target.label(), "shop.total(wanted bigint)");
        assert_eq!((target.name(), target.schema()), ("total", Some("shop")));
        assert!(!target.is_same(&DefinitionTarget::Object(routine("wanted text"))));
        let trigger = DefinitionTarget::Trigger {
            table: ObjectRef::new(Some("shop"), "orders"),
            name: "touch".to_owned(),
        };
        assert_eq!(trigger.label(), "touch on shop.orders");
        assert!(trigger.is_same(&trigger.clone()) && !trigger.is_same(&target));
    }

    #[test]
    fn a_target_is_the_same_whatever_its_estimate_and_as_either_kind_of_view() {
        let view = SchemaObject {
            kind: ObjectKind::View,
            arguments: None,
            returns: None,
            ..routine("")
        };
        let replaced = SchemaObject {
            kind: ObjectKind::MaterializedView,
            estimated_rows: Some(3),
            ..view.clone()
        };
        assert!(DefinitionTarget::Object(view).is_same(&DefinitionTarget::Object(replaced)));
    }

    #[test]
    fn an_edited_body_or_another_spelling_still_creates_the_same_object() {
        let view = "CREATE OR REPLACE VIEW public.v AS\n SELECT 1;";
        for same in [
            "create or replace view PUBLIC.V as select 2",
            "-- the view\nCREATE OR REPLACE VIEW \"public\".\"v\" WITH (security_invoker) AS SELECT 'x'",
            "CREATE OR REPLACE VIEW public . v (a) AS SELECT 1",
            "SELECT * FROM public.other",
            "ALTER VIEW public.v RENAME TO w",
        ] {
            assert!(!creates_another(view, same, PG), "{same}");
        }
        let function = "CREATE OR REPLACE FUNCTION public.f(a integer, b numeric DEFAULT 1) RETURNS int AS $$ x $$;";
        for same in [
            "CREATE OR REPLACE FUNCTION public.f(IN a integer, b numeric = greatest(1, 2)) RETURNS int AS $$ y $$",
            "CREATE FUNCTION public.f(a integer, b numeric) RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; END",
            "CREATE OR REPLACE FUNCTION public.f(a int, b decimal DEFAULT 1) RETURNS int AS $$ x $$",
        ] {
            assert!(!creates_another(function, same, PG), "{same}");
        }
        let trigger =
            "CREATE OR REPLACE TRIGGER t BEFORE UPDATE OF \"on\" ON public.o FOR EACH ROW EXECUTE FUNCTION f();";
        assert!(!creates_another(
            trigger,
            "CREATE OR REPLACE TRIGGER t AFTER INSERT ON public.o EXECUTE FUNCTION g()",
            PG
        ));
    }

    #[test]
    fn another_name_schema_argument_or_table_creates_another_object() {
        let view = "CREATE OR REPLACE VIEW public.v AS SELECT 1";
        for other in [
            "CREATE OR REPLACE VIEW v AS SELECT 1",
            "CREATE OR REPLACE VIEW audit.v AS SELECT 1",
            "CREATE OR REPLACE VIEW public.\"V\" AS SELECT 1",
            "CREATE OR REPLACE FUNCTION public.v() RETURNS int AS ''",
            "CREATE OR REPLACE VIEW public.v AS SELECT 1; CREATE OR REPLACE VIEW public.w AS SELECT 1",
        ] {
            assert!(creates_another(view, other, PG), "{other}");
        }
        let function = "CREATE OR REPLACE FUNCTION public.f(a integer, b numeric(10,2)) RETURNS int AS ''";
        for other in [
            "CREATE OR REPLACE FUNCTION public.f(a bigint, b numeric(10,2)) RETURNS int AS ''",
            "CREATE OR REPLACE FUNCTION public.f(a integer) RETURNS int AS ''",
            "CREATE OR REPLACE FUNCTION public.f(c integer, b numeric(10,2)) RETURNS int AS ''",
        ] {
            assert!(creates_another(function, other, PG), "{other}");
        }
        let trigger = "CREATE OR REPLACE TRIGGER t AFTER INSERT ON public.o EXECUTE FUNCTION f()";
        let moved = "CREATE OR REPLACE TRIGGER t AFTER INSERT ON public.p EXECUTE FUNCTION f()";
        assert!(creates_another(trigger, moved, PG));
    }

    #[test]
    fn the_names_of_one_type_make_the_same_argument() {
        let of = |argument: &str| format!("CREATE FUNCTION f({argument}) RETURNS int AS ''");
        for (server, typed) in [
            ("a character varying", "a varchar"),
            ("a timestamp with time zone", "a timestamptz"),
            ("a timestamp without time zone", "a timestamp"),
            ("a double precision[]", "a float8[]"),
            ("a boolean", "a BOOL"),
        ] {
            assert!(!creates_another(&of(server), &of(typed), PG), "{typed}");
        }
        assert!(creates_another(&of("a bigint"), &of("a int"), PG));
    }

    #[test]
    fn what_a_statement_creates_is_named_and_says_whether_it_replaces() {
        let one = |sql: &str| {
            let mut found = created(sql, PG);
            assert_eq!(found.len(), 1, "{sql}");
            let found = found.remove(0);
            (found.object(), found.replaces)
        };
        assert_eq!(
            one("CREATE OR REPLACE VIEW shop.\"Odd\" AS SELECT 1"),
            (Some((ObjectRef::new(Some("shop"), "Odd"), ObjectKind::View)), true)
        );
        assert_eq!(
            one("CREATE FUNCTION Total(a int) RETURNS int AS ''"),
            (Some((ObjectRef::new(None, "total"), ObjectKind::Function)), false)
        );
        assert_eq!(
            one("CREATE MATERIALIZED VIEW db.shop.m AS SELECT 1").0,
            Some((ObjectRef::new(Some("shop"), "m"), ObjectKind::MaterializedView))
        );
        assert_eq!(one("CREATE TEMP VIEW v AS SELECT 1").0, None);
        assert_eq!(one("CREATE TRIGGER t AFTER INSERT ON o EXECUTE FUNCTION f()").0, None);
        assert!(created("CREATE TABLE t (a int); SELECT 1", PG).is_empty());
    }

    #[test]
    fn a_drop_is_seen_wherever_it_stands_as_a_statement() {
        assert!(drops("-- again\nDROP VIEW v; CREATE VIEW v AS SELECT 1", PG));
        assert!(!drops("CREATE FUNCTION f() RETURNS void AS $$ DROP TABLE t $$", PG));
        assert!(!drops("COMMENT ON VIEW v IS 'drop me'", PG));
    }
}
