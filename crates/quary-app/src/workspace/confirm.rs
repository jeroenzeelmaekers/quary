//! What closing a tab, a window or the app would lose, and the one question asked before any of
//! them does. A transaction left open and edited rows can be committed from it: then nothing closes until the
//! server has confirmed every commit. What a tab would lose can change while the question is on
//! screen, so an answer counts only for what the user read: after a change it is asked again.

use std::fmt::Display;

use quary_core::changes::{ApplyError, Counts};
use quary_core::error::DbError;
use rune::machine::Effects;
use rune::{El, LiveRegion, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog};

use crate::query_tab::commit_line;
use crate::state::AppState;
use crate::table_tab::TableTab;
use crate::table_tab::commit::changes_label;
use crate::ui::Theme;
use crate::windows;

use super::asking::{Asked, Asking, At};
use super::commits::{Commit, Effect, Event, Loss};
use super::{Closing, Commits, Tab, TabAt, TabId, TabKind, Workspace, WorkspaceId};

const WIDTH: f32 = 340.0;
/// The width of a question with room for Commit beside its other two buttons.
const WIDTH_WITH_COMMIT: f32 = 400.0;
/// The width of one that rolls back and discards, since its button names both.
const WIDTH_WITH_BOTH: f32 = 460.0;

const CHANGED: &str = "What this would lose has changed";
const REFUSED: &str = "Nothing was closed";
const REFUSED_WHY: &str = "The server did not confirm every commit";

/// What a workspace's window is asking the user to confirm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// Closing this tab.
    Tab(TabId),
    /// Closing the window with every tab it holds.
    Window,
    /// Quitting, which closes every window: only one window asks.
    Quit,
    /// Dropping this tab's connection, since the server does not answer its stop or its commit.
    Disconnect(TabId),
}

/// Something closing a tab or a window would take from the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// The editor holds SQL that was not saved.
    Unsaved,
    /// Rows of a table have edits that were not committed, and can be first: so many of each kind, or
    /// none when all there is is an open editor.
    Edited(Counts),
    /// A query is in flight.
    Running,
    /// A transaction is open, and can be committed first.
    Open,
    /// A transaction is open under a query in flight, so it cannot be committed.
    Held,
    /// A transaction is open, and the run in flight commits it: whether it is saved is known only
    /// once the server answers.
    Saving,
    /// A transaction failed, so the server only lets it be rolled back.
    Failed,
    /// The server has not answered a commit.
    Committing,
    /// The window runs a SQL file.
    FileRunning,
    /// Nobody knows whether the last commit of a table's edits was saved, and no answer will come.
    Unconfirmed,
    /// The rows say that such a commit was saved, though the server did not.
    ProbablySaved,
}

impl Risk {
    /// What the list of tabs says of it.
    fn label(self) -> String {
        let label = match self {
            Risk::Unsaved => "Unsaved SQL",
            Risk::Edited(counts) if counts.total() > 0 => return format!("{}, not committed", changes_label(counts)),
            Risk::Edited(_) => "A cell being edited, not committed",
            Risk::Running => "Query running",
            Risk::Open => "Transaction open",
            Risk::Held => "Its open transaction is rolled back",
            Risk::Saving => "Its script commits the transaction, unknown whether that is saved",
            Risk::Failed => "Transaction failed, can only be rolled back",
            Risk::Committing => "Commit not confirmed",
            Risk::FileRunning => "SQL file running",
            Risk::Unconfirmed => "Edited rows, not confirmed",
            Risk::ProbablySaved => "Edited rows, probably saved",
        };
        label.to_owned()
    }

    /// What the question about a single tab says of it.
    fn sentence(self) -> String {
        let sentence = match self {
            Risk::Unsaved => "Its SQL has changes that will be lost.",
            Risk::Edited(counts) if counts.total() > 0 => {
                return format!(
                    "{}, not committed: commit them, or discard them.",
                    changes_label(counts)
                );
            }
            Risk::Edited(_) => "The edit open in one of its cells was not committed: commit it, or discard it.",
            Risk::Running => "Its query is still running. Closing the tab stops it.",
            Risk::Open => "Its transaction is open: commit it, or roll it back.",
            Risk::Held => "The transaction it runs in is rolled back.",
            Risk::Saving => {
                "Its script commits the transaction, and the server has not answered. Closing the tab now leaves unknown whether it was saved."
            }
            Risk::Failed => "Its transaction failed and can only be rolled back.",
            Risk::Committing => {
                "The server has not confirmed its commit. Closing the tab now leaves unknown whether it was saved."
            }
            Risk::FileRunning => "The SQL file is still running. Closing the window stops it.",
            Risk::Unconfirmed => {
                "Nobody knows whether its last commit was saved. Cancel to look at the rows before its edits are dropped."
            }
            Risk::ProbablySaved => {
                "Its last commit was most likely saved. Cancel to look at the rows before its edits are dropped."
            }
        };
        sentence.to_owned()
    }

    /// Whether it can be committed before closing.
    fn can_commit(self) -> bool {
        matches!(self, Risk::Open | Risk::Edited(_))
    }

    /// Whether closing rolls back a transaction.
    pub(super) fn rolls_back(self) -> bool {
        matches!(self, Risk::Open | Risk::Held | Risk::Failed)
    }

    /// Whether closing drops edited rows.
    fn drops_edits(self) -> bool {
        matches!(self, Risk::Edited(_) | Risk::Unconfirmed | Risk::ProbablySaved)
    }
}

fn joined(risks: &[Risk], text: fn(Risk) -> String, between: &str) -> String {
    risks.iter().map(|risk| text(*risk)).collect::<Vec<_>>().join(between)
}

/// What the list of tabs says of `tab`, with `between` between its risks.
fn line(tab: &Asked, between: &str) -> String {
    let risks = joined(&tab.risks, Risk::label, between);
    match &tab.also {
        Some(also) => format!("{risks}. {also}"),
        None => risks,
    }
}

impl Workspace {
    /// The tabs closing the window would take something from, in order, with what.
    pub fn at_risk(&self) -> impl Iterator<Item = (&Tab, Vec<Risk>)> {
        self.tabs
            .iter()
            .map(|tab| (tab, tab.risks()))
            .filter(|(_, risks)| !risks.is_empty())
    }

    /// What runs for the window rather than for one of its tabs, by name.
    fn window_work(&self) -> impl Iterator<Item = (String, Risk)> {
        let file = self.sql_file.running().map(|name| (name, Risk::FileRunning));
        file.into_iter()
    }

    /// Whether closing the last tab, which takes the window with it, would end such work.
    pub fn has_window_work(&self) -> bool {
        self.window_work().next().is_some()
    }

    /// Whether closing the window would take anything from the user.
    pub fn is_at_risk(&self) -> bool {
        self.at_risk().next().is_some() || self.has_window_work()
    }

    /// Asks before the window closes when a tab would lose something or the window has work of its
    /// own; without either the window can close. While a question waits for an answer, asking another
    /// changes nothing.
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

    /// What the window is asking the user, if anything.
    pub fn question(&self) -> Option<Question> {
        self.confirm.as_ref().map(|asking| asking.question)
    }

    /// Asks `question`, which is not about other windows, in place of any the window was asking.
    pub fn ask(&mut self, question: Question) {
        self.history.keep_entries();
        self.confirm = Some(Asking::new(question, self.asked(question)));
    }

    /// The user confirmed what the window asked.
    pub fn confirm_close(&mut self) -> Closing {
        match self.confirm.take().map(|asking| asking.question) {
            Some(Question::Tab(id)) => self.close_tab(id),
            Some(Question::Window) => Closing::Window,
            Some(Question::Quit) => Closing::Quit,
            Some(Question::Disconnect(id)) => {
                self.disconnect(id);
                Closing::Closed
            }
            None if self.tabs.is_empty() => Closing::Window,
            None => Closing::Closed,
        }
    }

    /// The user kept what the window asked about, which is returned. Commits in flight go on in
    /// their tabs.
    pub fn cancel_close(&mut self) -> Option<Question> {
        self.confirm.take().map(|asking| asking.question)
    }

    /// What `question` is about in this window that would be lost: its tabs' work, then its own.
    fn asked(&self, question: Question) -> Vec<Asked> {
        let named = |name: &str| match question {
            Question::Quit => format!("{} · {name}", self.source.name),
            _ => name.to_owned(),
        };
        let own = matches!(question, Question::Window | Question::Quit)
            .then(|| self.window_work())
            .into_iter()
            .flatten()
            .map(|(name, risk)| Asked {
                at: At::Window(self.id),
                name: named(&name),
                risks: vec![risk],
                also: None,
            });
        self.at_risk()
            .filter(|(tab, _)| match question {
                Question::Tab(id) | Question::Disconnect(id) => tab.id == id,
                Question::Window | Question::Quit => true,
            })
            .map(|(tab, risks)| Asked {
                at: At::Tab(TabAt {
                    workspace: self.id,
                    tab: tab.id,
                }),
                name: named(&tab.title),
                risks,
                also: tab
                    .as_table()
                    .filter(|table| table.can_commit())
                    .and_then(TableTab::deletes_also),
            })
            .chain(own)
            .collect()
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

/// Asks in the window of the workspace `id` whether to quit, in place of any question it was
/// asking. Quitting again while the commits before it are in flight goes on waiting for them.
pub fn ask_to_quit(s: &mut AppState, id: WorkspaceId) {
    let Some(w) = s.workspace(id) else { return };
    let is_waiting = w
        .confirm
        .as_ref()
        .is_some_and(|asking| asking.question == Question::Quit && asking.commits.is_waiting());
    if is_waiting {
        return;
    }
    let shown = asked(s, w, Question::Quit);
    if let Some(w) = s.workspace_mut(id) {
        w.history.keep_entries();
        w.confirm = Some(Asking::new(Question::Quit, shown));
    }
}

/// Everything `question` is about that would be lost, in every window when it is about quitting.
fn asked(s: &AppState, w: &Workspace, question: Question) -> Vec<Asked> {
    match question {
        Question::Quit => s.workspaces.iter().flat_map(|w| w.asked(question)).collect(),
        _ => w.asked(question),
    }
}

/// `what` with a line for each tab, as it is said aloud.
fn said<N: Display>(what: &str, tabs: impl IntoIterator<Item = (N, String)>) -> String {
    tabs.into_iter().fold(format!("{what}."), |text, (name, line)| {
        format!("{text} {name}: {line}.")
    })
}

/// Shows in the question of the workspace `id` what its tabs would lose by now, and returns whether
/// that is more than it has shown, which is said aloud. One that waits for commits is left alone.
fn ask_again(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) -> bool {
    let present = s.workspace(id).and_then(|w| {
        let asking = w.confirm.as_ref().filter(|asking| asking.commits == Commits::None)?;
        Some(asked(s, w, asking.question))
    });
    let asking = s.workspace_mut(id).and_then(|w| w.confirm.as_mut());
    let (Some(present), Some(asking)) = (present, asking) else {
        return false;
    };
    let new = asking.show_anew(present, tx.unix_ms());
    if new.is_empty() {
        return false;
    }
    let lines = new
        .iter()
        .map(|tab| (tab.name.as_str(), line(tab, ", ").trim_end_matches('.').to_owned()));
    tx.announce(said(CHANGED, lines), LiveRegion::Assertive);
    true
}

fn is_settling(s: &AppState, id: WorkspaceId, tx: &Tx) -> bool {
    let asking = s.workspace(id).and_then(|w| w.confirm.as_ref());
    asking.is_some_and(|asking| asking.is_settling(tx.unix_ms()))
}

/// Whether a press on a button of the question answers what the user read.
fn answers_what_was_shown(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) -> bool {
    !ask_again(s, id, tx) && !is_settling(s, id, tx)
}

/// Keeping everything is harmless at any time, but a press meant for Stop Waiting must not put
/// away the refusal that took its place before it was read.
fn press_keep(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) {
    let is_refused = s
        .workspace(id)
        .and_then(|w| w.confirm.as_ref())
        .is_some_and(|asking| matches!(asking.commits, Commits::Refused { .. }));
    if is_refused && is_settling(s, id, tx) {
        return;
    }
    if s.workspace_mut(id).and_then(Workspace::cancel_close) == Some(Question::Quit) {
        tx.cancel_quit();
    }
}

fn press_close(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) {
    if !answers_what_was_shown(s, id, tx) {
        return;
    }
    if let Some(w) = s.workspace_mut(id) {
        follow(w.confirm_close(), tx);
    }
}

fn press_commit(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) {
    if answers_what_was_shown(s, id, tx) {
        commit(s, id, tx);
    }
}

/// Commits every transaction and every edited row the window's question can offer to, and closes once all of them went
/// through.
fn commit(s: &mut AppState, id: WorkspaceId, tx: &mut Tx) {
    let Some(asking) = s.workspace(id).and_then(|w| w.confirm.as_ref()) else {
        return;
    };
    let mut tabs = Vec::new();
    let mut accepted = Vec::new();
    for Asked {
        at, name, mut risks, ..
    } in asking.shown.clone()
    {
        if let At::Tab(tab) = at
            && risks.iter().any(|risk| risk.can_commit())
        {
            risks.retain(|risk| !risk.can_commit());
            tabs.push((tab, name));
        }
        accepted.push((at, risks));
    }
    let committing: Vec<TabAt> = tabs.iter().map(|(at, _)| *at).collect();
    step(s, id, Event::Start { tabs, accepted }, tx);
    for at in committing {
        if let Some(w) = s.workspace_mut(at.workspace) {
            let _ = w.request_commit(at.tab);
        }
    }
    settle(s, tx);
}

/// Hands an event to the commits of the question of the workspace `id`, and says aloud when one was
/// refused: the dialog that takes the place of the wait has nothing that takes the focus.
fn step(s: &mut AppState, id: WorkspaceId, event: Event, tx: &mut Tx) -> Effects<Effect> {
    let Some(asking) = s.workspace_mut(id).and_then(|w| w.confirm.as_mut()) else {
        return Effects::none();
    };
    let was_waiting = asking.commits.is_waiting();
    let effects = asking.step(event, tx.unix_ms());
    if was_waiting && let Commits::Refused { tabs } = &asking.commits {
        let failed = answers(tabs.iter().filter(|commit| matches!(commit.answer, Some(Err(_)))));
        let text = said(&format!("{REFUSED}. {REFUSED_WHY}"), failed);
        tx.announce(text, LiveRegion::Assertive);
    }
    effects
}

/// Takes what changed in the tabs into the questions on screen: hands the ones that wait for commits
/// the answers there are by now, closes what they asked about once all of them went through, and
/// asks again where a tab would lose something else.
pub fn settle(s: &mut AppState, tx: &mut Tx) {
    let asking: Vec<WorkspaceId> = s
        .workspaces
        .iter()
        .filter(|w| w.confirm.is_some())
        .map(|w| w.id)
        .collect();
    for id in asking {
        let commits = s.workspace(id).and_then(|w| w.confirm.as_ref()).map(|a| &a.commits);
        for at in commits.map(Commits::unanswered).unwrap_or_default() {
            let Some(event) = answer(s, at) else { continue };
            for Effect::Close { accepted } in step(s, id, event, tx) {
                close(s, id, &accepted, tx);
            }
        }
        ask_again(s, id, tx);
    }
}

/// How the commit of a transaction ended, as the question says it.
pub(super) fn told(result: &Result<(), ApplyError>) -> Result<(), String> {
    match result {
        Ok(()) => Ok(()),
        Err(_) => Err(commit_line(result)),
    }
}

/// What became of the commit of the tab `at`, `None` while the server has not said.
fn answer(s: &AppState, at: TabAt) -> Option<Event> {
    let Some(tab) = s.tab(at) else {
        return Some(Event::Closed { at });
    };
    let answer = match &tab.kind {
        TabKind::Query(query) if query.is_committing() => return None,
        TabKind::Query(query) => query.commit_outcome().map(told).unwrap_or_else(|| {
            let error = DbError::new("the transaction is no longer open");
            told(&Err(ApplyError::NotCommitted(Box::new(error))))
        }),
        TabKind::Table(table) if table.is_committing() => return None,
        TabKind::Table(table) => table
            .commit_answer()
            .cloned()
            .unwrap_or_else(|| Err("Not committed: its edits are no longer there".to_owned())),
    };
    Some(Event::Answered { at, answer })
}

/// Closes what the window of the workspace `id` asked about, unless a tab would by now lose more
/// than the user `accepted`: then it asks again.
fn close(s: &mut AppState, id: WorkspaceId, accepted: &[Loss], tx: &mut Tx) {
    let Some(w) = s.workspace(id) else { return };
    let Some(question) = w.question() else { return };
    let is_accepted = |at: At, risk: &Risk| accepted.iter().any(|(a, risks)| *a == at && risks.contains(risk));
    if asked(s, w, question)
        .iter()
        .any(|tab| tab.risks.iter().any(|risk| !is_accepted(tab.at, risk)))
    {
        return;
    }
    match s.workspace_mut(id).map(Workspace::confirm_close) {
        Some(Closing::Window) => windows::close_showing(s, id, tx),
        Some(closing) => follow(closing, tx),
        None => {}
    }
}

/// One line of a dialog's list: its name, and what is said of it.
type Line = (String, String);

/// What a question lists, each with what it would lose; one about a single tab lists none.
fn listed(asking: &Asking) -> Vec<Line> {
    if matches!(asking.question, Question::Tab(_) | Question::Disconnect(_)) {
        return Vec::new();
    }
    asking
        .shown
        .iter()
        .map(|tab| (tab.name.clone(), line(tab, " · ")))
        .collect()
}

fn list(tabs: Vec<Line>, t: &Theme) -> El {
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

/// What the dialog says and offers.
struct Content {
    key: &'static str,
    title: String,
    why: String,
    tabs: Vec<Line>,
    /// The button that leaves everything as it is.
    keep: &'static str,
    /// The button that goes on and loses what is listed.
    close: Option<&'static str>,
    /// Whether the open transactions can be committed first.
    commit: bool,
}

/// `why` closing loses what is listed, and what committing first would save of it: `open`
/// transactions, `edited` rows, or both.
fn why_closing(why: &str, open: bool, edited: bool) -> String {
    let saved = match (open, edited) {
        (false, false) => return format!("{why} loses this work:"),
        (true, false) => "the open transactions",
        (false, true) => "the edited rows",
        (true, true) => "the open transactions and the edited rows",
    };
    format!("{why} loses this work. Commit saves {saved} first, and nothing else:")
}

fn question_content(w: &Workspace, asking: &Asking) -> Content {
    let question = asking.question;
    let about = &asking.shown;
    let has = |test: fn(Risk) -> bool| about.iter().any(|tab| tab.risks.iter().any(|risk| test(*risk)));
    let open = has(|risk| risk == Risk::Open);
    let edited = has(|risk| matches!(risk, Risk::Edited(_)));
    let rolls_back = has(Risk::rolls_back);
    let drops = has(Risk::drops_edits);
    let closing = |plain: &'static str| match (rolls_back, drops) {
        (true, true) => "Roll Back, Discard and Close",
        (true, false) => "Roll Back and Close",
        (false, true) => "Discard and Close",
        (false, false) => plain,
    };
    let quitting = match (rolls_back, drops) {
        (true, true) => "Roll Back, Discard and Quit",
        (true, false) => "Roll Back and Quit",
        (false, true) => "Discard and Quit",
        (false, false) => "Quit",
    };
    let tabs = listed(asking);
    let title = |id| w.tab(id).map(|tab| tab.title.as_str()).unwrap_or_default();
    let (key, title, why, close) = match question {
        Question::Tab(id) => {
            let risks = about.first().map(|tab| tab.risks.as_slice()).unwrap_or_default();
            let also = about.first().and_then(|tab| tab.also.as_deref());
            let lost = joined(risks, Risk::sentence, " ");
            (
                "close-tab",
                format!("Close “{}”?", title(id)),
                also.map_or_else(|| lost.clone(), |also| format!("{lost} {also}")),
                closing("Close Tab"),
            )
        }
        Question::Window => (
            "close-window",
            format!("Close “{}”?", w.source.name),
            why_closing("Closing the window", open, edited),
            closing("Close Window"),
        ),
        Question::Quit => (
            "quit",
            "Quit Quary?".to_owned(),
            why_closing("Quitting", open, edited),
            quitting,
        ),
        Question::Disconnect(id) => {
            let is_unknown = has(|risk| matches!(risk, Risk::Committing | Risk::Saving));
            let why = if is_unknown {
                "The server has not answered, and a commit may be under way. Disconnecting leaves unknown whether the transaction was saved."
            } else {
                "The server has not stopped its query yet. Disconnecting asks it to end the connection, which rolls back the open transaction."
            };
            (
                "disconnect",
                format!("Disconnect “{}”?", title(id)),
                why.to_owned(),
                "Disconnect",
            )
        }
    };
    let nothing = about.is_empty() && !matches!(question, Question::Disconnect(_));
    Content {
        key,
        title,
        why: if nothing {
            "Nothing would be lost any more.".to_owned()
        } else {
            why
        },
        tabs,
        keep: match question {
            Question::Disconnect(_) => "Keep Waiting",
            _ => "Cancel",
        },
        close: Some(close),
        commit: (open || edited) && !matches!(question, Question::Disconnect(_)),
    }
}

fn answers<'a>(commits: impl IntoIterator<Item = &'a Commit>) -> Vec<Line> {
    commits
        .into_iter()
        .map(|commit| {
            let line = match &commit.answer {
                None => "Committing…".to_owned(),
                Some(Ok(())) => "Committed".to_owned(),
                Some(Err(why)) => why.clone(),
            };
            (commit.name.clone(), line)
        })
        .collect()
}

fn content(w: &Workspace, asking: &Asking) -> Content {
    match &asking.commits {
        Commits::None => question_content(w, asking),
        Commits::Waiting { tabs, .. } => Content {
            key: "commits",
            title: "Committing…".to_owned(),
            why: "Nothing closes until the server has confirmed every commit.".to_owned(),
            tabs: answers(tabs),
            keep: "Stop Waiting",
            close: None,
            commit: false,
        },
        Commits::Refused { tabs } => Content {
            key: "not-committed",
            title: REFUSED.to_owned(),
            why: format!("{REFUSED_WHY}:"),
            tabs: answers(tabs),
            keep: "OK",
            close: None,
            commit: false,
        },
    }
}

/// The question the window of `w` is asking, if any, into `layer`. Return, Escape and a press
/// outside all keep everything as it is. The buttons stand still while the question changes: Commit
/// has a place of its own at the far end, and the one that closes only grows away from Cancel.
pub fn view(w: &Workspace, t: &Theme, layer: &mut Vec<El>) {
    let Some(asking) = &w.confirm else { return };
    let k = &t.kit;
    let id = w.id;
    let content = content(w, asking);
    let risks = || asking.shown.iter().flat_map(|tab| &tab.risks);
    let does_both = risks().any(|risk| risk.rolls_back()) && risks().any(|risk| risk.drops_edits());
    let keep = Button::new(content.keep)
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut AppState, tx: &mut Tx| press_keep(s, id, tx))
        .build(k)
        .key("confirm/cancel")
        .default_button();
    let close = content.close.map(|action| {
        Button::new(action)
            .variant(ButtonVariant::Danger)
            .on_press(move |s: &mut AppState, tx: &mut Tx| press_close(s, id, tx))
            .build(k)
            .key("confirm/close")
    });
    let commit = content.commit.then(|| {
        Button::new("Commit")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState, tx: &mut Tx| press_commit(s, id, tx))
            .build(k)
            .key("confirm/commit")
    });
    let buttons = row().w_full().gap(t.space.md).child(keep).children(close);
    let has_commit_place = asking.has_commit_place();
    let width = match has_commit_place {
        true if does_both => WIDTH_WITH_BOTH,
        true => WIDTH_WITH_COMMIT,
        false => WIDTH,
    };
    let mut dialog = Dialog::new(content.key, content.title)
        .open(true)
        .width(width)
        .fit()
        .description(content.why)
        .on_close_tx(move |s: &mut AppState, tx: &mut Tx| press_keep(s, id, tx))
        .footer(if has_commit_place {
            buttons.child(row().grow(1.0)).children(commit)
        } else {
            buttons.justify_end()
        });
    if !content.tabs.is_empty() {
        dialog = dialog
            .body_padded(true)
            .body_scrollable(true)
            .child(list(content.tabs, t));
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
        assert_eq!(w.question(), None);
    }

    #[test]
    fn a_window_asks_once_about_every_tab_that_would_lose_something() {
        let mut s = AppState::new(None);
        let id = edited(&mut s, &["Query", "Query 3"]);
        let w = s.workspace_mut(id).expect("it is open");
        assert_eq!(w.request_close_window(), Closing::Asked);
        assert_eq!(w.request_close_window(), Closing::Asked);
        let w = s.workspace(id).expect("it is open");
        let asking = w.confirm.as_ref().expect("the window asks");
        assert_eq!(
            listed(asking),
            [
                ("Query".to_owned(), "Unsaved SQL".to_owned()),
                ("Query 3".to_owned(), "Unsaved SQL".to_owned())
            ]
        );
        let w = s.workspace_mut(id).expect("it is open");
        assert_eq!(w.cancel_close(), Some(Question::Window));
        assert_eq!((w.question(), w.tabs.len()), (None, 3));
        w.request_close_window();
        assert_eq!(w.confirm_close(), Closing::Window);
    }

    #[test]
    fn quitting_lists_the_tabs_of_every_window_with_their_connection() {
        let mut s = AppState::new(None);
        let a = edited(&mut s, &["Query 2"]);
        edited(&mut s, &["Query"]);
        let name = Source::demo().name;
        ask_to_quit(&mut s, a);
        let w = s.workspace_mut(a).expect("it is open");
        let asking = w.confirm.as_ref().expect("the window asks");
        let names: Vec<String> = listed(asking).into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, [format!("{name} · Query 2"), format!("{name} · Query")]);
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

    #[test]
    fn the_button_that_closes_names_all_it_takes() {
        let mut s = AppState::new(None);
        let id = edited(&mut s, &[]);
        let label = |question, risks: &[Risk]| {
            let w = s.workspace(id).expect("it is open");
            let at = TabAt {
                workspace: id,
                tab: w.tabs[0].id,
            };
            let shown = vec![Asked {
                at: At::Tab(at),
                name: "orders".to_owned(),
                risks: risks.to_vec(),
                also: None,
            }];
            question_content(w, &Asking::new(question, shown)).close
        };
        let edited = Risk::Edited(Counts::default());
        let both = [Risk::Open, edited];
        for (question, risks, close) in [
            (Question::Window, &[edited][..], "Discard and Close"),
            (Question::Window, &[Risk::Unconfirmed], "Discard and Close"),
            (Question::Window, &[Risk::Open], "Roll Back and Close"),
            (Question::Window, &both, "Roll Back, Discard and Close"),
            (Question::Window, &[Risk::Unsaved], "Close Window"),
            (Question::Quit, &[edited], "Discard and Quit"),
            (Question::Quit, &both, "Roll Back, Discard and Quit"),
            (Question::Quit, &[Risk::Running], "Quit"),
        ] {
            assert_eq!(label(question, risks), Some(close), "{question:?} {risks:?}");
        }
    }
}
