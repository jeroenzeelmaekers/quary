//! What the panel lists: the entries a search finds, newest first, under the day they ran.

use std::time::Duration;

use quary_core::connection::Timestamp;
use quary_core::grid::thousands;
use quary_core::history::{Entry, History};
use rune::LocalTime;

use crate::query_tab::duration;

/// How much of a statement a row shows, in bytes.
const SUMMARY: usize = 160;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The time and the time zone the days are told in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clock {
    #[default]
    System,
    /// Stopped at a moment, in milliseconds since the epoch, in UTC: for scenes and tests.
    Stopped(u64),
}

/// A day on the user's calendar: its year, month and day.
type Day = (i32, u32, u32);

fn millis(at: Timestamp) -> i64 {
    i64::try_from(at.unix_millis()).unwrap_or(i64::MAX)
}

impl Clock {
    fn now(self) -> i64 {
        millis(match self {
            Clock::System => Timestamp::now(),
            Clock::Stopped(at) => Timestamp::from_unix_millis(at),
        })
    }

    fn local(self, at: i64) -> LocalTime {
        match self {
            Clock::System => LocalTime::at(at),
            Clock::Stopped(_) => LocalTime::at_offset(at, 0),
        }
    }

    pub fn today(self) -> Day {
        day(self.local(self.now()))
    }

    fn yesterday(self) -> Day {
        day(self.local(self.now() - DAY_MS))
    }
}

fn day(time: LocalTime) -> Day {
    (time.year, time.month, time.day)
}

/// A line of the panel's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Day { key: String, title: String },
    Entry(Item),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: u64,
    /// The start of the statement, on one line.
    pub summary: String,
    /// The time of day it ran.
    pub time: String,
    /// How long it ran, its rows and its database, or why it failed.
    pub detail: String,
    pub failed: bool,
}

/// The key of the row of the entry `id`.
pub fn entry_key(id: u64) -> String {
    format!("history/{id}")
}

impl Line {
    pub fn key(&self) -> String {
        match self {
            Line::Day { key, .. } => key.clone(),
            Line::Entry(item) => entry_key(item.id),
        }
    }
}

#[derive(Debug, Default)]
pub struct Listing {
    pub lines: Vec<Line>,
    /// The entries' ids, top to bottom.
    pub ids: Vec<u64>,
    /// Changes with every listing the panel makes, so the rows' keys are read again.
    pub version: u64,
}

impl Listing {
    pub fn new(history: &History, query: &str, clock: Clock) -> Listing {
        let (today, yesterday) = (clock.today(), clock.yesterday());
        let mut listing = Listing::default();
        let mut shown = None;
        for record in history.search(query) {
            let ran = clock.local(millis(record.entry.at));
            let on = day(ran);
            if shown != Some(on) {
                shown = Some(on);
                listing.lines.push(Line::Day {
                    key: format!("history/day/{}", listing.lines.len()),
                    title: day_title(on, today, yesterday),
                });
            }
            listing.ids.push(record.id);
            listing.lines.push(Line::Entry(Item {
                id: record.id,
                summary: summary(&record.entry.sql),
                time: format!("{:02}:{:02}", ran.hour, ran.minute),
                detail: detail(&record.entry),
                failed: record.entry.error.is_some(),
            }));
        }
        listing
    }

    /// The entry `offset` places below `id`, stopping at either end; the first without one.
    pub fn step(&self, id: Option<u64>, offset: isize) -> Option<u64> {
        let last = self.ids.len().checked_sub(1)?;
        let at = id.and_then(|id| self.ids.iter().position(|other| *other == id));
        let next = at.map_or(0, |at| at.saturating_add_signed(offset).min(last));
        self.ids.get(next).copied()
    }

    /// The entry to select once `id` is gone: the one below it, else the one above.
    pub fn after_removing(&self, id: u64) -> Option<u64> {
        let below = self.step(Some(id), 1);
        below.filter(|next| *next != id).or_else(|| {
            let above = self.step(Some(id), -1);
            above.filter(|next| *next != id)
        })
    }
}

/// `Today`, `Yesterday`, else the date, with its year when it is not this one.
fn day_title(on: Day, today: Day, yesterday: Day) -> String {
    let (year, month, day) = on;
    if on == today {
        return "Today".to_owned();
    }
    if on == yesterday {
        return "Yesterday".to_owned();
    }
    let month = MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or_default();
    if year == today.0 {
        format!("{day} {month}")
    } else {
        format!("{day} {month} {year}")
    }
}

/// The start of `sql` with every run of whitespace as one space.
fn summary(sql: &str) -> String {
    let mut out = String::new();
    for word in sql.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > SUMMARY {
            let end = (0..=SUMMARY).rev().find(|end| out.is_char_boundary(*end));
            out.truncate(end.unwrap_or_default());
            out.push('…');
            break;
        }
    }
    out
}

fn detail(entry: &Entry) -> String {
    if let Some(error) = &entry.error {
        return error.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let took = duration(Duration::from_millis(entry.took_ms));
    let mut parts = Vec::new();
    if entry.rolled_back {
        parts.push("Rolled back".to_owned());
    }
    parts.push(match entry.cancelled {
        true => format!("Stopped after {took}"),
        false => took,
    });
    match entry.rows {
        Some(rows) if entry.capped => parts.push(format!("First {} rows", thousands(rows))),
        Some(1) => parts.push("1 row".to_owned()),
        Some(rows) => parts.push(format!("{} rows", thousands(rows))),
        None => {}
    }
    parts.extend(entry.database.clone());
    parts.join(" · ")
}
