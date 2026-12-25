//! Copying what is selected, in the formats of [`quary_core::row_format`]. A large selection is
//! written on a worker thread from a snapshot that shares the grid's rows, so the interface goes
//! on while it is.

use std::sync::Arc;

use quary_core::dialect::Dialect;
use quary_core::grid::Snapshot;
use quary_core::object::ObjectRef;
use quary_core::pasted::{self, Block, PasteError, Reading};
use quary_core::row_format::{self, Delimited, Format, INSERT_BATCH, Insert, Json, JsonShape, Markdown};
use quary_core::selection::Area;
use rune::machine::{Attempt, Seq};
use rune::{ClipboardOffer, CopyError, Tx, clipboard};

use crate::state::AppState;

use super::{active, shown};

/// The most cells written on the UI thread, which takes a millisecond or two.
const INLINE_CELLS: usize = 10_000;
/// The most bytes those cells may hold, since one of them can be of any size.
const INLINE_BYTES: usize = 1 << 20;

/// The table an `INSERT` of a query's result names, since a result can come from anywhere.
const UNKNOWN_TABLE: &str = "table_name";

/// The clipboard format of copied cells that Quary pastes again, beside the text for other programs,
/// which does not tell `NULL` from empty text.
/// Its name is in the form of the app's bundle id, the only one macOS takes.
pub const CELLS: &str = "dev.quary.app.cells";
/// What that format starts with, so that a later version of it is not taken for this one.
const CELLS_HEAD: &str = "quary-cells 1\n";

/// The cells in `bytes`, which were read as [`CELLS`]; `None` when they are of another version.
pub fn read_cells(bytes: &[u8]) -> Option<Result<Reading, PasteError>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let cells = text.strip_prefix(CELLS_HEAD)?;
    Some(Block::from_cells(cells).map(Reading::Block))
}

/// A copy as it goes on the clipboard.
pub(super) struct Written {
    text: String,
    cells: Option<String>,
}

impl Written {
    fn put(self, tx: &mut Tx) {
        match self.cells {
            Some(cells) => {
                let offer = ClipboardOffer::new().text(self.text.clone()).mime(CELLS, cells);
                tx.copy_formats_then(offer, move |_: &mut AppState, written, tx| {
                    if is_refused(&written) {
                        tx.copy(self.text);
                    }
                });
            }
            None => tx.copy(self.text),
        }
    }
}

/// Whether the clipboard did not take a copy, so that its text alone is tried. A copy that another one
/// took the place of is not.
pub(super) fn is_refused(written: &Result<(), CopyError>) -> bool {
    matches!(written, Err(err) if *err != CopyError::Superseded)
}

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
    writing: Option<Writing>,
}

/// A copy being written, and the clipboard's change count when it was asked for.
struct Writing {
    attempt: Attempt,
    clipboard: Option<u64>,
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
    /// Whether the text written as `attempt` goes on the clipboard, whose change count is now
    /// `clipboard`: not once the user copied something else, here or in another app.
    pub(super) fn arrived(&mut self, attempt: Attempt, clipboard: Option<u64>) -> bool {
        let written = self.writing.take_if(|writing| writing.attempt == attempt);
        written.is_some_and(|writing| writing.clipboard == clipboard)
    }

    pub(super) fn start(&mut self, clipboard: Option<u64>) -> Attempt {
        let attempt = self.seq.next();
        self.writing = Some(Writing { attempt, clipboard });
        attempt
    }
}

/// Everything it takes to write a copy, off the UI thread.
pub(super) struct Job {
    rows: Snapshot,
    /// `None` for the value of a single cell.
    format: Option<Format>,
    /// Whether the cells can be pasted again as they are.
    is_cells: bool,
    dialect: &'static dyn Dialect,
}

impl Job {
    pub(super) fn text(&self) -> String {
        match &self.format {
            Some(format) => row_format::write(format, &self.rows, self.dialect),
            None => self
                .rows
                .rows()
                .next()
                .and_then(|mut row| row.next().flatten())
                .unwrap_or_default()
                .to_owned(),
        }
    }

    /// The cells as [`CELLS`], unless they are more than one paste takes.
    pub(super) fn cells(&self) -> Option<String> {
        let count = self.rows.len().saturating_mul(self.rows.columns.len());
        if !self.is_cells || count > pasted::MAX_CELLS {
            return None;
        }
        let format = Format::Delimited(Delimited::cells());
        let cells = row_format::write(&format, &self.rows, self.dialect);
        (cells.len() <= pasted::MAX_BYTES).then(|| format!("{CELLS_HEAD}{cells}"))
    }

    fn write(&self) -> Written {
        Written {
            text: self.text(),
            cells: self.cells(),
        }
    }

    /// Whether it is written fast enough to do on the UI thread.
    pub(super) fn is_small(&self) -> bool {
        let cells = self.rows.len().saturating_mul(self.rows.columns.len());
        cells <= INLINE_CELLS
            && self
                .rows
                .rows()
                .flatten()
                .flatten()
                .try_fold(0, |bytes: usize, value| {
                    Some(bytes + value.len()).filter(|&bytes| bytes <= INLINE_BYTES)
                })
                .is_some()
    }
}

/// The names of the columns of the selection, separated by commas.
pub(super) fn column_names(s: &AppState) -> Option<String> {
    let shown = shown(s, active(s)?)?;
    let area = shown.ui.area(shown.grid)?;
    let names: Vec<&str> = shown.grid.shown_columns()[area.columns]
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
            columns: 0..shown.grid.shown_columns().len(),
            ..area
        },
        _ => area,
    };
    let mut rows = shown.grid.snapshot(&area);
    if let Some(table) = s.tab(at)?.as_table() {
        table.put_edits(&area, &mut rows);
    }
    Some(Job {
        rows,
        format,
        is_cells: what == Copied::Cells,
        dialect: s.workspace(at.workspace)?.source.driver.dialect(),
    })
}

/// Puts the selection on the clipboard as `what`, at once when it is small and else as soon as
/// a worker thread has written it, unless something else was copied by then.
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
    let Some(app) = app.filter(|_| !job.is_small()) else {
        s.copying.writing = None;
        job.write().put(tx);
        return;
    };
    let attempt = s.copying.start(clipboard::revision());
    let job = Arc::new(job);
    let written = Arc::clone(&job);
    let spawned = rune::task::spawn("quary.copy", move || {
        let copy = written.write();
        app.update_if(move |s, tx| {
            if s.copying.arrived(attempt, clipboard::revision()) {
                copy.put(tx);
            }
            false
        });
    });
    if spawned.is_err() {
        s.copying.writing = None;
        job.write().put(tx);
    }
}
