//! How the structure side of a table tab is read: on the metadata session, so it never waits for
//! the tab's rows.

use crate::session::DetailsJob;
use crate::table_tab::TableTab;

use super::{Tab, TabId, Workspace};

impl Workspace {
    /// Asks the active table tab to do something with its structure side, and hands the read
    /// that needs to the metadata session.
    pub fn active_structure_do(&mut self, act: impl FnOnce(&mut TableTab, TabId) -> Option<DetailsJob>) {
        let Some(id) = self.active_tab else { return };
        let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut) else {
            return;
        };
        let job = act(table, id);
        if let Some(job) = job
            && let Err(err) = self.sessions.details(job)
            && let Some(table) = self.tab_mut(id).and_then(Tab::as_table_mut)
        {
            table.structure_worker_failed(err);
        }
        self.drain();
    }
}
