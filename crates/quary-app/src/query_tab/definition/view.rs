//! The strip over a definition's editor: what saving it does and cannot do, why a save was held
//! back, and the buttons that go with each.

use rune::{Cx, El, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, ScrollBar, Spinner};

use crate::commands;
use crate::session::Concern;
use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::icons::Icon;

use super::super::QueryTab;
use super::commands::{LOAD_SERVER, OPEN_SERVER, RETRY, RUN_ANYWAY, SAVE, shows_server_version};
use super::{DefinitionTab, Subject};

/// How many times taller than a query's the editor of a definition is at most, which is longer than
/// most queries and returns no rows.
const EDITOR_HEIGHT: f32 = 2.0;
/// The share of a query's editor that a definition's keeps in a low window.
const LEAST_EDITOR: f32 = 0.5;
/// What the rest of a definition's tab and the window around it take, in points, when a save was held
/// back and has its messages below the editor.
const AROUND_EDITOR: f32 = 330.0;
/// The tallest and the lowest the strip's explanation gets before it scrolls, in points.
const MOST_DETAILS: f32 = 144.0;
const LEAST_DETAILS: f32 = 48.0;

/// What the strip says of an object that was created from the text in the editor.
const OWN_TEXT: &str = "It is on the server. The editor keeps the text you wrote, and the server its own version of \
                        it. To save a change to a view or a function, write CREATE OR REPLACE.";

/// How tall the editor of a definition is in a window `window` points tall, so that the strip, the
/// messages and the status line still fit.
pub fn editor_height(window: f32, t: &Theme) -> f32 {
    let (least, most) = (t.size.editor * LEAST_EDITOR, t.size.editor * EDITOR_HEIGHT);
    (window - AROUND_EDITOR).clamp(least, most)
}

/// How tall the strip's explanation gets once the editor has the height it wants.
fn details_height(window: f32, t: &Theme) -> f32 {
    let left = window - AROUND_EDITOR - editor_height(window, t);
    (LEAST_DETAILS + left).clamp(LEAST_DETAILS, MOST_DETAILS)
}

/// What the strip says, most important first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Words {
    pub tone: Tone,
    pub title: String,
    pub details: Vec<String>,
    /// The button at the end of the strip, which stays where it is while Save does.
    pub main: Option<&'static str>,
    /// The buttons under the explanation, away from the main one: a second click on Save must not
    /// land on what goes on without the answer to it.
    pub others: &'static [&'static str],
}

impl Words {
    /// The words for VoiceOver when they are about a save that did not happen.
    pub fn spoken(self) -> Option<String> {
        matches!(self.tone, Tone::Warning | Tone::Danger).then(|| format!("{}. {}", self.title, self.details.join(" ")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Plain,
    Busy,
    Warning,
    Danger,
}

fn concern(concern: &Concern, definition: &DefinitionTab) -> String {
    match concern {
        Concern::Reconnected => "This tab has a new connection, because the old one was lost or stopped. The search \
                                 path and the role are the defaults again, unless you set them since."
            .to_owned(),
        Concern::Changed => "It changed on the server since you opened it. Saving overwrites that change. Open the \
                             server's version to compare the two."
            .to_owned(),
        Concern::ChangedOrInterrupted => {
            "The server holds another version than the one you opened: your last save, which ended early, or \
                              someone else's change, which saving overwrites. Open the server's version to see which."
                .to_owned()
        }
        Concern::Gone => {
            "It is no longer on the server under this name. Saving creates it again, as yours and without \
                          the rights and the comment it had."
                .to_owned()
        }
        Concern::Exists(label) => {
            format!("{label} is on the server already. Saving replaces it, unless this SQL gives it other arguments.")
        }
        Concern::Unchecked(error) => {
            format!("Whether it changed on the server since you opened it could not be read: {error}")
        }
        Concern::Unseen => "The transaction open in this tab does not see what others changed since it began, so \
                            whether this one changed is not known. Saving overwrites such a change."
            .to_owned(),
        Concern::Another => {
            "This SQL may create or replace another object than the one you opened: its name, schema or \
                             arguments are written differently. A name without a schema goes to the first schema of \
                             this tab's search path."
                .to_owned()
        }
        Concern::Drops => {
            let lost = definition.opened.as_ref().map_or("", |opened| opened.recreate.as_str());
            format!("This SQL drops something. {lost}").trim_end().to_owned()
        }
    }
}

pub(super) fn words(q: &QueryTab, definition: &DefinitionTab) -> Words {
    let saving = |tone, title: String, details| Words {
        tone,
        title,
        details,
        main: Some(SAVE),
        others: &[],
    };
    if let Some(held) = q.held() {
        let mut details: Vec<String> = held.concerns.iter().map(|c| concern(c, definition)).collect();
        if !held.waits_for_an_answer() {
            details.push("Save again to go on.".to_owned());
        }
        return Words {
            others: if !held.waits_for_an_answer() {
                &[]
            } else if held.concerns.iter().any(shows_server_version) {
                &[RUN_ANYWAY, OPEN_SERVER]
            } else {
                &[RUN_ANYWAY]
            },
            ..saving(Tone::Warning, "Not saved yet".to_owned(), details)
        };
    }
    let Subject::Existing(target) = &definition.subject else {
        let details = vec!["Saving creates it, and fails when something already has its name.".to_owned()];
        return saving(Tone::Plain, "New".to_owned(), details);
    };
    let label = target.label();
    if let Some(error) = definition.error() {
        return Words {
            tone: Tone::Danger,
            title: format!("The definition of {label} could not be read"),
            details: vec![error.to_owned()],
            main: Some(RETRY),
            others: &[],
        };
    }
    let Some(opened) = &definition.opened else {
        return Words {
            tone: Tone::Busy,
            title: format!("Loading the definition of {label}…"),
            details: Vec::new(),
            main: None,
            others: &[],
        };
    };
    if definition.is_refused(&q.sql.text) {
        let details = vec![format!("Nothing was dropped. {}", opened.recreate)];
        return saving(
            Tone::Danger,
            format!("The server cannot replace {label} with this"),
            details,
        );
    }
    let title = if definition.is_server_version() {
        format!("{label} (server)")
    } else {
        label
    };
    let mut details: Vec<String> = std::iter::once(&opened.about).chain(&opened.notes).cloned().collect();
    if !definition.is_own_text {
        return saving(Tone::Plain, title, details);
    }
    details.insert(0, OWN_TEXT.to_owned());
    Words {
        others: &[LOAD_SERVER],
        ..saving(Tone::Plain, title, details)
    }
}

fn button(s: &AppState, id: &'static str, t: &Theme) -> El {
    let title = match id {
        SAVE => "Save to Server",
        RETRY => "Retry",
        id => commands::find(id).map_or(id, |c| c.title),
    };
    let mut button = Button::new(title)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        });
    let keys = commands::shortcut(s, id);
    if !keys.is_empty() {
        button = button.shortcut(keys);
    }
    button.build(&t.kit).key(id)
}

/// The strip of the query tab `q`, `None` in a tab that holds no definition.
pub fn strip(s: &AppState, q: &QueryTab, cx: &Cx<AppState>, t: &Theme) -> Option<El> {
    let definition = q.definition.as_deref()?;
    let Words {
        tone,
        title,
        details,
        main,
        others,
    } = words(q, definition);
    let mark = match tone {
        Tone::Plain => definition.icon().view(t),
        Tone::Busy => Spinner::new().size(t.size.icon).build(&t.kit),
        Tone::Warning => Icon::Warning.view(t),
        Tone::Danger => Icon::Error.view(t),
    };
    let mut about = col().grow(1.0).min_w(0.0).gap(t.space.xs).child(
        text(title.clone())
            .key("definition-title")
            .font(t.ty.body)
            .color(t.kit.c.text_base)
            .truncate()
            .help(title)
            .selectable(true),
    );
    if !details.is_empty() {
        let mut lines = col().w_full().gap(t.space.xs);
        for (at, detail) in details.into_iter().enumerate() {
            lines = lines.child(
                text(detail)
                    .key(format!("definition-detail-{at}"))
                    .font(t.ty.secondary)
                    .color(t.kit.c.text_muted)
                    .wrap()
                    .selectable(true),
            );
        }
        about = about.child(
            col()
                .key("definition-details")
                .w_full()
                .max_h(details_height(cx.window_size().1, t))
                .scroll(ScrollSpec { stick_bottom: false })
                .child(lines)
                .scroll_bar(&t.kit),
        );
    }
    if !others.is_empty() {
        about = about.child(
            row()
                .gap(t.space.sm)
                .flex_wrap()
                .children(others.iter().map(|id| button(s, id, t))),
        );
    }
    Some(
        row()
            .key("definition")
            .w_full()
            .items_start()
            .px(t.space.lg)
            .py(t.space.sm)
            .gap(t.space.md)
            .child(mark)
            .child(about)
            .children(main.map(|id| button(s, id, t))),
    )
}
