//! The connection form's sheet: the URL over the fields the driver declares, the test result
//! and the save buttons in its footer.

use quary_core::connection::{DatabaseField, DriverKind, Environment, SafeMode, TextField, TlsMode};
use rune::{El, FileDialogOptions, Tx, col, color::hex, el, row, text};
use rune_kit::{
    Badge, Button, ButtonVariant, Checkbox, Dialog, Field, SegmentedControl, Select, SelectAppearance, SelectOption,
    SelectState, Spinner, Switch, TextInput,
};

use crate::commands;
use crate::source;
use crate::state::AppState;
use crate::ui::Theme;

use super::commands::{CANCEL, SAVE, SAVE_AND_CONNECT, STOP_TEST, TEST};
use super::{ConnectionForm, Edit, Pane, Pickers, Test, pickers_mut, text_mut, with_form};

const WIDTH: f32 = 560.0;
const PORT_WIDTH: f32 = 120.0;

/// The colours a connection can be marked with, after the system palette.
pub const COLOURS: [(&str, &str); 8] = [
    ("#ff3b30", "Red"),
    ("#ff9500", "Orange"),
    ("#ffcc00", "Yellow"),
    ("#34c759", "Green"),
    ("#30b0c7", "Teal"),
    ("#5856d6", "Indigo"),
    ("#af52de", "Purple"),
    ("#8e8e93", "Grey"),
];
const NO_COLOUR: &str = "none";
const NO_GROUP: &str = "none";
/// Shown until safe mode does what its levels say.
const NOT_ENFORCED: &str = "Not enforced yet: statements still run without a check.";
const ENVIRONMENTS: [Environment; 4] = [
    Environment::Local,
    Environment::Development,
    Environment::Staging,
    Environment::Production,
];

fn key(part: &str) -> String {
    format!("connection-form/{part}")
}

fn text_key(field: TextField) -> String {
    let name = match field {
        TextField::Name => "name",
        TextField::Host => "host",
        TextField::Port => "port",
        TextField::User => "user",
        TextField::Database => "database",
        TextField::CaCert => "ca-cert",
        TextField::ClientCert => "client-cert",
        TextField::ClientKey => "client-key",
        TextField::SshHost => "ssh-host",
        TextField::SshPort => "ssh-port",
        TextField::SshUser => "ssh-user",
        TextField::SshIdentity => "ssh-identity",
        TextField::SshJump => "ssh-jump",
    };
    key(name)
}

fn input(form: &ConnectionForm, edit: Edit, label: &str, placeholder: &str, invalid: bool, t: &Theme) -> TextInput {
    let empty = rune::TextEdit::default();
    TextInput::new(form.edit(edit).unwrap_or(&empty))
        .label(label)
        .placeholder(placeholder)
        .width(None)
        .invalid(invalid)
        .on_edit(move |s: &mut AppState| text_mut(s, edit))
        .on_change(move |s: &mut AppState, _| with_form(s, |form| form.typed(edit)))
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            commands::press(s, SAVE, tx);
        })
        .text_style(t.kit.ty.ui)
}

fn text_field(form: &ConnectionForm, field: TextField, label: &str, placeholder: &str, t: &Theme) -> El {
    let problem = form.problem(field);
    let control = input(form, Edit::Field(field), label, placeholder, problem.is_some(), t)
        .build(&t.kit)
        .key(text_key(field));
    Field::new()
        .label(label)
        .error_opt(problem)
        .control(control)
        .build(&t.kit)
        .grow(1.0)
        .min_w(0.0)
}

/// A path field with a button that picks the file.
fn file_field(form: &ConnectionForm, field: TextField, label: &str, placeholder: &str, t: &Theme) -> El {
    let problem = form.problem(field);
    let control = input(form, Edit::Field(field), label, placeholder, problem.is_some(), t)
        .build(&t.kit)
        .key(text_key(field))
        .grow(1.0)
        .min_w(0.0);
    let title = format!("Choose the {}", label.to_lowercase());
    let choose = Button::new("Choose…")
        .variant(ButtonVariant::Outline)
        .on_press(move |_: &mut AppState, tx: &mut Tx| {
            let options = FileDialogOptions {
                title: title.clone(),
                ..FileDialogOptions::default()
            };
            tx.open_file(options, move |s: &mut AppState, chosen, _| {
                if let Ok(Some(path)) = chosen {
                    with_form(s, |form| form.set_field(field, path.to_string_lossy().into_owned()));
                }
            });
        })
        .build(&t.kit)
        .key(format!("{}/choose", text_key(field)));
    Field::new()
        .label(label)
        .error_opt(problem)
        .control(row().w_full().gap(t.space.md).center_y().child(control).child(choose))
        .build(&t.kit)
        .grow(1.0)
        .min_w(0.0)
}

type PickerLens = fn(&mut Pickers) -> &mut SelectState;

struct Picker<'a> {
    part: &'static str,
    label: &'static str,
    options: Vec<SelectOption>,
    current: String,
    state: &'a SelectState,
    lens: PickerLens,
    swatches: bool,
}

fn picker(
    p: Picker<'_>,
    choose: impl Fn(&mut ConnectionForm, &str) + Clone + 'static,
    t: &Theme,
    popups: &mut Vec<El>,
) -> El {
    picker_field(p, choose, t, popups).build(&t.kit).grow(1.0).min_w(0.0)
}

fn picker_field(
    p: Picker<'_>,
    choose: impl Fn(&mut ConnectionForm, &str) + Clone + 'static,
    t: &Theme,
    popups: &mut Vec<El>,
) -> Field {
    let lens = p.lens;
    let mut select = Select::options(key(p.part), p.options);
    if p.swatches {
        select = select.option_leading(|option| swatch(option.id));
        if let Some(dot) = swatch(&p.current) {
            select = select.leading(dot);
        }
    }
    let control = select
        .label(p.label)
        .current(Some(&p.current))
        .appearance(SelectAppearance::Field)
        .fill()
        .open_state(p.state, move |s: &mut AppState| lens(pickers_mut(s)))
        .on_choose(move |s: &mut AppState, id: &str, _: &mut Tx| {
            let choose = choose.clone();
            with_form(s, move |form| choose(form, id));
        })
        .build(&t.kit, popups);
    Field::new().label(p.label).control(control)
}

fn swatch(colour: &str) -> Option<El> {
    let fill = hex(colour)?;
    Some(el().size(10.0, 10.0).radius(5.0).fill(fill))
}

fn pair(left: El, right: El, t: &Theme) -> El {
    row().w_full().gap(t.space.lg).items_start().child(left).child(right)
}

fn details(s: &AppState, form: &ConnectionForm, t: &Theme, popups: &mut Vec<El>) -> El {
    let draft = &form.draft;
    let colours = std::iter::once(SelectOption::new(NO_COLOUR, "None"))
        .chain(COLOURS.iter().map(|(hex, name)| SelectOption::new(*hex, *name)))
        .collect();
    let colour = Picker {
        part: "colour",
        label: "Colour",
        options: colours,
        current: draft.colour.clone().unwrap_or_else(|| NO_COLOUR.to_owned()),
        state: &form.pickers.colour,
        lens: |p| &mut p.colour,
        swatches: true,
    };
    let colour = picker(
        colour,
        |form, id| {
            form.draft.colour = (id != NO_COLOUR).then(|| id.to_owned());
            form.changed();
        },
        t,
        popups,
    );
    let environment = Picker {
        part: "environment",
        label: "Environment",
        options: ENVIRONMENTS
            .iter()
            .map(|e| SelectOption::new(e.label(), e.label()))
            .collect(),
        current: draft.environment.label().to_owned(),
        state: &form.pickers.environment,
        lens: |p| &mut p.environment,
        swatches: false,
    };
    let environment = picker(
        environment,
        |form, id| {
            if let Some(environment) = ENVIRONMENTS.into_iter().find(|e| e.label() == id) {
                form.draft.set_environment(environment);
                form.changed();
            }
        },
        t,
        popups,
    );
    let groups = s.welcome.store().map(|store| store.groups()).unwrap_or_default();
    let group = Picker {
        part: "group",
        label: "Group",
        options: std::iter::once(SelectOption::new(NO_GROUP, "No group"))
            .chain(
                groups
                    .iter()
                    .map(|g| SelectOption::new(g.id.to_string(), g.name.clone())),
            )
            .collect(),
        current: draft
            .group
            .as_ref()
            .map_or_else(|| NO_GROUP.to_owned(), ToString::to_string),
        state: &form.pickers.group,
        lens: |p| &mut p.group,
        swatches: false,
    };
    let ids: Vec<_> = groups.iter().map(|g| g.id.clone()).collect();
    let group = picker(
        group,
        move |form, id| {
            form.draft.group = ids.iter().find(|g| g.to_string() == id).cloned();
            form.changed();
        },
        t,
        popups,
    );
    let safe_mode = Picker {
        part: "safe-mode",
        label: "Safe mode",
        options: SafeMode::ALL
            .iter()
            .map(|m| SelectOption::new(m.label(), m.label()))
            .collect(),
        current: draft.safe_mode.label().to_owned(),
        state: &form.pickers.safe_mode,
        lens: |p| &mut p.safe_mode,
        swatches: false,
    };
    let mut safe_mode = picker_field(
        safe_mode,
        |form, id| {
            if let Some(mode) = SafeMode::ALL.into_iter().find(|m| m.label() == id) {
                form.draft.safe_mode = mode;
                form.changed();
            }
        },
        t,
        popups,
    );
    if draft.safe_mode != SafeMode::Off {
        safe_mode = safe_mode.suffix(NOT_ENFORCED);
    }
    let safe_mode = safe_mode.build(&t.kit).grow(1.0).min_w(0.0);
    col()
        .w_full()
        .gap(t.space.md)
        .child(pair(colour, environment, t))
        .child(pair(group, safe_mode, t))
}

fn connection(form: &ConnectionForm, t: &Theme, popups: &mut Vec<El>) -> El {
    let draft = &form.draft;
    let fields = draft.driver.form();
    let driver = Picker {
        part: "driver",
        label: "Kind",
        options: source::offered(draft.driver)
            .map(|d| SelectOption::new(d.scheme(), d.label()))
            .collect(),
        current: draft.driver.scheme().to_owned(),
        state: &form.pickers.driver,
        lens: |p| &mut p.driver,
        swatches: false,
    };
    let driver = picker(
        driver,
        |form, id| {
            if let Some(driver) = DriverKind::SAVEABLE.into_iter().find(|d| d.scheme() == id) {
                form.set_driver(driver);
            }
        },
        t,
        popups,
    );
    let url = Field::new()
        .label("URL")
        .suffix("Paste a URL to fill in the fields below.")
        .error_opt(form.url_error.clone())
        .control(
            input(form, Edit::Url, "URL", fields.url_example, form.url_error.is_some(), t)
                .on_blur(|s: &mut AppState, _: &mut Tx| with_form(s, ConnectionForm::settle_url))
                .build(&t.kit)
                .key(key("url")),
        )
        .build(&t.kit);
    let name = text_field(form, TextField::Name, "Name", "Local shop", t);
    let mut section = col().w_full().gap(t.space.md).child(pair(name, driver, t)).child(url);
    if let Some(server) = fields.server {
        let port = text_field(form, TextField::Port, "Port", &server.default_port.to_string(), t)
            .grow(0.0)
            .w(PORT_WIDTH)
            .min_w(PORT_WIDTH);
        section = section
            .child(pair(
                text_field(form, TextField::Host, "Host", server.default_host, t),
                port,
                t,
            ))
            .child(pair(
                text_field(form, TextField::User, "User", server.user_example, t),
                password(form, t),
                t,
            ));
    }
    section.child(match fields.database {
        DatabaseField::Name { example } => text_field(form, TextField::Database, "Database", example, t),
        DatabaseField::File { example } => file_field(form, TextField::Database, "Database file", example, t),
    })
}

fn password(form: &ConnectionForm, t: &Theme) -> El {
    let placeholder = match form.editing {
        true => "Unchanged",
        false => "Password",
    };
    let control = input(form, Edit::Password, "Password", placeholder, false, t)
        .secure()
        .build(&t.kit)
        .key(key("password"));
    let never = Checkbox::new(form.never_save)
        .label("Don't save in the Keychain")
        .on_toggle(|s: &mut AppState| with_form(s, ConnectionForm::toggle_never_save))
        .build(&t.kit)
        .key(key("never-save"));
    Field::new()
        .label("Password")
        .control(col().w_full().gap(t.space.sm).child(control).child(never))
        .build(&t.kit)
        .grow(1.0)
        .min_w(0.0)
}

/// What a connection does with the CA certificate field left empty.
pub(super) fn ca_placeholder(mode: TlsMode) -> &'static str {
    match mode {
        TlsMode::Disable => "Not used without TLS",
        TlsMode::Prefer => "None: the server is not verified",
        TlsMode::Require => "None: encrypted, but the server is not verified",
        TlsMode::VerifyCa => "Required",
        TlsMode::VerifyFull => "The system's trusted roots",
    }
}

fn tls(form: &ConnectionForm, t: &Theme, popups: &mut Vec<El>) -> El {
    let mode = Picker {
        part: "tls-mode",
        label: "TLS",
        options: TlsMode::ALL
            .iter()
            .map(|m| SelectOption::new(m.as_str(), m.label()))
            .collect(),
        current: form.draft.tls_mode.as_str().to_owned(),
        state: &form.pickers.tls,
        lens: |p| &mut p.tls,
        swatches: false,
    };
    let mode = picker(
        mode,
        |form, id| {
            if let Some(mode) = TlsMode::parse(id) {
                form.draft.tls_mode = mode;
                form.changed();
            }
        },
        t,
        popups,
    );
    col()
        .w_full()
        .gap(t.space.md)
        .child(mode)
        .child(file_field(
            form,
            TextField::CaCert,
            "CA certificate",
            ca_placeholder(form.draft.tls_mode),
            t,
        ))
        .child(file_field(form, TextField::ClientCert, "Client certificate", "None", t))
        .child(file_field(form, TextField::ClientKey, "Client key", "None", t))
}

fn ssh(form: &ConnectionForm, t: &Theme) -> El {
    let toggle = Switch::new(form.draft.use_ssh)
        .label("Connect through an SSH tunnel")
        .on_toggle(|s: &mut AppState| {
            with_form(s, |form| {
                form.draft.use_ssh = !form.draft.use_ssh;
                form.changed();
            })
        })
        .build(&t.kit)
        .key(key("ssh"));
    let mut section = col().w_full().gap(t.space.md).child(toggle);
    if form.draft.use_ssh {
        let port = text_field(form, TextField::SshPort, "Port", "22", t)
            .grow(0.0)
            .w(PORT_WIDTH)
            .min_w(PORT_WIDTH);
        section = section
            .child(pair(
                text_field(form, TextField::SshHost, "SSH host", "bastion.example.com", t),
                port,
                t,
            ))
            .child(pair(
                text_field(form, TextField::SshUser, "SSH user", "From ~/.ssh/config", t),
                text_field(form, TextField::SshJump, "Jump host", "None", t),
                t,
            ))
            .child(file_field(
                form,
                TextField::SshIdentity,
                "Identity file",
                "From ~/.ssh/config or the agent",
                t,
            ));
    }
    section
}

fn tabs(form: &ConnectionForm, t: &Theme) -> El {
    let panes = form.panes();
    let labels: Vec<&str> = panes.iter().map(|pane| pane.label()).collect();
    let selected = panes.iter().position(|pane| *pane == form.pane);
    let shown = panes.clone();
    let mut control = SegmentedControl::new(&labels, selected)
        .as_tabs()
        .fit()
        .label("Connection settings")
        .on_pick(move |s: &mut AppState, at: usize, _: &mut Tx| {
            if let Some(pane) = shown.get(at).copied() {
                with_form(s, |form| form.pane = pane);
            }
        });
    for (at, pane) in panes.iter().enumerate() {
        let count = form.problems_in(*pane);
        if count > 0 {
            control = control.trailing(at, Badge::new(count.to_string()).build(&t.kit));
        }
    }
    row()
        .w_full()
        .justify_center()
        .child(control.build(&t.kit).key(key("tabs")))
}

fn status(form: &ConnectionForm, t: &Theme) -> El {
    let line = |message: String, colour| {
        text(message)
            .font(t.ty.secondary)
            .color(colour)
            .wrap()
            .selectable(true)
            .grow(1.0)
            .shrink()
    };
    let shown = match &form.test {
        Test::Idle => el(),
        Test::Testing { .. } => row()
            .gap(t.space.sm)
            .center_y()
            .child(Spinner::new().size(14.0).build(&t.kit))
            .child(line("Testing the connection…".to_owned(), t.kit.c.text_muted)),
        Test::Passed(version) => line(
            format!("Connected to {} {version}", form.draft.driver.label()),
            t.change.inserted.text,
        ),
        Test::Failed(message) => line(message.clone(), t.change.deleted.text),
    };
    row().key(key("status")).w_full().min_w(0.0).center_y().child(shown)
}

fn button(s: &AppState, id: &'static str, label: &str, variant: ButtonVariant, t: &Theme) -> El {
    let mut button = Button::new(label)
        .variant(variant)
        .disabled(!commands::is_enabled(s, id))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            commands::press(s, id, tx);
        });
    if let Some(reason) = commands::missing(s, id) {
        button = button.help(reason);
    }
    button.build(&t.kit).key(key(id.trim_start_matches("connection_form.")))
}

fn footer(s: &AppState, form: &ConnectionForm, t: &Theme) -> El {
    let test = match form.testing() {
        true => button(s, STOP_TEST, "Stop", ButtonVariant::Outline, t),
        false => button(s, TEST, "Test Connection", ButtonVariant::Outline, t),
    };
    let buttons = row()
        .w_full()
        .gap(t.space.md)
        .center_y()
        .justify_end()
        .child(test)
        .child(button(s, CANCEL, "Cancel", ButtonVariant::Outline, t))
        .child(button(
            s,
            SAVE_AND_CONNECT,
            "Save and Connect",
            ButtonVariant::Outline,
            t,
        ))
        .child(button(s, SAVE, "Save", ButtonVariant::Submit, t).default_button());
    let mut footer = col().w_full().gap(t.space.md);
    if form.test != Test::Idle {
        footer = footer.child(status(form, t));
    }
    footer.child(buttons)
}

fn notice(form: &ConnectionForm, t: &Theme) -> Option<El> {
    let notice = form.notice.clone()?;
    Some(
        text(notice)
            .font(t.ty.secondary)
            .color(t.change.deleted.text)
            .wrap()
            .key(key("notice")),
    )
}

fn confirm_discard(form: &ConnectionForm, t: &Theme, layer: &mut Vec<El>) {
    let keep = Button::new("Keep Editing")
        .variant(ButtonVariant::Outline)
        .on_press(|s: &mut AppState, tx: &mut Tx| super::keep_editing(s, tx))
        .build(&t.kit)
        .key(key("keep-editing"));
    let discard = Button::new("Discard")
        .variant(ButtonVariant::Danger)
        .on_press(|s: &mut AppState, tx: &mut Tx| super::give_up(s, tx))
        .build(&t.kit)
        .key(key("discard"))
        .default_button();
    Dialog::new(key("confirm-discard"), "Discard your changes?")
        .open(form.confirm_discard)
        .description("The connection keeps what it had before the form opened.")
        .width(400.0)
        .fit()
        .footer(row().gap(t.space.md).justify_end().w_full().child(keep).child(discard))
        .on_close_tx(|s: &mut AppState, tx: &mut Tx| super::keep_editing(s, tx))
        .build(&t.kit, layer);
}

/// The form over the welcome window, while it is open.
pub fn view(s: &AppState, t: &Theme, layer: &mut Vec<El>) {
    let Some(form) = super::form(s) else { return };
    let mut popups = Vec::new();
    let pane = match form.pane {
        Pane::Connection => connection(form, t, &mut popups),
        Pane::Details => details(s, form, t, &mut popups),
        Pane::Tls => tls(form, t, &mut popups),
        Pane::Ssh => ssh(form, t),
    };
    let mut body = col()
        .key(key("body"))
        .w_full()
        .gap(t.space.lg)
        .child(tabs(form, t))
        .child(pane.key(key(&format!("pane/{}", form.pane.slug()))));
    if let Some(notice) = notice(form, t) {
        body = body.child(notice);
    }
    let title = match form.editing {
        true => format!("Edit “{}”", form.original_name()),
        false => "New Connection".to_owned(),
    };
    Dialog::new(key("sheet"), title)
        .open(true)
        .width(WIDTH)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(body)
        .footer(footer(s, form, t))
        .on_close(|s: &mut AppState| super::request_close(s))
        .build(&t.kit, layer);
    layer.extend(popups);
    confirm_discard(form, t, layer);
}
