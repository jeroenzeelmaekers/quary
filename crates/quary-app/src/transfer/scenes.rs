//! The headless scenes of exporting and importing, over the welcome window's generated
//! connections.

use std::collections::BTreeSet;

use quary_core::connection::{
    ConnectionConfig, ConnectionStore, DriverKind, Import, ImportError, Merged, SafeMode, SshSettings, TlsMode,
    export_connections,
};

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

/// An import of two connections that are saved with other settings, one under another name and
/// with more protection.
pub fn conflict(s: &mut AppState) {
    let mut store = populated();
    let ids: BTreeSet<_> = store.connections().iter().map(|config| config.id.clone()).collect();
    let file = export_connections(&store, &ids);
    for (at, name) in [(0, "Local shop"), (4, "Production")] {
        if let Some(mut config) = store.connections().get(at).cloned() {
            config.name = name.to_owned();
            config.database = Some("shop_next".to_owned());
            if at == 4 {
                config.safe_mode = SafeMode::ReadOnly;
                config.options.insert("connect_timeout".to_owned(), "10".to_owned());
                config
                    .options
                    .insert("channel_binding".to_owned(), "require".to_owned());
            }
            let _ = store.update(config);
        }
    }
    show(s, store);
    if let Ok(bytes) = file {
        ask(s, &bytes);
    }
}

/// Imports `bytes` into what is saved, as if they were read from a file.
fn ask(s: &mut AppState, bytes: &[u8]) {
    let store = s.welcome.store().cloned();
    if let (Some(store), Ok(import)) = (store, Import::read(bytes)) {
        super::take(s, import.review(store));
    }
}

/// An import of more connections with other settings than fit, one with a very long name, that
/// also drops their TLS and tunnels.
pub fn many_conflicts(s: &mut AppState) {
    let (mut saved, mut file) = (ConnectionStore::new(), ConnectionStore::new());
    for n in 1..=24 {
        let mut config = ConnectionConfig::new(format!("Shop {n}"), DriverKind::Postgres);
        if n == 1 {
            config.name = "The reporting replica of the shop ".repeat(6).trim().to_owned();
        }
        config.host = format!("shop-{n}.example.com");
        config.tls.mode = TlsMode::VerifyFull;
        config.ssh = Some(SshSettings {
            host: "bastion.example.com".to_owned(),
            ..SshSettings::default()
        });
        let _ = saved.create(config.clone());
        config.host = format!("moved-{n}.example.com");
        config.tls.mode = TlsMode::Prefer;
        config.ssh = config.ssh.filter(|_| n % 2 == 0);
        let _ = file.create(config);
    }
    show(s, saved);
    if let Ok(bytes) = file.to_bytes() {
        ask(s, &bytes);
    }
}

/// The line that says what an import did.
pub fn imported(s: &mut AppState) {
    show(s, populated());
    let outcome = Merged {
        added: 2,
        kept: 1,
        ..Merged::default()
    };
    super::say(s, Ok(super::summary(outcome)));
}

/// The line that says why an import was refused.
pub fn refused(s: &mut AppState) {
    show(s, populated());
    let why = ImportError::OverridingOption("hostaddr");
    super::say(s, Err(format!("Nothing was imported: {why}.")));
}
