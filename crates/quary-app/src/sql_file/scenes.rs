//! The headless scenes of a SQL file: generated reports, no file and no database.

use std::path::PathBuf;

use quary_core::connection::Environment;
use quary_core::error::DbError;
use quary_core::sql_file::{Changes, End, FileError, Mode, Progress, Report};

use crate::workspace::Workspace;

use super::run::{Effect, Event, Seen};

const TOTAL: u64 = 524_288_000;

fn start(w: &mut Workspace) -> Option<rune::machine::Attempt> {
    chosen(w);
    let place = w.place();
    match w.sql_file.step(Event::Start(place)).pop() {
        Some(Effect::Run { attempt, .. }) => Some(attempt),
        _ => None,
    }
}

fn end(w: &mut Workspace, report: Report) {
    if let Some(attempt) = start(w) {
        w.sql_file.step(Event::Ended { attempt, report });
    }
}

/// A file picked, before it runs.
pub fn chosen(w: &mut Workspace) {
    w.sql_file.choose(PathBuf::from("shop.sql"));
}

/// A file picked for a production database, where Return does not start it.
pub fn production(w: &mut Workspace) {
    w.source.name = "Shop".to_owned();
    w.source.environment = Some(Environment::Production);
    chosen(w);
}

/// A dump partway, sending the rows of a table.
pub fn running(w: &mut Workspace) {
    let Some(attempt) = start(w) else { return };
    let seen = Seen {
        progress: Progress {
            bytes: 220_200_960,
            statements: 148,
            failed: 0,
            rows: 2_404_112,
            line: 1_208_331,
            current: "COPY public.order_lines (id, order_id, sku, quantity, unit_price) FROM stdin".to_owned(),
        },
        total: Some(TOTAL),
    };
    w.sql_file.step(Event::Progress { attempt, seen });
}

/// The same run on a production database, with its sheet put away.
pub fn hidden(w: &mut Workspace) {
    w.source.name = "Shop".to_owned();
    w.source.environment = Some(Environment::Production);
    running(w);
    w.sql_file.dismiss();
}

/// A run to go on after errors that a `COPY` ended.
pub fn copy_failed(w: &mut Workspace) {
    w.sql_file.mode = Mode::ContinueOnError;
    let fault = FileError {
        statement: 41,
        line: 90_417,
        text: "COPY public.orders (id, customer_id, status) FROM stdin".to_owned(),
        error: DbError::new("invalid input syntax for type bigint: \"n/a\""),
    };
    end(
        w,
        Report {
            end: End::CopyFailed(Box::new(fault)),
            changes: Changes::Kept,
            statements: 40,
            failed: 0,
            rows: 90_000,
            errors: Vec::new(),
            held: 0,
        },
    );
}

/// A run that went on after errors.
pub fn errors(w: &mut Workspace) {
    w.sql_file.mode = Mode::ContinueOnError;
    let invalid = FileError {
        statement: 41,
        line: 90_417,
        text: "INSERT INTO public.orders VALUES ('n/a', 7, 'packed')".to_owned(),
        error: DbError::new("invalid input syntax for type bigint: \"n/a\""),
    };
    let missing = FileError {
        statement: 57,
        line: 90_502,
        text: "CREATE INDEX order_line_sku ON public.order_line (sku)".to_owned(),
        error: DbError {
            hint: Some("Create the table first.".to_owned()),
            ..DbError::new("relation \"public.order_line\" does not exist")
        },
    };
    end(
        w,
        Report {
            end: End::Completed,
            changes: Changes::Kept,
            statements: 212,
            failed: 2,
            rows: 90_000,
            errors: vec![invalid, missing],
            held: 0,
        },
    );
}

/// A single transaction that an error took back.
pub fn stopped(w: &mut Workspace) {
    w.sql_file.mode = Mode::SingleTransaction;
    let fault = FileError {
        statement: 18,
        line: 212,
        text: "INSERT INTO public.orders VALUES (1, 7, 'packed')".to_owned(),
        error: DbError {
            detail: Some("Key (id)=(1) already exists.".to_owned()),
            ..DbError::new("duplicate key value violates unique constraint \"orders_pkey\"")
        },
    };
    end(
        w,
        Report {
            end: End::Stopped(Box::new(fault)),
            changes: Changes::RolledBack,
            statements: 17,
            failed: 0,
            rows: 0,
            errors: Vec::new(),
            held: 0,
        },
    );
}
