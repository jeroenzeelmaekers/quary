use std::fs;
use std::path::PathBuf;

use super::*;
use crate::connection::ConnectionId;

fn entry(at: u64, sql: &str) -> Entry {
    Entry {
        database: Some("shop".to_owned()),
        took_ms: 12,
        rows: Some(3),
        ..Entry::new(Timestamp::from_unix_millis(at), sql)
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
        entries,
        unread: Vec::new(),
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

fn line(at: u64, sql: &str) -> Vec<u8> {
    entry(at, sql).line().expect("an entry is a line").into_bytes()
}

#[test]
fn a_history_cleared_before_it_was_read_stays_empty() {
    let mut ledger = Ledger::default();
    ledger.clear();
    ledger.loaded(Stored {
        unread: b"{\"at\":\"noon\"}\n".to_vec(),
        ..stored(vec![entry(1, "SELECT 1")])
    });
    assert!(ledger.is_empty());
    assert_eq!(ledger.take_write(), Some(Write::Remove));
    assert_eq!(ledger.take_write(), None);
}

#[test]
fn a_run_adds_a_line_and_a_removal_writes_the_rest_again() {
    let mut ledger = Ledger::default();
    ledger.loaded(stored(vec![entry(1, "SELECT 1")]));
    assert_eq!(ledger.take_write(), None);
    ledger.push(entry(2, "SELECT 2"));
    assert_eq!(ledger.take_write(), Some(Write::Append(line(2, "SELECT 2"))));
    let first = ledger.history().search("1").next().map(|record| record.id);
    assert!(ledger.remove(first.expect("the first entry is listed")));
    assert_eq!(ledger.take_write(), Some(Write::Replace(line(2, "SELECT 2"))));
    assert!(!ledger.remove(99));
    assert_eq!(ledger.take_write(), None);
}

#[test]
fn a_write_that_failed_is_made_up_for_by_the_next() {
    let mut ledger = Ledger::default();
    ledger.push(entry(1, "SELECT 1"));
    assert!(matches!(ledger.take_write(), Some(Write::Append(_))));
    ledger.write_failed();
    let first = line(1, "SELECT 1");
    assert_eq!(ledger.take_write(), Some(Write::Replace(first.clone())));
    ledger.write_failed();
    ledger.push(entry(2, "SELECT 2"));
    let both = [first, line(2, "SELECT 2")].concat();
    assert_eq!(ledger.take_write(), Some(Write::Replace(both)));
}

#[test]
fn what_waits_to_be_written_is_never_more_than_the_limits_keep() {
    let mut ledger = Ledger::new(limits(3));
    for n in 0..100 {
        ledger.push(entry(n, &format!("SELECT {n}")));
    }
    let newest = [line(97, "SELECT 97"), line(98, "SELECT 98"), line(99, "SELECT 99")];
    assert_eq!(ledger.take_write(), Some(Write::Append(newest.concat())));

    ledger.push(entry(100, "SELECT 'secret'"));
    ledger.clear();
    assert!(!format!("{ledger:?}").contains("secret"));
    assert_eq!(ledger.take_write(), Some(Write::Remove));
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
                lines = all.iter().filter(|byte| **byte == b'\n').count();
                replaced += 1;
            }
            other => panic!("{other:?}"),
        }
        assert!(lines <= 11);
    }
    assert!((1..=20).contains(&replaced));
}

#[test]
fn reading_a_file_changes_nothing_even_one_over_the_limits_or_without_an_entry() {
    let mut ledger = Ledger::new(limits(2));
    ledger.loaded(stored((0..9).map(|n| entry(n, "SELECT 1")).collect()));
    assert_eq!(ledger.take_write(), None);

    let mut ledger = Ledger::default();
    ledger.loaded(Stored {
        unread: b"not json\n".to_vec(),
        intact: false,
        ..Stored::default()
    });
    assert_eq!(ledger.take_write(), None);
    assert!(ledger.history().is_empty() && !ledger.is_empty());
}

#[test]
fn lines_and_fields_this_version_does_not_know_outlive_a_rewrite() {
    let folder = Folder::new("newer");
    let file = folder.file();
    let known = "{\"at\":1,\"sql\":\"SELECT 1\",\"took_ms\":2,\"plan\":{\"cost\":7}}\n";
    let newer = "{\"at\":\"2030-01-01\",\"sql\":\"SELECT 2\"}\n";
    let cut = "{\"at\":3,\"sq";
    let doomed = line(2, "SELECT 'doomed'");
    let held = [known.as_bytes(), newer.as_bytes(), &doomed, cut.as_bytes()].concat();
    assert_eq!(file.write(&Write::Append(held)), Ok(()));

    let mut ledger = Ledger::default();
    ledger.loaded(file.read().expect("the file reads"));
    assert_eq!(ledger.take_write(), None);
    ledger.push(entry(4, "SELECT 4"));
    let write = ledger.take_write().expect("an entry is new");
    assert!(matches!(write, Write::Append(_)));
    assert_eq!(file.write(&write), Ok(()));
    let read = file.read().expect("the file reads");
    assert_eq!(read.entries.len(), 3);
    assert_eq!(read.unread, format!("{newer}{cut}\n").into_bytes());

    let doomed = ledger.history().search("doomed").next().map(|record| record.id);
    assert!(ledger.remove(doomed.expect("it is listed")));
    let write = ledger.take_write().expect("an entry is gone");
    assert_eq!(file.write(&write), Ok(()));
    let text = fs::read_to_string(file.path()).expect("the file reads");
    assert!(text.contains(known) && text.contains(newer) && text.contains(cut));
    assert!(text.contains("SELECT 4") && !text.contains("doomed"));
}

#[test]
fn the_file_reads_back_what_was_written() {
    let folder = Folder::new("read");
    let file = folder.file();
    let nothing = Stored {
        intact: true,
        ..Stored::default()
    };
    assert_eq!(file.read(), Ok(nothing));
    assert_eq!(file.write(&Write::Append(line(1, "SELECT 1"))), Ok(()));
    assert_eq!(file.write(&Write::Append(line(2, "SELECT 2"))), Ok(()));
    let both = stored(vec![entry(1, "SELECT 1"), entry(2, "SELECT 2")]);
    assert_eq!(file.read(), Ok(both));
    assert_eq!(file.write(&Write::Replace(line(4, "SELECT 4"))), Ok(()));
    assert_eq!(file.read(), Ok(stored(vec![entry(4, "SELECT 4")])));
    assert_eq!(file.write(&Write::Remove), Ok(()));
    assert!(!file.path().exists());
    assert_eq!(file.write(&Write::Remove), Ok(()));
}

#[test]
fn deleting_the_file_deletes_the_partial_copies_a_crash_left_of_it() {
    let folder = Folder::new("partial");
    let (file, other) = (folder.file(), folder.file());
    for file in [&file, &other] {
        file.write(&Write::Append(line(1, "SELECT 1"))).expect("it is written");
        let partial = format!("{}.tmp-1-0", file.path().display());
        fs::write(partial, "SELECT 'secret'").expect("the folder is ours");
    }
    assert_eq!(file.write(&Write::Remove), Ok(()));
    let left = fs::read_dir(folder.0.join("history")).expect("the folder is there");
    assert_eq!(left.count(), 2);
    assert!(other.path().exists());
}

#[cfg(unix)]
#[test]
fn only_its_owner_can_read_the_file_or_open_its_folder() {
    use std::os::unix::fs::PermissionsExt;
    let folder = Folder::new("mode");
    let file = folder.file();
    let inside = file.path().parent().expect("it has a folder");
    let mode = |path: &std::path::Path| fs::metadata(path).expect("it exists").permissions().mode() & 0o777;
    let open_up = || {
        fs::set_permissions(file.path(), fs::Permissions::from_mode(0o644)).expect("it is ours");
        fs::set_permissions(inside, fs::Permissions::from_mode(0o755)).expect("it is ours");
    };
    file.write(&Write::Append(b"one\n".to_vec())).expect("it is written");
    assert_eq!((mode(file.path()), mode(inside)), (0o600, 0o700));
    open_up();
    file.read().expect("the file reads");
    assert_eq!((mode(file.path()), mode(inside)), (0o600, 0o700));
    open_up();
    file.write(&Write::Append(b"two\n".to_vec())).expect("it is written");
    assert_eq!(mode(file.path()), 0o600);
    file.write(&Write::Replace(b"three\n".to_vec())).expect("it is written");
    assert_eq!(mode(file.path()), 0o600);
}
