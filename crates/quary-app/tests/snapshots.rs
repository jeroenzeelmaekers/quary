//! Renders every scene headless, in light and dark, and compares it with its reference PNG in
//! `crates/quary-app/snapshots/`. `UPDATE_SNAPSHOTS=1` writes the references instead.
//! `docs/development.md` ("Snapshots") describes the loop.

#![allow(clippy::expect_used)]

mod support;

use std::path::PathBuf;

use support::image::{Image, compare};
use support::tree::Tree;

const SCENES: [&str; 6] = ["demo", "connecting", "unreachable", "failed", "gallery", "welcome"];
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
fn the_failed_scene_says_why_the_query_failed() {
    let tree = Tree::read(&render("failed", "dark").tree);
    assert!(tree.by_text("The query failed").is_some());
    let detail = tree.by_key("detail").expect("the error detail is drawn");
    assert!(tree.text_within(detail).contains("does not exist"));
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
fn the_welcome_scene_lists_the_saved_connections_and_the_demo() {
    let tree = Tree::read(&render("welcome", "light").tree);
    let connections = tree.by_key("welcome/connections").expect("the connections are listed");
    let listed = tree.text_within(connections);
    for name in ["Local shop", "Staging", "Analytics"] {
        assert!(listed.contains(name), "{name} is not listed");
    }
    assert!(tree.by_key("welcome/demo").is_some());
}
