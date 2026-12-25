//! What a run of an edited definition is checked for before it reaches the server: whether the
//! definition is still the one that was edited, and whether the SQL does more than replace it. The
//! check runs on the session that runs the SQL, right before it. Another session can still change
//! the definition between the two.

use quary_core::driver::Session;
use quary_core::error::DbError;
use quary_core::schema::{DefinitionTarget, EditableDefinition, SchemaObject, created, creates_another, drops};
use quary_core::split::{Flavor, split};

/// What a run of a definition's SQL must find before it goes ahead.
#[derive(Clone, Debug, PartialEq)]
pub struct Guard {
    pub subject: Guarded,
    /// The user read the concerns and runs the SQL all the same. A definition that changed since
    /// then still holds the run back.
    pub confirmed: bool,
    /// The tab let go of its session since the last run, so this one is on another.
    pub reopened: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Guarded {
    Existing {
        target: DefinitionTarget,
        /// The statement that was opened, which names the object the edited one should still create.
        opened: String,
        /// What the server can hold as far as the user knows: the statement they last saw it hold,
        /// `None` when it held none, and those of saves that a transaction may have rolled back.
        expected: Vec<Option<String>>,
        /// A run of the tab ended before it said what it changed.
        interrupted: bool,
    },
    /// A new object, whose name can be taken already.
    New,
}

/// Why a run of a definition was held back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Concern {
    /// The connection is another than the one the tab had, without the settings made on that.
    Reconnected,
    /// The server holds another definition than the one that was edited.
    Changed,
    /// The same, and it may be the tab's own run that was stopped or lost its connection.
    ChangedOrInterrupted,
    /// The server no longer has the object.
    Gone,
    /// The new object replaces one that is there, which has this label.
    Exists(String),
    /// Whether it changed could not be read, and why.
    Unchecked(String),
    /// The open transaction does not see what other sessions changed since it began.
    Unseen,
    /// The SQL may create or replace another object than the one that was opened.
    Another,
    /// The SQL drops something.
    Drops,
}

/// A run that did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub concerns: Vec<Concern>,
    /// What the user has now seen the server hold, for a run that follows.
    pub seen: Vec<Option<String>>,
}

impl Held {
    /// Whether the run goes on only when the user says so, rather than when they save again.
    pub fn waits_for_an_answer(&self) -> bool {
        self.concerns.iter().any(|concern| *concern != Concern::Reconnected)
    }
}

/// What a session found out about the definition a query tab edits.
#[derive(Clone, Debug, PartialEq)]
pub enum DefinitionUpdate {
    /// The run was held back: nothing reached the server.
    Held(Held),
    /// The server cannot replace the object with this statement, only drop it and create it again.
    Refused,
    /// What the server holds after the run.
    Now(Option<EditableDefinition>),
    /// The object the run created, and its definition.
    Created(DefinitionTarget, EditableDefinition),
}

/// The words that begin or end a transaction, or a part of one.
const TRANSACTION: [&str; 9] = [
    "begin",
    "start",
    "commit",
    "end",
    "rollback",
    "abort",
    "savepoint",
    "release",
    "prepare",
];

impl Guard {
    /// Reads the definition again and weighs `sql` against it: `None` when it can run. An `Err` is
    /// only of a connection that closed.
    pub fn check(&self, session: &mut dyn Session, sql: &str, flavor: Flavor) -> Result<Option<Held>, DbError> {
        let (mut concerns, seen) = match &self.subject {
            Guarded::Existing {
                target,
                opened,
                expected,
                interrupted,
            } => {
                let (mut concerns, seen) = self.compare(session, target, expected, *interrupted)?;
                if !self.confirmed && creates_another(opened, sql, flavor) {
                    concerns.push(Concern::Another);
                }
                (concerns, seen)
            }
            Guarded::New if self.confirmed => (Vec::new(), Vec::new()),
            Guarded::New => (taken(session, sql, flavor)?, Vec::new()),
        };
        if !self.confirmed && drops(sql, flavor) {
            concerns.push(Concern::Drops);
        }
        Ok((!concerns.is_empty()).then_some(Held { concerns, seen }))
    }

    /// Holds the run back because it is the first on a new connection, whatever else `found` says.
    pub fn on_new_connection(&self, found: Option<Held>) -> Held {
        let mut held = found.unwrap_or_else(|| Held {
            concerns: Vec::new(),
            seen: match &self.subject {
                Guarded::Existing { expected, .. } => expected.clone(),
                Guarded::New => Vec::new(),
            },
        });
        held.concerns.insert(0, Concern::Reconnected);
        held
    }

    fn compare(
        &self,
        session: &mut dyn Session,
        target: &DefinitionTarget,
        expected: &[Option<String>],
        interrupted: bool,
    ) -> Result<(Vec<Concern>, Vec<Option<String>>), DbError> {
        let current = match session.editable_definition(target) {
            Ok(current) => current,
            Err(err) if session.is_closed() => return Err(err),
            Err(_) if self.confirmed => return Ok((Vec::new(), expected.to_vec())),
            Err(err) => return Ok((vec![Concern::Unchecked(err.message)], expected.to_vec())),
        };
        let unseen = !self.confirmed && current.as_ref().is_some_and(|definition| definition.as_of_transaction);
        let current = current.map(|definition| definition.sql);
        let mut concerns = Vec::new();
        if !expected.contains(&current) {
            concerns.push(match current {
                None => Concern::Gone,
                Some(_) if interrupted => Concern::ChangedOrInterrupted,
                Some(_) => Concern::Changed,
            });
        } else if unseen {
            concerns.push(Concern::Unseen);
        }
        Ok((concerns, vec![current]))
    }

    /// Whether the `statements` a run sends belong together, so that all of them hold or none does:
    /// a definition that was opened as several statements replaces the object and then sets back
    /// what that reset. A script that has transactions of its own is left as it is.
    pub fn is_one_change(&self, sql: &str, flavor: Flavor) -> bool {
        let Guarded::Existing { opened, .. } = &self.subject else {
            return false;
        };
        let statements = split(sql, flavor);
        statements.len() > 1
            && split(opened, flavor).len() > 1
            && !statements.iter().any(|statement| {
                statement
                    .first_keyword(sql)
                    .is_some_and(|word| TRANSACTION.iter().any(|own| word.eq_ignore_ascii_case(own)))
            })
    }
}

/// The objects on the server that the `CREATE OR REPLACE` statements of `sql` can replace.
fn taken(session: &mut dyn Session, sql: &str, flavor: Flavor) -> Result<Vec<Concern>, DbError> {
    let mut concerns = Vec::new();
    for (object, kind) in created(sql, flavor)
        .iter()
        .filter(|created| created.replaces)
        .filter_map(|created| created.object())
    {
        match session.named(&object, kind) {
            Ok(found) => {
                let label = |object: SchemaObject| Concern::Exists(DefinitionTarget::Object(object).label());
                concerns.extend(found.into_iter().map(label));
            }
            Err(err) if session.is_closed() => return Err(err),
            Err(err) => concerns.push(Concern::Unchecked(err.message)),
        }
    }
    Ok(concerns)
}

/// The first object `sql` created and its definition, `None` when it cannot be found. Of the
/// overloads of one name it is the one changed last.
pub fn find_created(
    session: &mut dyn Session,
    sql: &str,
    flavor: Flavor,
) -> Option<(DefinitionTarget, EditableDefinition)> {
    let (object, kind) = created(sql, flavor).iter().find_map(|created| created.object())?;
    let found = session.named(&object, kind).ok()?.into_iter().next()?;
    let target = DefinitionTarget::Object(found);
    let definition = session.editable_definition(&target).ok()??;
    Some((target, definition))
}
