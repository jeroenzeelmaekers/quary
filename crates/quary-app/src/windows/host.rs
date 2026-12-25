//! What opens native windows over the app's one state, and keeps the menu bar and the look of
//! the native controls in step with whichever of them draws.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use quary_core::prefs::Appearance;
use rune::{AppHandle, Chrome, ColorScheme, Runtime, SharedWindowSpec, WindowHandle};

use crate::commands::{self, MenuSync};
use crate::state::AppState;
use crate::view;

pub const SIZE: (f32, f32) = (1180.0, 720.0);
pub const MIN_SIZE: (f32, f32) = (720.0, 420.0);
const WELCOME_SIZE: (f32, f32) = (720.0, 480.0);
const INCOMING_SIZE: (f32, f32) = (560.0, 520.0);
/// High enough to show every warning about a link and all of its host without scrolling.
pub(crate) const INCOMING_MIN_SIZE: (f32, f32) = (480.0, 450.0);
const INCOMING_TITLE: &str = "Open in Quary";
const WELCOME_TITLE: &str = "Welcome to Quary";
pub const SETTINGS_SIZE: (f32, f32) = (600.0, 440.0);
pub const SETTINGS_MIN_SIZE: (f32, f32) = (480.0, 320.0);
const SETTINGS_TITLE: &str = "Settings";

pub fn chrome() -> Chrome {
    Chrome {
        full_size_content: true,
        traffic_lights: None,
        drag_regions: true,
    }
}

/// The running app: absent in tests, where no window opens.
#[derive(Clone)]
pub struct Host {
    pub app: AppHandle<AppState>,
    menu: Arc<Mutex<MenuSync>>,
    /// The windows opened beside the main one, by key.
    opened: Arc<Mutex<HashMap<String, WindowHandle>>>,
    /// The appearance the title bars, menus and dialogs of macOS were last given.
    appearance: Arc<Mutex<Appearance>>,
}

fn color_scheme(appearance: Appearance) -> ColorScheme {
    match appearance {
        Appearance::System => ColorScheme::System,
        Appearance::Light => ColorScheme::Light,
        Appearance::Dark => ColorScheme::Dark,
    }
}

impl Host {
    pub fn new(app: AppHandle<AppState>) -> Host {
        Host {
            app,
            menu: Arc::default(),
            opened: Arc::default(),
            appearance: Arc::default(),
        }
    }

    /// Whether the menu bar was last set with the command `id` enabled.
    #[cfg(test)]
    pub fn menu_enables(&self, id: &str) -> Option<bool> {
        self.menu().enables(id)
    }

    /// Brings what macOS draws in step with the state after a window drew it.
    fn sync(&self, s: &AppState) {
        self.sync_menu(s);
        self.sync_appearance(s.prefs.get().appearance);
    }

    fn sync_appearance(&self, wanted: Appearance) {
        let mut shown = self.appearance.lock().unwrap_or_else(PoisonError::into_inner);
        if *shown != wanted {
            *shown = wanted;
            self.app.set_color_scheme(color_scheme(wanted));
        }
    }

    /// Sets the menu bar again when an item would read differently than when it was last set.
    /// Drawing a frame does this, and so does closing a window, since no frame may follow.
    pub fn sync_menu(&self, s: &AppState) {
        self.menu().sync(s, &self.app);
    }

    /// [`Host::sync`] after the window `rt` runs drew a frame.
    pub fn frame_drawn(&self, rt: &Runtime<AppState>) {
        if rt.window_focused() {
            self.menu().focused(rt.presented_focus_key());
        }
        self.sync(&rt.state);
    }

    fn menu(&self) -> MutexGuard<'_, MenuSync> {
        self.menu.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn open_workspace(&self, key: &str, title: &str) {
        self.open(self.spec(key, title, SIZE));
    }

    /// Shows the main window when `key` is it, else opens a window of its own.
    pub fn open_welcome(&self, key: &str) {
        if key == super::MAIN {
            self.app.open();
        } else {
            self.open(self.spec(key, WELCOME_TITLE, WELCOME_SIZE));
        }
    }

    pub fn open_settings(&self, key: &str) {
        let spec = self.spec(key, SETTINGS_TITLE, SETTINGS_SIZE);
        self.open(spec.min_size(SETTINGS_MIN_SIZE));
    }

    pub fn open_incoming(&self, key: &str) {
        let spec = self.spec(key, INCOMING_TITLE, INCOMING_SIZE);
        self.open(spec.min_size(INCOMING_MIN_SIZE));
    }

    /// Brings the window `key` forward from where no handler's `Tx` is at hand.
    pub fn bring(&self, key: &str) {
        let key = key.to_owned();
        self.app.update(move |_, tx| tx.focus_window(&key));
    }

    fn open(&self, spec: SharedWindowSpec<AppState>) {
        let key = spec.key().to_owned();
        let window = self.app.open_shared_window(spec);
        self.opened().insert(key, window);
    }

    /// Closes the window `key` without asking.
    pub fn close(&self, key: &str) {
        if key == super::MAIN {
            self.app.close();
        } else if let Some(window) = self.opened().get(key) {
            window.close();
        }
    }

    /// Lets go of the window `key`, which closed.
    pub fn closed(&self, key: &str) {
        self.opened().remove(key);
    }

    fn opened(&self) -> MutexGuard<'_, HashMap<String, WindowHandle>> {
        self.opened.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spec(&self, key: &str, title: &str, size: (f32, f32)) -> SharedWindowSpec<AppState> {
        let host = self.clone();
        SharedWindowSpec::new(key, title, size, view::view)
            .min_size(MIN_SIZE)
            .chrome(chrome())
            .srgb_blend(true)
            .on_key(commands::on_key)
            .on_focus(super::on_focus)
            .on_close_request(super::on_close_request)
            .on_close(super::on_close)
            .on_frame_drawn(move |rt| host.frame_drawn(rt))
    }
}
