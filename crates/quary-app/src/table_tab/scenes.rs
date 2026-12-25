//! The states of a table tab the headless scenes show, set up on a demo workspace whose active
//! tab is a table tab that has shown its first page.

use quary_core::driver::{Event, Finish};
use quary_core::error::DbError;
use quary_core::object::{ObjectKind, ObjectRef};

use crate::session::{RunUpdate, TabJob};
use crate::workspace::Workspace;

/// The job a table tab asked for to load a page, which a scene answers itself.
fn page_job(jobs: &[TabJob]) -> Option<u64> {
    jobs.iter().find_map(|job| match job {
        TabJob::Run(run) => Some(run.job),
        TabJob::Structure(_) | TabJob::Count(_) | TabJob::Commit(_) => None,
    })
}

/// `audit.events`, which has no primary key, on its second page.
pub fn paged(w: &mut Workspace) {
    w.open_object_in_new_tab(ObjectKind::Table, &ObjectRef::new(Some("audit"), "events"));
    w.active_table_do(|table, tab| table.next(tab));
}

/// The next page asked for and not yet arrived: the rows shown fade.
pub fn loading(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    if let Some(table) = w.active_table_mut() {
        table.next(tab);
    }
}

/// The next page failed on the server.
pub fn failed(w: &mut Workspace, message: &str) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    let jobs = table.next(tab);
    if let Some(job) = page_job(&jobs) {
        table.apply(tab, job, RunUpdate::Ended(Err(DbError::new(message))));
    }
}

/// The page loaded again and the table turned out to hold no rows.
pub fn empty(w: &mut Workspace) {
    let Some(tab) = w.active_tab else { return };
    let Some(table) = w.active_table_mut() else { return };
    let columns = table.grid.columns.clone();
    let jobs = table.refresh(tab);
    if let Some(job) = page_job(&jobs) {
        for update in [
            RunUpdate::Event(Event::Begin(columns)),
            RunUpdate::Event(Event::Finished(Finish::Done(std::time::Duration::ZERO))),
            RunUpdate::Ended(Ok(())),
        ] {
            table.apply(tab, job, update);
        }
    }
}
