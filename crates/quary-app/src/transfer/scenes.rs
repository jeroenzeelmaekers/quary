//! The headless scenes of exporting and importing, over the welcome window's generated
//! connections.

use std::collections::BTreeSet;

use quary_core::connection::{Import, export_connections};

use crate::state::AppState;
use crate::welcome::scenes::{populated, show};

/// The export sheet with the selected connection and one more ticked.
pub fn export(s: &mut AppState) {
    show(s, populated());
    super::start_export(s);
    let second = s.welcome.store().and_then(|store| store.connections().get(1));
    if let Some(id) = second.map(|config| config.id.clone()) {
        super::toggle(s, &id);
    }
}

/// An import of two connections that are saved with other settings, one under another name.
pub fn conflict(s: &mut AppState) {
    let mut store = populated();
    let ids: BTreeSet<_> = store.connections().iter().map(|config| config.id.clone()).collect();
    let file = export_connections(&store, &ids);
    for (at, name) in [(0, "Local shop"), (4, "Production")] {
        if let Some(mut config) = store.connections().get(at).cloned() {
            config.name = name.to_owned();
            config.database = Some("shop_next".to_owned());
            let _ = store.update(config);
        }
    }
    show(s, store);
    if let Some(import) = file.ok().and_then(|bytes| Import::read(&bytes).ok()) {
        super::take(s, import);
    }
}
