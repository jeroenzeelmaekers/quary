use std::fs;
use std::path::PathBuf;

use super::*;
use crate::connection::ConnectionId;

fn entry(at: u64, sql: &str) -> Entry {
    Entry {
        at: Timestamp::from_unix_millis(at),
        sql: sql.to_owned(),
        database: Some("shop".to_owned()),
        took_ms: 12,
        rows: Some(3),
        error: None,
        cancelled: false,
    }
}

fn size(sql: &str) -> usize {
    entry(1, sql).line().map_or(0, |line| line.len())
}

fn limits(entries: usize) -> Limits {
    Limits {
        entries,
        ..Limits::default()
    }
}

fn found(history: &History, query: &str) -> Vec<String> {
    history.search(query).map(|record| record.entry.sql.clone()).collect()
}

fn stored(entries: Vec<Entry>) -> Stored {
    let lines: String = entries.iter().filter_map(Entry::line).collect();
    Stored {
        bytes: lines.len(),
        lines: entries.len(),
        entries,
        intact: true,
    }
}

/// A folder of its own for one test, deleted with it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("quary-history-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        Folder(path)
    }

    fn file(&self) -> HistoryFile {
        HistoryFile::new(&self.0, &ConnectionId::generate())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_entry_is_one_line_and_leaves_out_what_does_not_apply() {
    let plain = Entry {
        database: None,
        rows: None,
        ..entry(1, "SELECT 1\nFROM t")
    };
    assert_eq!(
        plain.line().as_deref(),
        Some("{\"at\":1,\"sql\":\"SELECT 1\\nFROM t\",\"took_ms\":12}\n")
    );
}

#[test]
fn the_oldest_entries_go_first_over_the_count() {
    let mut history = History::new(limits(3));
    for n in 0..5 {
        assert!(history.push(entry(n, &format!("SELECT {n}"))).is_some());
    }
    assert_eq!(found(&history, ""), ["SELECT 4", "SELECT 3", "SELECT 2"]);
}

#[test]
fn the_oldest_entries_go_first_over_the_size() {
    let mut history = History::new(Limits {
        bytes: size("SELECT 1") * 2,
        ..Limits::default()
    });
    for n in 0..3 {
        history.push(entry(1, &format!("SELECT {n}")));
    }
    assert_eq!(found(&history, ""), ["SELECT 2", "SELECT 1"]);
    history.push(entry(1, "SELECT 1, 2, 3"));
    assert_eq!(found(&history, ""), ["SELECT 1, 2, 3"]);
}

#[test]
fn a_statement_too_long_to_keep_is_left_out_whole() {
    let mut history = History::new(Limits {
        line: size("SELECT 1"),
        ..Limits::default()
    });
    assert!(history.push(entry(1, "SELECT 1")).is_some());
    assert!(history.push(entry(1, "SELECT 12")).is_none());
    assert_eq!(history.len(), 1);
}

#[test]
fn a_search_finds_every_word_in_any_order_and_case_newest_first() {
    let mut history = History::default();
    for sql in [
        "SELECT * FROM orders",
        "UPDATE Orders SET status = 'paid'",
        "SELECT * FROM products",
        "SELECT 'CAFÉ'",
    ] {
        history.push(entry(1, sql));
    }
    assert_eq!(found(&history, "").len(), 4);
    assert_eq!(
        found(&history, "orders"),
        ["UPDATE Orders SET status = 'paid'", "SELECT * FROM orders"]
    );
    assert_eq!(found(&history, " Orders  select "), ["SELECT * FROM orders"]);
    assert_eq!(found(&history, "café"), ["SELECT 'CAFÉ'"]);
    assert!(found(&history, "invoices").is_empty());
    assert!(found(&history, &"x".repeat(200)).is_empty());
}

#[test]
fn what_the_file_held_comes_before_what_ran_while_it_was_read() {
    let mut ledger = Ledger::new(limits(3));
    ledger.push(entry(9, "SELECT 'new'"));
    ledger.loaded(stored((0..4).map(|n| entry(n, &format!("SELECT {n}"))).collect()));
    assert_eq!(found(ledger.history(), ""), ["SELECT 'new'", "SELECT 3", "SELECT 2"]);
}

#[test]
fn a_history_cleared_before_it_was_read_stays_empty() {
    let mut ledger = Ledger::default();
    ledger.clear();
    ledger.loaded(stored(vec![entry(1, "SELECT 1")]));
    assert!(ledger.history().is_empty());
    assert_eq!(ledger.take_write(), Some(Write::Remove));
    assert_eq!(ledger.take_write(), None);
}

#[test]
fn a_run_adds_a_line_and_a_removal_writes_the_rest_again() {
    let mut ledger = Ledger::default();
    ledger.loaded(stored(vec![entry(1, "SELECT 1")]));
    assert_eq!(ledger.take_write(), None);
    ledger.push(entry(2, "SELECT 2"));
    let line = entry(2, "SELECT 2").line().expect("an entry is a line");
    assert_eq!(ledger.take_write(), Some(Write::Append(line.clone())));
    let first = ledger.history().search("1").next().map(|record| record.id);
    assert!(ledger.remove(first.expect("the first entry is listed")));
    assert_eq!(ledger.take_write(), Some(Write::Replace(line)));
    assert!(!ledger.remove(99));
    assert_eq!(ledger.take_write(), None);
}

#[test]
fn a_write_that_failed_is_made_up_for_by_the_next() {
    let mut ledger = Ledger::default();
    ledger.push(entry(1, "SELECT 1"));
    assert!(matches!(ledger.take_write(), Some(Write::Append(_))));
    ledger.write_failed();
    ledger.push(entry(2, "SELECT 2"));
    let Some(Write::Replace(lines)) = ledger.take_write() else {
        panic!("the file is not written whole");
    };
    assert_eq!(lines.lines().count(), 2);
}

#[test]
fn the_file_is_written_again_once_a_tenth_of_it_was_dropped() {
    let mut ledger = Ledger::new(limits(10));
    let mut lines = 0;
    let mut replaced = 0;
    for n in 0..40 {
        ledger.push(entry(n, "SELECT 1"));
        match ledger.take_write() {
            Some(Write::Append(_)) => lines += 1,
            Some(Write::Replace(all)) => {
                lines = all.lines().count();
                replaced += 1;
            }
            other => panic!("{other:?}"),
        }
        assert!(lines <= 11);
    }
    assert!((1..=20).contains(&replaced));
}

#[test]
fn the_file_reads_back_what_was_written_and_passes_over_broken_lines() {
    let folder = Folder::new("read");
    let file = folder.file();
    assert_eq!(
        file.read(),
        Ok(Stored {
            intact: true,
            ..Stored::default()
        })
    );
    let line = |n| entry(n, &format!("SELECT {n}")).line().expect("an entry is a line");
    assert_eq!(file.write(&Write::Append(line(1))), Ok(()));
    assert_eq!(file.write(&Write::Append("not json\n".into())), Ok(()));
    assert_eq!(file.write(&Write::Append(line(2))), Ok(()));
    let read = file.read().expect("the file reads");
    assert_eq!(read.entries, [entry(1, "SELECT 1"), entry(2, "SELECT 2")]);
    assert_eq!((read.lines, read.intact), (3, true));

    assert_eq!(file.write(&Write::Append("{\"at\":3,\"sq".into())), Ok(()));
    let read = file.read().expect("the file reads");
    assert_eq!((read.entries.len(), read.intact), (2, false));

    assert_eq!(file.write(&Write::Replace(line(4))), Ok(()));
    assert_eq!(file.read().expect("the file reads").entries, [entry(4, "SELECT 4")]);
    assert_eq!(file.write(&Write::Remove), Ok(()));
    assert!(!file.path().exists());
    assert_eq!(file.write(&Write::Remove), Ok(()));
}

#[cfg(unix)]
#[test]
fn only_its_owner_can_read_the_file_or_open_its_folder() {
    use std::os::unix::fs::PermissionsExt;
    let folder = Folder::new("mode");
    let file = folder.file();
    let mode = |path: &std::path::Path| fs::metadata(path).expect("it exists").permissions().mode() & 0o777;
    file.write(&Write::Append("one\n".into())).expect("it is written");
    assert_eq!(mode(file.path()), 0o600);
    assert_eq!(mode(file.path().parent().expect("it has a folder")), 0o700);
    fs::set_permissions(file.path(), fs::Permissions::from_mode(0o644)).expect("it is ours");
    file.write(&Write::Append("two\n".into())).expect("it is written");
    assert_eq!(mode(file.path()), 0o600);
    file.write(&Write::Replace("three\n".into())).expect("it is written");
    assert_eq!(mode(file.path()), 0o600);
}
