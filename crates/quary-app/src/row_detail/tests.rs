//! Tests on the panel as it is drawn beside a grid.

use quary_core::selection::{CellAt, Selection};
use quary_core::split::RunScope;
use quary_core::type_class::TypeClass;
use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime};

use super::commands::SEARCH;
use super::*;
use crate::source::Source;
use crate::table_tab::TableTab;
use crate::table_tab::edit::Assign;
use crate::{commands as registry, history, sidebar, windows};

const FRAME: f64 = 1.0 / 60.0;

struct Screen {
    rt: Runtime<AppState>,
}

impl Screen {
    /// The demo with a page of order lines and the panel open, in a window of `size`.
    fn new(size: (f32, f32)) -> Screen {
        let mut s = AppState::new(None);
        windows::open_workspace(&mut s, Source::demo());
        if let Some(w) = s.current_mut() {
            let lines = w.tables.iter().find(|t| t.object.name == "order_lines").cloned();
            let lines = lines.expect("the demo has order lines");
            w.open_object_in_new_tab(lines.kind, &lines.object);
        }
        let mut screen = Screen {
            rt: Runtime::new(s, crate::view::view, size, Env::new(false, 2.0)),
        };
        screen.draw();
        screen.run(TOGGLE);
        screen
    }

    fn draw(&mut self) {
        for _ in 0..60 {
            self.rt.frame(FRAME);
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut AppState) + 'static) {
        self.rt.update(move |s, _| change(s));
        self.draw();
    }

    fn select(&mut self, selection: Selection) {
        self.change(move |s| grid::scenes::select(s, selection));
    }

    fn run(&mut self, command: &'static str) {
        self.rt.update(move |s, tx| {
            assert!(registry::invoke(s, command, tx), "{command} runs");
        });
        self.draw();
    }

    fn find(&self, key: &str) -> Option<ElementInfo> {
        self.rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
    }

    fn title(&self) -> Option<String> {
        self.find("row-detail-title")?.text
    }

    /// Every text drawn under the element `key`.
    fn texts(&self, key: &str) -> Vec<String> {
        let (inside, itself) = (format!("/{key}/"), format!("/{key}"));
        self.rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && (e.path.contains(&inside) || e.path.ends_with(&itself)))
            .filter_map(|e| e.text)
            .collect()
    }

    /// What the active grid holds at `row`, by the column's place.
    fn value(&self, row: usize, column: usize) -> Option<String> {
        let w = self.rt.state.current()?;
        let at = TabAt {
            workspace: w.id,
            tab: w.active_tab?,
        };
        grid::shown(&self.rt.state, at)?
            .grid
            .value(row, column)
            .map(str::to_owned)
    }

    /// Asserts that the panel shows the value the grid has at `row` in its first column.
    fn assert_shows_row(&self, row: usize) {
        let id = self.value(row, 0).expect("the first column has no NULL");
        assert_eq!(self.texts("field-0-0"), [id]);
    }

    fn look_for(&mut self, query: &'static str) {
        self.change(move |s| {
            if let Some(w) = s.current_mut() {
                w.row_detail.filter = TextEdit::new(query);
            }
        });
    }

    /// Clicks near the start of what shows of the element `key`.
    fn click_start(&mut self, key: &str) {
        let [x, y, ..] = self.find(key).expect("it is drawn").visible;
        self.rt.pointer_down(x + 8.0, y + 8.0);
        self.rt.pointer_up(x + 8.0, y + 8.0);
        self.draw();
    }

    /// Presses the edge of the panel and lets go of it `by` points further to the right.
    fn drag_edge(&mut self, by: f32) {
        let label = Some("Resize row detail");
        let edge = self.rt.elements().into_iter().find(|e| e.label.as_deref() == label);
        let [x, y, width, height] = edge.expect("the panel has an edge").rect;
        let (x, y) = (x + width / 2.0, y + height / 2.0);
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        if by > 0.0 {
            self.rt.pointer_move(x + by / 2.0, y);
            self.rt.pointer_move(x + by, y);
        }
        self.rt.pointer_up(x + by, y);
        self.draw();
    }

    /// Scrolls the fields and draws them, a few frames only.
    fn scroll(&mut self, scroll: impl FnOnce(&mut Tx) + 'static) {
        self.rt.update(move |_, tx| scroll(tx));
        for _ in 0..4 {
            self.rt.frame(FRAME);
        }
    }

    /// The pieces drawn of the value of `field`, in order, with the top and the bottom of each.
    fn pieces(&self, field: usize) -> Vec<(usize, f32, f32)> {
        let start = format!("field-{field}-");
        let place = |e: ElementInfo| {
            let piece = e.key.as_deref()?.strip_prefix(&start)?.parse().ok()?;
            Some((piece, e.rect[1], e.rect[1] + e.rect[3]))
        };
        let drawn = self.rt.elements().into_iter().filter(|e| !e.exiting);
        let mut pieces: Vec<_> = drawn.filter_map(place).collect();
        pieces.sort_by_key(|(piece, ..)| *piece);
        pieces
    }

    /// Asserts that every piece drawn of `field` starts where the one before it ends.
    fn assert_joined(&self, field: usize) {
        for pair in self.pieces(field).windows(2) {
            let ((above, _, bottom), (below, top, _)) = (pair[0], pair[1]);
            let is_joined = below == above + 1 && (top - bottom).abs() < 1.0;
            assert!(is_joined, "{field}: {above} ends at {bottom}, {below} starts at {top}");
        }
    }

    /// Shows one row with a long text, a long binary value and a short text, and selects it.
    fn show_long_values(&mut self) -> String {
        let log: String = (0..1_200).map(|i| format!("line {i} of the log\n")).collect();
        let bytes = format!("\\x{}", "00ff41".repeat(1_100));
        let long = log.clone();
        self.change(move |s| {
            if let Some(w) = s.current_mut() {
                let values = [
                    ("log", "text", TypeClass::Text, Some(long.as_str())),
                    ("file", "bytea", TypeClass::Binary, Some(bytes.as_str())),
                    ("state", "text", TypeClass::Text, Some("the end")),
                ];
                scenes::answer(w, &values, 1);
            }
            grid::scenes::select(s, Selection::cell(CellAt::new(0, 0)));
        });
        log
    }

    fn scroll_to_the_end(&mut self) {
        for _ in 0..20 {
            self.scroll(|tx| tx.scroll_to_bottom_instant("row-detail-list"));
        }
    }

    fn focus_grid(&mut self) {
        self.rt.update(|s, tx| {
            let w = s.current().expect("a workspace is open");
            let at = TabAt {
                workspace: w.id,
                tab: w.active_tab.expect("a tab is open"),
            };
            grid::focus(s, at, tx);
        });
        self.draw();
    }

    fn command(&mut self, key: char) {
        let mods = Mods {
            cmd: true,
            ..Mods::default()
        };
        self.rt.key(KeyEvent {
            key: Key::Command(key),
            mods,
        });
        self.draw();
    }

    fn copied(&mut self) -> Option<String> {
        self.rt.take_copy_request().map(|copy| copy.to_string())
    }

    fn width(&self, key: &str) -> f32 {
        self.find(key).map_or(0.0, |e| e.visible[2])
    }
}

const WINDOW: (f32, f32) = (1400.0, 900.0);

#[test]
fn the_panel_shows_the_active_row_and_follows_it() {
    let mut screen = Screen::new(WINDOW);
    assert_eq!(screen.title().as_deref(), Some("No Row Selected"));
    screen.select(Selection::cell(CellAt::new(2, 5)));
    assert_eq!(screen.title().as_deref(), Some("Row 3"));
    screen.assert_shows_row(2);
    screen.select(Selection::row(7));
    assert_eq!(screen.title().as_deref(), Some("Row 8"));
    screen.assert_shows_row(7);
}

/// The active table tab, for a change to its rows.
fn table(s: &mut AppState) -> &mut TableTab {
    let w = s.current_mut().expect("a workspace is open");
    w.active_table_mut().expect("a table is in front")
}

#[test]
fn an_edit_that_is_not_committed_shows_in_place_of_what_was_read() {
    let mut screen = Screen::new(WINDOW);
    screen.select(Selection::cell(CellAt::new(2, 4)));
    let read = screen.texts("field-4-0");
    screen.change(|s| assert_eq!(table(s).assign(Assign::Null), Ok(())));
    assert_eq!(screen.texts("field-4-0"), ["NULL"]);
    assert!(screen.find("copy-field-4").is_some_and(|button| button.disabled));
    screen.change(|s| assert_eq!(table(s).assign(Assign::Read), Ok(())));
    assert_eq!(screen.texts("field-4-0"), read);
}

#[test]
fn a_new_row_shows_its_defaults_and_has_no_number() {
    let mut screen = Screen::new(WINDOW);
    screen.change(|s| assert!(table(s).add_row().is_ok()));
    assert_eq!(screen.title().as_deref(), Some("New Row"));
    assert_eq!(screen.texts("field-0-0"), ["DEFAULT"]);
    assert!(screen.find("copy-field-0").is_some_and(|button| button.disabled));
}

#[test]
fn the_query_history_and_the_row_detail_take_turns() {
    let mut screen = Screen::new(WINDOW);
    screen.select(Selection::cell(CellAt::new(2, 5)));
    let shown = |screen: &Screen| {
        let w = screen.rt.state.current().expect("a workspace is open");
        (w.history.pane.is_open(), is_shown(w))
    };
    assert_eq!(shown(&screen), (false, true));
    screen.run(history::TOGGLE);
    assert_eq!(shown(&screen), (true, false));
    assert!(screen.title().is_none() && screen.width("history") > 0.0);
    screen.run(TOGGLE);
    assert_eq!(shown(&screen), (false, true));
    assert_eq!(screen.title().as_deref(), Some("Row 3"));
}

#[test]
fn several_rows_are_summed_up() {
    let mut screen = Screen::new(WINDOW);
    screen.select(Selection::cell(CellAt::new(1, 2)).extended_to(CellAt::new(4, 4)));
    assert_eq!(screen.title().as_deref(), Some("4 Rows Selected"));
    let hint = screen.texts("row-detail-hint").concat();
    assert!(hint.starts_with("12 cells in 3 columns."), "{hint}");
    assert!(screen.find("row-detail-list").is_none());
}

#[test]
fn another_page_is_counted_on_from_the_one_before() {
    let mut screen = Screen::new(WINDOW);
    screen.select(Selection::cell(CellAt::new(0, 0)));
    screen.run("table.next_page");
    screen.select(Selection::cell(CellAt::new(0, 0)));
    assert_eq!(screen.title().as_deref(), Some("Row 1,001"));
    screen.assert_shows_row(0);
}

#[test]
fn a_sorted_result_shows_the_row_that_is_selected_now_with_its_own_number() {
    let mut screen = Screen::new(WINDOW);
    screen.change(|s| {
        let w = s.current_mut().expect("a workspace is open");
        w.open_query_tab();
        if let Some(q) = w.active_query_mut() {
            q.sql = TextEdit::new("SELECT * FROM \"public\".\"order_lines\" LIMIT 20");
        }
        w.run_active(RunScope::All);
    });
    screen.select(Selection::cell(CellAt::new(0, 0)));
    assert_eq!(screen.title().as_deref(), Some("Row 1"));
    screen.change(|s| {
        if let Some(q) = s.current_mut().and_then(Workspace::active_query_mut) {
            q.sort("c0", quary_core::grid::SortDir::Descending);
        }
    });
    screen.select(Selection::cell(CellAt::new(0, 0)));
    assert_eq!(screen.title().as_deref(), Some("Row 20"));
    screen.assert_shows_row(0);
}

#[test]
fn a_grid_that_goes_takes_its_row_along() {
    let mut screen = Screen::new(WINDOW);
    screen.select(Selection::cell(CellAt::new(0, 0)));
    screen.change(|s| {
        if let Some(w) = s.current_mut() {
            w.open_query_tab();
        }
    });
    assert_eq!(screen.title().as_deref(), Some("No Row Selected"));
    let w = screen.rt.state.current().expect("a workspace is open");
    assert!(w.row_detail.listed.borrow().is_none(), "the row is let go");
}

#[test]
fn each_value_shows_in_the_way_of_its_type_and_copies_unless_it_is_null() {
    let mut screen = Screen::new(WINDOW);
    screen.change(scenes::json);
    assert_eq!(screen.texts("field-1-0"), ["true"]);
    assert!(
        screen
            .texts("field-2-0")
            .concat()
            .starts_with("{\n  \"name\": \"Ada Lovelace\",")
    );
    assert_eq!(screen.texts("field-3-0"), ["EMPTY"]);
    assert_eq!(screen.texts("field-4-0"), ["NULL"]);
    assert!(screen.texts("field-5-0").concat().starts_with("0000  89 50 4e 47"));
    assert!(screen.find("copy-field-2").is_some_and(|button| !button.disabled));
    assert!(screen.find("copy-field-4").is_some_and(|button| button.disabled));
}

#[test]
fn a_search_narrows_the_fields_and_says_when_none_match() {
    let mut screen = Screen::new(WINDOW);
    screen.change(scenes::json);
    screen.run(SEARCH);
    assert!(screen.find(SEARCH_FIELD).is_some_and(|field| field.focused));
    screen.look_for("LONDON");
    assert!(screen.find("copy-field-2").is_some() && screen.find("copy-field-0").is_none());
    screen.look_for("nowhere");
    let hint = screen.texts("row-detail-hint").concat();
    assert!(hint.contains("“nowhere”"), "{hint}");
}

#[test]
fn only_the_part_of_a_very_large_value_that_shows_is_drawn() {
    let mut screen = Screen::new(WINDOW);
    let large = "a line of the log\n".repeat(200_000);
    screen.change(move |s| {
        if let Some(w) = s.current_mut() {
            scenes::answer(w, &[("log", "text", TypeClass::Text, Some(large.as_str()))], 1);
        }
        grid::scenes::select(s, Selection::cell(CellAt::new(0, 0)));
    });
    let drawn: usize = screen.texts("row-detail-list").iter().map(String::len).sum();
    assert!(drawn > 0 && drawn < 64 * 1024, "{drawn} bytes are drawn");
}

#[test]
fn a_long_list_goes_at_once_whatever_takes_its_place() {
    let mut screen = Screen::new(WINDOW);
    screen.change(|s| {
        let names: Vec<String> = (0..150).map(|i| format!("column_{i}")).collect();
        let long = "a line of the log\n".repeat(1_000);
        let values = names
            .iter()
            .map(|name| (name.as_str(), "text", TypeClass::Text, Some(long.as_str())));
        if let Some(w) = s.current_mut() {
            scenes::answer(w, &values.collect::<Vec<_>>(), 5);
        }
    });
    let row = Selection::cell(CellAt::new(0, 0));
    let shows = |screen: &Screen| {
        screen
            .rt
            .elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("row-detail-list"))
    };
    screen.select(row);
    assert!(shows(&screen));
    screen.select(row.extended_to(CellAt::new(3, 0)));
    assert!(!shows(&screen), "several rows are summed up");
    screen.select(row);
    assert!(shows(&screen));
    screen.change(|s| {
        if let Some(w) = s.current_mut() {
            w.open_query_tab();
        }
    });
    assert!(!shows(&screen), "there is no grid");
    screen.run("tab.previous");
    screen.select(row);
    assert!(shows(&screen));
    screen.look_for("nowhere");
    assert!(!shows(&screen), "nothing matches");
    screen.look_for("");
    assert!(shows(&screen));
    screen.run(TOGGLE);
    assert!(!shows(&screen), "the panel is closed");
}

#[test]
fn a_panel_without_a_grid_does_not_ask_for_a_cell_in_one() {
    let mut screen = Screen::new(WINDOW);
    assert!(screen.texts("row-detail-hint").concat().starts_with("Select a cell"));
    screen.change(|s| {
        if let Some(w) = s.current_mut() {
            w.open_query_tab();
        }
    });
    let hint = screen.texts("row-detail-hint").concat();
    assert_eq!(hint, "There are no rows here to show in full.");
}

#[test]
fn all_of_a_long_value_is_selected_and_copied_as_it_was_sent() {
    let long = "no line ends\there, ".repeat(2_000);
    for value in [long.as_str(), "a\tshort\u{200b} one"] {
        let mut screen = Screen::new(WINDOW);
        let shown = value.to_owned();
        screen.change(move |s| {
            if let Some(w) = s.current_mut() {
                let note = ("note", "text", TypeClass::Text, Some(shown.as_str()));
                scenes::answer(w, &[note, ("other", "text", TypeClass::Text, Some("not this"))], 1);
            }
        });
        screen.select(Selection::cell(CellAt::new(0, 0)));
        screen.focus_grid();
        screen.click_start("field-0-0");
        screen.command('a');
        screen.command('c');
        assert_eq!(screen.copied().as_deref(), Some(value));
    }
}

#[test]
fn long_values_join_up_while_they_scroll_past() {
    let mut screen = Screen::new(WINDOW);
    screen.show_long_values();
    let first = screen.texts("field-0-0");
    screen.scroll_to_the_end();
    assert_eq!(screen.texts("field-2-0"), ["the end"]);
    let (_, _, bottom) = *screen.pieces(1).last().expect("the bytes end in view");
    let next = screen.find("copy-field-2").expect("the last name is drawn").rect[1];
    assert!((0.0..40.0).contains(&(next - bottom)), "{bottom} to {next}");
    for _ in 0..200 {
        for field in 0..2 {
            screen.assert_joined(field);
        }
        screen.scroll(|tx| tx.scroll_page("row-detail-list", -1));
    }
    screen.scroll(|tx| tx.scroll_to_y("row-detail-list", 0.0));
    assert_eq!(screen.texts("field-0-0"), first);
    assert!(screen.find("copy-field-0").is_some());
}

#[test]
fn a_selected_value_that_left_the_list_is_never_copied_in_part() {
    let mut screen = Screen::new(WINDOW);
    let log = screen.show_long_values();
    screen.focus_grid();
    screen.click_start("field-0-0");
    screen.command('a');
    screen.command('c');
    assert_eq!(screen.copied().as_deref(), Some(log.as_str()));
    screen.scroll_to_the_end();
    assert!(screen.pieces(0).is_empty(), "the value left the list");
    screen.command('c');
    let copied = screen.copied();
    assert!(copied.is_none_or(|copied| copied == log));
}

#[test]
fn another_row_does_not_get_the_heights_measured_for_the_one_before() {
    let mut screen = Screen::new(WINDOW);
    screen.select(Selection::cell(CellAt::new(0, 0)));
    let key = |screen: &Screen| {
        let listed = screen.rt.state.current()?.row_detail.listed.borrow();
        listed.as_ref().map(|listed| listed.row)
    };
    let first = key(&screen);
    assert!(first.is_some());
    screen.look_for("id");
    assert_eq!(key(&screen), first, "a search keeps the row");
    screen.select(Selection::cell(CellAt::new(1, 0)));
    assert_ne!(key(&screen), first);
}

#[test]
fn escape_leaves_the_search_for_the_grid() {
    let mut screen = Screen::new(WINDOW);
    screen.select(Selection::cell(CellAt::new(2, 5)));
    screen.run(SEARCH);
    assert!(screen.find(SEARCH_FIELD).is_some_and(|field| field.focused));
    screen.rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    screen.draw();
    assert!(screen.find(SEARCH_FIELD).is_some_and(|field| !field.focused));
    assert!(screen.find(crate::table_tab::GRID).is_some_and(|grid| grid.focused));
    assert_eq!(screen.title().as_deref(), Some("Row 3"));
}

#[test]
fn in_the_smallest_window_the_sidebar_makes_room_and_the_grid_stays_usable() {
    let mut screen = Screen::new(windows::MIN_SIZE);
    screen.select(Selection::cell(CellAt::new(2, 0)));
    screen.assert_shows_row(2);
    let panes = |screen: &Screen| {
        let w = screen.rt.state.current().expect("a workspace is open");
        (w.sidebar.pane.is_open(), is_shown(w))
    };
    assert_eq!(panes(&screen), (false, true));
    assert!(screen.width("main-pane") >= SIZE.grid_min);
    assert!(screen.width("row-detail") >= SIZE.detail_min);
    screen.run(sidebar::TOGGLE);
    assert_eq!(panes(&screen), (true, false));
    assert!(screen.width("main-pane") >= SIZE.grid_min);
    screen.run(TOGGLE);
    assert_eq!(panes(&screen), (false, true));
    screen.run(TOGGLE);
    assert_eq!(panes(&screen), (false, false));
}

#[test]
fn a_panel_dragged_wide_is_narrowed_with_its_window() {
    let mut screen = Screen::new(windows::MIN_SIZE);
    screen.change(|s| {
        if let Some(w) = s.current_mut() {
            w.row_detail.pane.set_width(SIZE.detail_max);
        }
    });
    let room = windows::MIN_SIZE.0 - SIZE.grid_min;
    let widths = |screen: &Screen| {
        let w = screen.rt.state.current().expect("a workspace is open");
        assert!(is_shown(w));
        (w.row_detail.pane().width(), w.row_detail.width())
    };
    assert_eq!(widths(&screen), (room, SIZE.detail_max));
    screen.drag_edge(0.0);
    assert_eq!(
        widths(&screen),
        (room, SIZE.detail_max),
        "after a click a wider window still gives it back"
    );
    screen.drag_edge(20.0);
    let (drawn, kept) = widths(&screen);
    assert!(
        drawn < room && drawn > room - 40.0,
        "{drawn} did not move with the drag"
    );
    assert_eq!(kept, drawn);
}

#[test]
fn each_window_has_a_panel_of_its_own_width() {
    let mut s = AppState::new(None);
    let (a, b) = (s.open(Source::demo()), s.open(Source::demo()));
    pane_mut(&mut s, a).set_width(400.0);
    open(s.workspace_mut(a).expect("it is open"));
    let state = |id| {
        s.workspace(id)
            .map(|w| (w.row_detail.pane.width(), w.row_detail.is_open()))
    };
    assert_eq!(state(a), Some((400.0, true)));
    assert_eq!(state(b), Some((SIZE.detail, false)));
}

#[test]
fn the_copy_command_takes_the_pressed_field_or_the_active_column() {
    let mut screen = Screen::new(WINDOW);
    screen.change(scenes::json);
    let can_copy = |screen: &Screen| registry::is_enabled(&screen.rt.state, COPY);
    assert!(can_copy(&screen));
    screen.select(Selection::cell(CellAt::new(0, 4)));
    assert!(!can_copy(&screen), "NULL has no text");
    screen.change(|s| {
        if let Some(w) = s.current_mut() {
            w.row_detail.pressed = Some(2);
        }
    });
    assert!(can_copy(&screen));
    screen.rt.click("copy-field-1");
    screen.draw();
    assert_eq!(
        screen.copied().as_deref(),
        Some("t"),
        "the pressed field and not the active one"
    );
    let w = screen.rt.state.current().expect("a workspace is open");
    assert_eq!(w.row_detail.pressed, None);
}
