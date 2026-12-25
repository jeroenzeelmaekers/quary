//! A query tab's pane: the SQL editor, the result tabs with the result set or the messages they
//! show, and a status line.

use std::ops::Range;

use quary_core::driver::Transaction;
use quary_core::grid;
use rune::{Color, Cx, El, KeyEvent, LineFill, TextHighlight, Tx, col, row, text};
use rune_kit::{Badge, BadgeVariant, CodeEditor};

use crate::commands;
use crate::sidebar;
use crate::state::AppState;
use crate::ui::{Theme, next_action, rule};
use crate::workspace::{Conn, TabAt, Workspace};

use super::commands::{SUGGEST, is_query_command};
use super::definition::{self, DefinitionTab};
use super::{QueryTab, Shown, messages, results, suggest};

/// What stands in for results before a run returns any.
fn placeholder(s: &AppState, w: &Workspace, q: &QueryTab, t: &Theme) -> El {
    let (message, detail, next) = match &w.conn {
        Conn::Ready(_) if q.is_running() => ("Running…", None, None),
        Conn::Ready(_) if q.definition.is_some() => ("Nothing has run yet", None, None),
        Conn::Ready(_) if w.has_no_tables() => (
            "This database has no tables yet",
            Some("Create one with SQL above, then refresh."),
            Some(next_action(s, sidebar::REFRESH_ALL, "Refresh", t)),
        ),
        Conn::Ready(_) => ("Pick a table, or write a query and press ⌘↩", None, None),
        Conn::Reconnecting { .. } if q.is_running() => ("Waiting for the connection…", None, None),
        conn => (conn.label(), None, None),
    };
    let mut body = col()
        .items_center()
        .gap(t.space.sm)
        .max_w(t.size.message)
        .child(text(message).key("message").font(t.ty.title).color(t.kit.c.text_muted));
    if let Some(detail) = detail {
        body = body.child(
            text(detail)
                .key("detail")
                .font(t.ty.secondary)
                .color(t.faint_text)
                .wrap()
                .selectable(true),
        );
    }
    let body = body.children(next);
    col()
        .key("results-empty")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .padding(t.space.xxl)
        .child(body)
}

/// Says that the grid holds only the first rows of a result set the row cap cut short.
fn capped(q: &QueryTab, t: &Theme) -> El {
    let rows = grid::thousands(q.grid().map_or(0, |g| g.len()) as u64);
    let info = t.kit.c.info;
    row()
        .key("capped")
        .w_full()
        .px(t.space.lg)
        .py(t.space.xs)
        .fill(info.bg)
        .child(
            text(format!(
                "Showing the first {rows} rows: the row cap stopped reading the rest of the result."
            ))
            .font(t.ty.secondary)
            .color(info.fg)
            .truncate(),
        )
}

/// Whether the result set on screen came back whole and holds no rows.
fn has_no_rows(q: &QueryTab) -> bool {
    q.grid()
        .is_some_and(|grid| grid.is_empty() && matches!(grid.status, grid::Status::Done(_)))
}

/// Says that an empty grid is the answer.
fn no_rows(t: &Theme) -> El {
    row().key("no-rows").w_full().px(t.space.lg).py(t.space.xs).child(
        text("The query returned no rows.")
            .font(t.ty.secondary)
            .color(t.kit.c.text_muted)
            .truncate(),
    )
}

/// The running statement's mark in the editor: the accent, faint behind the text and solid at
/// the edge.
fn running_mark(q: &QueryTab, t: &Theme) -> Option<LineFill> {
    let ran = q.running_range()?;
    Some(
        LineFill::new(ran.start, ran.end)
            .bg(Color { a: 0.12, ..t.accent })
            .left_bar(2.0, t.accent),
    )
}

/// The word of `sql` that starts at byte `at`, or its one character when it starts no word.
pub fn error_token(sql: &str, at: usize) -> Range<usize> {
    let rest = sql.get(at..).unwrap_or_default();
    let word: usize = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .map(char::len_utf8)
        .sum();
    let first = rest
        .chars()
        .next()
        .filter(|c| !c.is_whitespace())
        .map_or(0, char::len_utf8);
    at..at + word.max(first)
}

/// The key of the mark at the place [`QueryTab::jump_to_error`] puts the caret.
const ERROR_PLACE: &str = "error-place";

/// Scrolls the editor to the failure. The editor does so by itself only when it gains focus or
/// takes a key, and a command from the menu bar may do neither.
pub fn reveal_error(tx: &mut Tx) {
    tx.scroll_center_highlight_unless_visible_in_instant("sql", "input", ERROR_PLACE);
}

/// The failed statement's mark in the editor, and the place the server pointed at in it. Without
/// such a place an unseen mark stands at the statement's start, for [`reveal_error`] to find.
fn error_marks(q: &QueryTab, t: &Theme) -> (Option<LineFill>, Vec<TextHighlight>) {
    let Some((statement, at)) = q.error_mark() else {
        return (None, Vec::new());
    };
    let danger = t.kit.c.danger.icon;
    let fill = LineFill::new(statement.start, statement.end)
        .bg(Color { a: 0.10, ..danger })
        .left_bar(2.0, danger);
    let Some(at) = at else {
        let start = TextHighlight::caret(statement.start, Color::TRANSPARENT);
        return (Some(fill), vec![start.key(ERROR_PLACE)]);
    };
    let token = error_token(&q.sql.text, at);
    let mut marks = vec![TextHighlight::caret(at, danger).key(ERROR_PLACE)];
    if !token.is_empty() {
        marks.insert(0, TextHighlight::new(token, Color { a: 0.28, ..danger }));
    }
    (Some(fill), marks)
}

/// The keys of the suggestion list on screen, then the query commands', taken before the editor
/// reads them as typing. Every other command closes the list.
fn editor_key(s: &mut AppState, at: TabAt, ev: &KeyEvent, tx: &mut Tx) -> bool {
    suggest::before_key(s, at);
    if suggest::key(s, at, ev, tx) {
        return true;
    }
    let Some(id) = s.keymap.command_for(|chord| chord.matches_tx(ev, tx)) else {
        return false;
    };
    if id != SUGGEST {
        suggest::dismiss(s, at);
    }
    is_query_command(id) && commands::press(s, id, tx)
}

fn status_bar(w: &Workspace, q: &QueryTab, t: &Theme) -> El {
    let failed = match q.grid() {
        _ if q.is_parting_unconfirmed() => true,
        _ if q.commit_outcome().is_some() => q.commit_failed(),
        Some(grid) => matches!(grid.status, grid::Status::Failed(_)),
        None => q.output.has_failure(),
    };
    row()
        .key("status")
        .w_full()
        .h(t.size.status_bar)
        .px(t.space.lg)
        .gap(t.space.lg)
        .center_y()
        .justify_between()
        .child(
            text(q.status_line())
                .key("message")
                .font(t.ty.secondary)
                .color(if failed {
                    t.kit.c.danger.icon
                } else {
                    t.kit.c.text_muted
                })
                .truncate(),
        )
        .child(
            row()
                .gap(t.space.md)
                .center_y()
                .children(transaction_badge(q, t))
                .child(
                    text(w.conn.label())
                        .key("connection")
                        .font(t.ty.secondary)
                        .color(t.faint_text),
                ),
        )
}

/// Says that the tab's session holds a transaction open, or a failed one, until it ends.
fn transaction_badge(q: &QueryTab, t: &Theme) -> Option<El> {
    let label = q.transaction_label()?;
    let variant = match q.transaction {
        Transaction::Failed => BadgeVariant::Danger,
        _ => BadgeVariant::Warning,
    };
    Some(Badge::new(label).variant(variant).build(&t.kit).key("transaction"))
}

/// The pane of the query tab `q`, which `at` finds again from a handler.
/// The open suggestions go to `layer`, over the window.
pub fn view(
    s: &AppState,
    w: &Workspace,
    q: &QueryTab,
    at: TabAt,
    cx: &mut Cx<AppState>,
    t: &Theme,
    layer: &mut Vec<El>,
) -> El {
    suggest::popup(q, at, cx, t, layer);
    let settings = s.prefs.get();
    let height = if q.definition.is_some() {
        definition::editor_height(cx.window_size().1, t)
    } else {
        t.size.editor
    };
    let mut editor = CodeEditor::new(&q.sql)
        .language("sql")
        .style(t.editor_font(settings.editor_font_size))
        .tab_width(settings.editor_tab_width as usize)
        .auto_close_pairs(settings.editor_auto_close)
        .label("SQL")
        .placeholder(if q.definition.is_some() { "" } else { "SELECT …" })
        .height(height)
        .reveal_caret_on_focus(true)
        .read_only(q.definition.as_deref().is_some_and(DefinitionTab::is_unread))
        .on_edit_opt(move |s: &mut AppState| s.query_mut(at).map(|q| &mut q.sql))
        .on_key(move |s: &mut AppState, ev, tx| editor_key(s, at, ev, tx))
        .on_change(move |s: &mut AppState, tx| suggest::edited(s, at, tx))
        .on_input_selection(move |s: &mut AppState, _| suggest::moved(s, at))
        .on_blur(move |s: &mut AppState, _| suggest::dismiss(s, at));
    let (failed, marks) = error_marks(q, t);
    if let Some(mark) = running_mark(q, t).or(failed) {
        editor = editor.line_fill(mark);
    }
    let editor = editor
        .text_highlights(marks)
        .build(&t.kit)
        .key(suggest::EDITOR)
        .w_full()
        .h(height);
    let mut pane = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child_exit_motion(rune::Anim::INSTANT);
    if let Some(strip) = definition::strip(s, q, cx, t) {
        pane = pane.child(strip).child(rule(t));
    }
    pane = pane.child(editor).child(rule(t));
    if q.output.has_messages() || !q.output.sets.is_empty() {
        pane = pane.child(results::strip(q, at, cx, t)).child(rule(t));
    }
    if q.is_capped() {
        pane = pane.child(capped(q, t)).child(rule(t));
    }
    if has_no_rows(q) {
        pane = pane.child(no_rows(t)).child(rule(t));
    }
    let body = match q.output.shown() {
        Shown::Messages => Some(messages::view(q, t)),
        Shown::Result(_) => results::grid(s, q, at, t),
        Shown::Nothing => None,
    };
    pane.child(body.unwrap_or_else(|| placeholder(s, w, q, t)))
        .child(rule(t))
        .child(status_bar(w, q, t))
        .child(crate::grid::menu(s, at, t, layer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_mark_covers_the_word_the_server_pointed_at() {
        let sql = "SELECT * FROM nöpe_1 WHERE";
        assert_eq!(&sql[error_token(sql, 14)], "nöpe_1");
        assert_eq!(&sql[error_token(sql, 7)], "*");
        assert_eq!(error_token(sql, sql.len()), sql.len()..sql.len());
        assert_eq!(error_token(sql, 13), 13..13);
    }
}
