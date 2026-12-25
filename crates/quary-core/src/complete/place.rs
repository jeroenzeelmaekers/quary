use std::ops::Range;

use super::scope::Scope;
use super::words;

/// What can stand at the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// A new name, a number, or something this module does not know.
    Nowhere,
    /// The start of a statement or a query.
    Start(&'static [&'static str]),
    /// A table, view or schema, or a query when `query` is set.
    Relation {
        query: bool,
    },
    /// What follows a relation in a `FROM` clause.
    AfterRelation,
    /// A column, a function or the start of another expression. `joins` right after the `ON` of a
    /// join.
    Operand {
        query: bool,
        joins: bool,
    },
    /// What follows the relation a statement writes to.
    AfterTarget,
    /// What follows an operand: operators, and the words of the `next` clause. `names` where the
    /// operand can be given a name.
    AfterOperand {
        next: &'static [&'static str],
        names: bool,
    },
    /// One of these words and nothing else.
    Words(&'static [&'static str]),
    /// A column of the relation the statement in these tokens writes to.
    TargetColumn(Range<usize>),
    /// A column both sides of a join have.
    SharedColumn,
    /// A row of `VALUES`.
    Row,
    Procedure,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    Start,
    Skipped,
    With,
    Output,
    From,
    Target,
    Condition,
    JoinCondition,
    SortKey,
    Assignment,
    Values,
    Limit,
    SetOperator,
    Object,
    Relation,
    Procedure,
    By,
    JoinWord,
    Lock,
    List,
    Only(&'static [&'static str]),
}

impl Place {
    /// Whether the word at the caret is as likely a new name, such as an alias, as anything that
    /// is suggested there.
    pub fn may_be_a_new_name(&self) -> bool {
        matches!(
            self,
            Place::AfterRelation | Place::AfterTarget | Place::AfterOperand { names: true, .. }
        )
    }

    /// Whether what stands before the caret is complete, so that one letter says little about what
    /// comes next.
    pub fn follows_a_word(&self) -> bool {
        matches!(
            self,
            Place::AfterRelation | Place::AfterTarget | Place::AfterOperand { .. } | Place::Words(_)
        )
    }
}

/// The place of the word at the caret, which `names` dotted names qualify.
pub(super) fn at_caret(scope: &Scope<'_>, names: usize) -> Place {
    let st = scope.statement;
    let start = st.caret - 2 * names;
    if start > 0 && st.symbol(start - 1) == "::" {
        return Place::Nowhere;
    }
    place(scope, &st.around_caret(), start)
}

/// The place before the token `caret`, inside the first of the groups `around` it.
fn place(scope: &Scope<'_>, around: &[Range<usize>], caret: usize) -> Place {
    let st = scope.statement;
    let Some((group, outer)) = around.split_first() else {
        return Place::Nowhere;
    };
    let is_empty = caret == group.start;
    let Some(whole) = outer.first() else {
        return walk(scope, group, caret, Clause::Start);
    };
    if !is_empty && st.starts_query(group.start) {
        return walk(scope, group, caret, Clause::Start);
    }
    let open = group.start - 1;
    let follows = |words: &[&str]| open > 0 && st.is_any(open - 1, words);
    let at_item = is_empty || st.symbol(caret - 1) == ",";
    let when = |holds: bool, place: Place| if holds { place } else { Place::Nowhere };
    if follows(&["USING"]) {
        return when(at_item, Place::SharedColumn);
    }
    if follows(&["AS", "MATERIALIZED"]) {
        return when(is_empty, Place::Start(words::QUERY));
    }
    let is_column_list = scope
        .target(whole.clone())
        .and_then(|target| scope.relation_at(target.at, whole.end))
        .is_some_and(|(_, after)| after == open);
    if is_column_list {
        return when(at_item, Place::TargetColumn(whole.clone()));
    }
    match place(scope, outer, open) {
        Place::Nowhere | Place::Procedure => Place::Nowhere,
        Place::Start(_) if is_empty => Place::Start(words::QUERY),
        Place::Relation { .. } if is_empty => Place::Relation { query: true },
        Place::Relation { .. } => walk(scope, group, caret, Clause::From),
        _ if is_empty => Place::Operand {
            query: true,
            joins: false,
        },
        _ => walk(scope, group, caret, Clause::List),
    }
}

fn walk(scope: &Scope<'_>, group: &Range<usize>, caret: usize, initial: Clause) -> Place {
    let st = scope.statement;
    let mut clause = initial;
    let mut since = group.start;
    for at in st.level(group.start..caret) {
        if at > group.start && st.symbol(at - 1) == "." {
            continue;
        }
        if let Some(next) = clause_at(scope, group, at, clause) {
            clause = next;
            since = at + 1;
        }
    }
    let direct = since == caret;
    let last = caret.saturating_sub(1);
    if !direct && st.is(last, "AS") {
        return if st.is(group.start, "CREATE") {
            Place::Start(words::QUERY)
        } else {
            Place::Nowhere
        };
    }
    let at_item = direct || st.symbol(last) == ",";
    let expression = |next: &'static [&'static str]| {
        if !direct && scope.is_operand(last) {
            Place::AfterOperand {
                next,
                names: clause == Clause::Output,
            }
        } else {
            Place::Operand {
                query: false,
                joins: direct && clause == Clause::JoinCondition,
            }
        }
    };
    match clause {
        Clause::Start if direct || (st.is(group.start, "EXPLAIN") && st.symbol(last) == ")") => {
            Place::Start(words::START)
        }
        Clause::With if ends_cte(scope, group, caret) => Place::Start(words::AFTER_CTE),
        Clause::Limit if !direct => Place::AfterOperand {
            next: &["OFFSET", "FOR UPDATE", "UNION", "UNION ALL"],
            names: false,
        },
        Clause::From if at_item || st.is_any(last, &["ONLY", "LATERAL"]) => Place::Relation { query: false },
        Clause::From => Place::AfterRelation,
        Clause::Target if direct || st.is(last, "ONLY") => Place::Relation { query: false },
        Clause::Target => Place::AfterTarget,
        Clause::Output => expression(words::AFTER_OUTPUT),
        Clause::Condition | Clause::JoinCondition => expression(words::AFTER_CONDITION),
        Clause::SortKey => expression(words::AFTER_SORT_KEY),
        Clause::Assignment if at_item => Place::TargetColumn(group.clone()),
        Clause::Assignment => expression(words::AFTER_ASSIGNMENT),
        Clause::List => expression(&["ORDER BY"]),
        Clause::Values if at_item => Place::Row,
        Clause::Values => Place::Words(&["ON CONFLICT", "RETURNING"]),
        Clause::SetOperator => Place::Start(&["SELECT", "ALL", "VALUES"]),
        Clause::Object if direct => Place::Words(words::OBJECTS),
        Clause::Relation if direct || st.is(last, "EXISTS") => Place::Relation { query: false },
        Clause::Relation if st.is(last, "IF") => Place::Words(&["EXISTS"]),
        Clause::Procedure if direct => Place::Procedure,
        Clause::By if direct => Place::Words(&["BY"]),
        Clause::JoinWord => Place::Words(&["JOIN", "OUTER JOIN"]),
        Clause::Lock => Place::Words(&["UPDATE", "SHARE", "NO KEY UPDATE", "KEY SHARE"]),
        Clause::Only(next) if direct => Place::Words(next),
        Clause::Start
        | Clause::Skipped
        | Clause::With
        | Clause::Limit
        | Clause::Object
        | Clause::Relation
        | Clause::Procedure
        | Clause::By
        | Clause::Only(_) => Place::Nowhere,
    }
}

/// Whether the token before `caret` closes the query of a common table expression.
fn ends_cte(scope: &Scope<'_>, group: &Range<usize>, caret: usize) -> bool {
    let st = scope.statement;
    let last = st.level(group.start..caret).last();
    last.is_some_and(|open| open > 0 && st.symbol(open) == "(" && st.is_any(open - 1, &["AS", "MATERIALIZED"]))
}

/// The clause the word at `at` starts, when it starts one after `clause`.
fn clause_at(scope: &Scope<'_>, group: &Range<usize>, at: usize, clause: Clause) -> Option<Clause> {
    let st = scope.statement;
    let word = st.word(at).to_ascii_uppercase();
    let is_first = at == group.start;
    let first_is = |words: &[&str]| st.is_any(group.start, words);
    let previous_is = |words: &[&str]| !is_first && st.is_any(at - 1, words);
    let is_call = st.symbol(at + 1) == "(";
    let in_from = matches!(clause, Clause::From | Clause::JoinCondition | Clause::JoinWord);
    let may_lock = matches!(
        clause,
        Clause::From | Clause::Condition | Clause::SortKey | Clause::Limit
    );
    Some(match word.as_str() {
        "EXPLAIN" | "ANALYZE" | "VERBOSE" if clause == Clause::Start => Clause::Start,
        "WITH" if clause == Clause::Start || first_is(&["CREATE", "INSERT"]) => Clause::With,
        "SELECT" | "RETURNING" => Clause::Output,
        "FROM" | "ON" if previous_is(&["DISTINCT"]) => return None,
        "FROM" if clause == Clause::List => Clause::Condition,
        "FROM" | "JOIN" => Clause::From,
        "INTO" if previous_is(&["INSERT", "MERGE", "REPLACE"]) => Clause::Target,
        "UPDATE" if scope.is_update_verb(at) => Clause::Target,
        "USING" if first_is(&["DELETE", "MERGE"]) && !is_call => Clause::From,
        "USING" if !first_is(&["CREATE"]) => Clause::Condition,
        "ON" if first_is(&["CREATE", "GRANT", "REVOKE"]) && !in_from => Clause::Relation,
        "ON" if in_from => Clause::JoinCondition,
        "ON" => Clause::Only(&["CONFLICT"]),
        "WHERE" | "HAVING" => Clause::Condition,
        "BY" => Clause::SortKey,
        "GROUP" | "ORDER" | "PARTITION" => Clause::By,
        "SET" if scope.target(group.clone()).is_some() => Clause::Assignment,
        "VALUES" => Clause::Values,
        "LIMIT" | "OFFSET" | "FETCH" => Clause::Limit,
        "UNION" | "INTERSECT" | "EXCEPT" => Clause::SetOperator,
        "FOR" if may_lock => Clause::Lock,
        "LEFT" | "RIGHT" | "FULL" | "INNER" | "CROSS" | "NATURAL" if in_from && !is_call => Clause::JoinWord,
        "INTO" | "USING" | "SET" | "WINDOW" => Clause::Skipped,
        "CALL" if is_first => Clause::Procedure,
        "CREATE" | "ALTER" | "DROP" if is_first => Clause::Object,
        "TRUNCATE" if is_first => Clause::Relation,
        "TABLE" | "VIEW" if first_is(&["ALTER", "DROP", "TRUNCATE", "REFRESH"]) => Clause::Relation,
        "REFERENCES" if first_is(&["CREATE", "ALTER"]) => Clause::Relation,
        "INSERT" | "MERGE" if is_first => Clause::Only(&["INTO"]),
        "DELETE" if is_first => Clause::Only(&["FROM"]),
        _ => return None,
    })
}
