//! The sidebar: the workspace's tables grouped by schema, and the pane that holds them.

use quary_core::object::{ObjectKind, ObjectRef};
use rune::El;
use rune_kit::shell::{self, PaneState, SidebarRow, SidebarSection};

use crate::commands::Command;
use crate::state::AppState;
use crate::ui::theme::SIZE;
use crate::ui::{Theme, icons};
use crate::workspace::{Workspace, WorkspaceId};

pub const TOGGLE: &str = "sidebar.toggle";

pub const COMMANDS: &[Command] = &[Command {
    id: TOGGLE,
    title: "Toggle Sidebar",
    category: "View",
    default_keys: "ctrl+mod+s, mod+shift+b",
    enabled: |s| s.current().is_some(),
    run: |s, _| {
        if let Some(w) = s.current_mut() {
            w.sidebar.pane.toggle();
        }
    },
}];

pub struct Sidebar {
    pub pane: PaneState,
    /// The table last opened from the list.
    pub selected: Option<ObjectRef>,
}

impl Default for Sidebar {
    fn default() -> Sidebar {
        Sidebar {
            pane: PaneState::new(SIZE.sidebar).range(SIZE.sidebar_min, SIZE.sidebar_max),
            selected: None,
        }
    }
}

/// The lens the split view resizes and collapses the sidebar through.
pub fn pane_mut(s: &mut AppState, id: WorkspaceId) -> &mut PaneState {
    let AppState {
        workspaces, detached, ..
    } = s;
    match workspaces.iter_mut().find(|w| w.id == id) {
        Some(workspace) => &mut workspace.sidebar.pane,
        None => &mut detached.pane,
    }
}

pub fn view(w: &Workspace, theme: &Theme) -> El {
    let id = w.id;
    let mut sb = shell::Sidebar::new().label("Tables");
    let mut at = 0;
    while at < w.tables.len() {
        let schema = w.tables[at].object.schema.as_deref().unwrap_or_default();
        let end = at
            + w.tables[at..]
                .iter()
                .take_while(|t| t.object.schema.as_deref().unwrap_or_default() == schema)
                .count();
        let rows = (at..end).map(|i| {
            let t = &w.tables[i];
            let mut r = SidebarRow::new(t.object.name.clone())
                .icon(if t.kind == ObjectKind::View {
                    &icons::VIEW
                } else {
                    &icons::TABLE
                })
                .height(theme.size.sidebar_row)
                .selected(w.sidebar.selected.as_ref() == Some(&t.object))
                .on_select(move |s: &mut AppState, _| {
                    if let Some(workspace) = s.workspace_mut(id) {
                        workspace.open_table(i);
                    }
                });
            if let Some(n) = t.estimated_rows {
                r = r.detail(compact(n));
            }
            r.build(&theme.kit).key(format!("table/{schema}.{}", t.object.name))
        });
        sb = sb.section(SidebarSection::new(schema.to_owned()).count(end - at).rows(rows));
        at = end;
    }
    sb.build(&theme.kit)
}

/// A row estimate short enough for a sidebar row: `2.5k`, `1.2M`.
fn compact(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Source;

    #[test]
    fn row_estimates_are_shortened() {
        assert_eq!(compact(480), "480");
        assert_eq!(compact(2_500), "2.5k");
        assert_eq!(compact(100_000), "100k");
        assert_eq!(compact(1_200_000), "1.2M");
    }

    #[test]
    fn the_pane_lens_reaches_its_workspace_and_no_other() {
        let mut s = AppState::new(None);
        let (a, b) = (s.open(Source::demo()), s.open(Source::demo()));
        pane_mut(&mut s, b).toggle();
        let pane = |s: &AppState, id| s.workspace(id).map(|w| w.sidebar.pane);
        assert_ne!(pane(&s, a), pane(&s, b));
        assert_eq!(pane(&s, a), Some(Sidebar::default().pane));
    }

    #[test]
    fn the_pane_lens_of_a_closed_workspace_touches_no_open_one() {
        let mut s = AppState::new(None);
        let (a, b) = (s.open(Source::demo()), s.open(Source::demo()));
        s.workspaces.retain(|w| w.id == a);
        pane_mut(&mut s, b).toggle();
        assert_eq!(s.workspace(a).map(|w| w.sidebar.pane), Some(Sidebar::default().pane));
    }
}
