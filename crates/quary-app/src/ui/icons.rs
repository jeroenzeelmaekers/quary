//! The icons the interface draws for the things a database holds.

use rune::Icon;

pub static TABLE: Icon = Icon {
    name: "quary-table",
    view: 16.0,
    body: r#"<rect x="2.5" y="3" width="11" height="10" rx="1.5" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M2.5 6.5H13.5M6.5 6.5V13" stroke="currentColor" stroke-width="1.2"/>"#,
};
pub static VIEW: Icon = Icon {
    name: "quary-view",
    view: 16.0,
    body: r#"<path d="M1.5 8C3 5 5.3 3.5 8 3.5S13 5 14.5 8C13 11 10.7 12.5 8 12.5S3 11 1.5 8Z" stroke="currentColor" stroke-width="1.2" fill="none"/><circle cx="8" cy="8" r="2" stroke="currentColor" stroke-width="1.2" fill="none"/>"#,
};
pub static DATABASE: Icon = Icon {
    name: "quary-database",
    view: 16.0,
    body: r#"<ellipse cx="8" cy="4" rx="5" ry="1.8" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M3 4V12C3 13 5.2 13.8 8 13.8S13 13 13 12V4M3 8C3 9 5.2 9.8 8 9.8S13 9 13 8" stroke="currentColor" stroke-width="1.2" fill="none"/>"#,
};
