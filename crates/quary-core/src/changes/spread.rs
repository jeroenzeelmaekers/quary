//! What the server does to rows of other tables when rows of a table are deleted.

use std::fmt;

use crate::object::ObjectRef;
use crate::schema::TableStructure;

use super::table::{acts, clears};

/// The most tables a message names.
const NAMED: usize = 5;

/// The tables whose foreign keys to a table make the server change their rows along with a deleted one.
/// Only direct references are known: the tables named may have references to them in turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spread {
    /// Those that lose the rows that reference a deleted one.
    pub deleted: Vec<String>,
    /// Those whose rows lose the reference, or get another.
    pub changed: Vec<String>,
}

impl Spread {
    /// `None` when deleting rows of `table` changes no other row.
    pub fn of(table: &ObjectRef, structure: &TableStructure) -> Option<Spread> {
        let mut spread = Spread::default();
        let own = structure
            .foreign_keys
            .iter()
            .filter(|foreign| foreign.referenced_table == *table);
        let keys = structure.referenced_by.iter().chain(own);
        for foreign in keys.filter(|foreign| acts(foreign.on_delete)) {
            let name = match &foreign.table {
                other if other == table => "this table".to_owned(),
                other if other.schema == table.schema => other.name.clone(),
                ObjectRef {
                    schema: Some(schema),
                    name,
                } => format!("{schema}.{name}"),
                other => other.name.clone(),
            };
            let names = if clears(foreign.on_delete) {
                &mut spread.changed
            } else {
                &mut spread.deleted
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
        (spread != Spread::default()).then_some(spread)
    }
}

/// `names` as a list in a sentence, cut short when it is long.
fn listed(names: &[String]) -> String {
    let more = names.len().saturating_sub(NAMED);
    let mut shown: Vec<String> = names.iter().take(NAMED).cloned().collect();
    if more > 0 {
        shown.push(format!("{more} more"));
    }
    match shown.split_last() {
        Some((last, before)) if !before.is_empty() => format!("{} and {last}", before.join(", ")),
        _ => shown.concat(),
    }
}

impl fmt::Display for Spread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let deleted = (!self.deleted.is_empty()).then(|| format!("delete rows of {}", listed(&self.deleted)));
        let changed = (!self.changed.is_empty()).then(|| format!("change references in {}", listed(&self.changed)));
        let what: Vec<String> = deleted.into_iter().chain(changed).collect();
        write!(
            f,
            "Deleting can also {}, and can go further from there.",
            what.join(" and ")
        )
    }
}
