//! The box of a foreign key: while a key is typed, the rows of the table it points at that fit, each
//! by its key and its first text. The search runs beside the page and stops when the text changes or
//! the editor closes. What is typed stays a key of its own: the server says whether it points at
//! anything.

use std::sync::Arc;

use quary_core::form::Form;
use quary_core::grid::Row;
use quary_core::object::ObjectRef;
use quary_core::query::Lookup;
use quary_core::schema::TableStructure;
use quary_core::session::Stop;

use crate::session::{Found, LookupJob, TabJob};
use crate::table_tab::TableTab;
use crate::workspace::TabId;

/// The most rows listed at once.
const LISTED: u64 = 20;
/// What the list says when nothing fits.
const NO_ROW: &str = "No such row";
/// The most characters of a row's text that are listed.
const LABEL_CHARS: usize = 80;

/// A row that can be pointed at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub key: String,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Search {
    /// Job `0`, or the last one, is on its way.
    Running(u64),
    Done,
    Failed(String),
}

pub struct Reference {
    table: ObjectRef,
    column: String,
    /// How the table is searched, once its structure was read.
    lookup: Option<Arc<Lookup>>,
    /// The text the rows are searched for.
    pub(super) asked: Option<String>,
    search: Search,
    stop: Arc<Stop>,
    targets: Vec<Target>,
    /// The key of the row the arrow keys or a click went to, until another text is typed.
    chosen: Option<String>,
}

impl Drop for Reference {
    fn drop(&mut self) {
        self.stop.request();
    }
}

impl Reference {
    /// The rows the column `column` of the table `structure` describes can point at.
    pub fn of(structure: &TableStructure, column: &str) -> Option<Reference> {
        let (table, referenced) = Lookup::target(structure, column)?;
        Some(Reference {
            table: table.clone(),
            column: referenced.to_owned(),
            lookup: None,
            asked: None,
            search: Search::Done,
            stop: Arc::default(),
            targets: Vec::new(),
            chosen: None,
        })
    }

    /// Asks for the rows that fit `typed` as `job` of `tab`, in place of a search that still runs;
    /// `None` when that was asked last.
    fn ask(&mut self, tab: TabId, job: u64, typed: &str) -> Option<TabJob> {
        if self.asked.as_deref() == Some(typed) {
            return None;
        }
        self.stop.request();
        self.stop = Arc::default();
        self.asked = Some(typed.to_owned());
        self.search = Search::Running(job);
        self.chosen = None;
        Some(TabJob::Lookup(LookupJob {
            tab,
            job,
            table: self.table.clone(),
            column: self.column.clone(),
            lookup: self.lookup.clone(),
            typed: typed.to_owned(),
            limit: LISTED,
            stop: self.stop.clone(),
        }))
    }

    /// Takes what the search `job` found, unless another took its place, and returns what there is to
    /// say aloud. A row that was gone to stays listed, also when the search does not find it.
    fn answer(&mut self, job: u64, found: Result<Found, String>) -> Option<String> {
        if self.search != Search::Running(job) {
            return None;
        }
        let kept = self.chosen_at().map(|at| self.targets.swap_remove(at));
        self.targets.clear();
        match found {
            Ok(found) => {
                self.lookup = Some(found.lookup);
                self.targets.extend(found.rows.into_iter().filter_map(target));
                self.search = Search::Done;
            }
            Err(why) => self.search = Search::Failed(why),
        }
        if let Some(kept) = kept
            && !self.targets.iter().any(|target| target.key == kept.key)
        {
            self.targets.insert(0, kept);
        }
        self.said().map(str::to_owned)
    }

    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    /// Whether the rows are those of a text before, while the search for this one runs.
    pub fn is_searching(&self) -> bool {
        matches!(self.search, Search::Running(_))
    }

    /// How many characters the longest line of the list has.
    pub fn longest(&self) -> usize {
        let chars = |text: &str| text.chars().count();
        let row = |target: &Target| chars(&target.key) + target.label.as_deref().map_or(0, |label| chars(label) + 2);
        self.targets
            .iter()
            .map(row)
            .chain(self.said().map(chars))
            .max()
            .unwrap_or_default()
    }

    /// What the list says besides its rows: why there are none, or why the search failed.
    pub fn said(&self) -> Option<&str> {
        match &self.search {
            Search::Failed(why) => Some(why),
            _ if !self.targets.is_empty() => None,
            Search::Running(_) => Some("Searching…"),
            Search::Done => Some(NO_ROW),
        }
    }

    fn chosen_at(&self) -> Option<usize> {
        let chosen = self.chosen.as_ref()?;
        self.targets.iter().position(|target| target.key == *chosen)
    }

    /// The place of the row Return takes: the one that was gone to, or else, for a text that cannot be a
    /// key itself, the first one whose key or text is that text or starts with it. One that only
    /// contains it is another row, so it is listed but has to be gone to.
    pub fn marked(&self, typed: Option<&str>, form: Form) -> Option<usize> {
        if self.chosen.is_some() {
            return self.chosen_at();
        }
        let typed = typed.filter(|&typed| self.search == Search::Done && self.asked.as_deref() == Some(typed))?;
        let name = typed.trim().to_lowercase();
        if name.is_empty() || form.check(typed).is_ok() {
            return None;
        }
        let find = |fits: &dyn Fn(&str) -> bool| {
            self.targets.iter().position(|target| {
                let label = target.label.as_deref().map(str::to_lowercase);
                fits(&target.key.to_lowercase()) || label.is_some_and(|label| fits(&label))
            })
        };
        find(&|text| text == name).or_else(|| find(&|text| text.starts_with(&name)))
    }

    /// The key an editor closes with, unless that is its text. One that is only left is `settling` and
    /// takes no row that was not gone to.
    pub fn key(&self, typed: Option<&str>, form: Form, settling: bool) -> Option<&str> {
        if settling || self.chosen.is_some() {
            return self.chosen.as_deref();
        }
        Some(self.targets.get(self.marked(typed, form)?)?.key.as_str())
    }

    /// Goes to the row with this key, which was listed when it was clicked.
    pub fn choose(&mut self, key: &str) {
        self.chosen = Some(key.to_owned());
    }

    /// Goes to the next row, or the one before.
    pub fn step(&mut self, down: bool, typed: Option<&str>, form: Form) {
        let last = self.targets.len().saturating_sub(1);
        let next = match (self.marked(typed, form), down) {
            (Some(at), true) => (at + 1).min(last),
            (Some(at), false) => at.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        if let Some(target) = self.targets.get(next) {
            self.chosen = Some(target.key.clone());
        }
    }
}

/// The row as it is listed, unless its key is `NULL`, which nothing points at.
fn target(row: Row) -> Option<Target> {
    let mut values = row.into_iter();
    Some(Target {
        key: values.next()??.into(),
        label: values.next().flatten().map(|text| label(&text)),
    })
}

/// The first line of `text`, as far as the list has room for it.
fn label(text: &str) -> String {
    let line = text.trim_start().lines().next().unwrap_or_default();
    match line.char_indices().nth(LABEL_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

impl TableTab {
    /// Searches the rows the key in the editor can point at, when its text is another than before.
    pub fn look_up(&mut self, tab: TabId) -> Vec<TabJob> {
        let Some(field) = &mut self.edits.field else {
            return Vec::new();
        };
        let typed = field.typed().unwrap_or_default().to_owned();
        let Some(reference) = &mut field.reference else {
            return Vec::new();
        };
        let job = u64::from(self.seq.next().0);
        reference.ask(tab, job, &typed).into_iter().collect()
    }

    /// Takes what the search `job` found for the editor that asked for it.
    pub fn looked_up(&mut self, job: u64, found: Result<Found, String>) {
        let reference = self.edits.field.as_mut().and_then(|field| field.reference.as_mut());
        if let Some(news) = reference.and_then(|reference| reference.answer(job, found)) {
            self.tell(news);
        }
    }
}
