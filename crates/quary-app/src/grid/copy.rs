//! Copying what is selected, in the formats of [`quary_core::format`]. A large selection is
//! written on a worker thread from a snapshot that shares the grid's rows, so the interface goes
//! on while it is.

use std::sync::Arc;

use quary_core::dialect::Dialect;
use quary_core::format::{self, Delimited, Format, INSERT_BATCH, Insert, Json, JsonShape, Markdown};
use quary_core::grid::Snapshot;
use quary_core::object::ObjectRef;
use quary_core::selection::Area;
use rune::Tx;
use rune::machine::{Attempt, Seq};

use crate::state::AppState;

use super::{active, shown};

/// The most cells written on the UI thread, which takes a millisecond or two.
const INLINE_CELLS: usize = 10_000;

/// The table an `INSERT` of a query's result names, since a result can come from anywhere.
const UNKNOWN_TABLE: &str = "table_name";

/// What a copy command puts on the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copied {
    /// Tab-separated without headers, or a single cell's value as it is.
    Cells,
    Csv,
    Json,
    Markdown,
    Insert,
    InList,
    /// The whole rows of the selection: one as an object, several as an array of them.
    RowJson,
    ColumnName,
}

/// How copies are made, and the one being written.
pub struct Copying {
    /// Whether the Copy As formats name the columns.
    pub headers: bool,
    seq: Seq,
    writing: Option<Attempt>,
}

impl Default for Copying {
    fn default() -> Copying {
        Copying {
            headers: true,
            seq: Seq::default(),
            writing: None,
        }
    }
}

impl Copying {
    /// Whether the text written as `attempt` is still the last one asked for.
    pub(super) fn arrived(&mut self, attempt: Attempt) -> bool {
        let wanted = self.writing == Some(attempt);
        if wanted {
            self.writing = None;
        }
        wanted
    }

    pub(super) fn start(&mut self) -> Attempt {
        let attempt = self.seq.next();
        self.writing = Some(attempt);
        attempt
    }
}

/// Everything it takes to write a copy, off the UI thread.
pub(super) struct Job {
    rows: Snapshot,
    /// `None` for the value of a single cell.
    format: Option<Format>,
    dialect: &'static dyn Dialect,
}

impl Job {
    pub(super) fn text(&self) -> String {
        match &self.format {
            Some(format) => format::write(format, &self.rows, self.dialect),
            None => self
                .rows
                .rows()
                .next()
                .and_then(|mut row| row.next().flatten())
                .unwrap_or_default()
                .to_owned(),
        }
    }

    fn cells(&self) -> usize {
        self.rows.len().saturating_mul(self.rows.columns.len())
    }
}

/// The names of the columns of the selection, separated by commas.
pub(super) fn column_names(s: &AppState) -> Option<String> {
    let shown = shown(s, active(s)?)?;
    let area = shown.ui.area(shown.grid)?;
    let names: Vec<&str> = shown.grid.columns[area.columns]
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    Some(names.join(", "))
}

/// What writing the selection as `what` takes; `None` when nothing is selected.
pub(super) fn job(s: &AppState, what: Copied) -> Option<Job> {
    let at = active(s)?;
    let shown = shown(s, at)?;
    let area = shown.ui.area(shown.grid)?;
    let headers = s.copying.headers;
    let format = match what {
        Copied::ColumnName => return None,
        Copied::Cells => (!area.is_one_cell()).then(|| Format::Delimited(Delimited::tsv(false))),
        Copied::Csv => Some(Format::Delimited(Delimited::csv(headers))),
        Copied::Json => Some(Format::Json(Json {
            shape: JsonShape::Array,
            headers,
        })),
        Copied::Markdown => Some(Format::Markdown(Markdown { headers })),
        Copied::Insert => {
            let table = s.tab(at)?.as_table().map(|t| t.object.clone());
            Some(Format::Insert(Insert {
                table: table.unwrap_or_else(|| ObjectRef::new(None, UNKNOWN_TABLE)),
                headers,
                batch: INSERT_BATCH,
            }))
        }
        Copied::InList => Some(Format::InList),
        Copied::RowJson => Some(Format::Json(Json {
            shape: if area.rows.len() == 1 {
                JsonShape::Lines
            } else {
                JsonShape::Array
            },
            headers: true,
        })),
    };
    let area = match what {
        Copied::RowJson => Area {
            columns: 0..shown.grid.columns.len(),
            ..area
        },
        _ => area,
    };
    Some(Job {
        rows: shown.grid.snapshot(&area),
        format,
        dialect: s.workspace(at.workspace)?.source.driver.dialect(),
    })
}

/// Puts the selection on the clipboard as `what`, at once when it is small and else as soon as
/// a worker thread has written it, unless another copy is asked for first.
pub(super) fn copy(s: &mut AppState, what: Copied, tx: &mut Tx) {
    if what == Copied::ColumnName {
        if let Some(names) = column_names(s) {
            s.copying.writing = None;
            tx.copy(names);
        }
        return;
    }
    let Some(job) = job(s, what) else { return };
    let app = s.host.as_ref().map(|host| host.app.clone());
    let Some(app) = app.filter(|_| job.cells() > INLINE_CELLS) else {
        s.copying.writing = None;
        tx.copy(job.text());
        return;
    };
    let attempt = s.copying.start();
    let job = Arc::new(job);
    let written = Arc::clone(&job);
    let spawned = rune::task::spawn("quary.copy", move || {
        let text = written.text();
        app.update_if(move |s, tx| {
            if s.copying.arrived(attempt) {
                tx.copy(text);
            }
            false
        });
    });
    if spawned.is_err() {
        s.copying.writing = None;
        tx.copy(job.text());
    }
}
