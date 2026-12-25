//! Links and files opened from outside: by another app, a web page, `open`, the Finder or a second
//! launch. Whoever made a link chose every part of it, so none connects, saves or runs anything
//! before the user says so in a window of its own, one question after the other.

mod files;
pub mod scenes;
mod view;

use std::cell::Cell;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use quary_core::connection::{
    ConnectionConfig, ConnectionDraft, ConnectionId, DatabaseLink, Launch, Link, connection_details,
};
use rune::{LaunchArgs, Tx};

use crate::files::is_database;
use crate::source::{Source, from_folder, no_driver};
use crate::state::AppState;
use crate::welcome::{self, Saved};
use crate::windows;
use crate::workspace::WorkspaceId;

use files::SqlFile;
pub use view::view;

/// The most links that wait for an answer; a page that opens more is not listened to.
const WAITING: usize = 4;
/// The most files that wait for a connection to open with, and that one opening reads.
const FILES: usize = 20;
/// The most refusals one question lists.
const REFUSALS: usize = 6;
/// How long a question shows before it can be agreed to, so a click or a key meant for what was
/// there before does not.
const GUARD: Duration = Duration::from_millis(500);

/// What a question is about.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Link(Link),
    /// SQL files to open, with no workspace to open them in.
    Files(Vec<SqlFile>),
    /// Why something was not opened, and how many more reasons there were.
    Refused {
        why: Vec<String>,
        more: usize,
    },
}

struct Asked {
    /// Tells it from every other question, so an answer never reaches the one after it.
    number: u64,
    item: Item,
}

/// The questions that wait for an answer, the first of them shown.
pub struct Incoming {
    waiting: VecDeque<Asked>,
    /// How many links came while [`WAITING`] others waited, and files while [`FILES`] did.
    ignored: usize,
    /// Counts questions ever asked.
    asked: u64,
    guard: Duration,
    /// The question shown last with [what it asked](subject), and since when.
    shown: Cell<Option<(u64, u64, Instant)>>,
}

impl Default for Incoming {
    fn default() -> Incoming {
        Incoming {
            waiting: VecDeque::new(),
            ignored: 0,
            asked: 0,
            guard: GUARD,
            shown: Cell::new(None),
        }
    }
}

impl Incoming {
    fn front(&self) -> Option<&Asked> {
        self.waiting.front()
    }

    /// The question `number`, while it is the one shown.
    fn item(&self, number: u64) -> Option<&Item> {
        self.front()
            .filter(|asked| asked.number == number)
            .map(|asked| &asked.item)
    }

    fn links(&self) -> usize {
        let is_link = |asked: &&Asked| matches!(asked.item, Item::Link(_));
        self.waiting.iter().filter(is_link).count()
    }

    /// Adds a question, or takes the item into one that waits already. Tells whether there is
    /// something new to answer.
    fn add(&mut self, item: Item) -> bool {
        for asked in &mut self.waiting {
            match (&mut asked.item, &item) {
                (Item::Link(waiting), Item::Link(link)) if waiting == link => return false,
                (Item::Files(waiting), Item::Files(files)) => {
                    let before = waiting.len();
                    for file in files {
                        if waiting.contains(file) {
                            continue;
                        }
                        match waiting.len() < FILES {
                            true => waiting.push(file.clone()),
                            false => self.ignored += 1,
                        }
                    }
                    return waiting.len() > before;
                }
                (Item::Refused { why, more }, Item::Refused { why: new, .. }) => {
                    for line in new {
                        if why.contains(line) {
                            continue;
                        }
                        match why.len() < REFUSALS {
                            true => why.push(line.clone()),
                            false => *more += 1,
                        }
                    }
                    return false;
                }
                _ => {}
            }
        }
        if matches!(item, Item::Link(_)) && self.links() >= WAITING {
            self.ignored += 1;
            return false;
        }
        self.asked += 1;
        self.waiting.push_back(Asked {
            number: self.asked,
            item,
        });
        true
    }

    fn clear(&mut self) {
        self.waiting.clear();
        self.ignored = 0;
    }
}

/// What a link leads to, as far as the saved connections tell.
enum Found<'a> {
    /// The saved connections are still being read.
    Reading,
    /// Nothing that can be opened, and why.
    Nothing(String),
    Saved(&'a ConnectionConfig),
    Unknown(&'a DatabaseLink),
}

fn find<'a>(s: &'a AppState, link: &'a Link) -> Found<'a> {
    let store = match &s.welcome.saved {
        Saved::Loading => return Found::Reading,
        Saved::Loaded(store) => Some(store),
        Saved::Failed(_) => None,
    };
    match (link, store) {
        (Link::Saved(id), Some(store)) => match store.connection(id) {
            Some(config) => no_driver(config.driver).map_or(Found::Saved(config), Found::Nothing),
            None => Found::Nothing("No saved connection has the link's id.".to_owned()),
        },
        (Link::Saved(_), None) => Found::Nothing("The saved connections could not be read.".to_owned()),
        (Link::Database(link), store) => store
            .and_then(|store| link.saved_in(store))
            .map_or(Found::Unknown(link), Found::Saved),
    }
}

/// A mark of what agreeing to `item` would do now, to tell when that changes.
fn subject(s: &AppState, item: &Item) -> u64 {
    let mut mark = DefaultHasher::new();
    match item {
        Item::Link(link) => match find(s, link) {
            Found::Reading => "reading".hash(&mut mark),
            Found::Nothing(why) => why.hash(&mut mark),
            Found::Saved(config) => {
                (config.id.as_str(), &config.name).hash(&mut mark);
                let shown = (connection_details(config), &config.options, &config.tls);
                format!("{shown:?}").hash(&mut mark);
            }
            Found::Unknown(_) => "unknown".hash(&mut mark),
        },
        Item::Files(files) => {
            s.windows.front_workspace().map(|id| id.0).hash(&mut mark);
            files.iter().for_each(|file| file.name.hash(&mut mark));
        }
        Item::Refused { .. } => {}
    }
    mark.finish()
}

/// Notes that the question in front is on screen as it is now.
fn drawn(s: &AppState) {
    let Some(asked) = s.incoming.front() else { return };
    let (number, subject) = (asked.number, subject(s, &asked.item));
    let shown = s.incoming.shown.get();
    if shown.is_none_or(|(n, was, _)| (n, was) != (number, subject)) {
        s.incoming.shown.set(Some((number, subject, Instant::now())));
    }
}

/// Whether the question `number` was on screen, asking what it asks now, long enough to be read.
fn can_agree(s: &AppState, number: u64) -> bool {
    let Some(item) = s.incoming.item(number) else {
        return false;
    };
    let guard = s.incoming.guard;
    let read = |(shown, was, since): (u64, u64, Instant)| {
        (shown, was) == (number, subject(s, item)) && since.elapsed() >= guard
    };
    guard.is_zero() || s.incoming.shown.get().is_some_and(read)
}

/// The open workspace a link leads to, saved or temporary, going by where each is connected and not
/// by what was saved since.
fn open_already(s: &AppState, link: &Link) -> Option<WorkspaceId> {
    let store = s.welcome.store();
    let (saved, named) = match link {
        Link::Saved(id) => (store.and_then(|store| store.connection(id)), None),
        Link::Database(link) => (store.and_then(|store| link.saved_in(store)), Some(link.config())),
    };
    let named = named.map(ConnectionDraft::from_config);
    let saved = saved.map(|config| (&config.id, ConnectionDraft::from_config(config)));
    let leads_to = |source: &Source| {
        let is_saved =
            |(id, draft): &(&ConnectionId, ConnectionDraft)| source.saved_id() == Some(*id) && source.goes_where(draft);
        saved.as_ref().is_some_and(is_saved) || named.as_ref().is_some_and(|draft| source.goes_where(draft))
    };
    s.workspaces.iter().find(|w| leads_to(&w.source)).map(|w| w.id)
}

/// Asks about `item`. The window only comes forward for something new to answer, so a page that opens
/// the same links over and over does not keep taking the focus.
fn ask(s: &mut AppState, item: Item) {
    if s.incoming.add(item)
        && let Some(number) = s.incoming.front().map(|asked| asked.number)
    {
        windows::show_incoming(s, number);
    }
}

/// Says that something was not opened. `why` names no more of it than may be shown.
fn refuse(s: &mut AppState, why: String) {
    ask(
        s,
        Item::Refused {
            why: vec![why],
            more: 0,
        },
    );
}

fn refuse_link(s: &mut AppState, why: &str) {
    refuse(s, format!("A link was not opened: {}.", why.trim_end_matches('.')));
}

/// Asks about the link `url`. One that leads to an open workspace only brings its window forward.
pub fn open_link(s: &mut AppState, url: &str) {
    let link = match Link::read(url) {
        Ok(link) => link,
        Err(err) => return refuse_link(s, &err.to_string()),
    };
    if let Link::Database(database) = &link
        && let Err(err) = Source::from_url(database.url())
    {
        return refuse_link(s, &err);
    }
    match open_already(s, &link) {
        Some(id) => windows::show_workspace(s, id),
        None => ask(s, Item::Link(link)),
    }
}

pub fn on_open_url(s: &mut AppState, url: &str, _: &mut Tx) {
    open_link(s, url);
}

/// Opens a window on each database among `paths`, and the others as SQL.
pub fn on_open_files(s: &mut AppState, paths: &[PathBuf], tx: &mut Tx) {
    let (databases, others): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().cloned().partition(|path| is_database(path));
    crate::files::open(s, &databases, tx);
    files::open(s, &others);
}

/// A second launch handed its arguments over. Nobody can tell who started it, so its URL is a link
/// like any other. A path in it counts from the folder of that launch.
pub fn on_open_args(s: &mut AppState, launch: LaunchArgs, tx: &mut Tx) {
    let args: Option<Vec<String>> = launch
        .args()
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect();
    let Some(args) = args else {
        return refuse(s, "Quary was started with an argument that is not text.".to_owned());
    };
    match Launch::read(&args, None) {
        Ok(Launch::Url(url) | Launch::Environment(url)) => match launch.cwd() {
            Some(folder) => open_link(s, &from_folder(url.expose(), folder)),
            None => open_link(s, url.expose()),
        },
        Ok(Launch::Demo) => {
            windows::open_workspace(s, Source::demo());
        }
        Ok(Launch::Welcome) => windows::show_any(s, tx),
        Err(err) => {
            let why = err.to_string();
            let first = why.lines().next().unwrap_or_default();
            refuse(s, format!("Quary was started with arguments it cannot use: {first}."));
        }
    }
}

/// Takes the question `number` away, and the window with the last one. On its own that opens nothing.
fn answered(s: &mut AppState, number: u64) {
    if s.incoming.item(number).is_none() {
        return;
    }
    s.incoming.waiting.pop_front();
    if s.incoming.waiting.is_empty() {
        cancel_all(s);
    }
}

fn cancel_all(s: &mut AppState) {
    s.incoming.clear();
    windows::close_incoming(s);
}

/// The window of the questions closed, which answers all of them with no.
pub fn dismissed(s: &mut AppState) {
    s.incoming.clear();
}

/// Connects to what the link of the question `number` leads to.
fn connect(s: &mut AppState, number: u64) {
    if !can_agree(s, number) {
        return;
    }
    let Some(Item::Link(link)) = s.incoming.item(number).cloned() else {
        return;
    };
    if let Some(id) = open_already(s, &link) {
        answered(s, number);
        return windows::show_workspace(s, id);
    }
    let saved = match find(s, &link) {
        Found::Reading | Found::Nothing(_) => return,
        Found::Saved(config) => Some(config.id.clone()),
        Found::Unknown(_) => None,
    };
    answered(s, number);
    match (saved, &link) {
        (Some(id), _) => welcome::connect(s, &id),
        (None, Link::Saved(_)) => {}
        (None, Link::Database(database)) => match Source::from_url(database.url()) {
            Ok(source) => {
                windows::open_workspace(s, source);
            }
            Err(err) => refuse_link(s, &err),
        },
    }
}

/// The files of the question `number`, which is answered with them.
fn take_files(s: &mut AppState, number: u64) -> Option<Vec<SqlFile>> {
    if !can_agree(s, number) {
        return None;
    }
    let Some(Item::Files(files)) = s.incoming.item(number).cloned() else {
        return None;
    };
    answered(s, number);
    Some(files)
}

/// Opens the files of the question `number` with the saved connection `id`.
fn open_with(s: &mut AppState, number: u64, id: &ConnectionId) {
    if let Some(files) = take_files(s, number) {
        welcome::connect_then(s, id, move |s, workspace| files::show(s, workspace, files));
    }
}

/// Opens the files of the question `number` in the workspace `id`, open by now.
fn open_in(s: &mut AppState, number: u64, id: WorkspaceId) {
    if s.workspace(id).is_some()
        && let Some(files) = take_files(s, number)
    {
        files::show(s, id, files);
    }
}

#[cfg(test)]
mod tests;
