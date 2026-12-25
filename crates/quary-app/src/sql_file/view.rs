//! The sheet of a SQL file, and the line above the tabs while it is put away.

use quary_core::connection::Environment;
use quary_core::sql_file::{FileError, Mode, Report};
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Progress, RadioGroup, RadioItem};

use crate::commands;
use crate::state::AppState;
use crate::ui::connection::environment_tag;
use crate::ui::{Theme, rule};
use crate::workspace::{Place, Workspace, WorkspaceId};

use super::commands::CANCEL;
use super::run::{File, Phase, Seen};
use super::{RUN, SqlFile, can_run_whole, summary};

const WIDTH: f32 = 480.0;

fn with_file(s: &mut AppState, id: WorkspaceId, change: impl FnOnce(&mut SqlFile)) {
    if let Some(w) = s.workspace_mut(id) {
        change(&mut w.sql_file);
    }
}

fn mode_item(w: &Workspace, mode: Mode, label: &str, description: &str) -> RadioItem {
    let id = w.id;
    RadioItem::new(label, w.sql_file.mode == mode)
        .description(description)
        .on_select(move |s: &mut AppState| with_file(s, id, |file| file.mode = mode))
}

fn modes(w: &Workspace, t: &Theme) -> El {
    let whole = can_run_whole(&w.capabilities());
    let about_whole = if whole {
        "Saves the whole file, or nothing when a statement fails."
    } else {
        "This database cannot take back every statement a file can hold."
    };
    RadioGroup::new()
        .label("When a statement fails")
        .item(mode_item(
            w,
            Mode::StopOnError,
            "Stop at the first error",
            "What ran before it stays saved.",
        ))
        .item(mode_item(
            w,
            Mode::ContinueOnError,
            "Continue after errors",
            "Tries every statement and lists the ones that failed. A COPY that fails ends the run.",
        ))
        .item(mode_item(w, Mode::SingleTransaction, "Use a single transaction", about_whole).disabled(!whole))
        .build(&t.kit)
        .key("sql-file/modes")
}

fn muted(content: String, t: &Theme) -> El {
    text(content).font(t.ty.secondary).color(t.kit.c.text_muted)
}

/// Where the file runs: the connection, its database and its environment.
fn place(place: &Place, t: &Theme) -> El {
    let name = match &place.database {
        Some(database) => format!("{} · {database}", place.connection),
        None => place.connection.clone(),
    };
    row()
        .key("sql-file/place")
        .gap(t.space.sm)
        .center_y()
        .child(muted(name, t).truncate())
        .children(place.environment.map(|environment| environment_tag(environment, t)))
}

fn progress(seen: &Seen, t: &Theme) -> El {
    let mut bar = Progress::new(seen.fraction()).label(summary::counts(seen));
    if seen.fraction().is_some() {
        bar = bar.show_value();
    }
    let current = if seen.progress.line == 0 {
        "Connecting…".to_owned()
    } else {
        format!(
            "Line {}: {}",
            quary_core::grid::thousands(seen.progress.line),
            seen.progress.current
        )
    };
    col()
        .w_full()
        .gap(t.space.md)
        .child(bar.build(&t.kit).key("sql-file/progress"))
        .child(
            text(current)
                .key("sql-file/current")
                .font(t.ty.mono)
                .color(t.kit.c.text_muted)
                .truncate(),
        )
}

fn error(at: usize, error: &FileError, t: &Theme) -> El {
    let k = &t.kit;
    let mut entry = col()
        .key(format!("sql-file/error-{at}"))
        .role("listitem")
        .w_full()
        .gap(t.space.xxs);
    if let Some(place) = summary::place(error) {
        entry = entry.child(muted(place, t));
    }
    if !error.text.is_empty() {
        entry = entry.child(text(error.text.clone()).font(t.ty.mono).color(k.c.text_base).truncate());
    }
    entry = entry.child(
        text(error.error.message.clone())
            .font(t.ty.secondary)
            .color(k.c.danger.icon)
            .wrap()
            .selectable(true),
    );
    for (label, extra) in [("Detail", &error.error.detail), ("Hint", &error.error.hint)] {
        if let Some(extra) = extra {
            entry = entry.child(muted(format!("{label}: {extra}"), t).wrap().selectable(true));
        }
    }
    entry
}

fn errors(report: &Report, t: &Theme) -> Option<El> {
    let listed = summary::errors(report);
    if listed.is_empty() {
        return None;
    }
    let entries = listed.into_iter().enumerate().map(|(at, fault)| error(at, fault, t));
    Some(
        col()
            .key("sql-file/errors")
            .role("list")
            .label("Errors")
            .w_full()
            .gap(t.space.lg)
            .children(entries)
            .children(summary::unlisted(report).map(|more| muted(more, t).key("sql-file/unlisted"))),
    )
}

fn footer(buttons: Vec<El>, t: &Theme) -> El {
    row().w_full().gap(t.space.md).justify_end().children(buttons)
}

/// The buttons of a file that runs. Cancel stands apart from where Run was and Done will be, so a
/// second click on Run does not cancel, and a late one on Cancel does not put the report away.
fn running_footer(cancel: El, hide: El) -> El {
    row().w_full().justify_between().child(cancel).child(hide)
}

fn put_away_button(id: WorkspaceId, label: &str, t: &Theme) -> El {
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .on_press(move |s: &mut AppState| with_file(s, id, SqlFile::dismiss))
        .build(&t.kit)
        .key("sql-file/close")
}

fn chosen(w: &Workspace, file: &File, t: &Theme) -> Dialog {
    let id = w.id;
    let on = w.place();
    let is_production = on.environment == Some(Environment::Production);
    let variant = if is_production {
        ButtonVariant::Danger
    } else {
        ButtonVariant::default()
    };
    let mut run = Button::new("Run")
        .variant(variant)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if let Some(w) = s.workspace_mut(id) {
                w.start_sql_file(tx);
            }
        })
        .build(&t.kit)
        .key("sql-file/run");
    if !is_production {
        run = run.default_button();
    }
    Dialog::new("sql-file", format!("Run “{}”?", file.name()))
        .description("It runs over a connection of its own, so its settings do not reach your tabs.")
        .child(col().w_full().gap(t.space.lg).child(place(&on, t)).child(modes(w, t)))
        .footer(footer(vec![put_away_button(id, "Cancel", t), run], t))
}

fn running(w: &Workspace, file: &File, on: &Place, seen: &Seen, is_cancelling: bool, t: &Theme) -> Dialog {
    let label = if is_cancelling { "Cancelling…" } else { "Cancel Run" };
    let cancel = Button::new(label)
        .variant(ButtonVariant::Danger)
        .disabled(is_cancelling)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, CANCEL, tx);
        })
        .build(&t.kit)
        .key("sql-file/cancel");
    Dialog::new("sql-file", format!("Running “{}”", file.name()))
        .child(
            col()
                .w_full()
                .gap(t.space.lg)
                .child(place(on, t))
                .child(progress(seen, t)),
        )
        .footer(running_footer(cancel, put_away_button(w.id, "Hide", t)))
}

fn ended(w: &Workspace, on: &Place, report: &Report, t: &Theme) -> Dialog {
    let id = w.id;
    let done = Button::new("Done")
        .on_press(move |s: &mut AppState| with_file(s, id, SqlFile::dismiss))
        .build(&t.kit)
        .key("sql-file/done")
        .default_button();
    Dialog::new("sql-file", summary::headline(report))
        .description(summary::kept(report))
        .child(
            col()
                .w_full()
                .gap(t.space.lg)
                .child(place(on, t))
                .children(errors(report, t)),
        )
        .footer(footer(vec![done], t))
}

/// The sheet of the workspace's file, if it is on screen, into `layer`.
pub fn sheet(w: &Workspace, t: &Theme, layer: &mut Vec<El>) {
    if !w.sql_file.is_shown {
        return;
    }
    let dialog = match &w.sql_file.phase {
        Phase::Idle => return,
        Phase::Chosen { file } => chosen(w, file, t),
        Phase::Running {
            file,
            place,
            seen,
            is_cancelling,
            ..
        } => running(w, file, place, seen, *is_cancelling, t),
        Phase::Ended { place, report, .. } => ended(w, place, report, t),
    };
    let id = w.id;
    dialog
        .open(true)
        .width(WIDTH)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .on_close(move |s: &mut AppState| with_file(s, id, SqlFile::dismiss))
        .build(&t.kit, layer);
}

/// How the file is doing while its sheet is put away, with a button that brings the sheet back.
pub fn line(w: &Workspace, t: &Theme) -> Option<El> {
    if !w.sql_file.is_put_away() {
        return None;
    }
    let (name, on, state) = match &w.sql_file.phase {
        Phase::Idle | Phase::Chosen { .. } => return None,
        Phase::Running {
            file,
            place,
            seen,
            is_cancelling,
            ..
        } => {
            let counts = summary::counts(seen);
            let state = match seen.percent() {
                _ if *is_cancelling => "Cancelling…".to_owned(),
                Some(percent) => format!("{percent}% · {counts}"),
                None => counts,
            };
            (file.name(), place, state)
        }
        Phase::Ended { file, place, report } => (file.name(), place, summary::headline(report)),
    };
    let show = Button::new("Show")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, RUN, tx);
        })
        .build(&t.kit)
        .key("sql-file/show")
        .label("Show the SQL file");
    let line = row()
        .key("sql-file/line")
        .w_full()
        .px(t.space.lg)
        .py(t.space.xs)
        .gap(t.space.md)
        .center_y()
        .child(muted(format!("{name}: {state}"), t).truncate())
        .child(place(on, t))
        .child(el().grow(1.0))
        .child(show);
    Some(col().w_full().child(line).child(rule(t)))
}
