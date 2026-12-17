//! The welcome window's page: the saved connections, then a way into the demo database.

use quary_core::connection::ConnectionConfig;
use rune::{Cx, El, col, text};
use rune_kit::shell::{Page, SidebarRow, SidebarSection};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::source::Source;
use crate::state::AppState;
use crate::ui::Theme;
use crate::ui::icons::Icon;
use crate::windows;

use super::Saved;

const TITLE: &str = "Welcome to Quary";

/// Where a saved connection points: `host:port/database`.
fn address(config: &ConnectionConfig) -> String {
    let mut out = config.host.clone();
    if let Some(port) = config.effective_port() {
        out.push_str(&format!(":{port}"));
    }
    if let Some(database) = &config.database {
        out.push('/');
        out.push_str(database);
    }
    out
}

fn row(config: &ConnectionConfig, t: &Theme) -> El {
    let row = SidebarRow::new(config.name.clone())
        .icon(Icon::Database.svg())
        .subtitle(address(config));
    let row = match Source::saved(config) {
        Some(source) => row.on_select(move |s: &mut AppState, _| {
            windows::open_workspace(s, source.clone());
        }),
        None => row.detail("Not supported yet"),
    };
    row.build(&t.kit).key(format!("welcome/connection/{}", config.id))
}

fn message(title: &str, detail: Option<String>, t: &Theme) -> El {
    let mut body = col()
        .key("welcome/message")
        .items_center()
        .gap(t.space.sm)
        .py(t.space.xxl)
        .child(text(title).font(t.ty.title).color(t.kit.c.text_muted));
    if let Some(detail) = detail {
        body = body.child(
            text(detail)
                .font(t.ty.secondary)
                .color(t.faint_text)
                .wrap()
                .selectable(true),
        );
    }
    body
}

fn connections(saved: &Saved, t: &Theme) -> El {
    match saved {
        Saved::Loading => message("Loading connections…", None, t),
        Saved::Failed(err) => message("The saved connections could not be read", Some(err.clone()), t),
        Saved::Loaded(list) if list.is_empty() => message(
            "No saved connections yet",
            Some("Open a server with --url, or look around the demo database.".to_owned()),
            t,
        ),
        Saved::Loaded(list) => SidebarSection::new("Connections")
            .count(list.len())
            .rows(list.iter().map(|c| row(c, t)))
            .build(&t.kit)
            .key("welcome/connections"),
    }
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = Theme::of(cx);
    let demo = Button::new("Open the Demo Database")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut AppState| {
            windows::open_workspace(s, Source::demo());
        })
        .build(&t.kit)
        .key("welcome/demo");
    let body = col()
        .key("welcome")
        .w_full()
        .max_w(t.size.message)
        .gap(t.space.xl)
        .child(connections(&s.welcome.saved, &t))
        .child(demo);
    let page = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .items_center()
        .padding(t.space.xxl)
        .child(body);
    Page::new(page)
        .title(TITLE)
        .titlebar_inset(cx.titlebar_inset())
        .flat_main(true)
        .build(&t.kit)
}

#[cfg(test)]
mod tests {
    use quary_core::connection::DriverKind;

    use super::*;

    #[test]
    fn a_connection_reads_as_host_port_and_database() {
        let mut config = ConnectionConfig::new("Local", DriverKind::Postgres);
        config.host = "localhost".into();
        assert_eq!(address(&config), "localhost:5432");
        config.port = Some(6543);
        config.database = Some("shop".into());
        assert_eq!(address(&config), "localhost:6543/shop");
    }
}
