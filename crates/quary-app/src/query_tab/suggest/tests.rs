use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use quary_core::capabilities::Capabilities;
use quary_core::complete::{Completion, Suggestion, SuggestionKind};
use quary_core::driver::{Cancel, ConnectionTarget, Driver, DriverKind, Event as RunEvent, RunOptions};
use quary_core::driver::{ServerInfo, Session};
use quary_core::error::DbError;
use quary_core::object::{DbObject, ObjectKind, ObjectRef};
use quary_core::schema::{SchemaInfo, SchemaObject, TableStructure};
use quary_core::split::RunScope;
use rune::{Env, Runtime};

use super::*;
use crate::demo::DemoDriver;
use crate::source::Source;
use crate::windows::{self, Role};

fn app(source: Source) -> (AppState, TabAt) {
    let mut s = AppState::new(None);
    let workspace = s.open(source);
    s.windows.opened(windows::MAIN, Role::Workspace(workspace));
    let w = s.workspace_mut(workspace).expect("the workspace opened");
    w.connect();
    let tab = w.active_tab.expect("a workspace opens with a tab");
    (s, TabAt { workspace, tab })
}

fn demo() -> (AppState, TabAt) {
    app(Source::demo())
}

fn query(s: &mut AppState, at: TabAt) -> &mut QueryTab {
    s.query_mut(at).expect("the tab holds a query")
}

/// Shows `marked` with the caret in the place of its `|`, as a click would leave it.
fn show(s: &mut AppState, at: TabAt, marked: &str) {
    let caret = marked.find('|').expect("the caret is marked");
    let q = query(s, at);
    q.sql = TextEdit::new(marked.replacen('|', "", 1));
    q.sql.set_caret(caret);
    q.sql.focused = true;
    moved(s, at);
}

/// Types `text` one character at a time, with the reports the editor sends after each.
fn write(s: &mut AppState, at: TabAt, text: &str) {
    for c in text.chars() {
        query(s, at).sql.insert(&c.to_string());
        edited(s, at, &mut Tx::default());
        moved(s, at);
    }
}

/// Presses a key once the window has drawn the list as it is.
fn press(s: &mut AppState, at: TabAt, pressed: Key) -> bool {
    query(s, at).suggest.is_drawn.set(true);
    press_at_once(s, at, pressed)
}

fn press_at_once(s: &mut AppState, at: TabAt, pressed: Key) -> bool {
    let ev = KeyEvent {
        key: pressed,
        mods: Mods::NONE,
    };
    key(s, at, &ev, &mut Tx::default())
}

fn labels(s: &mut AppState, at: TabAt) -> Vec<String> {
    match query(s, at).suggest.phase.shown() {
        Some(Shown::Items(items, _)) => items.iter().map(|item| item.label.clone()).collect(),
        _ => Vec::new(),
    }
}

fn selected(s: &mut AppState, at: TabAt) -> Option<String> {
    let item = query(s, at).suggest.phase.selected()?;
    Some(item.label.clone())
}

#[test]
fn typing_a_name_opens_the_list_and_return_takes_it_as_one_undo_step() {
    let (mut s, at) = demo();
    show(&mut s, at, "SELECT 'é' FROM |\nWHERE id = 1");
    write(&mut s, at, "ord");
    assert!(labels(&mut s, at).contains(&"order_lines".to_owned()));
    assert_eq!(selected(&mut s, at).as_deref(), Some("orders"));
    assert!(press(&mut s, at, Key::Enter));
    let q = query(&mut s, at);
    assert_eq!(q.sql.text, "SELECT 'é' FROM orders\nWHERE id = 1");
    assert_eq!(q.sql.range().0, "SELECT 'é' FROM orders".len());
    assert_eq!(q.suggest.phase, Phase::Closed);
    q.sql.undo();
    assert_eq!(q.sql.text, "SELECT 'é' FROM ord\nWHERE id = 1");
}

#[test]
fn a_quoted_name_is_replaced_with_its_quotes() {
    let (mut s, at) = demo();
    show(&mut s, at, "SELECT * FROM \"c|\" -- één");
    write(&mut s, at, "u");
    assert_eq!(selected(&mut s, at).as_deref(), Some("customers"));
    assert!(press(&mut s, at, Key::Tab));
    assert_eq!(query(&mut s, at).sql.text, "SELECT * FROM \"customers\" -- één");
}

#[test]
fn a_closed_list_leaves_every_key_to_the_editor() {
    let (mut s, at) = demo();
    let keys = || [Key::Up, Key::Down, Key::Enter, Key::Tab, Key::Escape];
    show(&mut s, at, "SELECT * FROM ord|");
    for pressed in keys() {
        assert!(!press(&mut s, at, pressed.clone()), "{pressed:?}");
    }
    for marked in ["SELECT 'ord|'", "SELECT 1 -- ord|", "SELECT /* ord| */ 1"] {
        show(&mut s, at, marked);
        write(&mut s, at, "e");
        assert_eq!(query(&mut s, at).suggest.phase, Phase::Closed, "{marked}");
        for pressed in keys() {
            assert!(!press(&mut s, at, pressed.clone()), "{pressed:?} in {marked}");
        }
    }
}

#[test]
fn an_open_list_takes_only_plain_keys() {
    let (mut s, at) = demo();
    show(&mut s, at, "SELECT * FROM |");
    write(&mut s, at, "ord");
    let first = selected(&mut s, at);
    for mods in [Mods::CMD, Mods::SHIFT, Mods::CTRL] {
        let ev = KeyEvent { key: Key::Down, mods };
        assert!(!key(&mut s, at, &ev, &mut Tx::default()));
    }
    assert!(!press(&mut s, at, Key::Left));
    assert_eq!(selected(&mut s, at), first);
    assert!(press(&mut s, at, Key::Down));
    assert_ne!(selected(&mut s, at), first);
    assert!(press(&mut s, at, Key::Up));
    assert_eq!(selected(&mut s, at), first);
    assert!(press(&mut s, at, Key::Escape));
    assert!(!press(&mut s, at, Key::Escape), "the next Escape is the editor's");
}

#[test]
fn moving_the_caret_selecting_and_pasting_show_no_list() {
    let (mut s, at) = demo();
    show(&mut s, at, "SELECT * FROM |");
    write(&mut s, at, "ord");
    query(&mut s, at).sql.set_caret(3);
    moved(&mut s, at);
    assert_eq!(query(&mut s, at).suggest.phase, Phase::Closed);

    show(&mut s, at, "SELECT * FROM |");
    query(&mut s, at).sql.insert("ord");
    edited(&mut s, at, &mut Tx::default());
    moved(&mut s, at);
    assert_eq!(query(&mut s, at).suggest.phase, Phase::Closed, "pasted");

    query(&mut s, at).sql.set_selection(0, 6);
    let w = s.workspace_mut(at.workspace).expect("the workspace is open");
    ask(w);
    assert_eq!(query(&mut s, at).suggest.phase, Phase::Closed, "selected");
}

#[test]
fn asking_lists_what_fits_before_anything_is_typed_and_says_when_nothing_does() {
    let (mut s, at) = demo();
    show(&mut s, at, "SELECT | FROM public.orders o");
    ask(s.workspace_mut(at.workspace).expect("the workspace is open"));
    assert!(labels(&mut s, at).contains(&"order_id".to_owned()));
    let said = query(&mut s, at).suggest.unsaid.take();
    let count = labels(&mut s, at).len();
    assert_eq!(said, Some(format!("{count} suggestions: id, column, int8")));

    show(&mut s, at, "SELECT 'a|'");
    ask(s.workspace_mut(at.workspace).expect("the workspace is open"));
    let q = query(&mut s, at);
    assert_eq!(q.suggest.phase.shown(), Some(Shown::Message(list::NOTHING)));
    assert_eq!(q.suggest.unsaid.take().as_deref(), Some(list::NOTHING));
    assert!(!press(&mut s, at, Key::Down), "the message takes no key but Escape");
    assert_eq!(query(&mut s, at).suggest.phase, Phase::Closed);
    ask(s.workspace_mut(at.workspace).expect("the workspace is open"));
    assert!(press(&mut s, at, Key::Escape));
    assert_eq!(query(&mut s, at).suggest.phase, Phase::Closed);
}

#[test]
fn return_after_an_alias_is_a_new_line_until_an_arrow_selects() {
    for alias in ["ol", "oi", "ord", "li", "us", "wh"] {
        for before in ["SELECT * FROM orders ", "SELECT * FROM customers c JOIN orders "] {
            let (mut s, at) = demo();
            show(&mut s, at, &format!("{before}|"));
            write(&mut s, at, alias);
            assert!(!press(&mut s, at, Key::Enter), "{before}{alias}");
            assert_eq!(query(&mut s, at).sql.text, format!("{before}{alias}"));
            assert_eq!(query(&mut s, at).suggest.phase, Phase::Closed);
        }
    }
    let typed = |s: &mut AppState, at: TabAt| {
        show(s, at, "SELECT * FROM orders |");
        write(s, at, "wh");
        assert_eq!(selected(s, at).as_deref(), Some("where"));
    };
    let (mut s, at) = demo();
    typed(&mut s, at);
    assert!(press(&mut s, at, Key::Tab), "Tab always takes it");
    assert_eq!(query(&mut s, at).sql.text, "SELECT * FROM orders where");
    typed(&mut s, at);
    assert!(press(&mut s, at, Key::Down));
    assert!(press(&mut s, at, Key::Up));
    assert!(press(&mut s, at, Key::Enter), "an arrow selected it");
    assert_eq!(query(&mut s, at).sql.text, "SELECT * FROM orders where");
}

#[test]
fn a_list_that_was_not_drawn_yet_takes_no_key() {
    let (mut s, at) = demo();
    for pressed in [Key::Enter, Key::Tab, Key::Down, Key::Escape] {
        show(&mut s, at, "SELECT * FROM |");
        write(&mut s, at, "ord");
        assert!(!press_at_once(&mut s, at, pressed.clone()), "{pressed:?}");
        assert_eq!(query(&mut s, at).sql.text, "SELECT * FROM ord");
    }
}

fn suggestion(label: &str) -> Suggestion {
    Suggestion {
        label: label.to_owned(),
        name: label.to_owned(),
        schema: Some("public".to_owned()),
        insert: label.to_owned(),
        kind: SuggestionKind::Object(ObjectKind::View),
        detail: Some("public".to_owned()),
    }
}

fn found(labels: &[&str], loading: bool) -> Event {
    looked_up(labels, loading, false)
}

fn looked_up(labels: &[&str], loading: bool, asked: bool) -> Event {
    Event::Found {
        spot: Spot { revision: 1, caret: 4 },
        asked,
        completion: Some(Completion {
            replace: 2..4,
            items: labels.iter().map(|label| suggestion(label)).collect(),
            tentative: false,
            wanted: Vec::new(),
        }),
        loading,
        is_too_long: false,
        is_seen: true,
    }
}

fn stepped(phase: &mut Phase, event: Event) -> Vec<Effect> {
    step(phase, event).into_iter().collect()
}

#[test]
fn voiceover_hears_once_that_a_list_opened_and_then_what_an_arrow_selects() {
    let say = |text: &str| vec![Effect::Say(text.to_owned())];
    let mut phase = Phase::Closed;
    assert_eq!(stepped(&mut phase, looked_up(&[], true, true)), say(list::LOADING));
    assert_eq!(stepped(&mut phase, looked_up(&[], true, true)), []);
    assert_eq!(
        stepped(&mut phase, looked_up(&["a"], false, true)),
        say("1 suggestion: a, view, public")
    );
    let mut phase = Phase::Closed;
    let say = |label: &str| vec![Effect::Say(format!("{label}, view, public"))];
    assert_eq!(
        stepped(&mut phase, found(&["a", "b", "c"], false)),
        [Effect::Say("3 suggestions".to_owned())]
    );
    assert_eq!(
        stepped(&mut phase, found(&["b", "a"], false)),
        [],
        "typing on is silent"
    );
    assert_eq!(stepped(&mut phase, found(&["a", "b"], false)), []);
    assert_eq!(stepped(&mut phase, Event::Move(1)), say("b"));
    assert_eq!(stepped(&mut phase, Event::Move(1)), say("a"));
    assert_eq!(stepped(&mut phase, Event::Move(-1)), say("b"));
}

#[test]
fn what_loads_later_joins_an_open_list_and_opens_a_waiting_one() {
    let mut phase = Phase::Closed;
    stepped(&mut phase, found(&[], true));
    assert!(matches!(phase, Phase::Waiting { .. }));
    assert_eq!(phase.shown(), None, "nobody asked");
    stepped(&mut phase, found(&["a", "b"], true));
    assert!(!phase.takes(true), "Return was meant for the text");
    assert!(phase.takes(false));
    stepped(&mut phase, found(&["new", "a", "b"], true));
    assert_eq!(phase.selected().map(|item| item.label.as_str()), Some("a"));
    stepped(&mut phase, Event::Move(1));
    assert!(phase.takes(true));
    assert_eq!(stepped(&mut phase, found(&["new", "a", "b"], false)), []);
    assert_eq!(phase.selected().map(|item| item.label.as_str()), Some("b"));
    assert!(phase.takes(true));
    stepped(&mut phase, found(&[], false));
    assert_eq!(phase, Phase::Closed);
}

#[test]
fn a_user_who_asked_and_chose_none_yet_keeps_the_best_one_selected() {
    let opened = || {
        let mut phase = Phase::Closed;
        stepped(&mut phase, looked_up(&["o"], true, true));
        phase
    };
    let label = |phase: &Phase| phase.selected().map(|item| item.label.clone());

    let mut phase = opened();
    let said = stepped(&mut phase, looked_up(&["id", "o"], true, true));
    assert_eq!(said, [Effect::Say("2 suggestions: id, view, public".to_owned())]);
    assert_eq!(label(&phase).as_deref(), Some("id"));
    assert!(!phase.takes(true), "Return was meant for the one that was seen");
    assert!(phase.takes(false));
    assert_eq!(stepped(&mut phase, looked_up(&["id", "note", "o"], false, true)), []);
    assert!(!phase.takes(true), "nothing was chosen since");

    let mut phase = opened();
    let mut unseen = looked_up(&["id", "o"], false, true);
    if let Event::Found { is_seen, .. } = &mut unseen {
        *is_seen = false;
    }
    stepped(&mut phase, unseen);
    assert_eq!(label(&phase).as_deref(), Some("id"));
    assert!(phase.takes(true), "no other one was seen");

    let mut phase = opened();
    stepped(&mut phase, Event::Move(1));
    assert_eq!(stepped(&mut phase, looked_up(&["id", "o"], false, true)), []);
    assert_eq!(label(&phase).as_deref(), Some("o"), "an arrow selected it");
    assert!(phase.takes(true));
}

#[test]
fn an_entry_chosen_with_an_arrow_never_turns_into_another_one() {
    let mut phase = Phase::Closed;
    stepped(&mut phase, found(&["a", "b"], true));
    stepped(&mut phase, Event::Move(1));
    let mut loaded = found(&["b", "a"], true);
    if let Event::Found {
        completion: Some(completion),
        ..
    } = &mut loaded
    {
        completion.items[0].insert = "public.b".to_owned();
    }
    stepped(&mut phase, loaded);
    assert_eq!(phase.selected().map(|item| item.insert.as_str()), Some("public.b"));
    assert!(phase.takes(true));
    stepped(&mut phase, found(&["a", "c"], false));
    assert!(!phase.takes(true), "the chosen entry is gone");
    assert!(phase.takes(false));
}

#[test]
fn a_script_too_long_for_one_lookup_says_so_only_when_asked() {
    let too_long = |asked| Event::Found {
        spot: Spot { revision: 1, caret: 4 },
        asked,
        completion: None,
        loading: true,
        is_too_long: true,
        is_seen: true,
    };
    let mut phase = Phase::Closed;
    assert_eq!(stepped(&mut phase, too_long(false)), []);
    assert_eq!(phase, Phase::Closed);
    let said = Effect::Say(list::TOO_LONG.to_owned());
    assert_eq!(stepped(&mut phase, too_long(true)), [said]);
    assert_eq!(phase.shown(), Some(Shown::Message(list::TOO_LONG)));
}

#[test]
fn a_tab_that_ran_a_search_path_names_tables_with_their_schema() {
    let (mut s, at) = demo();
    let first = |s: &mut AppState| {
        show(s, at, "SELECT * FROM |");
        write(s, at, "ord");
        let item = query(s, at).suggest.phase.selected().cloned();
        item.map(|item| item.insert)
    };
    assert_eq!(first(&mut s).as_deref(), Some("orders"));
    show(&mut s, at, "SET search_path = audit|");
    let flavor = DemoDriver.dialect().flavor();
    query(&mut s, at).start(at.tab, RunScope::All, flavor);
    assert_eq!(first(&mut s).as_deref(), Some("public.orders"));
}

/// A database with one table, whose structure cannot be read.
#[derive(Default)]
struct Unreadable {
    asked: Arc<AtomicUsize>,
}

struct UnreadableSession {
    asked: Arc<AtomicUsize>,
}

struct Ignored;

impl Cancel for Ignored {
    fn cancel(&self) {}
}

impl Driver for Unreadable {
    fn kind(&self) -> DriverKind {
        DriverKind::Demo
    }

    fn dialect(&self) -> &'static dyn Dialect {
        DemoDriver.dialect()
    }

    fn capabilities(&self) -> Capabilities {
        DemoDriver.capabilities()
    }

    fn connect(&self, _target: &ConnectionTarget) -> Result<Box<dyn Session>, DbError> {
        Ok(Box::new(UnreadableSession {
            asked: self.asked.clone(),
        }))
    }
}

impl Session for UnreadableSession {
    fn server_info(&mut self) -> Result<ServerInfo, DbError> {
        Ok(ServerInfo::default())
    }

    fn databases(&mut self) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }

    fn objects(&mut self) -> Result<Vec<DbObject>, DbError> {
        Ok(Vec::new())
    }

    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError> {
        Ok(vec![SchemaInfo {
            name: "public".to_owned(),
            owner: None,
            comment: None,
            search_order: Some(1),
        }])
    }

    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError> {
        Ok(vec![SchemaObject {
            object: ObjectRef::new(schema, "orders"),
            kind: ObjectKind::Table,
            estimated_rows: None,
            comment: None,
            arguments: None,
            returns: None,
        }])
    }

    fn table_structure(&mut self, _table: &ObjectRef) -> Result<TableStructure, DbError> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        Err(DbError::new("permission denied"))
    }

    fn run(&mut self, _sql: &str, _options: &RunOptions, _sink: &mut dyn FnMut(RunEvent)) -> Result<(), DbError> {
        Ok(())
    }

    fn canceller(&self) -> Box<dyn Cancel> {
        Box::new(Ignored)
    }

    fn is_closed(&self) -> bool {
        false
    }
}

#[test]
fn a_structure_that_cannot_be_read_is_tried_once_and_again_only_when_asked() {
    let driver = Unreadable::default();
    let asked = driver.asked.clone();
    let (mut s, at) = app(Source::direct(
        Arc::new(driver),
        ConnectionTarget::default(),
        "Unreadable",
    ));
    show(&mut s, at, "SELECT | FROM public.orders o");
    write(&mut s, at, "o.idx");
    assert_eq!(asked.load(Ordering::Relaxed), 1);
    ask(s.workspace_mut(at.workspace).expect("the workspace is open"));
    assert_eq!(asked.load(Ordering::Relaxed), 2);
    write(&mut s, at, "yz");
    assert_eq!(asked.load(Ordering::Relaxed), 2);
}

/// Draws the window while the list opens, is stepped through and closes. Closing it must not leave
/// its scroll view behind: see `workspace::rune_exit_tests`.
#[test]
fn the_list_hangs_under_the_caret_and_goes_at_once() {
    let (mut s, at) = demo();
    show(&mut s, at, "SELECT | FROM public.orders o, public.customers c");
    let mut rt = Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0));
    let frames = |rt: &mut Runtime<AppState>| {
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
    };
    let find = |rt: &Runtime<AppState>, key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key));
    let plain = |key: Key| KeyEvent { key, mods: Mods::NONE };
    frames(&mut rt);
    assert!(find(&rt, "suggestions-option-0").is_none());
    for _ in 0..3 {
        rt.update(|s, _| ask(s.workspace_mut(at.workspace).expect("the workspace is open")));
        frames(&mut rt);
        let row = find(&rt, "suggestions-option-0").expect("the list is drawn");
        let caret = find(&rt, "suggestions-caret").expect("the list has its anchor");
        assert!(
            row.rect[1] >= caret.rect[1] + caret.rect[3],
            "the list is under the caret"
        );
        rt.key(plain(Key::Down));
        frames(&mut rt);
        rt.key(plain(Key::Escape));
        frames(&mut rt);
        assert!(find(&rt, "suggestions-option-0").is_none(), "Escape closes the list");
    }
    rt.key(plain(Key::Text("s".to_owned())));
    frames(&mut rt);
    rt.key(plain(Key::Text("k".to_owned())));
    frames(&mut rt);
    assert!(find(&rt, "suggestions-option-0").is_some(), "typing opens the list");
    rt.key(plain(Key::Enter));
    frames(&mut rt);
    let text = &query(&mut rt.state, at).sql.text;
    assert!(text.contains(".sku FROM"), "{text}");
    assert!(find(&rt, "suggestions-option-0").is_none());
}

#[test]
fn a_list_whose_caret_is_scrolled_out_of_sight_is_hidden_and_takes_no_key() {
    let (mut s, at) = demo();
    let rest = "\nid,".repeat(200);
    show(&mut s, at, &format!("SELECT |{rest} 1 FROM orders"));
    let mut rt = Runtime::new(s, crate::view::view, (1200.0, 800.0), Env::new(false, 2.0));
    let frames = |rt: &mut Runtime<AppState>| {
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
    };
    let find = |rt: &Runtime<AppState>, key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key));
    frames(&mut rt);
    rt.update(|s, _| ask(s.workspace_mut(at.workspace).expect("the workspace is open")));
    frames(&mut rt);
    assert!(find(&rt, "suggestions-option-0").is_some(), "the list is drawn");
    let [x, y, width, height] = find(&rt, EDITOR).expect("the editor is drawn").rect;
    let beside_the_list = x + width - 40.0;
    let list = find(&rt, "suggestions-option-0").expect("the list is drawn").rect;
    assert!(list[0] + list[2] < beside_the_list, "the wheel turns over the editor");
    rt.wheel_xy(beside_the_list, y + height / 2.0, 0.0, -1_000.0);
    frames(&mut rt);
    assert!(find(&rt, "suggestions-option-0").is_none(), "its caret is out of sight");
    assert!(!press_at_once(&mut rt.state, at, Key::Enter));
    assert_eq!(query(&mut rt.state, at).suggest.phase, Phase::Closed);
}
