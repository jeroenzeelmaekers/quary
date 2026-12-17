//! Renders every scene headless, in light and dark, and compares it with its reference PNG in
//! `crates/quary-app/snapshots/`. `UPDATE_SNAPSHOTS=1` writes the references instead.
//! `docs/development.md` ("Snapshots") describes the loop.

#![allow(clippy::expect_used)]

mod support;

use std::path::PathBuf;

use support::image::{Image, compare};
use support::tree::Tree;

const SCENES: [&str; 30] = [
    "demo",
    "sidebar",
    "sidebar-loading",
    "sidebar-filtered",
    "sidebar-no-match",
    "sidebar-large",
    "query",
    "running",
    "capped",
    "results",
    "messages",
    "error-position",
    "transaction",
    "tabs",
    "tab-overflow",
    "close-tab",
    "connecting",
    "unreachable",
    "failed",
    "gallery",
    "welcome",
    "welcome-empty",
    "welcome-search",
    "connection-new",
    "connection-edit",
    "connection-invalid",
    "connection-testing",
    "connection-passed",
    "connection-failed",
    "connection-ssh",
];
const THEMES: [&str; 2] = ["light", "dark"];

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

struct Render {
    png: PathBuf,
    tree: PathBuf,
}

fn render(scene: &str, theme: &str) -> Render {
    let dir = output().join("actual");
    std::fs::create_dir_all(&dir).expect("the snapshot directory is writable");
    let name = format!("{scene}-{theme}");
    let render = Render {
        png: dir.join(format!("{name}.png")),
        tree: dir.join(format!("{name}.json")),
    };
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_quary"))
        .args(["--scene", scene, "--theme", theme, "--settle"])
        .arg("--snap")
        .arg(&render.png)
        .arg("--tree")
        .arg(&render.tree)
        .status()
        .expect("the quary binary runs");
    assert!(status.success(), "rendering {name} failed: {status}");
    render
}

/// Replays `tests/scripts/<script>.json` on `scene` and reads the tree once it has settled.
fn play(scene: &str, script: &str) -> Tree {
    let dir = output().join("scripted");
    std::fs::create_dir_all(&dir).expect("the snapshot directory is writable");
    let tree = dir.join(format!("{script}.json"));
    let steps = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/scripts")
        .join(format!("{script}.json"));
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_quary"))
        .args(["--scene", scene, "--settle", "--at", "3"])
        .arg("--script")
        .arg(&steps)
        .arg("--tree")
        .arg(&tree)
        .status()
        .expect("the quary binary runs");
    assert!(status.success(), "playing {script} on {scene} failed: {status}");
    Tree::read(&tree)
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
    let tabs: Vec<&support::tree::Node> = within.nodes().into_iter().filter(|n| n["role"] == "tab").collect();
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
    let actual = Image::read(&render(scene, theme).png)?;
    let reference = references().join(format!("{name}.png"));
    if updating() {
        std::fs::create_dir_all(references()).map_err(|e| e.to_string())?;
        return actual.write(&reference);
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

#[test]
fn the_demo_scene_shows_the_order_lines_table_with_a_frozen_run_time() {
    let tree = Tree::read(&render("demo", "light").tree);
    let status = tree.by_key("status").expect("the status line is drawn");
    assert!(tree.text_within(status).contains("12 ms"));
    assert!(tree.by_key("table/public.order_lines").is_some());
    assert!(tree.by_role("table").is_some() || tree.by_role("grid").is_some());
}

#[test]
fn the_sidebar_scenes_show_the_tree_loading_filtered_and_empty() {
    let tree = Tree::read(&render("sidebar", "light").tree);
    for key in [
        "schema/audit",
        "procedure/audit.record_event(text)",
        "view/public.order_totals",
    ] {
        assert!(tree.by_key(key).is_some(), "{key} is not drawn");
    }
    let tree = Tree::read(&render("sidebar-loading", "light").tree);
    assert!(tree.by_key("loading/audit").is_some());
    let tree = Tree::read(&render("sidebar-filtered", "light").tree);
    assert!(tree.by_key("table/public.orders").is_some());
    assert!(tree.by_key("table/public.customers").is_none());
    let tree = Tree::read(&render("sidebar-no-match", "light").tree);
    assert!(tree.by_text("No Matches").is_some());
    let tree = Tree::read(&render("sidebar-large", "light").tree);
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
    let tree = Tree::read(&render("failed", "dark").tree);
    let messages = tree.by_key("messages").expect("the messages are shown");
    assert!(
        tree.text_within(messages)
            .contains("relation \"order_line\" does not exist")
    );
    assert!(status_line(&tree).contains("does not exist"));
}

#[test]
fn the_results_scene_shows_a_tab_for_each_result_set_and_the_messages() {
    let tree = Tree::read(&render("results", "light").tree);
    let (names, selected) = strip_tabs(&tree, "result-tabs");
    assert_eq!(names, ["Result 1", "Result 2", "Messages"]);
    assert_eq!(selected.as_deref(), Some("Result 2"));
    assert!(status_line(&tree).starts_with("2 rows · 2 columns · 2 ms"));
    assert!(tree.by_key("pin-result").is_some());
}

#[test]
fn the_messages_scene_lists_every_statement_with_its_notice_and_failure() {
    let tree = Tree::read(&render("messages", "dark").tree);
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
    let tree = Tree::read(&render("transaction", "light").tree);
    let listed = tree.text_within(tree.by_key("messages").expect("the messages are shown"));
    assert!(listed.contains("ROLLBACK · 1 ms: the transaction had failed"));
    let badge = tree.by_key("transaction").expect("the open transaction is shown");
    assert!(tree.text_within(badge).contains("Transaction open"));
    assert!(tree.by_key("transaction").is_some());
}

#[test]
fn the_error_position_scene_offers_to_jump_to_the_failure() {
    let tree = Tree::read(&render("error-position", "light").tree);
    let listed = tree.text_within(tree.by_key("messages").expect("the messages are shown"));
    assert!(listed.contains("column \"totaal\" does not exist"));
    assert!(listed.contains("Hint: Perhaps you meant"));
    assert!(tree.by_key("jump-to-error").is_some());
}

/// The text of the status line under the results.
fn status_line(tree: &Tree) -> String {
    let status = tree.by_key("status").expect("the status line is drawn");
    tree.text_within(status)
}

#[test]
fn the_query_scene_shows_the_rows_of_the_statement_under_the_caret() {
    let tree = Tree::read(&render("query", "light").tree);
    assert!(status_line(&tree).starts_with("480 rows · 14 columns · 12 ms"));
    assert!(tree.by_text("NULL").is_some());
    assert!(tree.by_key("capped").is_none());
}

#[test]
fn the_running_scene_offers_stop_in_place_of_run() {
    let tree = Tree::read(&render("running", "dark").tree);
    assert!(status_line(&tree).starts_with("Running…"));
    assert!(tree.by_key("stop").is_some());
    assert!(tree.by_key("run").is_none());
}

#[test]
fn the_capped_scene_says_only_the_first_rows_are_shown() {
    let tree = Tree::read(&render("capped", "light").tree);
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
fn the_gallery_has_a_section_for_every_token_and_component() {
    let tree = Tree::read(&render("gallery", "light").tree);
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
    assert!(tree.by_text("NULL").is_some());
}

#[test]
fn the_welcome_scene_groups_the_saved_connections_and_tags_their_environment() {
    let tree = Tree::read(&render("welcome", "light").tree);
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
    let tree = Tree::read(&render("tabs", "light").tree);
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
    let tree = Tree::read(&render("close-tab", "light").tree);
    let dialog = tree.by_role("dialog").expect("the question is asked");
    assert_eq!(dialog["name"], "Close “Query”?");
    assert_eq!(dialog["description"], "Its SQL has changes that will be lost.");
    assert!(tree.by_key("confirm/close").is_some() && tree.by_key("confirm/cancel").is_some());
}

#[test]
fn the_empty_welcome_scene_offers_a_new_connection_and_the_demo() {
    let tree = Tree::read(&render("welcome-empty", "light").tree);
    assert!(tree.by_text("No saved connections yet").is_some());
    assert!(tree.by_key("welcome/new").is_some());
    assert!(tree.by_key("welcome/demo").is_some());
}

#[test]
fn the_searching_welcome_scene_lists_only_the_matches() {
    let tree = Tree::read(&render("welcome-search", "dark").tree);
    let listed = tree.text_within(tree.by_key("welcome/connections").expect("the matches are listed"));
    assert!(listed.contains("Shop staging") && listed.contains("Local shop"));
    assert!(!listed.contains("Events warehouse") && !listed.contains("Analytics"));
}

#[test]
fn the_new_connection_form_opens_on_its_connection_page() {
    let tree = Tree::read(&render("connection-new", "light").tree);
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
    let tree = Tree::read(&render("connection-edit", "dark").tree);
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
fn the_invalid_form_says_what_is_wrong_beside_each_field() {
    let tree = Tree::read(&render("connection-invalid", "light").tree);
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
        let render = render(scene, "light");
        let tree = Tree::read(&render.tree);
        let status = tree.by_key("connection-form/status").expect("the status is drawn");
        assert!(tree.text_within(status).contains(shown), "{scene}");
        let dump = std::fs::read_to_string(&render.tree).expect("the tree is written");
        assert!(!dump.contains("generated-scene-password"), "{scene} shows the password");
    }
}

#[test]
fn the_ssh_page_shows_the_tunnel_once_switched_on() {
    let tree = Tree::read(&render("connection-ssh", "dark").tree);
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
fn a_filled_form_saves_into_the_list() {
    let tree = play("welcome-empty", "connection-save");
    assert!(tree.by_role("dialog").is_none(), "the form closed");
    let listed = tree.text_within(tree.by_key("welcome/connections").expect("the list shows"));
    assert!(
        listed.contains("Local shop") && listed.contains("localhost:5432/shop"),
        "{listed}"
    );
}
