//! The headless scenes of the questions about links and files from outside, over the welcome
//! window's generated connections.

use quary_core::connection::Link;

use crate::state::AppState;
use crate::welcome::scenes::{populated, show};
use crate::windows::{MAIN, Role};

use super::files::SqlFile;
use super::{Item, WAITING};

fn ask(s: &mut AppState, items: impl IntoIterator<Item = Item>) {
    show(s, populated());
    s.windows.opened(MAIN, Role::Incoming);
    for item in items {
        s.incoming.add(item);
    }
}

fn link(url: &str) -> Option<Item> {
    Link::read(url).ok().map(Item::Link)
}

/// A database no saved connection goes to.
pub fn url(s: &mut AppState) {
    ask(
        s,
        link("postgres://report:example@reports.example.com/sales?sslmode=verify-full"),
    );
}

/// A saved server with another user, and weaker protection than usual.
pub fn weaker(s: &mut AppState) {
    let url = "postgres://admin@db.example.com/shop?sslmode=disable&channel_binding=disable&connect_timeout=5";
    ask(s, link(url));
}

/// A long host and every warning, for the smallest window.
pub fn small(s: &mut AppState) {
    let host = format!(
        "db.example.com.{}.bücher.example",
        ["a".repeat(63), "b".repeat(63), "c".repeat(63)].join(".")
    );
    let query =
        "sslmode=disable&channel_binding=disable&sslrootcert=/tmp/ca.pem&connect_timeout=5&options=-c%20role%3Dreport";
    ask(s, link(&format!("postgres://{host}/shop?{query}")));
}

/// The first of several links, more than get a question.
pub fn waiting(s: &mut AppState) {
    let links = (1..=WAITING + 3).filter_map(|n| link(&format!("postgres://db{n}.example.com/shop")));
    ask(s, links);
}

/// A link to a saved connection.
pub fn saved(s: &mut AppState) {
    ask(s, link("postgres://db.example.com/shop"));
}

/// SQL files, with no workspace to open them in.
pub fn files(s: &mut AppState) {
    let files = ["orders.sql", "monthly report.sql"].map(|name| SqlFile {
        name: name.to_owned(),
        sql: "SELECT 1;".to_owned(),
    });
    ask(s, [Item::Files(files.into())]);
}

/// A file and a link that cannot be opened.
pub fn refused(s: &mut AppState) {
    let why = [
        "“report.txt” was not opened. Quary opens .sql files and SQLite databases.",
        "A link was not opened: a quary:// link must read quary://connect?id= and a connection's id.",
    ];
    let why = why.map(str::to_owned).into();
    ask(s, [Item::Refused { why, more: 0 }]);
}
