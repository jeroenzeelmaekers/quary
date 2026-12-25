//! What a query tab can be asked to do: run the statement under the caret, the whole script or
//! the selection, stop the run in flight, choose whether a script goes on after a failure, jump
//! to where the server says it failed, pin the result set on screen, lay the SQL out again, and
//! suggest what to type.

use quary_core::format::Rewrite;
use quary_core::split::RunScope;

use crate::commands::Command;
use crate::state::AppState;

use super::{QueryTab, suggest, view};

pub const RUN: &str = "query.run";
pub const RUN_ALL: &str = "query.run_all";
pub const RUN_SELECTION: &str = "query.run_selection";
pub const STOP: &str = "query.stop";
pub const CONTINUE_ON_ERROR: &str = "query.continue_on_error";
pub const JUMP_TO_ERROR: &str = "query.jump_to_error";
pub const PIN_RESULT: &str = "query.pin_result";
pub const FORMAT: &str = "query.format";
pub const UPPERCASE_KEYWORDS: &str = "query.uppercase_keywords";
pub const MINIFY: &str = "query.minify";
pub const SUGGEST: &str = "query.suggest";

pub const COMMANDS: &[Command] = &[
    Command {
        id: RUN,
        title: "Run",
        category: "Query",
        default_keys: "mod+enter, mod+r",
        enabled: |s| active(s).is_some_and(QueryTab::can_start),
        run: |s, _| run(s, RunScope::Current),
    },
    Command {
        id: RUN_ALL,
        title: "Run All",
        category: "Query",
        default_keys: "mod+shift+enter",
        enabled: |s| active(s).is_some_and(QueryTab::can_start),
        run: |s, _| run(s, RunScope::All),
    },
    Command {
        id: RUN_SELECTION,
        title: "Run Selection",
        category: "Query",
        default_keys: "",
        enabled: |s| active(s).is_some_and(|q| q.can_start() && q.has_selection()),
        run: |s, _| run(s, RunScope::Selection),
    },
    Command {
        id: STOP,
        title: "Stop",
        category: "Query",
        default_keys: "mod+period",
        enabled: |s| active(s).is_some_and(QueryTab::is_running) && missing(s, STOP).is_none(),
        run: |s, _| {
            if let Some(w) = s.current_mut() {
                w.cancel_active();
            }
        },
    },
    Command {
        id: CONTINUE_ON_ERROR,
        title: "Continue on Error",
        category: "Query",
        default_keys: "",
        enabled: |s| active(s).is_some(),
        run: |s, _| {
            if let Some(q) = active_mut(s) {
                q.toggle_continue_on_error();
            }
        },
    },
    Command {
        id: JUMP_TO_ERROR,
        title: "Jump to Error",
        category: "Query",
        default_keys: "mod+shift+e",
        enabled: |s| active(s).is_some_and(|q| q.error_mark().is_some()),
        run: |s, tx| {
            if active_mut(s).is_some_and(QueryTab::jump_to_error) {
                view::reveal_error(tx);
            }
        },
    },
    Command {
        id: PIN_RESULT,
        title: "Pin Result",
        category: "Query",
        default_keys: "",
        enabled: |s| active(s).is_some_and(|q| q.output.shown_set().is_some()),
        run: |s, _| {
            if let Some(q) = active_mut(s) {
                q.toggle_pin();
            }
        },
    },
    Command {
        id: FORMAT,
        title: "Format",
        category: "Query",
        default_keys: "ctrl+alt+f",
        enabled: has_sql,
        run: |s, _| {
            let case = s.prefs.get().keyword_case;
            rewrite(s, Rewrite::Format(case));
        },
    },
    Command {
        id: UPPERCASE_KEYWORDS,
        title: "Uppercase Keywords",
        category: "Query",
        default_keys: "",
        enabled: has_sql,
        run: |s, _| rewrite(s, Rewrite::UppercaseKeywords),
    },
    Command {
        id: MINIFY,
        title: "Minify to One Line",
        category: "Query",
        default_keys: "",
        enabled: has_sql,
        run: |s, _| rewrite(s, Rewrite::Minify),
    },
    Command {
        id: SUGGEST,
        title: "Show Suggestions",
        category: "Query",
        default_keys: "ctrl+space, alt+escape",
        enabled: |s| active(s).is_some(),
        run: |s, tx| {
            if let Some(w) = s.current_mut() {
                suggest::ask(w);
                suggest::say(w, tx);
            }
        },
    },
];

/// Why what `id` asks cannot be done: the database has no way to, or a transaction is in its way.
/// Once a run was stopped, or a commit sent, Stop disconnects, which works for every database.
pub fn missing(s: &AppState, id: &str) -> Option<String> {
    match id {
        STOP if active(s).is_some_and(|q| q.is_stopping() || q.is_committing()) => None,
        STOP => s.current()?.cannot_stop(),
        RUN | RUN_ALL | RUN_SELECTION => active(s)?.why_not_run().map(str::to_owned),
        _ => None,
    }
}

fn active(s: &AppState) -> Option<&QueryTab> {
    s.current()?.active_query()
}

fn active_mut(s: &mut AppState) -> Option<&mut QueryTab> {
    s.current_mut()?.active_query_mut()
}

fn has_sql(s: &AppState) -> bool {
    active(s).is_some_and(|q| !q.sql.text.is_empty())
}

fn rewrite(s: &mut AppState, how: Rewrite) {
    let Some(w) = s.current_mut() else { return };
    let flavor = w.source.driver.dialect().flavor();
    if let Some(q) = w.active_query_mut() {
        q.rewrite(flavor, how);
    }
}

fn run(s: &mut AppState, scope: RunScope) {
    if let Some(w) = s.current_mut() {
        w.run_active(scope);
    }
}

/// Whether the command `id` is one of the query tab's, which its editor takes before the keys
/// it would type.
pub fn is_query_command(id: &str) -> bool {
    COMMANDS.iter().any(|c| c.id == id)
}
