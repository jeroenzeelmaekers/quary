//! What closing a tab, a window or the app would lose, and the one question asked before any of
//! them does.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog};

use crate::state::AppState;
use crate::ui::Theme;

use super::{Closing, Tab, TabId, Workspace, WorkspaceId};

const WIDTH: f32 = 340.0;

/// What a workspace's window is asking the user to confirm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// Closing this tab.
    Tab(TabId),
    /// Closing the window with every tab it holds.
    Window,
    /// Quitting, which closes every window: only one window asks.
    Quit,
}

/// Something closing a tab would take from the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// The editor holds SQL that was not saved.
    Unsaved,
    /// A query is in flight.
    Running,
}

impl Risk {
    /// What the list of tabs says of it.
    fn label(self) -> &'static str {
        match self {
            Risk::Unsaved => "Unsaved SQL",
            Risk::Running => "Query running",
        }
    }

    /// What the question about a single tab says of it.
    fn sentence(self) -> &'static str {
        match self {
            Risk::Unsaved => "Its SQL has changes that will be lost.",
            Risk::Running => "Its query is still running. Closing the tab stops it.",
        }
    }
}

fn joined(risks: &[Risk], text: fn(Risk) -> &'static str, between: &str) -> String {
    risks.iter().map(|risk| text(*risk)).collect::<Vec<_>>().join(between)
}

impl Workspace {
    /// The tabs closing the window would take something from, in order, with what.
    pub fn at_risk(&self) -> impl Iterator<Item = (&Tab, Vec<Risk>)> {
        self.tabs
            .iter()
            .map(|tab| (tab, tab.risks()))
            .filter(|(_, risks)| !risks.is_empty())
    }

    pub fn is_at_risk(&self) -> bool {
        self.at_risk().next().is_some()
    }

    /// Asks `question`, in place of any other the window was asking.
    pub(super) fn ask(&mut self, question: Question) {
        self.history.keep_entries();
        self.confirm = Some(question);
    }

    /// Asks before the window closes when a tab would lose something; without one the window can
    /// close. While a question waits for an answer, asking another changes nothing.
    pub fn request_close_window(&mut self) -> Closing {
        if self.confirm.is_some() {
            return Closing::Asked;
        }
        if !self.is_at_risk() {
            return Closing::Window;
        }
        self.ask(Question::Window);
        Closing::Asked
    }

    /// Asks in this window whether to quit, in place of any question it was asking.
    pub fn ask_to_quit(&mut self) {
        self.ask(Question::Quit);
    }

    /// The user confirmed what the window asked.
    pub fn confirm_close(&mut self) -> Closing {
        match self.confirm.take() {
            Some(Question::Tab(id)) => self.close_tab(id),
            Some(Question::Window) => Closing::Window,
            Some(Question::Quit) => Closing::Quit,
            None if self.tabs.is_empty() => Closing::Window,
            None => Closing::Closed,
        }
    }

    /// The user kept what the window asked about, which is returned.
    pub fn cancel_close(&mut self) -> Option<Question> {
        self.confirm.take()
    }
}

/// Does to the window or the app what `closing` a tab, or confirming a question, came to. Runs
/// in the window that asked.
pub fn follow(closing: Closing, tx: &mut Tx) {
    match closing {
        Closing::Closed | Closing::Asked => {}
        Closing::Window => tx.close_window(),
        Closing::Quit => tx.quit(),
    }
}

fn cancel(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) {
    if s.workspace_mut(id).and_then(Workspace::cancel_close) == Some(Question::Quit) {
        tx.cancel_quit();
    }
}

/// The tabs a question lists, each with what it would lose: `(name, what)`.
fn listed(s: &AppState, w: &Workspace, question: Question) -> Vec<(String, String)> {
    let entry = |name: String, risks: Vec<Risk>| (name, joined(&risks, Risk::label, " · "));
    match question {
        Question::Tab(_) => Vec::new(),
        Question::Window => w
            .at_risk()
            .map(|(tab, risks)| entry(tab.title.clone(), risks))
            .collect(),
        Question::Quit => s
            .workspaces
            .iter()
            .flat_map(|w| {
                w.at_risk()
                    .map(move |(tab, risks)| entry(format!("{} · {}", w.source.name, tab.title), risks))
            })
            .collect(),
    }
}

fn list(tabs: Vec<(String, String)>, t: &Theme) -> El {
    let rows = tabs.into_iter().enumerate().map(|(at, (name, what))| {
        col()
            .key(format!("confirm/tab-{at}"))
            .role("listitem")
            .w_full()
            .gap(t.space.xxs)
            .child(text(name).font(t.ty.body).color(t.kit.c.text_base).wrap())
            .child(text(what).font(t.ty.caption).color(t.kit.c.text_muted).wrap())
    });
    col()
        .key("confirm/tabs")
        .role("list")
        .w_full()
        .gap(t.space.md)
        .children(rows)
}

/// The question the window of `w` is asking, if any, into `layer`.
pub fn view(s: &AppState, w: &Workspace, t: &Theme, layer: &mut Vec<El>) {
    let Some(question) = w.confirm else { return };
    let k = &t.kit;
    let id = w.id;
    let tabs = listed(s, w, question);
    let (key, title, why, action) = match question {
        Question::Tab(tab) => {
            let tab = w.tab(tab);
            let risks = tab.map(Tab::risks).unwrap_or_default();
            (
                "close-tab",
                tab.map_or_else(String::new, |tab| format!("Close “{}”?", tab.title)),
                joined(&risks, Risk::sentence, " "),
                "Close Tab",
            )
        }
        Question::Window => (
            "close-window",
            format!("Close “{}”?", w.source.name),
            "Closing the window loses this work:".to_owned(),
            "Close Window",
        ),
        Question::Quit => (
            "quit",
            "Quit Quary?".to_owned(),
            "Quitting loses this work:".to_owned(),
            "Quit",
        ),
    };
    let nothing = match question {
        Question::Tab(_) => why.is_empty(),
        Question::Window | Question::Quit => tabs.is_empty(),
    };
    let why = if nothing {
        "Nothing would be lost any more.".to_owned()
    } else {
        why
    };
    let keep = Button::new("Cancel")
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut AppState, tx: &mut Tx| cancel(s, id, tx))
        .build(k)
        .key("confirm/cancel");
    let close = Button::new(action)
        .variant(ButtonVariant::Danger)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(w) = s.workspace_mut(id) {
                follow(w.confirm_close(), tx);
            }
        })
        .build(k)
        .key("confirm/close");
    let mut dialog = Dialog::new(key, title)
        .open(true)
        .width(WIDTH)
        .fit()
        .description(why)
        .on_close_tx(move |s: &mut AppState, tx: &mut Tx| cancel(s, id, tx))
        .footer(row().w_full().gap(t.space.md).justify_end().child(keep).child(close));
    if !tabs.is_empty() {
        dialog = dialog.body_padded(true).body_scrollable(true).child(list(tabs, t));
    }
    dialog.build(k, layer);
}

#[cfg(test)]
mod tests {
    use rune::TextEdit;

    use super::*;
    use crate::source::Source;

    fn edited(s: &mut AppState, titles: &[&str]) -> WorkspaceId {
        let id = s.open(Source::demo());
        let w = s.workspace_mut(id).expect("it was just opened");
        while w.tabs.len() < 3 {
            w.open_query_tab();
        }
        for tab in &mut w.tabs {
            if titles.contains(&tab.title.as_str())
                && let Some(q) = tab.as_query_mut()
            {
                q.sql = TextEdit::new("SELECT 1");
            }
        }
        id
    }

    #[test]
    fn a_window_without_anything_to_lose_closes_without_asking() {
        let mut s = AppState::new(None);
        let id = edited(&mut s, &[]);
        let w = s.workspace_mut(id).expect("it is open");
        assert_eq!(w.request_close_window(), Closing::Window);
        assert_eq!(w.confirm, None);
    }

    #[test]
    fn a_window_asks_once_about_every_tab_that_would_lose_something() {
        let mut s = AppState::new(None);
        let id = edited(&mut s, &["Query", "Query 3"]);
        let w = s.workspace_mut(id).expect("it is open");
        assert_eq!(w.request_close_window(), Closing::Asked);
        assert_eq!(w.request_close_window(), Closing::Asked);
        let w = s.workspace(id).expect("it is open");
        assert_eq!(
            listed(&s, w, Question::Window),
            [
                ("Query".to_owned(), "Unsaved SQL".to_owned()),
                ("Query 3".to_owned(), "Unsaved SQL".to_owned())
            ]
        );
        let w = s.workspace_mut(id).expect("it is open");
        assert_eq!(w.cancel_close(), Some(Question::Window));
        assert_eq!((w.confirm, w.tabs.len()), (None, 3));
        w.request_close_window();
        assert_eq!(w.confirm_close(), Closing::Window);
    }

    #[test]
    fn quitting_lists_the_tabs_of_every_window_with_their_connection() {
        let mut s = AppState::new(None);
        let a = edited(&mut s, &["Query 2"]);
        edited(&mut s, &["Query"]);
        let name = Source::demo().name;
        let w = s.workspace(a).expect("it is open");
        let names: Vec<String> = listed(&s, w, Question::Quit)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, [format!("{name} · Query 2"), format!("{name} · Query")]);
        let w = s.workspace_mut(a).expect("it is open");
        w.ask_to_quit();
        assert_eq!(w.confirm_close(), Closing::Quit);
        assert_eq!(w.tabs.len(), 3);
    }

    #[test]
    fn a_tab_that_is_edited_and_running_says_both() {
        let both = [Risk::Unsaved, Risk::Running];
        assert_eq!(joined(&both, Risk::label, " · "), "Unsaved SQL · Query running");
        assert_eq!(
            joined(&both, Risk::sentence, " "),
            "Its SQL has changes that will be lost. Its query is still running. Closing the tab stops it."
        );
    }
}
