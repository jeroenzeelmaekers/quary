//! The app's windows: a welcome window, one window per open workspace and the settings window,
//! which of them has focus, and the workspace a key, a button or a menu item acts on.

mod host;

use std::cell::Cell;

use rune::{CloseResponse, El, QuitResponse, Tx, el};

use crate::commands::Command;
use crate::source::Source;
use crate::state::AppState;
use crate::workspace::{Closing, Question, Workspace, WorkspaceId, ask_to_quit};
use crate::{connection_form, grid, incoming, welcome};

#[cfg(test)]
pub(crate) use host::INCOMING_MIN_SIZE;
pub use host::{Host, MIN_SIZE, SIZE, chrome};
#[cfg(test)]
pub use host::{SETTINGS_MIN_SIZE, SETTINGS_SIZE};

/// Rune's key for the window the app starts with.
pub const MAIN: &str = "main";
/// The key of a welcome window opened while the main window shows a workspace.
const WELCOME: &str = "welcome";
/// The key of the settings window, of which there is at most one.
pub const SETTINGS: &str = "settings";

pub const SHOW_WELCOME: &str = "window.welcome";
pub const CYCLE: &str = "window.cycle";

pub const COMMANDS: &[Command] = &[
    Command {
        id: SHOW_WELCOME,
        title: "Welcome Window",
        category: "File",
        default_keys: "mod+n",
        enabled: |_| true,
        run: show_welcome,
    },
    Command {
        id: CYCLE,
        title: "Cycle Through Windows",
        category: "Window",
        default_keys: "mod+`",
        enabled: |s| s.windows.open.len() > 1,
        run: cycle,
    },
];

/// What a window shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Welcome,
    Workspace(WorkspaceId),
    Settings,
    /// The questions about links and files from outside.
    Incoming,
}

/// The windows on screen, in the order they opened, and the order they last had focus in.
#[derive(Default)]
pub struct Windows {
    open: Vec<(String, Role)>,
    /// The windows that had focus, the one in front last.
    recent: Vec<String>,
    /// The place in `open` of the window being drawn.
    drawn: Cell<Option<usize>>,
}

/// While it lives, [`Windows::current`] is the window being drawn. It borrows the windows, so none
/// opens or closes meanwhile.
#[must_use = "the window counts as drawn only while this lives"]
pub struct Drawing<'a>(&'a Windows);

impl Drop for Drawing<'_> {
    fn drop(&mut self) {
        self.0.drawn.set(None);
    }
}

impl Windows {
    pub fn role(&self, key: &str) -> Option<Role> {
        self.open.iter().find(|(k, _)| k == key).map(|(_, role)| *role)
    }

    pub fn is_open(&self, key: &str) -> bool {
        self.role(key).is_some()
    }

    /// Puts the window `key` on screen showing `role`, in place of what it showed before.
    pub fn opened(&mut self, key: &str, role: Role) {
        match self.open.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = role,
            None => self.open.push((key.to_owned(), role)),
        }
    }

    /// Takes the window `key` off screen, and says what it showed. When it was in front, the
    /// window that had focus before it is, as macOS brings that one forward.
    pub fn closed(&mut self, key: &str) -> Option<Role> {
        let at = self.open.iter().position(|(k, _)| k == key)?;
        self.recent.retain(|k| k != key);
        Some(self.open.remove(at).1)
    }

    /// Notes that the window `key` has focus; a key no open window has changes nothing.
    pub fn focus(&mut self, key: &str) {
        if self.is_open(key) {
            self.recent.retain(|k| k != key);
            self.recent.push(key.to_owned());
        }
    }

    /// The window in front.
    pub fn focused(&self) -> Option<&str> {
        self.recent.last().map(String::as_str)
    }

    /// Draws the window `key`: until the result is dropped, whether a command is enabled is asked
    /// of what that window shows and not of the window in front.
    pub fn draw(&self, key: &str) -> Drawing<'_> {
        self.drawn.set(self.open.iter().position(|(k, _)| k == key));
        Drawing(self)
    }

    fn drawn(&self) -> Option<&str> {
        self.open.get(self.drawn.get()?).map(|(k, _)| k.as_str())
    }

    /// The workspace commands act on: the focused window's, none when the focused window shows
    /// none, and before any window took focus the first window's that shows one.
    pub fn current_workspace(&self) -> Option<WorkspaceId> {
        match self.role(self.current()?)? {
            Role::Workspace(id) => Some(id),
            Role::Welcome | Role::Settings | Role::Incoming => None,
        }
    }

    /// The workspace whose window had focus last, whatever had it since; before any had, the
    /// first one open.
    pub fn front_workspace(&self) -> Option<WorkspaceId> {
        let shown = |key: &str| match self.role(key) {
            Some(Role::Workspace(id)) => Some(id),
            Some(Role::Welcome | Role::Settings | Role::Incoming) | None => None,
        };
        let recent = self.recent.iter().rev().find_map(|key| shown(key));
        recent.or_else(|| self.open.iter().find_map(|(key, _)| shown(key)))
    }

    /// The key of the window commands act on: the one being drawn, else the focused one, else the
    /// first that shows a workspace, else the first.
    pub fn current(&self) -> Option<&str> {
        let workspace = || {
            self.open
                .iter()
                .find(|(_, role)| matches!(role, Role::Workspace(_)))
                .or(self.open.first())
                .map(|(k, _)| k.as_str())
        };
        self.drawn().or_else(|| self.focused()).or_else(workspace)
    }

    /// The key of the window that shows the workspace `id`.
    fn showing(&self, id: WorkspaceId) -> Option<&str> {
        self.first(Role::Workspace(id))
    }

    pub fn welcome(&self) -> Option<&str> {
        self.first(Role::Welcome)
    }

    pub fn incoming(&self) -> Option<&str> {
        self.first(Role::Incoming)
    }

    fn first(&self, role: Role) -> Option<&str> {
        self.open
            .iter()
            .find(|(_, shown)| *shown == role)
            .map(|(k, _)| k.as_str())
    }

    /// Whether the welcome window is the one commands act on: it is being drawn, it has focus, or,
    /// before any window took focus, it is the only window open.
    pub fn welcome_active(&self) -> bool {
        match self.drawn().or_else(|| self.focused()) {
            Some(key) => self.role(key) == Some(Role::Welcome),
            None => self.welcome().is_some() && !self.has_workspace(),
        }
    }

    /// Whether a window is open that has no tabs, so that closing a tab there closes the window.
    pub fn has_tabless(&self) -> bool {
        self.open.iter().any(|(_, role)| !matches!(role, Role::Workspace(_)))
    }

    pub fn has_workspace(&self) -> bool {
        self.open.iter().any(|(_, role)| matches!(role, Role::Workspace(_)))
    }

    /// The window after the focused one, wrapping round; `None` with fewer than two.
    pub fn next(&self) -> Option<&str> {
        if self.open.len() < 2 {
            return None;
        }
        let at = self
            .focused()
            .and_then(|key| self.open.iter().position(|(k, _)| k == key))
            .map_or(0, |at| at + 1);
        self.open.get(at % self.open.len()).map(|(k, _)| k.as_str())
    }
}

pub fn workspace_key(id: WorkspaceId) -> String {
    format!("workspace-{}", id.0)
}

/// Titles the window it is drawn in, once for each title: a view adds it to its overlays, since
/// only a handler of that window can name it.
pub fn titled(title: String) -> El {
    el().key(format!("window-title/{title}"))
        .absolute(0.0, 0.0)
        .size(0.0, 0.0)
        .a11y_hidden()
        .on_mount(move |_: &mut AppState, tx: &mut Tx| {
            tx.live_only();
            tx.set_title(title.clone());
        })
}

/// The key of the window a hook or a handler runs in.
fn key_of(tx: &Tx) -> &str {
    tx.window_key().unwrap_or(MAIN)
}

/// Opens a window on a new workspace for `source`, gives it focus and starts connecting.
pub fn open_workspace(s: &mut AppState, source: Source) -> WorkspaceId {
    let title = source.name.clone();
    let id = s.open(source);
    let key = workspace_key(id);
    s.windows.opened(&key, Role::Workspace(id));
    s.windows.focus(&key);
    if let Some(host) = &s.host {
        host.open_workspace(&key, &title);
    }
    if let Some(w) = s.workspace_mut(id) {
        w.connect();
    }
    id
}

/// Brings the welcome window forward, opening one when none is on screen: the main window when
/// it is closed, else a window of its own.
pub fn show_welcome(s: &mut AppState, tx: &mut Tx) {
    welcome::load(s);
    if let Some(key) = s.windows.welcome().map(str::to_owned) {
        bring(s, &key, tx);
        return;
    }
    let key = if s.windows.is_open(MAIN) { WELCOME } else { MAIN };
    s.windows.opened(key, Role::Welcome);
    s.windows.focus(key);
    if let Some(host) = &s.host {
        host.open_welcome(key);
    }
}

/// Brings the settings window forward, opening it when it is not on screen.
pub fn show_settings(s: &mut AppState, tx: &mut Tx) {
    if s.windows.is_open(SETTINGS) {
        bring(s, SETTINGS, tx);
        return;
    }
    s.windows.opened(SETTINGS, Role::Settings);
    s.windows.focus(SETTINGS);
    if let Some(host) = &s.host {
        host.open_settings(SETTINGS);
    }
}

/// Shows the questions about what was opened from outside, in the window they have already, else in
/// a new one named after the question `number`: a window that closed never gets its key back.
pub fn show_incoming(s: &mut AppState, number: u64) {
    if let Some(key) = s.windows.incoming().map(str::to_owned) {
        come_forward(s, &key);
        return;
    }
    let key = format!("incoming-{number}");
    s.windows.opened(&key, Role::Incoming);
    s.windows.focus(&key);
    if let Some(host) = &s.host {
        host.open_incoming(&key);
    }
}

/// Closes the window of the questions, once all are answered.
pub fn close_incoming(s: &mut AppState) {
    let Some(key) = s.windows.incoming().map(str::to_owned) else {
        return;
    };
    s.windows.closed(&key);
    if let Some(host) = &s.host {
        host.close(&key);
    }
}

/// Brings the window of the workspace `id` forward from a handler of another window or none.
pub fn show_workspace(s: &mut AppState, id: WorkspaceId) {
    if let Some(key) = s.windows.showing(id).map(str::to_owned) {
        come_forward(s, &key);
    }
}

fn come_forward(s: &mut AppState, key: &str) {
    s.windows.focus(key);
    if let Some(host) = &s.host {
        host.bring(key);
    }
}

/// Brings the window in front forward for a second launch, or the welcome window when none is
/// open.
pub fn show_any(s: &mut AppState, tx: &mut Tx) {
    match s.windows.current().map(str::to_owned) {
        Some(key) => bring(s, &key, tx),
        None => show_welcome(s, tx),
    }
}

fn bring(s: &mut AppState, key: &str, tx: &mut Tx) {
    s.windows.focus(key);
    tx.focus_window(key);
}

fn cycle(s: &mut AppState, tx: &mut Tx) {
    if let Some(next) = s.windows.next().map(str::to_owned) {
        bring(s, &next, tx);
    }
}

/// Closes the window that shows the workspace `id`, whichever window `tx` belongs to.
pub fn close_showing(s: &AppState, id: WorkspaceId, tx: &mut Tx) {
    if let Some(key) = s.windows.showing(id) {
        close(s, Some(key), tx);
    }
}

/// Closes the window commands act on. The menu bar runs a command in whichever window takes its
/// turn first, so closing the window of `tx` could close another one, unasked.
pub fn close_current(s: &AppState, tx: &mut Tx) {
    close(s, s.windows.current(), tx);
}

fn close(s: &AppState, key: Option<&str>, tx: &mut Tx) {
    match key {
        Some(key) if key != key_of(tx) => {
            if let Some(host) = &s.host {
                host.close(key);
            }
        }
        _ => tx.close_window(),
    }
}

/// The user asked to close a window with its close button or the Window menu: a workspace's
/// window stays open, comes forward and asks first when a tab would lose something. The button
/// also works on a window behind another, which stays in front when nothing is asked.
pub fn on_close_request(s: &mut AppState, tx: &mut Tx) -> CloseResponse {
    let key = key_of(tx).to_owned();
    let Some(Role::Workspace(id)) = s.windows.role(&key) else {
        return CloseResponse::Close;
    };
    let Some(w) = s.workspace_mut(id) else {
        return CloseResponse::Close;
    };
    if w.request_close_window() != Closing::Asked {
        return CloseResponse::Close;
    }
    put_menu_away(w, tx);
    bring(s, &key, tx);
    CloseResponse::Defer
}

/// The user, or macOS logging out, asked to quit: the app keeps running while one window asks
/// about every tab of every window that would lose something. An edited connection form asks first.
pub fn on_quit_request(s: &mut AppState, tx: &mut Tx) -> QuitResponse {
    if connection_form::ask_to_quit(s) {
        show_welcome(s, tx);
        s.welcome.search.focused = false;
        return QuitResponse::Defer;
    }
    match ask_about_tabs(s, tx) {
        true => QuitResponse::Defer,
        false => QuitResponse::Quit,
    }
}

/// Quits, unless a tab of any window would lose something: then one window asks about that.
pub fn quit(s: &mut AppState, tx: &mut Tx) {
    if !ask_about_tabs(s, tx) {
        tx.quit();
    }
}

/// Has one window ask whether to quit when a tab of any would lose something, else `false`.
fn ask_about_tabs(s: &mut AppState, tx: &mut Tx) -> bool {
    let Some(id) = asks_to_quit(s) else { return false };
    ask_to_quit(s, id);
    if let Some(w) = s.workspace_mut(id) {
        put_menu_away(w, tx);
    }
    if let Some(key) = s.windows.showing(id).map(str::to_owned) {
        bring(s, &key, tx);
    }
    true
}

/// The workspace whose window asks whether to quit: the one already asking, else the focused
/// one, else the first, of those with something to lose. `None` when nothing would be lost.
fn asks_to_quit(s: &AppState) -> Option<WorkspaceId> {
    let first = s.workspaces.iter().find(|w| w.is_at_risk())?;
    let asking = s.workspaces.iter().find(|w| w.question() == Some(Question::Quit));
    let focused = s.current().filter(|w| w.is_at_risk());
    Some(asking.or(focused).unwrap_or(first).id)
}

/// Closes the sidebar's or the grid's context menu, which would draw over the question.
fn put_menu_away(w: &mut Workspace, tx: &mut Tx) {
    if w.sidebar.menu.is_some() {
        w.sidebar.close_menu(tx);
    }
    grid::put_menu_away(w, tx);
}

/// The window `key` closed: its workspace closes too, stopping its runs and letting its
/// sessions go without waiting, and the welcome window shows once no workspace is left. The
/// welcome window takes back a question about its form, and the settings window stores a number being typed.
pub fn closed(s: &mut AppState, key: &str, tx: &mut Tx) {
    match s.windows.closed(key) {
        Some(Role::Workspace(id)) => {
            s.close_workspace(id);
            if !s.windows.has_workspace() && s.windows.welcome().is_none() && !rune::quitting() {
                show_welcome(s, tx);
            }
        }
        Some(Role::Incoming) => incoming::dismissed(s),
        Some(Role::Settings) => s.settings.closed(&s.prefs),
        Some(Role::Welcome) => connection_form::keep_editing(s, tx),
        None => {}
    }
}

pub fn on_close(s: &mut AppState, tx: &mut Tx) {
    let key = key_of(tx).to_owned();
    if let Some(host) = &s.host {
        host.closed(&key);
    }
    closed(s, &key, tx);
    if !rune::quitting()
        && let Some(host) = &s.host
    {
        host.sync_menu(s);
    }
}

pub fn on_focus(s: &mut AppState, focused: bool, tx: &mut Tx) {
    if focused {
        let key = key_of(tx).to_owned();
        s.windows.focus(&key);
    }
}

/// Notes the window a key or a press came from as focused, so its command acts there.
pub fn adopt(s: &mut AppState, tx: &Tx) {
    let key = key_of(tx).to_owned();
    s.windows.focus(&key);
}

/// The app opened again from the Dock with no window on screen: the welcome window shows.
pub fn on_reopen(s: &mut AppState, _visible: bool, tx: &mut Tx) -> bool {
    if !s.windows.open.is_empty() {
        return false;
    }
    show_welcome(s, tx);
    true
}

#[cfg(test)]
mod tests;
