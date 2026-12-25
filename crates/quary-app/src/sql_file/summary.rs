//! What a run is said to have done, in the sheet, on the line above the tabs and to VoiceOver.

use quary_core::grid::thousands;
use quary_core::sql_file::{Changes, End, FileError, Report};

use super::run::Seen;

/// Why a run that goes on after errors did not go on after this one.
const COPY_ENDS: &str =
    "A COPY that fails ends the run, since its connection cannot be used after it, so nothing after it ran.";

fn count(n: u64, noun: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {noun}{s}", thousands(n))
}

/// The counts of a run in flight.
pub fn counts(seen: &Seen) -> String {
    let progress = &seen.progress;
    let mut parts = vec![count(progress.statements, "statement")];
    if progress.rows > 0 {
        parts.push(format!("{} copied", count(progress.rows, "row")));
    }
    if progress.failed > 0 {
        parts.push(count(progress.failed, "error"));
    }
    parts.join(" · ")
}

/// How the run ended, in a few words.
pub fn headline(report: &Report) -> String {
    match &report.end {
        End::Completed if report.failed > 0 => format!("Ran with {}", count(report.failed, "error")),
        End::Completed if report.statements == 0 => "The file holds no statements".into(),
        End::Completed => "The file ran".into(),
        End::Stopped(fault) if fault.line == 0 => "The file did not run".into(),
        End::Stopped(fault) | End::CopyFailed(fault) => format!("Stopped at line {}", thousands(fault.line)),
        End::Cancelled => "Cancelled".into(),
        End::Changed => "The file changed while it ran".into(),
        End::Lost(fault) => format!("The connection was lost at line {}", thousands(fault.line)),
    }
}

fn ran(report: &Report) -> String {
    let statements = count(report.statements, "statement");
    if report.rows > 0 {
        format!("{statements} ran, with {} copied", count(report.rows, "row"))
    } else {
        format!("{statements} ran")
    }
}

/// What the database kept of the run, and why it did not go on when it should have.
pub fn kept(report: &Report) -> String {
    let saved = saved(report);
    match report.end {
        End::CopyFailed(_) => format!("{saved} {COPY_ENDS}"),
        _ => saved,
    }
}

fn saved(report: &Report) -> String {
    match (report.changes, &report.end) {
        (Changes::RolledBack, End::Changed) => "Everything that was read ran, but the file had changed before the \
             COMMIT, so the transaction was rolled back and nothing was saved. Wait until the file is complete, and \
             run it again."
            .into(),
        (changes, End::Changed) => format!(
            "{}. That is everything that was read, and {}. The file changed after it was read, so it can hold more \
             than what ran. Look at what changed before you run it again: what ran would run twice.",
            ran(report),
            if changes == Changes::OpenRolledBack {
                "what the file's last transaction did was rolled back, since it did not reach its COMMIT"
            } else {
                "it is saved"
            }
        ),
        (Changes::RolledBack, _) => "The transaction was rolled back, so nothing was saved.".into(),
        (Changes::Unknown, _) => "The run broke off where a COMMIT can have been in flight, so the transaction can \
             have been saved or not. Look before you run the file again."
            .into(),
        (Changes::OpenRolledBack, _) => format!(
            "{}. The file's own transaction did not reach its COMMIT, so what it did was rolled back.",
            ran(report)
        ),
        (Changes::Kept, End::Lost(_)) => format!(
            "{} before that. The statement in flight can have run or not. Look before you run the file again.",
            ran(report)
        ),
        (Changes::Kept, End::Completed) => format!("{}.", ran(report)),
        (Changes::Kept, _) if report.statements == 0 => "Nothing ran.".into(),
        (Changes::Kept, _) => format!("{} before that, and that work is saved.", ran(report)),
    }
}

/// The errors a run shows: the ones it went on after, then the one that ended it.
pub fn errors(report: &Report) -> Vec<&FileError> {
    let last = match &report.end {
        End::Stopped(fault) | End::CopyFailed(fault) | End::Lost(fault) => Some(fault.as_ref()),
        End::Completed | End::Cancelled | End::Changed => None,
    };
    report.errors.iter().chain(last).collect()
}

/// How many errors were counted and not listed.
pub fn unlisted(report: &Report) -> Option<String> {
    let more = report.failed.saturating_sub(report.errors.len() as u64);
    (more > 0).then(|| format!("{} not listed", count(more, "more error")))
}

/// Where an error is.
pub fn place(error: &FileError) -> Option<String> {
    (error.line > 0).then(|| {
        format!(
            "Line {} · statement {}",
            thousands(error.line),
            thousands(error.statement)
        )
    })
}

pub fn announcement(name: &str, report: &Report) -> String {
    format!("{name}: {}. {}", headline(report), kept(report))
}

#[cfg(test)]
mod tests {
    use quary_core::error::DbError;
    use quary_core::sql_file::Progress;

    use super::*;

    fn report(end: End, changes: Changes) -> Report {
        Report {
            end,
            changes,
            statements: 1_204,
            failed: 0,
            rows: 0,
            errors: Vec::new(),
            held: 0,
        }
    }

    fn fault(line: u64) -> Box<FileError> {
        Box::new(FileError {
            statement: 1_205,
            line,
            text: "INSERT INTO t".into(),
            error: DbError::new("it failed"),
        })
    }

    #[test]
    fn a_run_in_flight_counts_what_there_is_to_count() {
        let seen = |statements, failed, rows| Seen {
            progress: Progress {
                statements,
                failed,
                rows,
                ..Progress::default()
            },
            total: None,
        };
        assert_eq!(counts(&seen(1, 0, 0)), "1 statement");
        assert_eq!(
            counts(&seen(1_204, 2, 25_000)),
            "1,204 statements · 25,000 rows copied · 2 errors"
        );
    }

    #[test]
    fn each_end_says_what_was_saved() {
        let done = report(End::Completed, Changes::Kept);
        assert_eq!(headline(&done), "The file ran");
        assert_eq!(kept(&done), "1,204 statements ran.");
        let stopped = report(End::Stopped(fault(9_120)), Changes::Kept);
        assert_eq!(headline(&stopped), "Stopped at line 9,120");
        assert_eq!(
            kept(&stopped),
            "1,204 statements ran before that, and that work is saved."
        );
        let whole = report(End::Stopped(fault(3)), Changes::RolledBack);
        assert!(kept(&whole).contains("nothing was saved"));
        let lost = report(End::Lost(fault(3)), Changes::Kept);
        assert!(kept(&lost).contains("can have run or not"));
        let unknown = report(End::Lost(fault(3)), Changes::Unknown);
        assert!(kept(&unknown).contains("saved or not"));
        let copy = report(End::CopyFailed(fault(3)), Changes::Kept);
        assert_eq!(headline(&copy), "Stopped at line 3");
        assert!(kept(&copy).starts_with("1,204 statements ran before that") && kept(&copy).ends_with(COPY_ENDS));
        let changed = report(End::Changed, Changes::Kept);
        assert_eq!(headline(&changed), "The file changed while it ran");
        let said = kept(&changed);
        assert!(said.starts_with("1,204 statements ran. That is everything that was read, and it is saved."));
        assert!(said.contains("would run twice") && !said.contains("did not run"));
        let half_open = kept(&report(End::Changed, Changes::OpenRolledBack));
        assert!(half_open.contains("last transaction did was rolled back") && !half_open.contains("is saved"));
        let whole = kept(&report(End::Changed, Changes::RolledBack));
        assert!(whole.contains("nothing was saved") && !whole.contains("twice"));
        let open = report(End::Completed, Changes::OpenRolledBack);
        assert!(kept(&open).contains("rolled back"));
        let refused = Report::not_started(DbError::new("connection refused"));
        assert_eq!(
            (headline(&refused).as_str(), kept(&refused).as_str()),
            ("The file did not run", "Nothing ran.")
        );
    }

    #[test]
    fn the_error_that_ended_the_run_comes_after_the_ones_before_it() {
        let mut lost = report(End::Lost(fault(9)), Changes::Kept);
        lost.errors.push(*fault(3));
        lost.failed = 12;
        let lines: Vec<u64> = errors(&lost).iter().map(|error| error.line).collect();
        assert_eq!(lines, [3, 9]);
        assert_eq!(unlisted(&lost).as_deref(), Some("11 more errors not listed"));
        assert_eq!(place(&lost.errors[0]).as_deref(), Some("Line 3 · statement 1,205"));
    }
}
