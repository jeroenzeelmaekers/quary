use std::collections::HashSet;

use super::scope::{Output, Relation, Scope, Source};
use crate::object::ObjectRef;
use crate::schema::ForeignKey;

/// What may follow a join that has no condition yet.
const AFTER_JOIN: &[&str] = &[
    "JOIN",
    "LEFT",
    "RIGHT",
    "FULL",
    "INNER",
    "CROSS",
    "NATURAL",
    "WHERE",
    "GROUP",
    "HAVING",
    "ORDER",
    "LIMIT",
    "OFFSET",
    "FETCH",
    "FOR",
    "WINDOW",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "RETURNING",
    "SET",
    "WHEN",
];

/// The conditions that join the relation of the last `JOIN` before the caret to the relations
/// it is joined to, from the foreign keys between them. None when the join goes on behind the
/// caret, since it then has its condition.
pub(super) fn conditions(scope: &Scope<'_>) -> Vec<String> {
    let st = scope.statement;
    let goes_on = st.caret < st.len() && !st.is_any(st.caret, AFTER_JOIN) && !matches!(st.symbol(st.caret), ")" | ",");
    if goes_on {
        return Vec::new();
    }
    let relations = scope.in_reach().into_iter().next().unwrap_or_default();
    let Some((joined, others)) = joined(scope, &relations) else {
        return Vec::new();
    };
    let mut found: Vec<String> = Vec::new();
    let first = others
        .iter()
        .rposition(|other| !follows_join(scope, other))
        .unwrap_or(0);
    for other in others[first..].iter().rev() {
        let (Source::Object(joined_table), Source::Object(other_table)) = (&joined.source, &other.source) else {
            continue;
        };
        for key in keys_between(scope, joined_table, other_table) {
            if key.table == *joined_table && key.referenced_table == *other_table {
                found.push(condition(scope, &key, joined, other));
            }
            if key.table == *other_table && key.referenced_table == *joined_table {
                found.push(condition(scope, &key, other, joined));
            }
        }
    }
    let mut kept: Vec<String> = Vec::new();
    for condition in found {
        if !kept.contains(&condition) {
            kept.push(condition);
        }
    }
    kept
}

/// The columns both sides of the join have, or all of the joined relation's while the other
/// sides are not known.
pub(super) fn shared_columns(scope: &Scope<'_>) -> Vec<Output> {
    let relations = scope.in_reach().into_iter().next().unwrap_or_default();
    let Some((joined, others)) = joined(scope, &relations) else {
        return Vec::new();
    };
    let others: Vec<_> = others.iter().map(|relation| scope.columns(relation)).collect();
    let others: HashSet<&str> = others
        .iter()
        .flat_map(|columns| columns.iter())
        .map(|c| c.name.as_str())
        .collect();
    let columns = scope.columns(joined);
    let is_shared = |column: &&Output| others.is_empty() || others.contains(column.name.as_str());
    columns.iter().filter(is_shared).cloned().collect()
}

fn joined<'r>(scope: &Scope<'_>, relations: &'r [Relation]) -> Option<(&'r Relation, &'r [Relation])> {
    let before = relations.partition_point(|relation| relation.at < scope.statement.caret);
    let (joined, others) = relations.get(..before)?.split_last()?;
    follows_join(scope, joined).then_some((joined, others))
}

fn follows_join(scope: &Scope<'_>, relation: &Relation) -> bool {
    let st = scope.statement;
    let mut at = relation.at;
    while at > 0 && st.is_any(at - 1, &["ONLY", "LATERAL"]) {
        at -= 1;
    }
    at > 0 && st.is(at - 1, "JOIN")
}

fn keys_between(scope: &Scope<'_>, a: &ObjectRef, b: &ObjectRef) -> Vec<ForeignKey> {
    [a, b]
        .into_iter()
        .filter_map(|table| scope.structure(table))
        .flat_map(|structure| structure.foreign_keys.iter().chain(&structure.referenced_by))
        .filter(|key| key.columns.len() == key.referenced_columns.len() && !key.columns.is_empty())
        .cloned()
        .collect()
}

fn condition(scope: &Scope<'_>, key: &ForeignKey, holder: &Relation, referenced: &Relation) -> String {
    let ident = |name: &str| scope.dialect.ident(name);
    let pairs = key.columns.iter().zip(&key.referenced_columns).map(|(column, to)| {
        format!(
            "{}.{} = {}.{}",
            ident(&holder.name),
            ident(column),
            ident(&referenced.name),
            ident(to)
        )
    });
    pairs.collect::<Vec<_>>().join(" AND ")
}
