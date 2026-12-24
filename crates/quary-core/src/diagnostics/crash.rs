//! Crash reports: what one says, and the folder that keeps the newest and remembers which one the
//! user has not been told about.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use crate::connection::Timestamp;

use super::{Redactor, create_folder, open_private, utc};

/// How many reports are kept; writing another deletes the oldest.
pub const KEPT_REPORTS: usize = 10;

const PREFIX: &str = "crash-";
const EXTENSION: &str = ".txt";
/// Holds the name of the report the next launch tells about.
const NEW_REPORT: &str = ".new-crash-report";

/// What is known when the app panics.
pub struct CrashReport<'a> {
    pub at: Timestamp,
    pub version: &'a str,
    pub system: &'a str,
    pub thread: &'a str,
    pub location: &'a str,
    /// The panic's message when it is written in the source. `None` for one put together while
    /// running, which can quote a value from a row.
    pub message: Option<&'static str>,
    pub backtrace: &'a str,
    /// The last lines of the log, clean already.
    pub recent: &'a [String],
}

impl CrashReport<'_> {
    pub fn render(&self, redactor: &Redactor) -> String {
        let message = self
            .message
            .unwrap_or("left out, since it was put together while running and can hold data");
        let head = format!(
            "Quary {}\nSystem: {}\nTime: {}\nThread: {}\nPanicked at: {}\nMessage: {message}\n\nBacktrace\n{}",
            self.version,
            self.system,
            utc(self.at),
            self.thread,
            self.location,
            self.backtrace.trim_end(),
        );
        let mut report = redactor.clean_lines(&head).to_string();
        report.push_str("\n\nRecent log\n");
        for line in self.recent {
            report.push_str(line);
            report.push('\n');
        }
        report
    }
}

/// The folder crash reports are written to.
pub struct CrashFolder(PathBuf);

impl CrashFolder {
    pub fn new(folder: PathBuf) -> CrashFolder {
        CrashFolder(folder)
    }

    /// Writes `report` to a file of its own, for the next launch to tell about, and says where.
    pub fn write(&self, at: Timestamp, report: &str) -> io::Result<PathBuf> {
        create_folder(&self.0)?;
        let stamp = utc(at).replace([':', '.'], "-");
        let mut attempt = 0;
        let (name, mut file) = loop {
            let name = format!("{PREFIX}{stamp}-{attempt:02}{EXTENSION}");
            match open_private(OpenOptions::new().write(true).create_new(true), &self.0.join(&name)) {
                Ok(file) => break (name, file),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists && attempt < 99 => attempt += 1,
                Err(err) => return Err(err),
            }
        };
        file.write_all(report.as_bytes())?;
        let mut marker = open_private(
            OpenOptions::new().write(true).create(true).truncate(true),
            &self.0.join(NEW_REPORT),
        )?;
        marker.write_all(name.as_bytes())?;
        self.prune();
        Ok(self.0.join(name))
    }

    /// The report written since the last call, if any: each is told about once.
    pub fn take_new(&self) -> Option<PathBuf> {
        let marker = self.0.join(NEW_REPORT);
        let name = fs::read_to_string(&marker).ok()?;
        let _ = fs::remove_file(&marker);
        let path = self.0.join(&name);
        (is_report(&name) && path.is_file()).then_some(path)
    }

    fn prune(&self) {
        let Ok(entries) = fs::read_dir(&self.0) else { return };
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| is_report(name))
            .collect();
        names.sort();
        let extra = names.len().saturating_sub(KEPT_REPORTS);
        for name in &names[..extra] {
            let _ = fs::remove_file(self.0.join(name));
        }
    }
}

fn is_report(name: &str) -> bool {
    name.starts_with(PREFIX) && name.ends_with(EXTENSION) && !name.contains('/')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::test_support::TempDir;

    fn report() -> CrashReport<'static> {
        CrashReport {
            at: Timestamp::from_unix_millis(1_700_000_000_123),
            version: "0.1.0",
            system: "macOS 26.1, aarch64",
            thread: "main",
            location: "crates/quary-app/src/main.rs:10:5",
            message: Some("index out of range"),
            backtrace: "0: quary::main\n   at /Users/someone/quary/src/main.rs:10\n",
            recent: &[],
        }
    }

    #[test]
    fn a_report_has_the_version_the_backtrace_and_the_recent_log() {
        let recent = ["2023-11-14T22:13:20.000Z INFO Connected".to_owned()];
        let text = CrashReport {
            recent: &recent,
            ..report()
        }
        .render(&Redactor::default().home("/Users/someone"));
        assert_eq!(
            text,
            "Quary 0.1.0\nSystem: macOS 26.1, aarch64\nTime: 2023-11-14T22:13:20.123Z\nThread: main\n\
             Panicked at: crates/quary-app/src/main.rs:10:5\nMessage: index out of range\n\n\
             Backtrace\n0: quary::main\n   at ~/quary/src/main.rs:10\n\n\
             Recent log\n2023-11-14T22:13:20.000Z INFO Connected\n"
        );
    }

    #[test]
    fn a_message_put_together_while_running_is_left_out() {
        let text = CrashReport {
            message: None,
            ..report()
        }
        .render(&Redactor::default());
        assert!(text.contains("Message: left out"), "{text}");
    }

    #[test]
    fn a_new_report_is_told_about_once() {
        let dir = TempDir::new("crash-new");
        let folder = CrashFolder::new(dir.0.join("Logs"));
        assert_eq!(folder.take_new(), None);
        let at = Timestamp::from_unix_millis(1_700_000_000_123);
        let first = folder.write(at, "first").expect("the temp folder is writable");
        let second = folder.write(at, "second").expect("the temp folder is writable");
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(&first).ok().as_deref(), Some("first"));
        assert_eq!(folder.take_new(), Some(second));
        assert_eq!(folder.take_new(), None);
    }

    #[test]
    fn a_marker_that_names_no_report_is_ignored() {
        let dir = TempDir::new("crash-marker");
        let folder = CrashFolder::new(dir.0.clone());
        for name in ["", "crash-gone.txt", "../crash-x.txt", "crash-/../x.txt"] {
            fs::write(dir.0.join(NEW_REPORT), name).expect("the temp folder is writable");
            assert_eq!(folder.take_new(), None, "{name}");
        }
    }

    #[test]
    fn only_the_newest_reports_are_kept() {
        let dir = TempDir::new("crash-prune");
        let folder = CrashFolder::new(dir.0.clone());
        fs::write(dir.0.join("quary.log"), "").expect("the temp folder is writable");
        for n in 0..KEPT_REPORTS as u64 + 3 {
            folder
                .write(Timestamp::from_unix_millis(n * 1_000), "report")
                .expect("the temp folder is writable");
        }
        let names = dir.names();
        let reports: Vec<&String> = names.iter().filter(|name| is_report(name)).collect();
        assert_eq!(reports.len(), KEPT_REPORTS);
        assert_eq!(reports[0], "crash-1970-01-01T00-00-03-000Z-00.txt");
        assert!(names.contains(&"quary.log".to_owned()));
    }
}
