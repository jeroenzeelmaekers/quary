//! What the tabs of the focused workspace can be asked to do: open, close, reopen and choose one.

use rune::Tx;

use crate::commands::Command;
use crate::state::AppState;

use super::{Closing, Workspace};

pub const NEW: &str = "tab.new";
pub const CLOSE: &str = "tab.close";
pub const REOPEN: &str = "tab.reopen";
pub const INFO: &str = "connection.info";
pub const NEXT: &str = "tab.next";
pub const PREVIOUS: &str = "tab.previous";
/// Showing the first to the ninth tab, the ninth standing for the last.
pub const SHOW: [&str; 9] = [
    "tab.show1",
    "tab.show2",
    "tab.show3",
    "tab.show4",
    "tab.show5",
    "tab.show6",
    "tab.show7",
    "tab.show8",
    "tab.show9",
];

const fn show<const N: usize>(id: &'static str, title: &'static str, keys: &'static str) -> Command {
    Command {
        id,
        title,
        category: "Window",
        default_keys: keys,
        enabled: |s| {
            s.current()
                .is_some_and(|w| w.confirm.is_none() && w.tabs.len() >= if N >= 9 { 1 } else { N })
        },
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.select_number(N);
            }
        },
    }
}

pub const COMMANDS: &[Command] = &[
    Command {
        id: NEW,
        title: "New Tab",
        category: "File",
        default_keys: "mod+t",
        enabled: |s| s.current().is_some_and(|w| w.confirm.is_none()),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.open_query_tab();
            }
        },
    },
    Command {
        id: REOPEN,
        title: "Reopen Closed Tab",
        category: "File",
        default_keys: "mod+shift+t",
        enabled: |s| s.current().is_some_and(|w| w.confirm.is_none() && w.can_reopen()),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.reopen_closed();
            }
        },
    },
    Command {
        id: CLOSE,
        title: "Close Tab",
        category: "File",
        default_keys: "mod+w",
        enabled: |s| match s.current() {
            Some(w) => w.confirm.is_none(),
            None => s.windows.welcome().is_some(),
        },
        run: close,
    },
    Command {
        id: INFO,
        title: "Connection Info",
        category: "Connection",
        default_keys: "",
        enabled: |s| s.current().is_some_and(|w| w.confirm.is_none()),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.info_open = !w.info_open;
            }
        },
    },
    Command {
        id: NEXT,
        title: "Show Next Tab",
        category: "Window",
        default_keys: "ctrl+tab, mod+shift+]",
        enabled: switchable,
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.select_by(1);
            }
        },
    },
    Command {
        id: PREVIOUS,
        title: "Show Previous Tab",
        category: "Window",
        default_keys: "ctrl+shift+tab, mod+shift+[",
        enabled: switchable,
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.select_by(-1);
            }
        },
    },
    show::<1>(SHOW[0], "Show Tab 1", "mod+1"),
    show::<2>(SHOW[1], "Show Tab 2", "mod+2"),
    show::<3>(SHOW[2], "Show Tab 3", "mod+3"),
    show::<4>(SHOW[3], "Show Tab 4", "mod+4"),
    show::<5>(SHOW[4], "Show Tab 5", "mod+5"),
    show::<6>(SHOW[5], "Show Tab 6", "mod+6"),
    show::<7>(SHOW[6], "Show Tab 7", "mod+7"),
    show::<8>(SHOW[7], "Show Tab 8", "mod+8"),
    show::<9>(SHOW[8], "Show Last Tab", "mod+9"),
];

fn switchable(s: &AppState) -> bool {
    s.current().is_some_and(|w| w.confirm.is_none() && w.tabs.len() > 1)
}

/// Closes the focused workspace's active tab, asking first when it would lose something, and
/// the window once no tab is left, as Safari's Close Tab does. A window that shows no workspace
/// closes.
fn close(s: &mut AppState, tx: &mut Tx) {
    if s.current_mut()
        .map(Workspace::close_active)
        .is_none_or(|c| c == Closing::Empty)
    {
        tx.close_window();
    }
}

#[cfg(test)]
mod tests {
    use rune::TextEdit;

    use super::*;
    use crate::commands::{invoke, is_enabled};
    use crate::source::Source;
    use crate::windows;

    fn demo() -> AppState {
        let mut s = AppState::new(None);
        windows::open_workspace(&mut s, Source::demo());
        s
    }

    fn titles(s: &AppState) -> Vec<String> {
        s.current()
            .map(|w| w.tabs.iter().map(|t| t.title.clone()).collect())
            .unwrap_or_default()
    }

    fn active(s: &AppState) -> Option<String> {
        s.current().and_then(|w| w.active()).map(|t| t.title.clone())
    }

    fn run(s: &mut AppState, id: &str) -> bool {
        invoke(s, id, &mut Tx::default())
    }

    #[test]
    fn tab_commands_open_switch_and_close_tabs_of_the_focused_workspace() {
        let mut s = demo();
        assert!(!is_enabled(&s, NEXT) && !is_enabled(&s, SHOW[1]) && is_enabled(&s, SHOW[8]));
        assert!(run(&mut s, NEW) && run(&mut s, NEW));
        assert_eq!(titles(&s), ["Query", "Query 2", "Query 3"]);
        assert!(run(&mut s, NEXT));
        assert_eq!(active(&s).as_deref(), Some("Query"));
        assert!(run(&mut s, PREVIOUS));
        assert_eq!(active(&s).as_deref(), Some("Query 3"));
        assert!(run(&mut s, SHOW[1]));
        assert_eq!(active(&s).as_deref(), Some("Query 2"));
        assert!(!run(&mut s, SHOW[3]));
        assert!(run(&mut s, SHOW[8]));
        assert_eq!(active(&s).as_deref(), Some("Query 3"));
        assert!(!is_enabled(&s, REOPEN));
        assert!(run(&mut s, CLOSE));
        assert_eq!(titles(&s), ["Query", "Query 2"]);
        assert!(run(&mut s, REOPEN));
        assert_eq!(titles(&s), ["Query", "Query 2", "Query 3"]);
        assert_eq!(active(&s).as_deref(), Some("Query 3"));
    }

    #[test]
    fn closing_an_edited_tab_waits_and_blocks_other_tab_commands_meanwhile() {
        let mut s = demo();
        if let Some(q) = s.current_mut().and_then(Workspace::active_query_mut) {
            q.sql = TextEdit::new("SELECT 1");
        }
        assert!(run(&mut s, CLOSE));
        assert_eq!(titles(&s), ["Query"]);
        assert!(s.current().is_some_and(|w| w.confirming().is_some()));
        for id in [NEW, CLOSE, REOPEN, SHOW[0]] {
            assert!(!is_enabled(&s, id), "{id} runs while a close is asked");
        }
        if let Some(w) = s.current_mut() {
            assert_eq!(w.confirm_close(), Closing::Empty);
        }
        assert!(titles(&s).is_empty());
        assert!(is_enabled(&s, NEW) && is_enabled(&s, CLOSE));
    }

    #[test]
    fn connection_info_opens_and_closes_in_the_focused_workspace() {
        let mut s = demo();
        assert!(run(&mut s, INFO));
        assert!(s.current().is_some_and(|w| w.info_open));
        assert!(run(&mut s, INFO));
        assert!(s.current().is_some_and(|w| !w.info_open));
        s.workspaces.clear();
        assert!(!is_enabled(&s, INFO));
    }

    #[test]
    fn closing_is_enabled_in_the_welcome_window_and_nowhere_without_one() {
        let mut s = AppState::new(None);
        assert!(!is_enabled(&s, CLOSE));
        s.windows.opened(windows::MAIN, windows::Role::Welcome);
        assert!(is_enabled(&s, CLOSE));
        assert!(!is_enabled(&s, NEW));
    }
}
