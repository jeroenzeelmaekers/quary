//! What to know before a change to a structure runs.

use std::fmt;

use crate::object::ObjectRef;

/// A warning about the staged change at `change`, `None` when it is about all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caution {
    pub change: Option<usize>,
    pub warning: Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    /// The server may write every row anew, and nobody can read or write the table until the commit.
    Rewrites,
    /// As [`Warning::Rewrites`], but others can still read the table.
    Copies,
    /// The server reads every row to check it. Until the commit nobody else can write to the table,
    /// nor read it unless `reads`.
    Scans { reads: bool },
    /// The server builds an index. Until the commit nobody else can write to the table, nor read it
    /// unless `reads`.
    BuildsIndex { reads: bool },
    /// Until the commit nobody else can write to these tables, which a foreign key links to this one,
    /// nor read them unless `reads`.
    LocksOthers { tables: Vec<ObjectRef>, reads: bool },
    /// The values of the column are deleted, with what belongs to it.
    DeletesValues,
    /// The values of the column are deleted, but not the rights that were given on it.
    DeletesOnlyValues,
    /// The server refuses the change while these use the column.
    UsedBy(Vec<String>),
    /// These foreign keys use the column, and need the same type on both ends.
    MustMatch(Vec<String>),
    /// These keys, checks and indexes use the column that is dropped.
    TakesAlong(Vec<String>),
    /// These tables have foreign keys that need what is dropped, so the server refuses it.
    Referenced(Vec<ObjectRef>),
    /// These computed columns read the column, so the server may refuse the change.
    ReadBy(Vec<String>),
    /// Every value is converted: it can be rounded or cut, or stop the commit.
    Converts,
    /// As [`Warning::Converts`], where the column keeps its collation and a value can lose a part.
    ConvertsOnly,
    /// The labels of an `ENUM` or `SET` become their places in its list.
    TurnsLabelsIntoPlaces,
    /// A sequence gives the column its values and keeps the type and the limit it has.
    KeepsSequence,
    /// The SQL uses these names, which go to another column in the same commit.
    MovedNames(Vec<String>),
    /// The SQL uses this, which can read any column, while a name goes to another one in the same
    /// commit.
    MayUseMovedNames(String),
    /// A new column needs a value in every row but gets none.
    NeedsEmptyTable,
    /// A new column needs a value in every row but gets none, so the server fills it with an empty one.
    FillsWithEmpty,
    /// Rows without a value get the present time instead of stopping the change.
    FillsWithNow,
    /// The value for the rows that exist is first the default of the new column, until a second statement
    /// that is saved on its own.
    MayKeepFill,
    /// Views and whatever else use this name break, and the server does not say so.
    BreaksViews,
    /// What knows the old name by its text goes on using it.
    KeepsOldName,
    /// What takes columns by their place gets another one: they are in another order, or one is dropped and
    /// one is new, so nothing misses a column.
    ChangesOrder,
    /// These views and triggers use `*` or the like, so they get the columns in their new order.
    ReadsByPlace(Vec<String>),
    /// The table is made again and every row is copied. Until the commit nobody else can write to the
    /// database.
    Rebuilds,
    /// The values are stored again as the new type reads them.
    StoresAgain,
    /// Writing to `table` already fails, with `error`, so nothing tells whether `triggers`, those on it
    /// that have to do with the change, still work after it.
    Untried {
        table: String,
        triggers: Vec<String>,
        error: String,
    },
    /// The change is made to this many partitions and inheriting tables too.
    AlsoChanges(usize),
}

impl Warning {
    /// Whether values go or can turn into others, which no later change brings back.
    pub fn loses_data(&self) -> bool {
        matches!(
            self,
            Warning::DeletesValues
                | Warning::DeletesOnlyValues
                | Warning::Converts
                | Warning::ConvertsOnly
                | Warning::TurnsLabelsIntoPlaces
                | Warning::FillsWithNow
        )
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Warning::Rewrites => f.write_str(
                "The server may write every row again. Until the commit is done, nobody else can read or change the \
                 table.",
            ),
            Warning::Copies => f.write_str(
                "The server may write every row again. Until that is done, nobody else can change the table.",
            ),
            Warning::Scans { reads } => write!(
                f,
                "The server checks every row. Until the commit is done, nobody else can {} the table.",
                kept_from(*reads)
            ),
            Warning::BuildsIndex { reads } => write!(
                f,
                "The server builds an index. Until the commit is done, nobody else can {} the table.",
                kept_from(*reads)
            ),
            Warning::LocksOthers { tables, reads } => {
                let names: Vec<String> = tables.iter().map(plain).collect();
                write!(
                    f,
                    "A foreign key links this to {}: until the commit is done, nobody else can {} that either.",
                    listed(&names),
                    kept_from(*reads)
                )
            }
            Warning::DeletesValues => f.write_str(
                "Every value in the column is deleted, with its comment, the rights on it and the extended statistics \
                 that use it.",
            ),
            Warning::DeletesOnlyValues => f.write_str(
                "Every value in the column is deleted. Rights given on the column stay, and hold for a new column of \
                 that name.",
            ),
            Warning::UsedBy(names) => {
                write!(f, "The server refuses this while the column is used by {}.", listed(names))
            }
            Warning::MustMatch(names) => write!(
                f,
                "The server can refuse this while the column is used by {}: a foreign key needs the same type on both \
                 ends.",
                listed(names)
            ),
            Warning::TakesAlong(names) => write!(
                f,
                "The column is part of {}, which the server drops or shortens with it.",
                listed(names)
            ),
            Warning::Referenced(tables) => {
                let names: Vec<String> = tables.iter().map(plain).collect();
                write!(f, "The server refuses this while {} references it.", listed(&names))
            }
            Warning::ReadBy(columns) => write!(
                f,
                "The server may refuse this while the computed {} reads the column.",
                listed(columns)
            ),
            Warning::Converts => f.write_str(
                "Every value is converted: it can be rounded or cut, and one that does not fit stops the commit. The \
                 column gets the collation of the new type, and the server's statistics on it are gone until it is \
                 analyzed again.",
            ),
            Warning::ConvertsOnly => f.write_str(
                "Every value is converted: it can be rounded or lose a part, such as the time of a date or the spaces at \
                 its end, and one that does not fit stops the change.",
            ),
            Warning::TurnsLabelsIntoPlaces => f.write_str(
                "Every label becomes its place in the list of the old type, also one that looks like a number: the first \
                 becomes 1.",
            ),
            Warning::KeepsSequence => f.write_str(
                "The sequence that numbers the column keeps its own type and limit: one of integers still ends at \
                 2,147,483,647.",
            ),
            Warning::MovedNames(names) => write!(
                f,
                "This uses the name {}, which goes to another column in the same commit. Check that it means the \
                 column that gets it.",
                listed(names)
            ),
            Warning::MayUseMovedNames(through) => write!(
                f,
                "This uses {through}, which can read a name that goes to another column in the same commit. Check that \
                 it means the column that gets it."
            ),
            Warning::NeedsEmptyTable => f.write_str(
                "The column needs a value in every row but has no default: the server refuses it unless the table is \
                 empty.",
            ),
            Warning::FillsWithEmpty => f.write_str(
                "The column needs a value in every row but has no default: the server gives the rows that exist an empty \
                 one, such as 0, an empty text, the date 0000-00-00 or the first label of an ENUM.",
            ),
            Warning::FillsWithNow => {
                f.write_str("Rows without a value do not stop this: the server gives them the present time.")
            }
            Warning::MayKeepFill => f.write_str(
                "The value for the rows that exist is the default of the column until a second statement takes it away. \
                 When that one fails, it stays the default.",
            ),
            Warning::BreaksViews => f.write_str(
                "Views, functions, triggers and programs that use this name are neither checked nor changed, and fail \
                 from then on.",
            ),
            Warning::KeepsOldName => f.write_str(
                "Functions, triggers and programs that write the old name are not changed and fail from then on.",
            ),
            Warning::ChangesOrder => f.write_str(
                "Whatever takes columns by their place gets others from then on: SELECT *, and an INSERT that does not \
                 name its columns, also in views, triggers and programs.",
            ),
            Warning::ReadsByPlace(names) => write!(
                f,
                "The columns that * stands for change places in {}: check what is done with them.",
                listed(names)
            ),
            Warning::Rebuilds => f.write_str(
                "The table is made again and every row is copied. Until the commit is done, nobody else can change \
                 anything in this database. What ANALYZE counted for the table is gone until it runs again.",
            ),
            Warning::StoresAgain => f.write_str(
                "Every value is stored again as the new type reads it: in a column for numbers the text 007 becomes 7, \
                 and a very long number is rounded.",
            ),
            Warning::Untried { table, triggers, error } => {
                write!(f, "Quary cannot try to write to {table} ({error}), so ")?;
                match triggers.as_slice() {
                    [] => f.write_str("check afterwards that this still works where it is done."),
                    [only] => write!(
                        f,
                        "check afterwards that its trigger {only} still works where it is used."
                    ),
                    several => write!(
                        f,
                        "check afterwards that its triggers {} still work where they are used.",
                        listed(several)
                    ),
                }
            }
            Warning::AlsoChanges(1) => f.write_str("This also changes the table's partition or inheriting table."),
            Warning::AlsoChanges(count) => {
                write!(
                    f,
                    "This also changes the table's {count} partitions or inheriting tables."
                )
            }
        }
    }
}

/// What others cannot do with a table that is locked.
fn kept_from(reads: bool) -> &'static str {
    if reads { "change" } else { "read or change" }
}

fn plain(object: &ObjectRef) -> String {
    match &object.schema {
        Some(schema) => format!("{schema}.{}", object.name),
        None => object.name.clone(),
    }
}

fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}
