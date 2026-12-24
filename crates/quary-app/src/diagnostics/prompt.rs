//! What the launch after a crash says about it.

use std::path::PathBuf;

use rune::{El, row};
use rune_kit::{Button, ButtonVariant, Dialog};

use crate::state::AppState;
use crate::ui::Theme;
use crate::welcome;
use crate::windows::MAIN;

use super::reveal;

const WIDTH: f32 = 400.0;

/// Offers to reveal the last run's crash report, into the `layer` of the window the app starts
/// with.
pub fn prompt(s: &AppState, window: Option<&str>, t: &Theme, layer: &mut Vec<El>) {
    let crash = s.diagnostics.crash.as_ref().filter(|_| window.unwrap_or(MAIN) == MAIN);
    let not_now = Button::new("Not Now")
        .variant(ButtonVariant::Outline)
        .on_press(|s: &mut AppState| s.diagnostics.crash = None)
        .build(&t.kit)
        .key("crash-report/not-now");
    let show = Button::new("Reveal Report")
        .on_press(|s: &mut AppState| {
            if let Some(report) = s.diagnostics.crash.take() {
                reveal(report);
            }
        })
        .build(&t.kit)
        .key("crash-report/reveal")
        .default_button();
    Dialog::new("crash-report", "Quary ran into a problem last time")
        .open(crash.is_some())
        .description(
            "A crash report was saved on this Mac and not sent anywhere. It says where Quary failed, without \
             passwords, SQL or rows.",
        )
        .width(WIDTH)
        .fit()
        .footer(row().gap(t.space.md).justify_end().w_full().child(not_now).child(show))
        .on_close(|s: &mut AppState| s.diagnostics.crash = None)
        .build(&t.kit, layer);
}

/// The welcome window on the launch after a crash.
pub fn scene(s: &mut AppState) {
    welcome::scenes::welcome(s);
    s.diagnostics.crash = Some(PathBuf::from("crash-2026-03-14T09-26-53-589Z-00.txt"));
}
