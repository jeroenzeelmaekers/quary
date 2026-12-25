//! Database files opened with Quary from the Finder, or dropped on one of its windows.

use std::path::{Path, PathBuf};

use rune::{El, Tx};

use crate::source::Source;
use crate::state::AppState;
use crate::windows;

/// The names of a file Quary opens, or says why it does not: a build without DuckDB cannot open the ones
/// after `db3`, which `Info.plist` leaves out.
const EXTENSIONS: &[&str] = &[
    "sqlite", "sqlite3", "db", "db3", "duckdb", "ddb", "parquet", "csv", "tsv",
];

/// Whether the file at `path` is a database going by its name.
pub fn is_database(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| EXTENSIONS.iter().any(|known| extension.eq_ignore_ascii_case(known)))
}

/// Opens a window on each database among `paths`, as a connection that is saved nowhere.
/// The welcome window says which ones did not open.
pub fn open(s: &mut AppState, paths: &[PathBuf], tx: &mut Tx) {
    let mut refused = Vec::new();
    for path in paths.iter().filter(|path| is_database(path)) {
        match Source::file(path) {
            Ok(source) => {
                windows::open_workspace(s, source);
            }
            Err(err) => refused.push(format!(
                "{} was not opened: {}",
                path.display(),
                err.trim_end_matches('.')
            )),
        }
    }
    if !refused.is_empty() {
        windows::show_welcome(s, tx);
        s.welcome.notice = Some(refused.join("; "));
    }
}

/// Lets `window` take database files dropped anywhere on it.
pub fn take_drops(window: El) -> El {
    window.on_drop_files(open).accepts_extensions(EXTENSIONS)
}

#[cfg(test)]
mod tests {
    use quary_core::connection::DriverKind;

    use super::*;
    use crate::duckdb;

    #[test]
    fn each_database_file_opens_a_window_named_after_it() {
        let mut s = AppState::new(None);
        let paths = ["/data/shop.db", "/data/notes.SQLITE3", "/data/script.sql", "/data/db"].map(PathBuf::from);
        open(&mut s, &paths, &mut Tx::default());
        let names: Vec<&str> = s.workspaces.iter().map(|w| w.source.name.as_str()).collect();
        assert_eq!(names, ["shop.db", "notes.SQLITE3"]);
        assert!(s.workspaces.iter().all(|w| w.source.unsaved.is_some()));
        assert!(s.welcome.notice.is_none());
    }

    #[test]
    fn a_file_for_duckdb_opens_in_a_build_that_has_it_and_another_says_why_not() {
        let mut s = AppState::new(None);
        let paths = ["/data/shop.duckdb", "/data/sales.parquet", "/data/sales.CSV"].map(PathBuf::from);
        open(&mut s, &paths, &mut Tx::default());
        assert_eq!(s.workspaces.len(), if duckdb::BUILT_IN { 3 } else { 0 });
        assert!(
            s.workspaces
                .iter()
                .all(|w| w.source.driver.kind() == DriverKind::DuckDb)
        );
        let notice = s.welcome.notice.unwrap_or_default();
        if duckdb::BUILT_IN {
            assert_eq!(notice, "");
        } else {
            assert_eq!(
                notice.matches(duckdb::LEFT_OUT.trim_end_matches('.')).count(),
                3,
                "{notice}"
            );
            assert!(notice.contains("/data/shop.duckdb"), "{notice}");
        }
    }

    #[test]
    fn a_path_that_is_not_text_is_refused_on_the_welcome_window() {
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/data/caf\xe9.db".to_vec()));
        let mut s = AppState::new(None);
        open(&mut s, &[path], &mut Tx::default());
        assert!(s.workspaces.is_empty());
        assert!(s.windows.welcome().is_some());
        assert!(s.welcome.notice.is_some_and(|notice| notice.contains("UTF-8")));
    }

    #[test]
    fn a_file_keeps_the_characters_a_url_would_read() {
        let source = Source::file(Path::new("/data/50% off?#1.db")).expect("the file has a source");
        let target = source.target().expect("a file connects directly");
        let parsed = quary_core::connection::parse_connection_url(target.as_str()).expect("the target is a URL");
        assert_eq!(parsed.config.database.as_deref(), Some("/data/50% off?#1.db"));
        assert_eq!(source.name, "50% off?#1.db");
    }
}
