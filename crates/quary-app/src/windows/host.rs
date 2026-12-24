//! What opens native windows over the app's one state, and keeps the menu bar in step with
//! whichever of them draws.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rune::{AppHandle, Chrome, SharedWindowSpec, WindowHandle};

use crate::commands::{self, MenuSync};
use crate::state::AppState;
use crate::view;

pub const SIZE: (f32, f32) = (1180.0, 720.0);
pub const MIN_SIZE: (f32, f32) = (720.0, 420.0);
const WELCOME_SIZE: (f32, f32) = (720.0, 480.0);
const WELCOME_TITLE: &str = "Welcome to Quary";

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
}

impl Host {
    pub fn new(app: AppHandle<AppState>) -> Host {
        Host {
            app,
            menu: Arc::default(),
            opened: Arc::default(),
        }
    }

    /// Whether the menu bar was last set with the command `id` enabled.
    #[cfg(test)]
    pub fn menu_enables(&self, id: &str) -> Option<bool> {
        self.menu.lock().unwrap_or_else(PoisonError::into_inner).enables(id)
    }

    /// Sets the menu bar again when an item would read differently than when it was last set.
    /// Drawing a frame does this, and so does closing a window, since no frame may follow.
    pub fn sync_menu(&self, s: &AppState) {
        self.menu
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sync(s, &self.app);
    }

    pub fn open_workspace(&self, key: &str, title: &str) {
        self.open(key, title, SIZE);
    }

    /// Shows the main window when `key` is it, else opens a window of its own.
    pub fn open_welcome(&self, key: &str) {
        if key == super::MAIN {
            self.app.open();
        } else {
            self.open(key, WELCOME_TITLE, WELCOME_SIZE);
        }
    }

    fn open(&self, key: &str, title: &str, size: (f32, f32)) {
        let window = self.app.open_shared_window(self.spec(key, title, size));
        self.opened().insert(key.to_owned(), window);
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
            .on_frame_drawn(move |rt| host.sync_menu(&rt.state))
    }
}
