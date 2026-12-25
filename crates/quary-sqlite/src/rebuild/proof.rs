//! What has to hold after a table is changed: SQLite checks none of it by itself, or only once somebody
//! uses what the change broke.
//!
//! What failed before the change says nothing about it. A write that did is not tried, which a caution
//! tells, and a view or a trigger that SQLite cannot read has to be repaired first, since that is what
//! the check reads.

use quary_core::alter::{Alter, Caution, NewForeignKey, Proof, TableEdits, Warning};
use quary_core::dialect::Dialect;
use quary_core::object::ObjectRef;
use quary_core::schema::{Dependent, DependentKind, ForeignKey, TableSource, TriggerEvent, TriggerTiming};

use crate::ddl;
use crate::dialect::SqliteDialect;
use crate::introspect::MAIN;
use crate::value::text_literal;

const EVENTS: [TriggerEvent; 3] = [TriggerEvent::Insert, TriggerEvent::Update, TriggerEvent::Delete];

/// The checks around the `statements` that make the table again, after which it has its name and its new
/// `columns` that can be written. `new_keys` are named by the names the columns have until then.
pub fn proofs(
    edits: &TableEdits,
    source: &TableSource,
    columns: &[String],
    new_keys: &[NewForeignKey],
    statements: usize,
) -> Vec<Proof> {
    let mut proofs = others_are_read_again(
        edits.table(),
        0,
        "Repair or drop what is broken first: something in this database already is",
    );
    let known = at_risk(edits).into_iter();
    proofs.extend(
        known.map(|key| rows_without_a_match(&key.table, &key.columns, &key.referenced_table, false, statements)),
    );
    let new = new_keys
        .iter()
        .map(|key| rows_without_a_match(edits.table(), &key.columns, &key.referenced_table, true, statements));
    proofs.extend(new);
    proofs.extend(others_are_read_again(
        edits.table(),
        statements,
        "Something that uses the table would no longer work",
    ));
    let gone: Vec<&String> = dropped(edits).collect();
    proofs.extend(tried(source, edits.table(), edits.table(), columns, &gone, statements));
    proofs
}

/// The checks after `ALTER TABLE` added or dropped columns, `None` when it does neither. SQLite reads
/// the triggers again itself for a dropped column, but not that one of them gives too few values, or
/// too many.
pub fn proofs_of_columns(edits: &TableEdits, source: &TableSource) -> Option<Vec<Proof>> {
    let changes = edits.changes();
    let concerns = |change: &Alter| matches!(change, Alter::AddColumn(_) | Alter::DropColumn(_));
    if !changes.iter().any(concerns) {
        return None;
    }
    let mut table = edits.table().clone();
    let mut new_names = Vec::new();
    let mut added = Vec::new();
    for change in changes {
        match change {
            Alter::RenameTable(name) => table.name.clone_from(name),
            Alter::RenameColumn { column, name } => new_names.push((column, name)),
            Alter::AddColumn(column) if column.generated.is_none() => added.push(column.name.clone()),
            _ => {}
        }
    }
    let gone: Vec<&String> = dropped(edits).collect();
    let read = edits.read().columns.iter();
    let kept = read.filter(|column| column.generated.is_none() && !gone.contains(&&column.name));
    let mut columns: Vec<String> = kept
        .map(|column| {
            let new = new_names.iter().find(|(old, _)| **old == column.name);
            new.map_or(&column.name, |(_, new)| *new).clone()
        })
        .collect();
    columns.extend(added);
    let other_names: Vec<&String> = gone.into_iter().chain(new_names.iter().map(|(old, _)| *old)).collect();
    let last = usize::MAX;
    Some(tried(source, edits.table(), &table, &columns, &other_names, last))
}

/// A warning for each table that cannot be written to already, so that no check can tell anything.
pub fn untried(source: &TableSource) -> Vec<Caution> {
    let mut cautions: Vec<Caution> = Vec::new();
    for failing in &source.failing {
        let on_it = |dependent: &&Dependent| {
            dependent.kind == DependentKind::Trigger && is_same(&dependent.table, &failing.table)
        };
        let caution = Caution {
            change: None,
            warning: Warning::Untried {
                table: failing.table.name.clone(),
                triggers: source.dependents.iter().filter(on_it).map(|t| t.name.clone()).collect(),
                error: failing.error.clone(),
            },
        };
        if !cautions.contains(&caution) {
            cautions.push(caution);
        }
    }
    cautions
}

fn dropped(edits: &TableEdits) -> impl Iterator<Item = &String> {
    edits.changes().iter().filter_map(|change| match change {
        Alter::DropColumn(name) => Some(name),
        _ => None,
    })
}

fn is_same(a: &ObjectRef, b: &ObjectRef) -> bool {
    let schema = |table: &ObjectRef| table.schema.as_deref().unwrap_or(MAIN).to_ascii_lowercase();
    schema(a) == schema(b) && a.name.eq_ignore_ascii_case(&b.name)
}

/// The name a table has while [`others_are_read_again`].
pub fn probe(table: &ObjectRef) -> String {
    format!("quary_check_{}", table.name)
}

/// Renames the table and takes that back, for which SQLite reads every view and trigger of the database
/// again.
fn others_are_read_again(table: &ObjectRef, after: usize, what: &str) -> Vec<Proof> {
    let probe = SqliteDialect.quote_ident(&probe(table));
    let step = |sql: String, refused: Option<&str>| Proof {
        after: Some(after),
        sql,
        rows_tell: false,
        refused: refused.map(str::to_owned),
    };
    let rename = format!("ALTER TABLE {} RENAME TO {probe}", SqliteDialect.qualified(table));
    vec![
        step(format!("SAVEPOINT {probe}"), None),
        step(rename, Some(what)),
        step(format!("ROLLBACK TO {probe}"), None),
        step(format!("RELEASE {probe}"), None),
    ]
}

/// A way to write to a table that fires triggers which have to do with a change.
pub struct Write {
    pub table: ObjectRef,
    pub event: TriggerEvent,
    columns: Vec<String>,
    triggers: Vec<String>,
    is_view: bool,
}

impl Write {
    /// The statement that has SQLite prepare the write, which changes nothing. It has to understand all
    /// the triggers for it, which finds more than a name that is gone: an `INSERT` with too few values, or
    /// an `ON CONFLICT` without its key. `None` when there is no column to write.
    pub fn explained(&self) -> Option<String> {
        let on = SqliteDialect.qualified(&self.table);
        match self.event {
            TriggerEvent::Insert => Some(format!("EXPLAIN INSERT INTO {on} DEFAULT VALUES")),
            TriggerEvent::Update if !self.columns.is_empty() => {
                let set = self.columns.iter().map(|column| SqliteDialect.quote_ident(column));
                let set: Vec<String> = set.map(|column| format!("{column} = {column}")).collect();
                Some(format!("EXPLAIN UPDATE {on} SET {}", set.join(", ")))
            }
            TriggerEvent::Delete => Some(format!("EXPLAIN DELETE FROM {on}")),
            _ => None,
        }
    }

    fn blamed(&self) -> String {
        match self.triggers.as_slice() {
            [] => String::new(),
            [only] => format!(" because of its trigger \"{only}\""),
            several => format!(" because of one of its triggers: {}", several.join(", ")),
        }
    }
}

/// Every way to write to the table, with these `columns`, and to those that the triggers in `dependents`
/// are on.
pub fn writes(table: &ObjectRef, columns: &[String], dependents: &[Dependent]) -> Vec<Write> {
    let triggers = || {
        let dependents = dependents.iter();
        dependents.filter(|dependent| dependent.kind == DependentKind::Trigger)
    };
    let own: Vec<String> = triggers().filter(|t| t.own).map(|t| t.name.clone()).collect();
    let mut writes: Vec<Write> = EVENTS
        .iter()
        .map(|event| Write {
            table: table.clone(),
            event: *event,
            columns: columns.to_vec(),
            triggers: own.clone(),
            is_view: false,
        })
        .collect();
    for trigger in triggers().filter(|trigger| !trigger.own) {
        let (events, is_view) = match ddl::trigger(&trigger.sql) {
            Some((TriggerTiming::InsteadOf, event)) => (vec![event], true),
            _ => (EVENTS.to_vec(), false),
        };
        for event in events {
            let known = |write: &&mut Write| write.event == event && is_same(&write.table, &trigger.table);
            match writes.iter_mut().find(known) {
                Some(write) => write.triggers.push(trigger.name.clone()),
                None => writes.push(Write {
                    table: trigger.table.clone(),
                    event,
                    columns: trigger.columns.clone(),
                    triggers: vec![trigger.name.clone()],
                    is_view,
                }),
            }
        }
    }
    writes
}

/// The checks that every write that did not fail before still can be made once `after` statements have
/// run, when the table `was` is called `now` and has `columns`. A view may have lost the ones in `gone`.
fn tried(
    source: &TableSource,
    was: &ObjectRef,
    now: &ObjectRef,
    columns: &[String],
    gone: &[&String],
    after: usize,
) -> Vec<Proof> {
    let failed = |write: &Write| {
        let mut failing = source.failing.iter();
        failing.any(|failing| failing.event == write.event && is_same(&failing.table, &write.table))
    };
    let mut writes = writes(was, columns, &source.dependents);
    writes.retain(|write| !failed(write));
    for write in &mut writes {
        if is_same(&write.table, was) {
            write.table = now.clone();
        }
        if write.is_view {
            let is_gone = |column: &String| gone.iter().any(|gone| gone.eq_ignore_ascii_case(column));
            write.columns.retain(|column| !is_gone(column));
        }
    }
    let proof = |write: Write| {
        Some(Proof {
            after: Some(after),
            sql: write.explained()?,
            rows_tell: false,
            refused: Some(format!(
                "Writing to {} would fail from then on{}",
                write.table.name,
                write.blamed()
            )),
        })
    };
    writes.into_iter().filter_map(proof).collect()
}

/// The foreign keys that stay and that this commit can break: with a column that gets another type on
/// one of the two sides, or without the key they point at. What the others find is as it was. An own key
/// goes with a column of it that is dropped.
fn at_risk(edits: &TableEdits) -> Vec<&ForeignKey> {
    let read = edits.read();
    let changes = edits.changes();
    let goes = |column: &String| changes.contains(&Alter::DropColumn(column.clone()));
    let retyped = |columns: &[String]| {
        changes
            .iter()
            .any(|change| matches!(change, Alter::SetType { column, .. } if columns.contains(column)))
    };
    let loses_key = |columns: &[String]| {
        changes.iter().any(|change| match change {
            Alter::DropPrimaryKey => read.primary_key.iter().any(|key| same(&key.columns, columns)),
            Alter::DropUnique(name) => {
                let mut dropped = read.unique_keys.iter().filter(|key| key.handle() == *name);
                dropped.any(|key| same(&key.columns, columns))
            }
            Alter::DropIndex(name) => {
                let mut dropped = read.indexes.iter().filter(|index| index.name == *name);
                dropped.any(|index| same(&index.columns, columns))
            }
            _ => false,
        })
    };
    let points_here = |key: &ForeignKey| key.referenced_table == *edits.table();
    let is_at_risk = |key: &&ForeignKey| {
        let columns = &key.referenced_columns;
        points_here(key) && (columns.is_empty() || columns.iter().any(goes) || retyped(columns) || loses_key(columns))
    };
    let own = read.foreign_keys.iter().filter(|key| {
        let stays = !changes.contains(&Alter::DropForeignKey(key.handle())) && !key.columns.iter().any(goes);
        stays && (retyped(&key.columns) || is_at_risk(key))
    });
    let others = read.referenced_by.iter();
    own.chain(others.filter(|key| key.table != *edits.table()).filter(is_at_risk))
        .collect()
}

fn same(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|name| b.contains(name))
}

/// Finds a row of `table` without a match for its key on `columns`. The number of a key can change with
/// the table, so it is found by its first column and the table it points at.
fn rows_without_a_match(
    table: &ObjectRef,
    columns: &[String],
    referenced: &ObjectRef,
    is_new: bool,
    after: usize,
) -> Proof {
    let of = format!(
        "{}, {}",
        text_literal(&table.name),
        text_literal(table.schema.as_deref().unwrap_or(MAIN))
    );
    let first = columns.first().map(String::as_str).unwrap_or_default();
    let have = if is_new {
        " would have"
    } else {
        ", perhaps from before this change, have"
    };
    let found = format!(
        "Some rows of {}{have} a foreign key ({}) that finds nothing in {}",
        table.name,
        columns.join(", "),
        referenced.name
    );
    Proof {
        after: Some(after),
        sql: format!(
            "SELECT {} FROM pragma_foreign_key_check({of}) wrong JOIN pragma_foreign_key_list({of}) known \
             ON known.id = wrong.fkid WHERE known.\"from\" = {} COLLATE NOCASE \
             AND wrong.parent = {} COLLATE NOCASE LIMIT 1",
            text_literal(&found),
            text_literal(first),
            text_literal(&referenced.name)
        ),
        rows_tell: true,
        refused: Some(format!(
            "The foreign keys of {} cannot be checked, since one of them points at columns that are no key",
            table.name
        )),
    }
}
