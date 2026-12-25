# Design tokens

Every view styles itself from a `Theme` (`crates/quary-app/src/ui/theme.rs`), built once a frame with
`Theme::of(cx, &settings)` and passed down as `&Theme`. Features never build a `Kit` or write a colour, size or font
literal of their own.

`Theme` wraps Rune's `Kit::neutral` for the window's appearance and adds what a database client needs:

| Field | What it holds |
| --- | --- |
| `kit` | Rune's palette (`kit.c`), type scale (`kit.ty`), radii, elevation and motion; kit components build from it |
| `accent`, `accent_text` | The accent colour, and the same hue held to AA as text on the page |
| `faint_text` | The kit's `text_faint` held to AA, for secondary text that carries information |
| `row` | Text beside the name on a sidebar row, held to AA on a selected row too: `secondary` (counts, empty rows) and `danger` |
| `change` | Staged edits: `modified`, `inserted`, `deleted`, each a `Tint` (`fill`, `text`) |
| `environment` | Connection environments: `local`, `development`, `staging`, `production`, each a `Tint` |
| `types` | Cell text colour per `TypeClass` (`types.of(class)`), `null` and `empty` |
| `space`, `size`, `radius`, `ty` | The spacing, size, radius and type scales below |
| `row_height(density)` | Grid row height for the user's `Density` setting |

Light, dark and the accent follow the system (`Cx::system_dark`, `Cx::accent`) until the `appearance` and
`accent` settings choose otherwise, and every window runs its view again when the system or a setting changes.
The theme puts the accent in the kit's own colours too, so a selected row, a switch that is on and the ring of a
focused field draw in it. The ring is held to 3:1 on the page, and the fill of a switch or a radio button to 3:1
under its white knob, so a yellow, orange, green or grey accent fills them a little darker than macOS does.
Rune's own focus ring, on buttons and tabs, keeps the system's colour.

## Contrast

Every text colour the theme defines is checked against every surface it sits on in
`ui/theme_tests.rs`: WCAG AA, 4.5:1, in light and dark, for the default accent and each macOS accent.
The hues start from the macOS system colours (HIG `systemRed`, `systemGreen`, …); fills are the hue at
14 % (light) or 24 % (dark) over `bg_base`, and text colours are moved along their hue with
`rune_kit::legible_on_all` until they read on the fill and on the page. Translucent colours are composited
in sRGB, as the window blends.

## Colours

Values for the default (blue) accent, in sRGB.

| Token | Light | Dark |
| --- | --- | --- |
| `accent` | `#007aff` | `#0a84ff` |
| `accent_text` | `#0069de` | `#0a84ff` |
| `faint_text` | `#6c6e72` | `#878a8e` |
| `row.secondary` | `#595b61` | `#a2a5aa` |
| `row.danger` | `#a33433` | `#ff847d` |
| `change.modified` fill / text | `#fff8db` / `#866a00` | `#534a1b` / `#ffd60a` |
| `change.inserted` fill / text | `#e3f7e8` / `#1d7e36` | `#21482d` / `#30d158` |
| `change.deleted` fill / text | `#ffe4e2` / `#c82c23` | `#532726` / `#ff6e5f` |
| `environment.local` fill / text | `#efeff0` / `#6c6c70` | `#3a3b3e` / `#a4a4a9` |
| `environment.development` fill / text | `#e3f7e8` / `#1d7e36` | `#21482d` / `#30d158` |
| `environment.staging` fill / text | `#fff0db` / `#a25d00` | `#533c1b` / `#ff9f0a` |
| `environment.production` fill / text | `#ffe4e2` / `#c82c23` | `#532726` / `#ff6e5f` |
| `types` number, text, other | `#1a1c1f` | `#eff0f2` |
| `types` bool | `#863dab` | `#cf85f7` |
| `types` date and time | `#186876` | `#40cbe0` |
| `types` json, array | `#8d5000` | `#ff9f0a` |
| `types` uuid | `#514fc6` | `#949df4` |
| `types` enum | `#b81d3b` | `#ff7a87` |
| `types` binary | `#5f5f62` | `#a3a3a8` |
| `types.null` | `#5c5f65` | `#a2a5aa` |
| `types.empty` | `#5d5f62` | `#a2a4a7` |

In the grid, `ui::cells::Cells::edited` marks a cell with an edit by the fill of `change.modified` and a 2 pt bar at its
left, so it is told apart without its colour. Its text is `Theme::cell_text`: the tint's own, moved further where the
selection's tint over the fill needs it for AA, and the marks for characters that do not show take that colour too.

Cell colours are held to AA on a plain row, a striped row, and either of them selected. The tint of a selected row is
the accent's, so another accent moves them a little. Row numbers draw in `types.null`. `ui::cells::Cells` draws a
cell from them, for table tabs and query results alike; what it writes comes from `quary_core::display`:

| Value | Shown as |
| --- | --- |
| Number | Monospaced, on the right |
| Boolean | `true` or `false`, in its class's colour |
| Date and time, array, enum | As sent, in its class's colour |
| JSON | On one line, its punctuation in `types.null` |
| UUID | Monospaced |
| Binary | Its size and first 8 bytes in hex, monospaced: `16 bytes 89504e470d0a1a0a…` |
| Text | On one line, cut with `…` after 240 characters. A line break is `↵`, a tab `⇥`, a carriage return `␍`, and any other character that shows as nothing or as a space its code: `<U+00A0>`, `<U+200B>` |
| `NULL` | Italic `NULL`, in `types.null` |
| Empty text | Italic `EMPTY`, in `types.empty` |
| A default to be filled in | Italic `DEFAULT`, in `types.null` |

The marks and the `…` of a cut text are in `types.null`, so a real tab does not look like a typed `⇥`. A joiner or a
variation selector stays unmarked where a script or an emoji uses it (`quary_core::marks`).
The marks do not cover trailing plain spaces (Postgres pads `char(n)` with them), a composed letter against
the same letter decomposed, or a joiner or variation selector that changes nothing where it stands.

VoiceOver reads the last three as "null value", "empty text" and "default value", and says "with marks for hidden
characters" after a value that has them.

A cell is drawn once and reused (`rune::memo`) until its value, the appearance or the accent changes. `ui::cells::Header` draws a column's
header: its name, a glyph for a primary and for a foreign key, and its type underneath when asked for (only the
`cells` scene does). `quary_core::widths` sizes the columns for what the cells and headers write,
from average advances per script.

## Spacing

`theme.space`, in points.

| `xxs` | `xs` | `sm` | `md` | `lg` | `xl` | `xxl` |
| --- | --- | --- | --- | --- | --- | --- |
| 2 | 4 | 6 | 8 | 12 | 16 | 24 |

## Sizes

`theme.size`, in points.

| Token | Value | Used for |
| --- | --- | --- |
| `hairline` | 1 | Rules between stacked parts of a pane |
| `edge` | 2 | The line under the toolbar of a production connection's window |
| `status_bar` | 26 | The query tab's status line |
| `sidebar`, `sidebar_min`, `sidebar_max` | 240, 160, 480 | The sidebar's width and its range |
| `sidebar_row` | 28 | A table row in the sidebar |
| `detail`, `detail_min`, `detail_max` | 360, 240, 640 | The row detail panel's width, in which a line of eight bytes fits, and its range |
| `grid_min` | 320 | The least room a grid keeps beside the row detail panel |
| `editor` | 132 | The SQL editor's height |
| `message` | 520 | The widest a centred message runs |
| `column_min` | 48 | The narrowest a result column resizes to |
| `mono_digit` | 7.5 | One digit of the monospaced cell face |
| `grid_compact`, `grid_regular` | 22, 26 | Grid rows at each `Density`; `ui::cells::table_style` gives them to a table and to `grid::layout::Layout` |
| `grid_typed_header` | 42 | A grid's header with each column's type under its name |
| `icon` | 16 | An icon's square |

## Radius

`theme.radius` is the kit's: `xs` 2, `sm` 4, `md` 6, `lg` 8, `xl` 10.

## Type

`theme.ty` names the kit's type steps by role, in the system font (mono: `ui-monospace`).

| Role | Kit step | Size / line |
| --- | --- | --- |
| `title` | `body_medium` | 14 / 21, medium |
| `body` | `ui` | 13 / 20 |
| `secondary` | `text_small` | 13 / 19.5 |
| `caption` | `caption()` | 11 / 16 |
| `mono` | `mono` | 12 / 18 |

The SQL editor draws in `theme.editor_font(points)`: `mono` at the size the settings ask for (13), its lines
as far apart for their size.

## Form rows

A settings pane is `ui::form::settings` over one `ui::form::setting` for each setting: its name and an optional
hint on the left, the control on the right, a hairline between rows. The control carries the
name as its accessible label and the hint, with a number's unit, as its description; the visible ones are
hidden from VoiceOver so each is read once.

## Icons

`ui::icons::Icon` is the one set every view draws icons from: object kinds (database, schema, table, view,
materialized view, column, index, trigger, function, procedure, sequence, type, extension), actions (run, stop,
refresh, filter, sort ascending and descending, add, remove, add and delete row, commit, discard, connect,
disconnect, copy, export, import, pin, search, settings, sidebar, row detail, panel, console), type classes (text, number,
boolean, date and time, JSON, binary, UUID, array) and states (warning, error, primary and foreign key, null,
locked, link). `Icon::of_kind` and `Icon::of_type` pick the icon for an `ObjectKind` and a `TypeClass`.

- `icon.view(&theme)` draws it at `theme.size.icon` in `icon.tint(&theme)`: the kit's `icon_base`, or its
  warning and danger colours for a warning and an error. It carries `icon.label()` as its accessible label.
- Components that take a Rune icon (`SidebarRow::icon`, menu items) get `icon.svg()`.
- Each is a 16 × 16 outline with a 1.2 pt stroke, round caps and joins, in `currentColor`, after the weight
  and shape of SF Symbols at the regular weight and small scale, so it sits beside the system's own controls.

Rune draws SF Symbols only in native menus (`MenuItem::symbol`); an element in a window can only draw an SVG
`rune::Icon`, and Apple's licence forbids shipping the symbols as files. So the set is drawn in
`ui/icons.rs` as Quary's own work, under the repository's licence, and nothing third-party is bundled. Each
icon also names the SF Symbol that means the same (`icon.sf_symbol()`), for native menus to use.

The app's own icon is `packaging/macos/AppIcon.svg`: a Q that is also a magnifier over result rows, in the
dark theme's neutrals with the default accent, on the macOS icon grid (an 824 pt tile in 1024).

## Connections

`ui::connection` marks a connection the same way wherever it is named: `environment_tag` draws its environment on
that environment's tint, and `mark` the database icon in the connection's own colour, muted when it has none. The
welcome window's rows and the toolbar's connection pill (`workspace/pill.rs`) use both. What marks an open window
is read from `Workspace::source` and nowhere else. `Source::follow` updates it when the saved connection is edited, and
`quary_core::connection::environment_after_edit` holds the rule: a window may be marked stricter than its server
deserves, never less strict.

## Gallery

The `gallery` scene (`crates/quary-app/src/ui/gallery.rs`) draws every token above and every component in
its states. Its snapshots are the rendered swatches, checked by `scripts/check snapshots`:

| Light | Dark |
| --- | --- |
| ![The gallery in light](../crates/quary-app/snapshots/gallery-light.png) | ![The gallery in dark](../crates/quary-app/snapshots/gallery-dark.png) |

The `cells` scene (`crates/quary-app/src/ui/cell_gallery.rs`) shows a data cell of every type class and state,
and the column headers, at both densities.

Render it yourself with `cargo run -- --scene gallery --theme light|dark --snap target/scenes/gallery.png`.
Scenes draw with Inter and IBM Plex Mono, so a snapshot is the same on every Mac; the app itself draws with the
system font, as the type table says.
