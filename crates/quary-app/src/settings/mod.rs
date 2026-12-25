//! The settings window: a pane for each kind of setting, every control bound to a stored
//! preference. A change shows at once in every window and is saved with the preferences.

mod numbers;
pub mod scenes;
mod view;

use rune_kit::headless::number_field::commit_codec;
use rune_kit::{NumberFieldState, SelectState};

use crate::commands::{APP_MENU, Command};
use crate::prefs::Prefs;
use crate::windows;

pub use view::view;

pub const OPEN: &str = "settings.open";

pub const COMMANDS: &[Command] = &[Command {
    id: OPEN,
    title: "Settings…",
    category: APP_MENU,
    default_keys: "mod+,",
    enabled: |_| true,
    run: windows::show_settings,
}];

/// The panes, in the order their tabs show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Appearance,
    Editor,
    Data,
}

impl Pane {
    pub const ALL: [Pane; 3] = [Pane::Appearance, Pane::Editor, Pane::Data];

    pub fn label(self) -> &'static str {
        match self {
            Pane::Appearance => "Appearance",
            Pane::Editor => "Editor",
            Pane::Data => "Data",
        }
    }
}

/// What the settings window remembers beside the settings themselves: the pane it shows, which
/// it shows again when it opens again, and what is being typed or picked while it is open.
#[derive(Default)]
pub struct SettingsWindow {
    pub pane: Pane,
    accent: SelectState,
    font_size: NumberFieldState,
    tab_width: NumberFieldState,
    page_size: NumberFieldState,
    row_cap: NumberFieldState,
}

impl SettingsWindow {
    /// Stores a number that is still being typed, as leaving its field does.
    pub fn commit(&mut self, prefs: &Prefs) {
        for number in numbers::ALL {
            let outcome = commit_codec(&number.typed, (number.state_mut)(self), false);
            if outcome.committed_text.is_some()
                && let Some(value) = outcome.approx_value
            {
                prefs.update(|settings| (number.set)(settings, value));
            }
        }
    }

    /// The window closed, of which its fields hear nothing: a number being typed is stored, and
    /// the window forgets the rest but its pane.
    pub fn closed(&mut self, prefs: &Prefs) {
        self.commit(prefs);
        *self = SettingsWindow {
            pane: self.pane,
            ..SettingsWindow::default()
        };
    }
}

#[cfg(test)]
mod tests;
