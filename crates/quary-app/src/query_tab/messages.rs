//! The messages of the last run: each statement with how it ended, how long it took, the server's
//! notices and warnings, and its error.

use quary_core::grid;
use rune::{Color, El, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::commands;
use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::icons::Icon;

use super::commands::JUMP_TO_ERROR;
use super::output::Statement;
use super::{Outcome, QueryTab, duration};

/// How a statement ended, in a few words.
pub fn outcome_line(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Waiting => "Waiting".into(),
        Outcome::Running => "Running…".into(),
        Outcome::Rows { rows, capped, took } => {
            let capped = if *capped { " · stopped at the row cap" } else { "" };
            format!("{} · {}{capped}", count(*rows as u64, "row"), duration(*took))
        }
        Outcome::Affected(n, took) => format!("{} affected · {}", count(*n, "row"), duration(*took)),
        Outcome::Ok(took) => format!("OK · {}", duration(*took)),
        Outcome::RolledBack(took) => format!("ROLLBACK · {}: the transaction had failed", duration(*took)),
        Outcome::Failed(failure) => failure.error.message.clone(),
        Outcome::Cancelled => "Cancelled".into(),
        Outcome::Skipped => "Not run".into(),
    }
}

fn count(n: u64, noun: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {noun}{s}", grid::thousands(n))
}

/// The statement's first line, with its whitespace run together, as the list names it.
pub fn summary(sql: &str) -> String {
    let first = sql
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let words: Vec<&str> = first.split_whitespace().collect();
    let more = sql.trim().lines().count() > 1;
    format!("{}{}", words.join(" "), if more { " …" } else { "" })
}

fn icon(outcome: &Outcome) -> Icon {
    match outcome {
        Outcome::Waiting | Outcome::Skipped => Icon::Remove,
        Outcome::Running => Icon::Run,
        Outcome::Rows { .. } | Outcome::Affected(..) | Outcome::Ok(_) => Icon::Commit,
        Outcome::Failed(_) => Icon::Error,
        Outcome::RolledBack(_) => Icon::Warning,
        Outcome::Cancelled => Icon::Stop,
    }
}

fn line(content: String, color: Color, t: &Theme) -> El {
    text(content).font(t.ty.secondary).color(color).wrap().selectable(true)
}

/// The statement at `index` of its run, whose text is `sql`. `marked` gives it the button that goes to
/// its error in the editor.
fn entry(key: String, index: usize, sql: &str, statement: &Statement, marked: bool, t: &Theme) -> El {
    let k = &t.kit;
    let failed = matches!(statement.outcome, Outcome::Failed(_));
    let mut body = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(t.space.xs)
        .child(text(summary(sql)).font(t.ty.mono).color(k.c.text_base).truncate())
        .child(line(
            outcome_line(&statement.outcome),
            if failed { k.c.danger.icon } else { t.faint_text },
            t,
        ));
    if let Outcome::Failed(failure) = &statement.outcome {
        for (label, extra) in [("Detail", &failure.error.detail), ("Hint", &failure.error.hint)] {
            if let Some(extra) = extra {
                body = body.child(line(format!("{label}: {extra}"), k.c.text_muted, t));
            }
        }
    }
    for notice in &statement.notices {
        body = body.child(line(notice.clone(), k.c.warning.icon, t));
    }
    let mut entry = row()
        .key(key)
        .w_full()
        .px(t.space.lg)
        .py(t.space.sm)
        .gap(t.space.md)
        .child(
            text(format!("{}", index + 1))
                .font(t.ty.mono)
                .color(t.faint_text)
                .w(t.size.icon * 1.5),
        )
        .child(icon(&statement.outcome).view(t))
        .child(body);
    if marked {
        entry = entry.child(
            Button::new("Jump to Error")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    commands::press(s, JUMP_TO_ERROR, tx);
                })
                .build(k)
                .key("jump-to-error"),
        );
    }
    if failed {
        entry = entry.fill(Color {
            a: 0.08,
            ..k.c.danger.icon
        });
    }
    entry
}

/// The statement that was refused, if one was, and every statement of the last run, in order.
pub fn view(q: &QueryTab, t: &Theme) -> El {
    let refusal_marked = q.output.is_refusal_marked(&q.sql.text);
    let failed = q.output.failures().next().map(|(index, _)| index);
    let marked = q.error_mark().and(failed).filter(|_| !refusal_marked);
    let mut list = col().w_full();
    if let Some(refused) = &q.output.refused {
        list = list.child(entry(
            "message-refused".to_owned(),
            refused.index,
            &refused.sql,
            &refused.statement,
            refusal_marked,
            t,
        ));
    }
    for (index, statement) in q.output.statements.iter().enumerate() {
        list = list.child(entry(
            format!("message-{index}"),
            index,
            q.output.text(index),
            statement,
            marked == Some(index),
            t,
        ));
    }
    col()
        .key("messages")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(list)
}

#[cfg(test)]
mod tests {
    use super::super::output::Failure;
    use super::*;
    use quary_core::error::DbError;
    use std::time::Duration;

    #[test]
    fn each_outcome_reads_as_a_few_words() {
        let ms = Duration::from_millis(4);
        let rows = |rows, capped| Outcome::Rows { rows, capped, took: ms };
        assert_eq!(outcome_line(&rows(1, false)), "1 row · 4 ms");
        assert_eq!(
            outcome_line(&rows(1200, true)),
            "1,200 rows · 4 ms · stopped at the row cap"
        );
        assert_eq!(outcome_line(&Outcome::Affected(3, ms)), "3 rows affected · 4 ms");
        assert_eq!(outcome_line(&Outcome::Affected(1, ms)), "1 row affected · 4 ms");
        assert_eq!(outcome_line(&Outcome::Ok(ms)), "OK · 4 ms");
        assert_eq!(outcome_line(&Outcome::Skipped), "Not run");
        assert_eq!(
            outcome_line(&Outcome::RolledBack(ms)),
            "ROLLBACK · 4 ms: the transaction had failed"
        );
        let failure = Failure {
            error: DbError::new("division by zero"),
            at: None,
        };
        assert_eq!(outcome_line(&Outcome::Failed(failure)), "division by zero");
    }

    #[test]
    fn a_statement_is_named_by_its_first_line() {
        assert_eq!(summary("SELECT  *\n  FROM t"), "SELECT * …");
        assert_eq!(summary("\n  -- why\nUPDATE t SET a = 1"), "-- why …");
        assert_eq!(summary("CREATE TABLE t (a int)"), "CREATE TABLE t (a int)");
    }
}
