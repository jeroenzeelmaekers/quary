//! The log's lines, and the file that holds them and starts afresh when it is full.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::connection::Timestamp;

use super::{Redacted, create_folder, open_private};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        })
    }
}

/// One line of the log, without its line break.
pub fn line(at: Timestamp, level: Level, message: &Redacted) -> String {
    format!("{} {level} {message}", utc(at))
}

/// `at` as `2026-03-14T09:26:53.589Z`.
pub fn utc(at: Timestamp) -> String {
    let millis = at.unix_millis();
    let (days, rest) = (millis / 86_400_000, millis % 86_400_000);
    let shifted = days + 719_468;
    let (era, of_era) = (shifted / 146_097, shifted % 146_097);
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let from_march = (5 * of_year + 2) / 153;
    let day = of_year - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1_000 % 60,
        rest % 1_000
    )
}

/// `quary.log`, and the full ones before it as `quary.1.log`, `quary.2.log` and so on, the
/// newest first.
#[derive(Clone, Debug)]
pub struct RotatingLog {
    path: PathBuf,
    max_bytes: u64,
    full_files: usize,
}

impl RotatingLog {
    /// A log at `path` that keeps `full_files` files of at most `max_bytes` besides the current one.
    pub fn new(path: PathBuf, max_bytes: u64, full_files: usize) -> RotatingLog {
        RotatingLog {
            path,
            max_bytes,
            full_files,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adds `line`, first moving on to a new file when it would not fit. Copies of the app that
    /// share the log take turns doing so, through a lock on `quary.lock`.
    pub fn append(&self, line: &str) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            create_folder(folder)?;
        }
        let added = line.len() as u64 + 1;
        if self.is_full_for(added) {
            let turn = open_private(
                OpenOptions::new().append(true).create(true),
                &self.path.with_extension("lock"),
            )?;
            turn.lock()?;
            if self.is_full_for(added) {
                self.rotate()?;
            }
        }
        let mut file = open_private(OpenOptions::new().append(true).create(true), &self.path)?;
        file.write_all(format!("{line}\n").as_bytes())
    }

    fn is_full_for(&self, added: u64) -> bool {
        let held = fs::metadata(&self.path).map_or(0, |meta| meta.len());
        held > 0 && held + added > self.max_bytes
    }

    fn full(&self, age: usize) -> PathBuf {
        self.path.with_extension(format!("{age}.log"))
    }

    fn rotate(&self) -> io::Result<()> {
        if self.full_files == 0 {
            return fs::remove_file(&self.path);
        }
        for age in (1..self.full_files).rev() {
            match fs::rename(self.full(age), self.full(age + 1)) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }
        }
        fs::rename(&self.path, self.full(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::test_support::TempDir;

    #[test]
    fn a_line_has_its_time_level_and_message() {
        let at = Timestamp::from_unix_millis(1_700_000_000_123);
        assert_eq!(
            line(at, Level::Warn, &Redacted::fixed("The connection dropped")),
            "2023-11-14T22:13:20.123Z WARN The connection dropped"
        );
    }

    #[test]
    fn dates_hold_at_the_epoch_and_around_leap_days() {
        let cases = [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_400_000, "2000-02-29T00:00:00.000Z"),
            (1_709_164_800_000, "2024-02-29T00:00:00.000Z"),
            (1_709_251_199_999, "2024-02-29T23:59:59.999Z"),
            (1_709_251_200_000, "2024-03-01T00:00:00.000Z"),
            (1_735_689_599_000, "2024-12-31T23:59:59.000Z"),
        ];
        for (millis, expected) in cases {
            assert_eq!(utc(Timestamp::from_unix_millis(millis)), expected);
        }
    }

    #[test]
    fn a_full_log_moves_on_and_only_the_newest_files_stay() {
        let dir = TempDir::new("log-rotate");
        let log = RotatingLog::new(dir.0.join("Logs/quary.log"), 12, 2);
        for line in ["one", "two", "three", "four", "five", "six", "seven", "eight"] {
            log.append(line).expect("the temp folder is writable");
        }
        let read = |name: &str| fs::read_to_string(dir.0.join("Logs").join(name)).expect("the file is there");
        assert_eq!(read("quary.log"), "seven\neight\n");
        assert_eq!(read("quary.1.log"), "five\nsix\n");
        assert_eq!(read("quary.2.log"), "three\nfour\n");
        let files = fs::read_dir(dir.0.join("Logs")).expect("the folder is there").count();
        assert_eq!(files, 4, "three logs and the lock");
    }

    #[test]
    fn two_copies_that_share_a_log_lose_no_line() {
        let dir = TempDir::new("log-shared");
        std::thread::scope(|scope| {
            for copy in ["a", "b"] {
                let log = RotatingLog::new(dir.0.join("quary.log"), 20, 100);
                scope.spawn(move || {
                    for n in 0..50 {
                        log.append(&format!("{copy}{n:02}")).expect("the line is written");
                    }
                });
            }
        });
        let mut lines: Vec<String> = dir
            .names()
            .iter()
            .flat_map(|name| {
                let text = fs::read_to_string(dir.0.join(name)).expect("the file is there");
                text.lines().map(str::to_owned).collect::<Vec<_>>()
            })
            .collect();
        lines.sort();
        let written: Vec<String> = ["a", "b"]
            .iter()
            .flat_map(|copy| (0..50).map(move |n| format!("{copy}{n:02}")))
            .collect();
        assert_eq!(lines, written);
    }

    #[test]
    fn a_line_longer_than_a_file_is_still_written() {
        let dir = TempDir::new("log-long");
        let log = RotatingLog::new(dir.0.join("quary.log"), 4, 0);
        log.append("a long line").expect("the temp folder is writable");
        log.append("another").expect("the temp folder is writable");
        assert_eq!(fs::read_to_string(log.path()).ok().as_deref(), Some("another\n"));
        assert_eq!(dir.names(), ["quary.lock", "quary.log"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_log_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("log-mode");
        let log = RotatingLog::new(dir.0.join("quary.log"), 100, 1);
        log.append("line").expect("the temp folder is writable");
        let mode = fs::metadata(log.path()).map(|meta| meta.permissions().mode() & 0o777);
        assert_eq!(mode.ok(), Some(0o600));
    }
}
