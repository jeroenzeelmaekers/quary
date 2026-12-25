//! Renders every scene headless, in light and dark, and compares it with its reference PNG in
//! `crates/quary-app/snapshots/`. `UPDATE_SNAPSHOTS=1` instead writes the references
//! that are missing or differ.
//! `docs/development.md` ("Snapshots") describes the loop.

#![allow(clippy::expect_used)]

mod support;

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use support::image::{Image, compare};
use support::tree::{Node, Tree};

const SCENES: [&str; 129] = [
    "demo",
    "table",
    "table-loading",
    "table-failed",
    "table-empty",
    "structure",
    "structure-triggers",
    "structure-view",
    "structure-loading",
    "structure-failed",
    "structure-stale",
    "structure-empty",
    "structure-long",
    "filter",
    "filter-several",
    "filter-closed",
    "filter-sql",
    "filter-error",
    "grid-range",
    "grid-rows",
    "grid-column",
    "table-sorted",
    "grid-header-menu",
    "grid-menu",
    "cell-editing",
    "cell-edited",
    "cell-read-only",
    "commit-preview",
    "commit-discard",
    "commit-running",
    "commit-refused",
    "commit-conflict",
    "commit-unknown",
    "commit-close",
    "rows-added",
    "rows-deleted",
    "rows-mixed",
    "cells-pasted",
    "paste-refused",
    "paste-splitting",
    "paste-adding",
    "cell-boolean",
    "cell-choosing",
    "cell-refused",
    "cell-reference",
    "cell-large",
    "sidebar",
    "sidebar-loading",
    "sidebar-filtered",
    "sidebar-no-match",
    "sidebar-large",
    "no-tables",
    "query",
    "query-no-rows",
    "running",
    "capped",
    "save-failed",
    "results",
    "messages",
    "error-position",
    "transaction",
    "definition",
    "definition-changed",
    "definition-reconnected",
    "definition-refused",
    "definition-new",
    "suggest-tables",
    "suggest-columns",
    "suggest-join",
    "history",
    "history-search",
    "history-empty",
    "history-clear",
    "sql-file",
    "sql-file-production",
    "sql-file-running",
    "sql-file-hidden",
    "sql-file-errors",
    "sql-file-copy",
    "sql-file-stopped",
    "tabs",
    "tab-overflow",
    "close-tab",
    "workspace-local",
    "workspace-production",
    "workspace-long-name",
    "connection-info",
    "close-window",
    "quit",
    "close-tab-transaction",
    "close-window-transactions",
    "committing",
    "not-committed",
    "disconnect",
    "disconnect-unconfirmed",
    "connecting",
    "from-url",
    "unreachable",
    "connecting-tunnel",
    "connecting-schema",
    "connecting-cancelled",
    "unreachable-query",
    "reconnecting",
    "connection-lost",
    "failed",
    "gallery",
    "cells",
    "welcome",
    "welcome-empty",
    "welcome-first-run",
    "welcome-search",
    "crash-report",
    "connection-new",
    "connection-edit",
    "connection-details",
    "connection-invalid",
    "connection-testing",
    "connection-passed",
    "connection-failed",
    "connection-ssh",
    "connection-url",
    "transfer-export",
    "transfer-conflict",
    "transfer-conflicts",
    "transfer-imported",
    "transfer-refused",
    "settings-appearance",
    "settings-editor",
    "settings-data",
];
const THEMES: [&str; 2] = ["light", "dark"];

/// The settings window's own size: its scenes draw at it, not at the main window's.
fn size(scene: &str) -> &'static [&'static str] {
    if scene.starts_with("settings-") {
        &["--size", "600x440"]
    } else {
        &[]
    }
}

fn references() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("snapshots")
}

fn output() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .map_or_else(|| PathBuf::from("target"), PathBuf::from)
        .join("snapshots")
}

fn updating() -> bool {
    std::env::var_os("UPDATE_SNAPSHOTS").is_some_and(|v| v != "0" && !v.is_empty())
}

static CAPTURES: AtomicUsize = AtomicUsize::new(0);

/// A path under `target/snapshots/<dir>/` that no other capture, in this run or another, writes.
fn private_path(dir: &str, name: &str, extension: &str) -> PathBuf {
    let dir = output().join(dir);
    std::fs::create_dir_all(&dir).expect("the snapshot directory is writable");
    let capture = CAPTURES.fetch_add(1, Ordering::Relaxed);
    dir.join(format!("{name}-{}-{capture}.{extension}", std::process::id()))
}

/// Runs the quary binary with `args` and `--tree` to a private file, and returns the tree's JSON.
fn capture_tree(dir: &str, name: &str, args: &[&OsStr]) -> String {
    let path = private_path(dir, name, "json");
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_quary"))
        .args(args)
        .arg("--tree")
        .arg(&path)
        .status()
        .expect("the quary binary runs");
    assert!(status.success(), "capturing {name} failed: {status}");
    let json = std::fs::read_to_string(&path).expect("the tree was written");
    std::fs::remove_file(&path).expect("the private tree can be removed");
    json
}

/// The element tree of `scene` in `theme`, as JSON, rendered by this caller alone.
fn tree_json(scene: &str, theme: &str) -> String {
    let mut args = ["--scene", scene, "--theme", theme, "--settle"]
        .map(OsStr::new)
        .to_vec();
    args.extend(size(scene).iter().map(OsStr::new));
    capture_tree("trees", &format!("{scene}-{theme}"), &args)
}

fn scene_tree(scene: &str, theme: &str) -> Tree {
    Tree::parse(&tree_json(scene, theme))
}

/// Renders `scene` in `theme` to `target/snapshots/actual/`, which only the comparison writes.
fn render(scene: &str, theme: &str) -> PathBuf {
    let dir = output().join("actual");
    std::fs::create_dir_all(&dir).expect("the snapshot directory is writable");
    let name = format!("{scene}-{theme}");
    let png = dir.join(format!("{name}.png"));
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_quary"))
        .args(["--scene", scene, "--theme", theme, "--settle"])
        .args(size(scene))
        .arg("--snap")
        .arg(&png)
        .arg("--tree")
        .arg(dir.join(format!("{name}.json")))
        .status()
        .expect("the quary binary runs");
    assert!(status.success(), "rendering {name} failed: {status}");
    png
}

/// Replays `tests/scripts/<script>.json` on `scene` and reads the tree once it has settled.
fn play(scene: &str, script: &str) -> Tree {
    play_at_size(scene, script, "1180x720")
}

/// [`play`] in a window of `size`, `WxH` points.
fn play_at_size(scene: &str, script: &str, size: &str) -> Tree {
    Tree::parse(&play_json(scene, script, size))
}

fn play_json(scene: &str, script: &str, size: &str) -> String {
    let steps = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/scripts")
        .join(format!("{script}.json"));
    let args = [
        OsStr::new("--scene"),
        OsStr::new(scene),
        OsStr::new("--size"),
        OsStr::new(size),
        OsStr::new("--settle"),
        OsStr::new("--at"),
        OsStr::new("3"),
        OsStr::new("--script"),
        steps.as_os_str(),
    ];
    capture_tree("scripted", script, &args)
}

/// The workspace's tabs, in order, and the one selected.
fn tabs(tree: &Tree) -> (Vec<String>, Option<String>) {
    strip_tabs(tree, "tabs")
}

/// The tabs of the strip keyed `strip`, in order, and the one selected.
fn strip_tabs(tree: &Tree, strip: &str) -> (Vec<String>, Option<String>) {
    let Some(strip) = tree.by_key(strip) else {
        return (Vec::new(), None);
    };
    let within = Tree::parse(&strip.to_string());
    let tabs: Vec<&Node> = within.nodes().into_iter().filter(|n| n["role"] == "tab").collect();
    let names = tabs
        .iter()
        .filter_map(|n| n["name"].as_str())
        .map(str::to_owned)
        .collect();
    let selected = tabs
        .iter()
        .find(|n| {
            n["states"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s == "selected"))
        })
        .and_then(|n| n["name"].as_str())
        .map(str::to_owned);
    (names, selected)
}

fn check(scene: &str, theme: &str) -> Result<(), String> {
    let name = format!("{scene}-{theme}");
    let actual = Image::read(&render(scene, theme))?;
    let reference = references().join(format!("{name}.png"));
    if updating() {
        std::fs::create_dir_all(references()).map_err(|e| e.to_string())?;
        return actual.update(&reference).map(|_| ());
    }
    if !reference.exists() {
        return Err(format!(
            "{name}: no reference at {}; run `UPDATE_SNAPSHOTS=1 scripts/check snapshots`",
            reference.display()
        ));
    }
    let expected = Image::read(&reference)?;
    let diff = compare(&expected, &actual);
    if diff.passes() {
        return Ok(());
    }
    let out = output().join("diff").join(format!("{name}.png"));
    std::fs::create_dir_all(output().join("diff")).map_err(|e| e.to_string())?;
    if let Some(image) = &diff.image {
        image.write(&out)?;
    }
    Err(format!("{name}: {diff}; diff image at {}", out.display()))
}

#[test]
fn every_scene_matches_its_snapshot_in_light_and_dark() {
    let failures: Vec<String> = SCENES
        .iter()
        .flat_map(|scene| THEMES.map(|theme| check(scene, theme)))
        .filter_map(Result::err)
        .collect();
    assert!(failures.is_empty(), "snapshots differ:\n{}", failures.join("\n"));
}

/// The pixels of `scene` in `theme`, rendered by this caller alone.
fn pixels(scene: &str, theme: &str) -> Image {
    let png = private_path("repeated", &format!("{scene}-{theme}"), "png");
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_quary"))
        .args(["--scene", scene, "--theme", theme, "--settle", "--snap"])
        .arg(&png)
        .status()
        .expect("the quary binary runs");
    assert!(status.success(), "rendering {scene}-{theme} failed: {status}");
    let image = Image::read(&png).expect("the render is a PNG");
    std::fs::remove_file(&png).expect("the private render can be removed");
    image
}

#[test]
fn the_gallery_renders_the_same_pixels_every_time() {
    for theme in THEMES {
        assert!(
            pixels("gallery", theme) == pixels("gallery", theme),
            "two renders of the {theme} gallery differ"
        );
    }
}

#[test]
fn the_demo_scene_shows_the_order_lines_table_with_a_frozen_run_time() {
    let tree = scene_tree("demo", "light");
    let status = tree.by_key("status").expect("the status line is drawn");
    assert!(tree.text_within(status).contains("12 ms"));
    assert!(tree.by_key("table/public.order_lines").is_some());
    assert!(tree.by_role("table").is_some() || tree.by_role("grid").is_some());
}

#[test]
fn the_sql_file_scenes_offer_follow_and_report_a_run() {
    let tree = scene_tree("sql-file", "light");
    assert!(tree.by_text("Run “shop.sql”?").is_some());
    assert!(tree.by_text("Use a single transaction").is_some());
    assert!(tree.by_key("sql-file/run").is_some());
    let tree = scene_tree("sql-file-production", "light");
    let place = tree.by_key("sql-file/place").expect("the connection is named");
    assert!(tree.text_within(place).contains("Shop · demo"));
    assert!(tree.text_within(place).contains("Production"));
    let tree = scene_tree("sql-file-running", "light");
    let progress = tree.by_role("progress-indicator").expect("the progress is drawn");
    let said = tree.text_within(progress);
    assert!(said.contains("2,404,112 rows copied"), "{said}");
    assert!(tree.by_key("sql-file/cancel").is_some());
    let tree = scene_tree("sql-file-hidden", "light");
    assert!(tree.by_role("dialog").is_none());
    let line = tree.by_key("sql-file/line").expect("the line is drawn");
    assert!(tree.text_within(line).contains("shop.sql: 42%"));
    assert!(tree.text_within(line).contains("Shop · demo"));
    let tree = scene_tree("sql-file-errors", "light");
    let errors = tree.by_key("sql-file/errors").expect("the errors are listed");
    assert!(tree.text_within(errors).contains("Line 90,417 · statement 41"));
    let tree = scene_tree("sql-file-copy", "light");
    assert!(tree.by_text("Stopped at line 90,417").is_some());
    let tree = scene_tree("sql-file-stopped", "light");
    assert!(tree.by_text("Stopped at line 212").is_some());
}

/// The text of the table tab's row range in its bottom bar.
fn range(tree: &Tree) -> String {
    let range = tree.by_key("range").expect("the row range is drawn");
    tree.text_within(range)
}

#[test]
fn the_table_scenes_show_a_page_loading_failing_and_empty() {
    let tree = scene_tree("table", "light");
    assert_eq!(range(&tree), "rows 1,001–2,000 of ~60K");
    assert!(status_line(&tree).contains("14 columns · 12 ms"));
    assert!(tree.by_text("1001").is_some(), "the second page's first row is drawn");
    assert!(tree.by_key("table.count").is_some());
    let unstable = tree
        .by_key("unstable")
        .expect("a keyless table without a total order says so");
    assert!(tree.text_within(unstable).contains("pages may repeat or skip rows"));
    let tree = scene_tree("table-loading", "dark");
    assert_eq!(range(&tree), "Loading page 2…");
    assert!(tree.by_text("SKU-21617").is_some(), "the page before stays on screen");
    let tree = scene_tree("table-failed", "light");
    assert!(tree.by_text("The page could not be loaded").is_some());
    let detail = tree.by_key("detail").expect("the error detail is drawn");
    assert!(tree.text_within(detail).contains("statement timeout"));
    assert!(tree.by_key("retry").is_some());
    let tree = scene_tree("table-empty", "light");
    assert!(tree.by_text("This table has no rows").is_some());
    assert_eq!(range(&tree), "no rows");
    assert!(tree.by_key("next-action").is_some(), "an empty table can be read again");
}

#[test]
fn the_filter_scenes_show_the_bar_its_error_and_what_stands_for_it() {
    let tree = scene_tree("filter", "light");
    let bar = tree.by_key("filter-bar").expect("the bar is open");
    assert!(tree.text_within(bar).contains("Apply"));
    assert!(tree.by_text("1 active filter").is_none(), "the bar says it already");
    let tree = scene_tree("filter-closed", "light");
    assert!(tree.by_key("filter-bar").is_none());
    assert!(tree.by_text("3 active filters").is_some());
    let tree = scene_tree("filter-sql", "dark");
    let own = tree.by_key("filter-own-sql").expect("the SQL is marked as the user's");
    assert!(tree.text_within(own).contains("read-only"));
    let tree = scene_tree("filter-error", "light");
    let error = tree
        .by_key("filter-error")
        .expect("the server's error is under the bar");
    assert!(tree.text_within(error).contains("does not exist"));
    assert!(tree.by_text("SKU-21617").is_some(), "the rows of before stay on screen");
}

#[test]
fn a_sorted_header_says_its_direction_and_place_and_its_menu_sorts() {
    let tree = scene_tree("table-sorted", "light");
    for header in [
        "product, sorted ascending, number 1",
        "quantity, sorted descending, number 2",
    ] {
        assert!(tree.by_text(header).is_some(), "{header}");
    }
    let menu = scene_tree("grid-header-menu", "light");
    for command in ["table.sort_ascending", "table.sort_descending", "table.clear_sort"] {
        let key = format!("grid-menu/{command}");
        assert!(menu.by_key(&key).is_some(), "{key} is not drawn");
    }
}

#[test]
fn a_table_opened_from_the_sidebar_pages_forward_and_back() {
    let tree = play("demo", "table-paging");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "orders"]);
    assert_eq!(selected.as_deref(), Some("orders"));
    assert_eq!(range(&tree), "rows 1,001–2,000 of 25,000");
    assert!(
        tree.by_key("unstable").is_none(),
        "a table with a key pages in a stable order"
    );
}

/// The keys, in order of the rows, of the drawn rows that hold an element keyed `part`.
fn rows_with(dump: &str, part: &str) -> Vec<usize> {
    let dump: serde_json::Value = serde_json::from_str(dump).expect("the tree is JSON");
    let elements = dump["elements"].as_array().expect("the tree lists its elements");
    let mut rows: Vec<usize> = elements
        .iter()
        .filter(|e| e["key"] == part)
        .filter_map(|e| e["path"].as_str()?.rsplit('/').nth(1)?.parse().ok())
        .collect();
    rows.sort_unstable();
    rows
}

/// The cells that hold an element keyed `part`, by row and the id of their column, in order.
fn cells_with(dump: &str, part: &str) -> Vec<(usize, String)> {
    let dump: serde_json::Value = serde_json::from_str(dump).expect("the tree is JSON");
    let elements = dump["elements"].as_array().expect("the tree lists its elements");
    let mut cells: Vec<(usize, String)> = elements
        .iter()
        .filter(|e| e["key"] == part)
        .filter_map(|e| {
            let mut path = e["path"].as_str()?.split('/').skip_while(|key| *key != "rows").skip(1);
            Some((path.next()?.parse().ok()?, path.next()?.to_owned()))
        })
        .collect();
    cells.sort_unstable();
    cells
}

#[test]
fn the_selection_scenes_mark_the_selected_rows_and_the_active_cell() {
    let range = tree_json("grid-range", "light");
    assert_eq!(rows_with(&range, "selected-cells"), [3, 4, 5, 6, 7]);
    assert_eq!(rows_with(&range, "active-cell"), [7]);
    let rows = tree_json("grid-rows", "light");
    assert_eq!(rows_with(&rows, "selected-cells"), [2, 3, 4]);
    assert_eq!(rows_with(&rows, "active-cell"), [2]);
    let column = tree_json("grid-column", "light");
    assert!(rows_with(&column, "selected-cells").len() > 10);
    assert_eq!(rows_with(&column, "active-cell"), [0]);
    let menu = scene_tree("grid-menu", "light");
    for command in [
        "cell.edit",
        "cell.paste",
        "cell.set_null",
        "grid.copy",
        "grid.copy_csv",
        "grid.copy_headers",
        "grid.select_column",
    ] {
        let key = format!("grid-menu/{command}");
        assert!(menu.by_key(&key).is_some(), "{key} is not drawn");
    }
}

#[test]
fn the_editing_scenes_show_the_editor_the_edits_and_why_there_are_none() {
    let tree = scene_tree("cell-editing", "light");
    assert!(tree.by_key("cell-input").is_some(), "the editor is not drawn");
    let edited = tree.by_key("edited").expect("the bottom bar counts the edits");
    assert_eq!(tree.text_within(edited), "1 row changed, not committed");
    let dump = tree_json("cell-edited", "dark");
    for mark in ["edited-cell", "edited-bar"] {
        assert_eq!(
            cells_with(&dump, mark),
            [(1, "c4"), (3, "c3"), (4, "c5"), (6, "c2"), (7, "c4")].map(|(row, column)| (row, column.to_owned())),
            "{mark}"
        );
    }
    let tree = Tree::parse(&dump);
    let names: Vec<&str> = tree.nodes().into_iter().filter_map(|n| n["name"].as_str()).collect();
    for start in ["Standing desk", "null value", "empty text", "default value"] {
        let start = format!("{start}, changed from ");
        let read = names
            .iter()
            .any(|name| name.starts_with(&start) && name.ends_with(", not committed"));
        assert!(read, "no cell reads \"{start}…\"");
    }
    let tree = scene_tree("cell-read-only", "light");
    let refused = tree.by_key("edit-refused").expect("the bottom bar says why");
    assert!(tree.text_within(refused).starts_with("Read-only: "));
    assert!(tree.by_key("cell-input").is_none());
}

#[test]
fn the_commit_scenes_show_what_can_be_done_about_the_edits() {
    for (scene, keys) in [
        ("commit-preview", &["preview/sql", "preview/copy", "preview/commit"][..]),
        ("commit-discard", &["discard/row-2", "discard/revert-1", "discard/all"]),
        ("commit-running", &["commit-strip", "table.stop_commit"]),
        ("commit-refused", &["commit-strip", "refused-row", "table.show_refused"]),
        (
            "commit-conflict",
            &["commit-strip", "table.keep_mine", "table.use_theirs"],
        ),
        ("commit-unknown", &["commit-strip", "table.compare", "table.discard"]),
        ("commit-close", &["confirm/commit", "confirm/close"]),
    ] {
        let tree = scene_tree(scene, "light");
        for key in keys {
            assert!(tree.by_key(key).is_some(), "{scene} does not draw {key}");
        }
    }
    for (scene, said) in [
        ("commit-refused", "value too long"),
        (
            "commit-conflict",
            "theirs Standing desk, oak, mine Standing desk, walnut",
        ),
        ("commit-unknown", "may or may not be saved"),
    ] {
        let tree = scene_tree(scene, "light");
        let strip = tree.by_key("commit-strip").expect("the strip is drawn");
        let text = tree.text_within(strip).to_lowercase();
        assert!(text.contains(&said.to_lowercase()), "{scene}: {text}");
    }
    let unknown = scene_tree("commit-unknown", "light");
    let bar = unknown.by_key("edited").expect("the bar counts the rows");
    assert_eq!(unknown.text_within(bar), "3 rows changed, not confirmed");
}

#[test]
fn the_row_scenes_mark_new_and_deleted_rows_and_say_how_many_there_are() {
    let marked = |dump: &str, bar: &str| -> Vec<usize> {
        let cells = cells_with(dump, bar).into_iter();
        cells
            .inspect(|(_, column)| assert_eq!(column, "#", "{bar}"))
            .map(|(row, _)| row)
            .collect()
    };
    let expected: [(&str, &[usize], &[usize], &str); 3] = [
        ("rows-added", &[10, 11], &[], "2 rows added, not committed"),
        ("rows-deleted", &[], &[2, 3, 4, 7], "4 rows deleted, not committed"),
        (
            "rows-mixed",
            &[10, 11],
            &[3],
            "2 rows added, 1 deleted, 1 changed, not committed",
        ),
    ];
    for (scene, new, deleted, counts) in expected {
        let dump = tree_json(scene, "light");
        assert_eq!(marked(&dump, "new-bar"), new, "{scene}");
        assert_eq!(marked(&dump, "deleted-bar"), deleted, "{scene}");
        let tree = Tree::parse(&dump);
        let edited = tree.by_key("edited").expect("the bottom bar counts the rows");
        assert_eq!(tree.text_within(edited), counts);
        let names: Vec<&str> = tree.nodes().into_iter().filter_map(|n| n["name"].as_str()).collect();
        for (rows, end) in [(new, ", new, not committed"), (deleted, ", deleted, not committed")] {
            let is_read = names.iter().any(|name| name.ends_with(end));
            assert_eq!(is_read, !rows.is_empty(), "{scene}: {end}");
        }
        assert!(tree.by_key("row.add").is_some(), "{scene}: the button is not drawn");
    }
    let tree = scene_tree("rows-mixed", "dark");
    let refused = tree
        .by_key("edit-refused")
        .expect("the bottom bar says what is repeated");
    assert!(tree.text_within(refused).contains("\"id\", which has to be unique"));
}

#[test]
fn the_paste_scenes_show_what_was_pasted_refused_or_asked() {
    let dump = tree_json("cells-pasted", "light");
    let pasted: Vec<(usize, String)> = (2..5)
        .flat_map(|row| (3..6).map(move |column| (row, format!("c{column}"))))
        .collect();
    assert_eq!(cells_with(&dump, "edited-bar"), pasted);
    assert_eq!(rows_with(&dump, "selected-cells"), [2, 3, 4]);
    let tree = Tree::parse(&dump);
    let said = tree.by_key("edit-refused").expect("the bottom bar says what is empty");
    assert!(tree.text_within(said).contains("NULL in \"unit_price\""));
    let tree = scene_tree("paste-refused", "dark");
    let faults = tree.by_key("paste/faults").expect("the sheet lists the faults");
    let faults = tree.text_within(faults);
    assert!(faults.contains("Pasted row 2: \"id\" cannot be empty"), "{faults}");
    assert!(faults.contains("Pasted row 3: the row of the table is marked for deletion"));
    let tree = scene_tree("paste-splitting", "light");
    for (key, says) in [("paste/lines", "1 Column"), ("paste/csv", "2 Columns")] {
        let button = tree.by_key(key).expect("both readings are offered");
        assert!(tree.text_within(button).contains(says), "{key}");
    }
    let tree = scene_tree("paste-adding", "light");
    for key in ["paste/cancel", "paste/confirm"] {
        assert!(tree.by_key(key).is_some(), "{key} is not drawn");
    }
}

#[test]
fn the_scenes_of_typed_cells_list_the_values_or_say_why_a_text_is_none() {
    let listed = |scene: &str| {
        let tree = scene_tree(scene, "light");
        (0..5)
            .filter(|at| tree.by_key(&format!("cell-choices-option-{at}")).is_some())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed("cell-boolean"), [0, 1, 2]);
    assert_eq!(listed("cell-choosing"), [2, 3], "both enterprise plans start with ent");
    let tree = scene_tree("cell-refused", "light");
    let refused = tree.by_key("edit-refused").expect("the bottom bar says why");
    assert!(tree.text_within(refused).contains("This is not a number"));
    assert!(tree.by_key("cell-input").is_some(), "the editor stays open");
    let edited = tree.by_key("edited").expect("the bottom bar counts the edits");
    assert_eq!(tree.text_within(edited), "3 rows changed, not committed");
    let json = tree_json("cell-reference", "light");
    let tree = Tree::parse(&json);
    for (key, name) in [(1, "Ada"), (2, "Grace"), (3, "Alan")] {
        let option = tree.by_key(&format!("cell-choices-option-{key}"));
        assert!(option.is_some(), "the account {key} is listed");
        assert!(
            json.contains(&format!("\"{name}\"")),
            "the account {key} is named {name}"
        );
    }
    let tree = scene_tree("cell-large", "light");
    let problem = tree.by_key("large-cell-problem").expect("the footer says why");
    assert!(tree.text_within(problem).contains("Not JSON at line 4"));
}

#[test]
fn the_larger_editor_and_the_box_of_a_foreign_key_fit_the_smallest_window() {
    let window = [0.0, 0.0, 720.0, 420.0];
    let dialog: &[&str] = &[
        "large-cell-input",
        "large-cell-problem",
        "large-cell/cancel",
        "large-cell/done",
    ];
    let list: &[&str] = &["cell-input", "cell-choices-option-1"];
    for (scene, keys) in [("cell-large", dialog), ("cell-reference", list)] {
        let args = ["--scene", scene, "--size", "720x420", "--settle"].map(OsStr::new);
        let json = capture_tree("trees", &format!("{scene}-small"), &args);
        for key in keys {
            let rect = rect(&json, key);
            let is_inside = within(rect, window) && rect[1] >= 0.0 && rect[1] + rect[3] <= window[3];
            assert!(is_inside, "{scene}: {key} leaves the window: {rect:?}");
        }
    }
}

#[test]
fn keys_move_and_extend_the_selection_of_a_focused_grid() {
    let dump = play_json("demo", "grid-keys", "1180x720");
    assert_eq!(rows_with(&dump, "active-cell"), [2]);
    assert_eq!(rows_with(&dump, "selected-cells"), [2, 3, 4]);
}

#[test]
fn the_structure_scene_lists_every_kind_of_object_and_marks_an_invalid_index() {
    let tree = scene_tree("structure", "light");
    for section in [
        "columns",
        "indexes",
        "foreign-keys",
        "referenced-by",
        "checks",
        "triggers",
    ] {
        assert!(
            tree.by_key(&format!("section/{section}")).is_some(),
            "no {section} section"
        );
    }
    let facts = tree.by_key("structure-facts").expect("the header is drawn");
    assert!(tree.text_within(facts).contains("~25,000 rows · 4.2 MB · 6 columns"));
    let indexes = tree.by_key("section/indexes").expect("the indexes are drawn");
    assert!(tree.text_within(indexes).contains("unique, invalid"));
    assert!(tree.by_key("structure.copy_create").is_some());
    assert!(tree.by_key("range").is_none(), "the rows are behind the structure");
    let tree = scene_tree("structure-triggers", "dark");
    assert!(tree.by_text("No indexes").is_some());
    let triggers = tree.by_key("section/triggers").expect("the triggers are drawn");
    assert!(
        tree.text_within(triggers)
            .contains("after insert or delete or truncate")
    );
}

#[test]
fn the_structure_scenes_show_a_view_loading_failing_empty_and_very_long() {
    let tree = scene_tree("structure-view", "light");
    let definition = tree.by_key("section/definition").expect("the definition is drawn");
    assert!(tree.text_within(definition).contains("GROUP BY order_id;"));
    assert!(
        tree.by_key("section/indexes").is_none(),
        "a view shows only what it has"
    );
    let tree = scene_tree("structure-loading", "light");
    assert!(tree.by_text("Loading the structure…").is_some());
    let tree = scene_tree("structure-failed", "dark");
    assert!(tree.by_text("The structure could not be read").is_some());
    assert!(tree.by_text("permission denied for schema public").is_some());
    assert!(tree.by_key("structure-retry").is_some());
    let tree = scene_tree("structure-stale", "light");
    let refused = "The structure could not be read again: the server closed the connection";
    assert!(tree.by_text(refused).is_some());
    assert!(tree.by_key("structure-retry").is_some());
    assert!(tree.by_key("section/columns").is_some(), "what was read stays");
    let copy = tree.by_key("structure.copy_create").expect("the button stays");
    let off = copy["states"]
        .as_array()
        .is_some_and(|states| states.iter().any(|state| state == "disabled"));
    assert!(off, "{copy}");
    assert_eq!(
        copy["description"],
        "The structure could not be read, so it may have changed"
    );
    let tree = scene_tree("structure-empty", "light");
    assert!(tree.by_text("This view has no columns").is_some());
    let dump = tree_json("structure-long", "light");
    assert!(dump.contains("UNION ALL"));
    assert!(!dump.contains("measures_0900"), "lines off screen are not built");
}

#[test]
fn the_definition_scenes_say_what_a_save_does_and_why_one_was_held_back_or_refused() {
    let strip = |scene: &str| {
        let tree = scene_tree(scene, "light");
        let strip = tree.by_key("definition").expect("the definition's strip is drawn");
        let keys: Vec<bool> = ["definition.save", "definition.run_anyway", "definition.open_server"]
            .iter()
            .map(|key| tree.by_key(key).is_some())
            .collect();
        (tree.text_within(strip), keys)
    };
    let (opened, keys) = strip("definition");
    assert!(opened.contains("public.order_total(bigint)"), "{opened}");
    assert!(opened.contains("keeps its rights"), "{opened}");
    assert_eq!(keys, [true, false, false]);
    let (changed, keys) = strip("definition-changed");
    assert!(changed.contains("Not saved yet"), "{changed}");
    assert!(changed.contains("It changed on the server"), "{changed}");
    assert!(changed.contains("may create or replace another object"), "{changed}");
    assert_eq!(keys, [true, true, true]);
    let (refused, keys) = strip("definition-refused");
    assert!(refused.contains("cannot replace"), "{refused}");
    assert!(refused.contains("Nothing was dropped"), "{refused}");
    assert_eq!(keys, [true, false, false]);
    let (new, keys) = strip("definition-new");
    assert!(new.contains("Saving creates it"), "{new}");
    assert_eq!(keys, [true, false, false]);
}

/// How far down the window the structure's header stands, `None` once it is scrolled away.
fn header_top(tree: &Tree) -> Option<f64> {
    tree.by_key("structure-facts")?["bounds"][1].as_f64()
}

#[test]
fn the_data_and_the_structure_keep_their_own_scroll() {
    let data = play("structure", "structure-data");
    assert_eq!(range(&data), "rows 1–1,000 of 25,000");
    assert!(data.by_text("SKU-21617").is_some(), "the first row is drawn");
    let scrolled = play("structure", "structure-scroll");
    assert!(
        scrolled.by_text("SKU-21617").is_none(),
        "the rows stay where they were scrolled to"
    );
    let start = header_top(&scene_tree("structure", "light")).expect("the header is drawn");
    let returned = play("structure", "structure-return");
    assert!(returned.by_key("section/triggers").is_some(), "the structure is shown");
    assert!(
        header_top(&returned).is_none_or(|top| top < start),
        "the structure stays where it was scrolled to"
    );
}

/// The top and the bottom of `node`, in points down the window.
fn span(node: &Node) -> (f64, f64) {
    let at = |i: usize| node["bounds"][i].as_f64().expect("the node has bounds");
    (at(1), at(1) + at(3))
}

#[test]
fn the_structure_page_follows_the_keyboard_cursor() {
    for (script, row) in [
        ("structure-cursor-down", "trigger/touch_updated_at"),
        ("structure-cursor-up", "column/customer_id"),
        ("structure-cursor-page", "column/placed_at"),
    ] {
        let tree = play_at_size("structure", script, "1180x420");
        let row = tree
            .by_key(row)
            .unwrap_or_else(|| panic!("{script}: {row} is not drawn"));
        let page = tree.by_key("structure").expect("the page is drawn");
        let ((top, bottom), (page_top, page_bottom)) = (span(row), span(page));
        assert!(top >= page_top - 0.5, "{script}: {top} is above the page at {page_top}");
        assert!(
            bottom <= page_bottom + 0.5,
            "{script}: {bottom} is below the page, which ends at {page_bottom}"
        );
    }
}

#[test]
fn the_sidebar_scenes_show_the_tree_loading_filtered_and_empty() {
    let tree = scene_tree("sidebar", "light");
    for key in [
        "schema/audit",
        "procedure/audit.record_event(text)",
        "view/public.order_totals",
    ] {
        assert!(tree.by_key(key).is_some(), "{key} is not drawn");
    }
    let tree = scene_tree("sidebar-loading", "light");
    assert!(tree.by_key("loading/audit").is_some());
    let tree = scene_tree("sidebar-filtered", "light");
    assert!(tree.by_key("table/public.orders").is_some());
    assert!(tree.by_key("table/public.customers").is_none());
    let tree = scene_tree("sidebar-no-match", "light");
    assert!(tree.by_text("No Matches").is_some());
    let tree = scene_tree("sidebar-large", "light");
    assert!(tree.by_key("table/public.table_00000").is_some());
    assert!(
        tree.by_key("table/public.table_04999").is_none(),
        "rows off screen are not built"
    );
}

#[test]
fn keys_move_through_the_sidebar_open_a_table_and_fold_its_group() {
    let tree = play("demo", "sidebar-keys");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "orders"]);
    assert_eq!(selected.as_deref(), Some("orders"));
    assert!(
        tree.by_key("table/public.customers").is_none(),
        "the tables were folded"
    );
    assert!(tree.by_key("tables/audit").is_some(), "audit was opened and loaded");
}

#[test]
fn a_row_s_context_menu_opens_the_table_in_a_new_tab() {
    let tree = play("demo", "sidebar-menu");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "orders"]);
    assert_eq!(selected.as_deref(), Some("orders"));
    assert!(tree.by_key("sidebar-menu/sidebar.open").is_none(), "the menu closed");
}

#[test]
fn command_r_over_a_row_s_menu_closes_it_and_never_runs_the_query() {
    let tree = play("failed", "sidebar-menu-refresh");
    assert!(tree.by_key("sidebar-menu/sidebar.refresh").is_none(), "the menu closed");
    assert!(
        status_line(&tree).contains("relation \"order_line\" does not exist"),
        "the query did not run again"
    );
    assert!(tree.by_key("table/public.orders").is_some());
}

#[test]
fn the_failed_scene_says_why_the_query_failed() {
    let tree = scene_tree("failed", "dark");
    let messages = tree.by_key("messages").expect("the messages are shown");
    assert!(
        tree.text_within(messages)
            .contains("relation \"order_line\" does not exist")
    );
    assert!(status_line(&tree).contains("does not exist"));
}

#[test]
fn the_results_scene_shows_a_tab_for_each_result_set_and_the_messages() {
    let tree = scene_tree("results", "light");
    let (names, selected) = strip_tabs(&tree, "result-tabs");
    assert_eq!(names, ["Result 1", "Result 2", "Messages"]);
    assert_eq!(selected.as_deref(), Some("Result 2"));
    assert!(status_line(&tree).starts_with("2 rows · 2 columns · 2 ms"));
    assert!(tree.by_key("pin-result").is_some());
}

#[test]
fn the_messages_scene_lists_every_statement_with_its_notice_and_failure() {
    let tree = scene_tree("messages", "dark");
    let (_, selected) = strip_tabs(&tree, "result-tabs");
    assert_eq!(selected.as_deref(), Some("Messages"));
    let listed = tree.text_within(tree.by_key("messages").expect("the messages are shown"));
    for text in [
        "3 rows · 3 ms",
        "4 rows affected · 2 ms",
        "OK · 1 ms",
        "NOTICE: orders shipped: 4",
        "relation \"order_line\" does not exist",
        "Not run",
    ] {
        assert!(listed.contains(text), "{text} is not listed");
    }
    assert!(tree.by_key("jump-to-error").is_some());
}

#[test]
fn the_transaction_scene_says_the_commit_rolled_back_and_a_transaction_is_open() {
    let tree = scene_tree("transaction", "light");
    let listed = tree.text_within(tree.by_key("messages").expect("the messages are shown"));
    assert!(listed.contains("ROLLBACK · 1 ms: the transaction had failed"));
    let badge = tree.by_key("transaction").expect("the open transaction is shown");
    assert!(tree.text_within(badge).contains("Transaction open"));
    assert!(tree.by_key("transaction").is_some());
}

#[test]
fn the_error_position_scene_offers_to_jump_to_the_failure() {
    let tree = scene_tree("error-position", "light");
    let listed = tree.text_within(tree.by_key("messages").expect("the messages are shown"));
    assert!(listed.contains("column \"totaal\" does not exist"));
    assert!(listed.contains("Hint: Perhaps you meant"));
    assert!(tree.by_key("jump-to-error").is_some());
}

#[test]
fn the_history_scenes_list_the_statements_under_their_days_and_ask_before_clearing() {
    let tree = scene_tree("history", "light");
    for key in [
        "history-search",
        "history/7",
        "history/6",
        "history-record",
        "history-clear",
    ] {
        assert!(tree.by_key(key).is_some(), "{key} is not drawn");
    }
    assert!(tree.by_text("Today").is_some());
    assert!(tree.by_text("Yesterday").is_some());
    let tree = scene_tree("history-search", "light");
    for (key, listed) in [("history/6", true), ("history/3", true), ("history/7", false)] {
        assert_eq!(tree.by_key(key).is_some(), listed, "{key}");
    }
    let tree = scene_tree("history-empty", "dark");
    assert!(tree.by_text("No History Yet").is_some());
    let tree = scene_tree("history-clear", "light");
    assert!(tree.by_key("history-clear/confirm").is_some());
    assert!(
        scene_tree("demo", "light").by_key("history-search").is_none(),
        "the panel starts closed"
    );
}

#[test]
fn the_search_field_says_which_statement_the_arrows_chose() {
    let chosen = |tree: &Tree| {
        let nodes = tree.nodes().into_iter();
        let mut chosen = nodes.filter_map(|node| node.get("activeDescendant")?.as_str());
        chosen.find(|key| key.starts_with("history/")).map(str::to_owned)
    };
    assert_eq!(chosen(&scene_tree("history", "light")), Some("history/7".to_owned()));
    assert_eq!(chosen(&play("history", "history-step")), Some("history/6".to_owned()));
    assert_eq!(chosen(&scene_tree("history-empty", "dark")), None);
}

#[test]
fn the_delete_keys_take_the_statement_the_arrows_or_a_search_found() {
    let tree = play("history", "history-delete");
    for (key, listed) in [
        ("history/7", true),
        ("history/6", false),
        ("history/5", true),
        ("history/4", true),
        ("history/3", false),
        ("history/2", true),
    ] {
        assert_eq!(tree.by_key(key).is_some(), listed, "{key}");
    }
}

#[test]
fn an_entry_opens_in_a_tab_of_its_own_and_the_panel_closes_by_its_key() {
    let tree = play("history", "history-open");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "Query", "Query 2"]);
    assert_eq!(selected.as_deref(), Some("Query 2"));
    assert!(tree.by_key("history-search").is_none(), "the panel closed");
}

/// The text of the status line under the results.
fn status_line(tree: &Tree) -> String {
    let status = tree.by_key("status").expect("the status line is drawn");
    tree.text_within(status)
}

#[test]
fn the_query_scene_shows_the_rows_of_the_statement_under_the_caret() {
    let tree = scene_tree("query", "light");
    assert!(status_line(&tree).starts_with("480 rows · 14 columns · 12 ms"));
    assert!(tree.by_text("null value").is_some());
    assert!(tree.by_key("capped").is_none());
}

#[test]
fn a_database_without_tables_says_so_and_can_be_read_again() {
    let tree = scene_tree("no-tables", "light");
    assert!(tree.by_text("This database has no tables yet").is_some());
    assert!(tree.by_key("next-action").is_some());
}

#[test]
fn a_query_without_rows_says_so_over_its_empty_grid() {
    let tree = scene_tree("query-no-rows", "light");
    assert!(status_line(&tree).starts_with("0 rows"));
    let said = tree.by_key("no-rows").expect("the empty result is explained");
    assert!(tree.text_within(said).contains("returned no rows"));
}

#[test]
fn the_running_scene_offers_stop_in_place_of_run() {
    let tree = scene_tree("running", "dark");
    assert!(status_line(&tree).starts_with("Running…"));
    assert!(tree.by_key("stop").is_some());
    assert!(tree.by_key("run").is_none());
}

#[test]
fn the_capped_scene_says_only_the_first_rows_are_shown() {
    let tree = scene_tree("capped", "light");
    let notice = tree.by_key("capped").expect("the row cap notice is drawn");
    assert!(tree.text_within(notice).contains("first 1,000 rows"));
    assert!(status_line(&tree).starts_with("First 1,000 rows"));
}

#[test]
fn typing_a_script_and_pressing_run_runs_the_statement_under_the_caret() {
    let tree = play("demo", "run-statement");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "Query"]);
    assert_eq!(selected.as_deref(), Some("Query"));
    assert!(status_line(&tree).starts_with("480 rows · 14 columns"));
}

#[test]
fn the_cells_scene_shows_every_kind_of_value_at_both_densities() {
    let tree = scene_tree("cells", "light");
    for density in ["cells/regular", "cells/compact"] {
        let panel = tree.by_key(density).expect("the density is drawn");
        let shown = tree.text_within(panel);
        for value in [
            "1024.50",
            "Call before delivery.↵Gate code on file",
            "Walnut<U+00A0>desk<U+200B>, with marks for hidden characters",
            "true",
            "16 bytes 89504e470d0a1a0a…",
            "null value",
            "empty text",
            "default value",
        ] {
            assert!(shown.contains(value), "{density} has no {value}");
        }
    }
}

#[test]
fn the_gallery_has_a_section_for_every_token_and_component() {
    let tree = scene_tree("gallery", "light");
    for section in [
        "colours",
        "change",
        "environment",
        "types",
        "type",
        "space",
        "radius",
        "buttons",
        "icons",
        "sidebar",
        "messages",
    ] {
        assert!(
            tree.by_key(&format!("gallery/{section}")).is_some(),
            "no {section} section"
        );
    }
    assert!(tree.by_key("environment/production").is_some());
    assert!(tree.by_text("null value").is_some());
}

#[test]
fn the_welcome_scene_groups_the_saved_connections_and_tags_their_environment() {
    let tree = scene_tree("welcome", "light");
    let connections = tree.by_key("welcome/connections").expect("the connections are listed");
    let listed = tree.text_within(connections);
    for text in [
        "Ungrouped",
        "Example Shop",
        "Analytics",
        "Local shop",
        "Shop production",
        "Events warehouse",
        "Development",
        "Staging",
        "Production",
    ] {
        assert!(listed.contains(text), "{text} is not shown");
    }
    assert!(tree.by_key("welcome/search").is_some());
    assert!(tree.by_key("welcome/demo").is_some());
}

#[test]
fn the_tabs_scene_marks_the_edited_and_the_running_tab() {
    let tree = scene_tree("tabs", "light");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "Query", "Query 2", "Query 3"]);
    assert_eq!(selected.as_deref(), Some("order_lines"));
    assert!(
        tree.by_key("tab-0").is_some(),
        "the active tab's pane is keyed by its tab"
    );
    assert!(tree.by_key("new-tab").is_some());
}

#[test]
fn keys_open_switch_close_and_reopen_tabs() {
    let tree = play("demo", "tab-keys");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "Query", "Query 2"]);
    assert_eq!(selected.as_deref(), Some("Query 2"));
    assert!(tree.by_key("tab-3").is_some(), "the reopened tab is a new tab");
}

#[test]
fn closing_an_edited_tab_asks_and_keeps_it_when_cancelled() {
    let tree = play("tabs", "close-cancel");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "Query", "Query 2", "Query 3"]);
    assert_eq!(selected.as_deref(), Some("Query"));
    assert!(tree.by_role("dialog").is_none());
}

#[test]
fn closing_an_edited_tab_closes_it_once_confirmed() {
    let tree = play("tabs", "close-confirm");
    let (names, selected) = tabs(&tree);
    assert_eq!(names, ["order_lines", "Query 2", "Query 3"]);
    assert_eq!(selected.as_deref(), Some("Query 2"));
}

#[test]
fn the_close_tab_scene_asks_why() {
    let tree = scene_tree("close-tab", "light");
    let dialog = tree.by_role("dialog").expect("the question is asked");
    assert_eq!(dialog["name"], "Close “Query”?");
    assert_eq!(dialog["description"], "Its SQL has changes that will be lost.");
    assert!(tree.by_key("confirm/close").is_some() && tree.by_key("confirm/cancel").is_some());
}

/// The window's title and its elements' rectangles, from the JSON of a tree.
fn title_and_rect(json: &str, key: &str) -> (String, [f64; 4]) {
    let dump: serde_json::Value = serde_json::from_str(json).expect("the tree is JSON");
    let elements = dump["elements"].as_array().expect("the tree lists its elements");
    let element = elements
        .iter()
        .find(|e| e["key"] == key)
        .unwrap_or_else(|| panic!("{key} is not drawn"));
    let rect = std::array::from_fn(|n| element["rect"][n].as_f64().expect("a rect is four numbers"));
    (dump["title"].as_str().unwrap_or_default().to_owned(), rect)
}

#[test]
fn the_workspace_scenes_name_their_connection_and_only_production_marks_the_toolbar() {
    for (scene, title, pill, marked) in [
        (
            "workspace-local",
            "Local shop — shop",
            "Local shop — shop, Local",
            false,
        ),
        (
            "workspace-production",
            "Shop production — shop",
            "Shop production — shop, Production",
            true,
        ),
    ] {
        let json = tree_json(scene, "light");
        assert_eq!(title_and_rect(&json, "connection").0, title);
        let tree = Tree::parse(&json);
        assert_eq!(tree.by_key("connection").expect("the pill is drawn")["name"], pill);
        assert_eq!(json.contains("\"production-edge\""), marked, "{scene}");
    }
    let json = tree_json("welcome", "light");
    assert_eq!(title_and_rect(&json, "welcome").0, "Welcome to Quary");
}

fn within(inner: [f64; 4], outer: [f64; 4]) -> bool {
    inner[0] >= outer[0] - 0.5 && inner[0] + inner[2] <= outer[0] + outer[2] + 0.5
}

#[test]
fn a_long_name_shortens_before_the_production_tag_in_the_smallest_window() {
    let at_rest = title_and_rect(&tree_json("workspace-production", "light"), "connection/environment").1;
    for scene in ["workspace-long-name", "workspace-wide-sidebar"] {
        let args = ["--scene", scene, "--size", "720x420", "--settle"].map(OsStr::new);
        let json = capture_tree("trees", &format!("{scene}-small"), &args);
        let rect = |key| title_and_rect(&json, key).1;
        let (tag, pill, slot) = (rect("connection/environment"), rect("connection"), rect("center"));
        assert!((tag[2] - at_rest[2]).abs() < 0.5, "{scene}: {tag:?}, not {at_rest:?}");
        assert!(within(tag, pill), "{scene}: the tag {tag:?} leaves the pill {pill:?}");
        assert!(within(tag, slot), "{scene}: the tag {tag:?} is cut off by {slot:?}");
        assert!(within(pill, slot), "{scene}: the pill {pill:?} is cut off by {slot:?}");
        assert!(within(slot, rect("main")), "{scene}: {slot:?}");
        assert!(pill[0] + pill[2] <= rect("refresh")[0] + 0.5, "{scene}");
        let tree = Tree::parse(&json);
        assert_eq!(
            tree.by_key("refresh").expect("the button is drawn")["name"],
            "Refresh Rows"
        );
    }
}

/// What the question on screen is called, and the tabs it lists with what each would lose.
fn asked(tree: &Tree) -> (String, String) {
    let dialog = tree.by_role("dialog").expect("the question is asked");
    let tabs = tree.by_key("confirm/tabs").expect("the tabs are listed");
    (
        dialog["name"].as_str().unwrap_or_default().to_owned(),
        tree.text_within(tabs),
    )
}

#[test]
fn closing_the_window_or_quitting_asks_about_every_tab_that_would_lose_something() {
    for (script, name) in [("close-window-ask", "Close “"), ("quit-ask", "Quit Quary?")] {
        let (title, listed) = asked(&play("tabs", script));
        assert!(title.starts_with(name), "{title}");
        assert!(
            listed.contains("Unsaved SQL") && listed.contains("Query running"),
            "{listed}"
        );
        assert!(!listed.contains("order_lines"), "{listed}");
    }
}

fn transaction_badge(tree: &Tree) -> String {
    let badge = tree.by_key("transaction").expect("a transaction is open");
    tree.text_within(badge)
}

/// Every script begins a transaction in a new tab. Each question names it and offers to commit.
#[test]
fn closing_a_tab_the_window_or_quitting_asks_about_an_open_transaction() {
    let tab = play("demo", "transaction-close-tab");
    let dialog = tab.by_role("dialog").expect("the question is asked");
    assert_eq!(dialog["name"], "Close “Query”?");
    let why = dialog["description"].as_str().unwrap_or_default();
    assert!(why.contains("Its transaction is open"), "{why}");
    assert!(tab.by_key("confirm/commit").is_some());
    for script in ["transaction-close-window", "transaction-quit"] {
        let tree = play("demo", script);
        let (_, listed) = asked(&tree);
        assert!(listed.contains("Transaction open"), "{script}: {listed}");
        assert!(tree.by_key("confirm/commit").is_some(), "{script}");
    }
}

#[test]
fn committing_from_the_question_closes_the_tab_and_cancelling_keeps_its_transaction() {
    let kept = play("demo", "transaction-cancel");
    assert_eq!(tabs(&kept).0, ["order_lines", "Query"]);
    assert!(kept.by_role("dialog").is_none());
    assert_eq!(transaction_badge(&kept), "Transaction open");
    let committed = play("demo", "transaction-commit");
    assert_eq!(tabs(&committed).0, ["order_lines"]);
    assert!(committed.by_role("dialog").is_none());
}

#[test]
fn a_stop_the_server_does_not_answer_asks_before_it_disconnects() {
    let tree = scene_tree("disconnect", "light");
    let dialog = tree.by_role("dialog").expect("the question is asked");
    assert_eq!(dialog["name"], "Disconnect “Query”?");
    let kept = play("disconnect", "transaction-keep-waiting");
    assert!(kept.by_role("dialog").is_none());
    assert_eq!(transaction_badge(&kept), "Transaction open");
    assert!(kept.by_text("Stopping…").is_some());
}

#[test]
fn a_transaction_that_cannot_be_committed_is_not_offered_for_it() {
    let tree = scene_tree("close-window-transactions", "light");
    let (_, listed) = asked(&tree);
    for line in [
        "Transaction open",
        "Transaction failed, can only be rolled back",
        "Query running · Its open transaction is rolled back",
        "Unsaved SQL",
    ] {
        assert!(listed.contains(line), "{line}: {listed}");
    }
    let refused = scene_tree("not-committed", "light");
    let (title, listed) = asked(&refused);
    assert_eq!(title, "Nothing was closed");
    assert!(listed.contains("Not committed:"), "{listed}");
    assert!(listed.contains("Commit not confirmed:"), "{listed}");
    assert!(refused.by_key("confirm/close").is_none() && refused.by_key("confirm/commit").is_none());
}

#[test]
fn a_shortened_name_can_be_read_in_full_from_the_pill() {
    let full = "Shop production, read replica in the second region — shop_orders_archive_2026_q4";
    let json = tree_json("workspace-long-name", "light");
    let dump: serde_json::Value = serde_json::from_str(&json).expect("the tree is JSON");
    let pill = dump["elements"]
        .as_array()
        .and_then(|elements| elements.iter().find(|e| e["key"] == "connection"))
        .expect("the pill is drawn");
    assert_eq!(pill["help"], full);
    let tree = Tree::parse(&json);
    let name = &tree.by_key("connection").expect("the pill is spoken")["name"];
    assert_eq!(name.as_str(), Some(format!("{full}, Production").as_str()));
}

#[test]
fn the_connection_info_scene_shows_the_driver_and_the_server_version() {
    let tree = scene_tree("connection-info", "dark");
    let info = tree.text_within(tree.by_role("dialog").expect("the popover is open"));
    for text in [
        "Shop production",
        "db.example.com:5432",
        "shop",
        "Production",
        "Driver",
        "Server version",
        "17.2",
    ] {
        assert!(info.contains(text), "{text} is not shown: {info}");
    }
}

#[test]
fn keeping_the_window_or_the_app_keeps_every_tab_and_holds_keys_back_meanwhile() {
    for script in ["close-window-cancel", "quit-cancel"] {
        let tree = play("tabs", script);
        let (names, _) = tabs(&tree);
        assert_eq!(names, ["order_lines", "Query", "Query 2", "Query 3"], "{script}");
        assert!(tree.by_role("dialog").is_none(), "{script}");
    }
}

#[test]
fn the_quit_scene_names_the_connection_of_each_tab() {
    let (title, listed) = asked(&scene_tree("quit", "light"));
    assert_eq!(title, "Quit Quary?");
    assert!(listed.contains("Shop staging · Query"), "{listed}");
}

#[test]
fn the_empty_welcome_scene_offers_a_new_connection_and_the_demo() {
    let tree = scene_tree("welcome-empty", "light");
    assert!(tree.by_text("No saved connections yet").is_some());
    assert!(tree.by_key("welcome/new").is_some());
    assert!(tree.by_key("welcome/demo").is_some());
}

#[test]
fn the_first_run_scene_introduces_the_demo_and_can_be_dismissed() {
    let tree = scene_tree("welcome-first-run", "light");
    let title = tree
        .by_text("Look around without a database")
        .expect("the introduction shows");
    assert_eq!(title["role"], "heading");
    assert!(tree.by_text("No saved connections yet").is_none());
    for key in ["welcome/demo", "welcome/new", "welcome/dismiss-intro"] {
        assert!(tree.by_key(key).is_some(), "{key}");
    }
}

#[test]
fn the_searching_welcome_scene_lists_only_the_matches() {
    let tree = scene_tree("welcome-search", "dark");
    let listed = tree.text_within(tree.by_key("welcome/connections").expect("the matches are listed"));
    assert!(listed.contains("Shop staging") && listed.contains("Local shop"));
    assert!(!listed.contains("Events warehouse") && !listed.contains("Analytics"));
}

#[test]
fn the_new_connection_form_opens_on_its_connection_page() {
    let tree = scene_tree("connection-new", "light");
    let sheet = tree.by_role("dialog").expect("the form is a sheet");
    assert_eq!(sheet["name"], "New Connection");
    for key in [
        "connection-form/name",
        "connection-form/url",
        "connection-form/host",
        "connection-form/port",
        "connection-form/password",
        "connection-form/save",
        "connection-form/test",
    ] {
        assert!(tree.by_key(key).is_some(), "no {key}");
    }
}

#[test]
fn the_edit_form_is_filled_from_the_saved_connection() {
    let tree = scene_tree("connection-edit", "dark");
    assert_eq!(
        tree.by_role("dialog").expect("the form is open")["name"],
        "Edit “Shop production”"
    );
    let url = tree
        .nodes()
        .into_iter()
        .find(|n| n["role"] == "text-input" && n["name"] == "URL")
        .expect("the URL field is named");
    assert_eq!(url["value"], "postgres://db.example.com/shop");
}

#[test]
fn the_details_page_says_that_safe_mode_is_not_enforced() {
    let tree = scene_tree("connection-details", "light");
    let field = tree
        .nodes()
        .into_iter()
        .find(|n| n["role"] == "group" && n["name"] == "Safe mode")
        .expect("the picker has its field");
    assert_eq!(
        field["description"],
        "Not enforced yet: statements still run without a check."
    );
}

#[test]
fn the_invalid_form_says_what_is_wrong_beside_each_field() {
    let tree = scene_tree("connection-invalid", "light");
    for message in [
        "Give the connection a name.",
        "A host has no spaces.",
        "Use a port from 1 to 65535.",
    ] {
        assert!(tree.by_text(message).is_some(), "{message} is not shown");
    }
}

#[test]
fn a_test_result_shows_in_the_footer_and_never_the_password() {
    for (scene, shown) in [
        ("connection-testing", "Testing the connection…"),
        ("connection-passed", "Connected to PostgreSQL 17.2"),
        ("connection-failed", "password authentication failed for user \"app\""),
    ] {
        let dump = tree_json(scene, "light");
        let tree = Tree::parse(&dump);
        let status = tree.by_key("connection-form/status").expect("the status is drawn");
        assert!(tree.text_within(status).contains(shown), "{scene}");
        assert!(!dump.contains("generated-scene-password"), "{scene} shows the password");
    }
}

#[test]
fn the_crash_report_scene_offers_to_reveal_the_report() {
    let tree = scene_tree("crash-report", "light");
    assert!(tree.by_role("dialog").is_some());
    for key in ["crash-report/not-now", "crash-report/reveal"] {
        assert!(tree.by_key(key).is_some(), "no {key}");
    }
}

#[test]
fn the_ssh_page_shows_the_tunnel_once_switched_on() {
    let tree = scene_tree("connection-ssh", "dark");
    for key in [
        "connection-form/ssh",
        "connection-form/ssh-host",
        "connection-form/ssh-user",
        "connection-form/ssh-identity",
    ] {
        assert!(tree.by_key(key).is_some(), "no {key}");
    }
}

#[test]
fn a_connection_opened_from_a_url_offers_to_be_saved() {
    let dump = tree_json("from-url", "light");
    let tree = Tree::parse(&dump);
    let offer = tree.by_key("unsaved").expect("the offer is drawn");
    assert!(tree.text_within(offer).contains("This connection isn't saved."));
    assert!(tree.by_key("unsaved/save").is_some() && tree.by_key("unsaved/dismiss").is_some());
    assert!(!dump.contains("postgres:postgres"), "the password is shown");
    assert!(scene_tree("connecting", "light").by_key("unsaved").is_none());
}

#[test]
fn the_form_opened_from_a_url_is_filled_without_showing_the_password() {
    let dump = tree_json("connection-url", "light");
    let tree = Tree::parse(&dump);
    assert_eq!(
        tree.by_role("dialog").expect("the form is open")["name"],
        "New Connection"
    );
    assert!(dump.contains("postgres://app@db.example.com/orders"));
    assert!(!dump.contains("generated-scene-password"));
}

#[test]
fn the_transfer_sheets_list_what_they_are_about() {
    for (scene, title, texts) in [
        (
            "transfer-export",
            "Export Connections",
            &["All connections", "Shop production", "Export…"][..],
        ),
        (
            "transfer-conflict",
            "Some connections are already saved",
            &[
                "Production (“Shop production” in the file)",
                "Keep Saved",
                "Weaker safe mode: Read only →",
                "Weaker channel binding: require → not set",
                "Options: removes connect_timeout",
                "Local shop",
                "It would also take TLS checks, the SSH tunnel or another protection away from 1 of them, listed first.",
            ][..],
        ),
    ] {
        let tree = scene_tree(scene, "light");
        let sheet = tree.by_role("dialog").expect("the sheet is open");
        assert_eq!(sheet["name"], title);
        let shown = tree.text_within(sheet);
        for text in texts {
            assert!(shown.contains(text), "{scene} does not show {text}: {shown}");
        }
    }
}

fn rect(json: &str, key: &str) -> [f64; 4] {
    let dump: serde_json::Value = serde_json::from_str(json).expect("the tree is JSON");
    let elements = dump["elements"].as_array().expect("the tree lists its elements");
    let element = elements.iter().find(|e| e["key"] == key);
    let element = element.unwrap_or_else(|| panic!("{key} is not drawn"));
    std::array::from_fn(|n| element["rect"][n].as_f64().expect("a rect is four numbers"))
}

#[test]
fn a_question_about_many_conflicts_keeps_its_explanation_and_answers_on_screen() {
    let dump = tree_json("transfer-conflicts", "light");
    let tree = Tree::parse(&dump);
    let shown = tree.text_within(tree.by_role("dialog").expect("it asks"));
    for text in [
        "for 24 connections",
        "away from 24 of them, listed first",
        "Replace takes the file's settings",
        "Saved: postgres://shop-1.example.com",
        "In the file: postgres://moved-1.example.com",
        "Weaker TLS: verify-full → prefer",
        "Saved with an SSH tunnel through bastion.example.com. The file would remove it.",
    ] {
        assert!(shown.contains(text), "{text} is missing: {shown}");
    }
    let [left, top, width, _] = rect(&dump, "transfer/conflict/0");
    for part in ["cancel", "replace", "keep-both", "keep-saved"] {
        let [_, y, _, height] = rect(&dump, &format!("transfer/{part}"));
        assert!(y > top && y + height <= 720.0, "{part} is off screen at {y}");
    }
    assert!(
        left > 0.0 && left + width < 1180.0,
        "the long name widens the sheet to {width}"
    );
}

#[test]
fn the_welcome_window_says_how_an_import_ended() {
    for (scene, text) in [
        ("transfer-imported", "2 connections added, 1 connection kept as saved."),
        ("transfer-refused", "sets hostaddr as an extra option"),
    ] {
        let tree = scene_tree(scene, "light");
        let note = tree.text_within(tree.by_key("transfer/note").expect("the note shows"));
        assert!(note.contains(text), "{note}");
    }
}

#[test]
fn a_filled_form_saves_into_the_list() {
    let tree = play("welcome-empty", "connection-save");
    assert!(tree.by_role("dialog").is_none(), "the form closed");
    let listed = tree.text_within(tree.by_key("welcome/connections").expect("the list shows"));
    assert!(
        listed.contains("Local shop") && listed.contains("localhost:5432/shop"),
        "{listed}"
    );
}

#[test]
fn a_scene_run_neither_reads_nor_writes_the_saved_preferences() {
    let root = private_path("folders", "scene", "root");
    let tree = private_path("trees", "folder", "json");
    let folder = root.join("config").join("Quary");
    let settings = folder.join("settings.json");
    std::fs::create_dir_all(&folder).expect("the isolated folder can be created");
    std::fs::write(&settings, "moved aside when it is read").expect("the settings can be written");
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_quary"))
        .args(["--scene", "capped", "--settle", "--tree"])
        .arg(&tree)
        .env("RUNE_DIRS_ROOT", &root)
        .status()
        .expect("the quary binary runs");
    let files = std::fs::read_dir(&folder).expect("the folder is still there").count();
    let kept = std::fs::read_to_string(&settings).unwrap_or_default();
    std::fs::remove_dir_all(&root).expect("the isolated root can be removed");
    let _ = std::fs::remove_file(&tree);
    assert!(status.success(), "capturing the scene failed: {status}");
    assert_eq!((files, kept.as_str()), (1, "moved aside when it is read"));
}
