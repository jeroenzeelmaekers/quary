use super::test_support::TempDir;
use super::*;

#[test]
fn a_missing_file_reads_as_nothing() {
    let dir = TempDir::new("missing");
    let storage = FileStorage::new(dir.0.join("connections.json"));
    assert_eq!(storage.read(), Ok(None));
}

#[test]
fn write_creates_missing_directories_and_replaces_the_file() {
    let dir = TempDir::new("write");
    let storage = FileStorage::new(dir.0.join("nested/deeper/connections.json"));
    assert_eq!(storage.write(b"first"), Ok(()));
    assert_eq!(storage.read(), Ok(Some(b"first".to_vec())));
    assert_eq!(storage.write(b"second, longer"), Ok(()));
    assert_eq!(storage.read(), Ok(Some(b"second, longer".to_vec())));
    let nested = TempDir(dir.0.join("nested/deeper"));
    assert_eq!(nested.names(), ["connections.json"]);
    std::mem::forget(nested);
}

#[cfg(unix)]
#[test]
fn the_file_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("mode");
    let storage = FileStorage::new(dir.0.join("connections.json"));
    assert_eq!(storage.write(b"{}"), Ok(()));
    let mode = fs::metadata(storage.path())
        .map(|meta| meta.permissions().mode() & 0o777)
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(mode, 0o600);
}

#[test]
fn a_write_that_fails_midway_leaves_the_old_file_and_no_partial_file() {
    let dir = TempDir::new("midway");
    let storage = FileStorage::new(dir.0.join("connections.json"));
    assert_eq!(storage.write(b"the good old contents"), Ok(()));

    let failed = storage.write_with(|file| {
        file.write_all(b"half of the new cont")?;
        Err(io::Error::other("disk full"))
    });

    assert_eq!(failed.map_err(|error| error.to_string()), Err("disk full".to_string()));
    assert_eq!(storage.read(), Ok(Some(b"the good old contents".to_vec())));
    assert_eq!(dir.names(), ["connections.json"]);
}

#[test]
fn a_write_whose_rename_fails_cleans_up_and_reports_the_path() {
    let dir = TempDir::new("rename");
    let target = dir.0.join("connections.json");
    fs::create_dir_all(target.join("occupied")).unwrap_or_else(|error| panic!("{error}"));
    let storage = FileStorage::new(&target);

    let error = storage.write(b"new").err().map(|error| error.to_string());

    let message = error.unwrap_or_default();
    assert!(message.starts_with("could not write "), "{message}");
    assert!(message.contains("connections.json"), "{message}");
    assert_eq!(dir.names(), ["connections.json"]);
    assert!(target.is_dir());
}

#[test]
fn stale_temp_files_from_a_crashed_process_do_not_stop_a_save() {
    let dir = TempDir::new("stale");
    let storage = FileStorage::new(dir.0.join("connections.json"));
    let next = TEMP_FILES.load(Ordering::Relaxed);
    let stale: Vec<PathBuf> = (next..next + 40).map(|number| storage.temp_path(number)).collect();
    for path in &stale {
        fs::write(path, b"left behind").unwrap();
    }

    assert_eq!(storage.write(b"saved"), Ok(()));

    assert_eq!(storage.read(), Ok(Some(b"saved".to_vec())));
    assert!(stale.iter().all(|path| fs::read(path).unwrap() == b"left behind"));
}

#[cfg(unix)]
#[test]
fn a_symlinked_file_is_written_through_not_replaced() {
    let dir = TempDir::new("symlink");
    fs::create_dir_all(dir.0.join("dotfiles")).unwrap();
    fs::create_dir_all(dir.0.join("config")).unwrap();
    let real = dir.0.join("dotfiles/connections.json");
    let link = dir.0.join("config/connections.json");
    fs::write(&real, b"old").unwrap();
    std::os::unix::fs::symlink("../dotfiles/connections.json", &link).unwrap();
    let storage = FileStorage::new(&link);

    assert_eq!(storage.write(b"new"), Ok(()));

    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&real).unwrap(), b"new");
    assert_eq!(storage.read(), Ok(Some(b"new".to_vec())));
    assert_eq!(TempDir(dir.0.join("dotfiles")).forget_names(), ["connections.json"]);
    assert_eq!(TempDir(dir.0.join("config")).forget_names(), ["connections.json"]);

    fs::remove_file(&real).unwrap();
    assert_eq!(storage.write(b"through a dangling link"), Ok(()));
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&real).unwrap(), b"through a dangling link");
}

#[test]
fn set_aside_keeps_the_bytes_under_a_new_name_each_time() {
    let dir = TempDir::new("aside");
    let storage = FileStorage::new(dir.0.join("connections.json"));
    let mut kept = Vec::new();
    for contents in [&b"bad one"[..], b"bad two", b"bad three"] {
        assert_eq!(storage.write(contents), Ok(()));
        let aside = storage.set_aside().unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(fs::read(&aside).ok().as_deref(), Some(contents));
        kept.push(aside);
    }
    assert_eq!(storage.read(), Ok(None));
    kept.sort();
    kept.dedup();
    assert_eq!(kept.len(), 3);
    assert!(
        dir.names()
            .iter()
            .all(|name| name.starts_with("connections.json.corrupt-"))
    );
}

#[test]
fn set_aside_of_a_missing_file_is_an_error() {
    let dir = TempDir::new("aside-missing");
    let storage = FileStorage::new(dir.0.join("connections.json"));
    let message = storage
        .set_aside()
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(message.starts_with("could not set aside "), "{message}");
}

#[test]
fn memory_storage_counts_writes_and_keeps_what_is_set_aside() {
    let storage = MemoryStorage::holding(b"old");
    assert_eq!(storage.read(), Ok(Some(b"old".to_vec())));
    assert!(storage.set_aside().is_ok());
    assert_eq!(storage.read(), Ok(None));
    assert!(storage.set_aside().is_err());
    assert_eq!(storage.write(b"new"), Ok(()));
    assert_eq!(storage.writes(), 1);
    assert_eq!(storage.aside(), [b"old".to_vec()]);
}

fn age(path: &Path, by: Duration) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - by).unwrap();
}

#[test]
fn a_save_removes_only_old_partial_files_of_the_same_document() {
    let dir = TempDir::new("sweep");
    let storage = FileStorage::new(dir.0.join("settings.json"));
    for name in [
        "settings.json.tmp-123-0",
        "settings.json.tmp-123-1",
        "settings.json.tmp-123",
        "settings.json.tmp-12a-1",
        "settings.json.corrupt-1700000000000",
        "ui-state.json.tmp-123-0",
    ] {
        fs::write(dir.0.join(name), b"left behind").unwrap();
        age(&dir.0.join(name), STALE_AFTER * 2);
    }
    age(&dir.0.join("settings.json.tmp-123-1"), STALE_AFTER / 2);

    assert_eq!(storage.write(b"saved"), Ok(()));

    assert_eq!(
        dir.names(),
        [
            "settings.json",
            "settings.json.corrupt-1700000000000",
            "settings.json.tmp-123",
            "settings.json.tmp-123-1",
            "settings.json.tmp-12a-1",
            "ui-state.json.tmp-123-0",
        ]
    );
}

#[cfg(unix)]
#[test]
fn partial_files_are_swept_beside_the_file_a_symlink_names() {
    let dir = TempDir::new("sweep-link");
    fs::create_dir_all(dir.0.join("dotfiles")).unwrap();
    let left = dir.0.join("dotfiles/settings.json.tmp-123-0");
    fs::write(dir.0.join("dotfiles/settings.json"), b"old").unwrap();
    fs::write(&left, b"left behind").unwrap();
    age(&left, STALE_AFTER * 2);
    std::os::unix::fs::symlink("dotfiles/settings.json", dir.0.join("settings.json")).unwrap();

    assert_eq!(FileStorage::new(dir.0.join("settings.json")).write(b"new"), Ok(()));

    assert!(!left.exists());
    assert_eq!(fs::read(dir.0.join("dotfiles/settings.json")).unwrap(), b"new");
}

#[test]
fn only_a_leading_byte_order_mark_is_left_out() {
    assert_eq!(without_byte_order_mark(b"\xef\xbb\xbf{}"), b"{}");
    assert_eq!(without_byte_order_mark(b"{}\xef\xbb\xbf"), b"{}\xef\xbb\xbf");
    assert_eq!(without_byte_order_mark(b""), b"");
}

#[cfg(unix)]
#[test]
fn a_link_into_a_missing_folder_is_an_error_until_the_folder_is_back() {
    let dir = TempDir::new("unmounted");
    let disk = dir.0.join("disk");
    let path = dir.0.join("settings.json");
    std::os::unix::fs::symlink("second-link", &path).unwrap();
    std::os::unix::fs::symlink("disk/settings.json", dir.0.join("second-link")).unwrap();
    let storage = FileStorage::new(&path);

    let message = storage.read().unwrap_err().to_string();
    assert!(message.contains("disk, which is missing"), "{message}");
    assert!(storage.write(b"defaults").is_err());
    assert!(!disk.exists());

    fs::create_dir(&disk).unwrap();
    assert_eq!(storage.read(), Ok(None));
    fs::write(disk.join("settings.json"), b"good").unwrap();
    assert_eq!(storage.read(), Ok(Some(b"good".to_vec())));
    assert_eq!(storage.write(b"new"), Ok(()));
    assert_eq!(fs::read(disk.join("settings.json")).unwrap(), b"new");
    assert_eq!(dir.names(), ["disk", "second-link", "settings.json"]);
}

#[cfg(unix)]
#[test]
fn a_folder_that_links_to_a_missing_one_is_an_error_too() {
    let dir = TempDir::new("unmounted-folder");
    std::os::unix::fs::symlink("disk", dir.0.join("Quary")).unwrap();
    let storage = FileStorage::new(dir.0.join("Quary/settings.json"));

    assert!(storage.read().is_err());
    assert!(storage.write(b"defaults").is_err());

    fs::create_dir(dir.0.join("disk")).unwrap();
    assert_eq!(storage.read(), Ok(None));
    assert_eq!(storage.write(b"new"), Ok(()));
}

#[cfg(unix)]
#[test]
fn setting_aside_a_linked_file_keeps_the_link() {
    let dir = TempDir::new("aside-link");
    fs::create_dir(dir.0.join("dotfiles")).unwrap();
    let real = dir.0.join("dotfiles/settings.json");
    let link = dir.0.join("settings.json");
    fs::write(&real, b"not json").unwrap();
    std::os::unix::fs::symlink("dotfiles/settings.json", &link).unwrap();
    let storage = FileStorage::new(&link);

    let aside = PathBuf::from(storage.set_aside().unwrap());
    assert_eq!(aside.parent(), real.parent());
    assert_eq!(fs::read(&aside).unwrap(), b"not json");
    assert!(link.is_symlink() && !real.exists());

    assert_eq!(storage.write(b"new"), Ok(()));
    assert!(link.is_symlink());
    assert_eq!(fs::read(&real).unwrap(), b"new");
}
