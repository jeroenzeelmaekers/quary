# Quary plan

Quary is a native macOS database client written in Rust and drawn with
[Rune](https://github.com/anomalyco/rune). The reference for scope and feel is TablePlus: fast to
open, keyboard first, edits staged and committed on purpose. This file holds the decisions every
issue builds on. An issue may refine a decision; it should not silently contradict one.

## Where we are

One crate, about 1,200 lines. It connects to Postgres from a URL on the command line, over TLS by default,
lists tables and views, streams `SELECT` results through a server-side cursor into a virtualized
grid, sorts in memory, and runs other statements as written. Each tab keeps its connection open,
with a real cancel and reconnects. Each connection opens in a window of its own; without a URL the app
opens a welcome window listing the saved connections, which its form adds, edits and tests. A window holds query
tabs and table tabs, each with its own session; a table tab pages through a table or view built by
`TableQuery`, without filter or sort yet. There is no editing, no structure view, and no other
database.

## Product principles

1. **Native Mac feel.** System font, standard shortcuts, native menus, light and dark, sidebar and
   toolbar that behave like a Mac app's. When TablePlus and the macOS HIG disagree, follow the HIG.
2. **Fast.** A window in under 200 ms, first rows of a table in under 100 ms on a local server, 60+
   fps scrolling with a million rows loaded. Nothing blocks the UI thread.
3. **Safe by default.** Table edits are staged, shown, and committed in one transaction. Production
   connections are visibly different and ask before writing.
4. **Keyboard first.** Every action is a command with a shortcut, reachable from the menu bar and
   the command palette.
5. **Honest data.** `NULL`, empty text and defaults are told apart. Values are never silently
   truncated or reformatted on write.

## Architecture

### Workspace layout

Milestone 0 turns the crate into a Cargo workspace so agents can work without colliding and the
layers cannot leak:

| Crate | Holds | May depend on |
| --- | --- | --- |
| `crates/quary-core` | Domain, no UI and no drivers: driver traits, values and type classes, schema model, table query builder, SQL dialects, change set and SQL generation, statement splitter, connection config and store, export formats | std, serde |
| `crates/quary-pg` | Postgres driver | core, `postgres`, rustls |
| `crates/quary-sqlite` | SQLite driver | core, `rusqlite` (bundled) |
| `crates/quary-mysql` | MySQL and MariaDB driver | core, `mysql` |
| `crates/quary-app` | The binary: Rune UI, state, commands, design system | core, drivers, rune, rune-kit |

Rules: `quary-core` never depends on Rune or a driver crate. Driver crates never depend on Rune.
Anything that can be tested without a window or a server lives in `quary-core` with unit tests.

### Drivers

Drivers are blocking and run on worker threads, as today. No async runtime in the app.

```rust
pub trait Driver {                       // one per database kind
    fn kind(&self) -> DriverKind;
    fn dialect(&self) -> &'static dyn Dialect;
    fn capabilities(&self) -> Capabilities;
    fn connect(&self, cfg: &ConnectionConfig, secrets: &Secrets) -> Result<Box<dyn Session>, DbError>;
}
pub trait Session: Send {                // one live connection
    fn server_info(&mut self) -> Result<ServerInfo, DbError>;
    fn databases(&mut self) -> Result<Vec<String>, DbError>;
    fn objects(&mut self) -> Result<Vec<DbObject>, DbError>;          // tables and views
    fn schemas(&mut self) -> Result<Vec<SchemaInfo>, DbError>;
    fn schema_objects(&mut self, schema: Option<&str>) -> Result<Vec<SchemaObject>, DbError>;
    fn table_structure(&mut self, t: &ObjectRef) -> Result<TableStructure, DbError>;
    fn definition(&mut self, o: &SchemaObject) -> Result<String, DbError>; // CREATE text
    fn run(&mut self, sql: &str, opts: RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError>;
    fn canceller(&self) -> Box<dyn Cancel>;                           // usable from another thread
}
```

- The **schema model** (`quary_core::schema`) loads in pieces, never all at once: the schema list,
  then everything one schema holds in a single query (tables, partitioned and foreign tables,
  views, materialized views, functions, procedures, sequences, enum, composite and domain types,
  extensions), then one table's full structure when it is opened. A `SchemaCache` per workspace
  holds what is loaded and drops it on refresh or after a statement that changes the schema.
  Postgres reads `pg_catalog` with bound parameters, and every name comes back as stored.
- **`Capabilities`** says what a database supports (schemas, several databases, cancel,
  transactions, transactional DDL, explain formats, result column origin and which structure
  changes). The interface reads it and never matches on `DriverKind`: what a database lacks is
  hidden, or disabled with the reason in its tooltip. It asks `Workspace::capabilities()`, not the
  driver, so what a session learns of its server after connecting can narrow the answer in one
  place. A driver with `schemas: false` is asked for `schema_objects(None)` and never for
  `schemas()`; one whose top level is its databases, as MySQL's is, lists those as schemas.
- The connection form reads a **`FormDescriptor`** (fields, defaults, examples, and whether there is
  TLS, or a file instead of a server) from the `DriverKind`, since a connection can be saved before
  Quary has a driver for it. What addresses a row without a key is not a capability: only
  `Dialect::row_locator` says it, since one column's name is not enough (Postgres's `ctid` repeats
  across partitions).
- A **workspace** owns a small set of sessions for one saved connection: one for metadata, one per
  tab that is running something. Sessions are reused, kept alive, and reconnected on failure.
- **Cancel** is real: Postgres cancel request, `sqlite3_interrupt`, `KILL QUERY`.
- `Event` stays a stream (`Begin(columns)`, `Rows`, `Notice`, `Finished(status)`), and a script can
  produce several result sets. A script runs one statement at a time on its tab's session
  (`quary_core::script`), which adds `Statement(index)` before each statement's events and
  `Failed(error)` for a statement that fails, and stops there or goes on as the run asked. Error
  positions count characters in the statement as it was given, and map back into the editor
  through the splitter's spans. A driver that can tell sends `Transaction(state)` after each
  statement (idle, open or failed), and finishes a `COMMIT` of a failed transaction as
  `RolledBack`, since the server rolls it back.
- `quary_core::split` reads a script in memory or from a stream (`StatementReader`), keeps the rows
  after a Postgres `COPY … FROM stdin` with their statement, marks a statement that may update
  or delete every row (when unsure, it does), and gives a statement's tokens (`tokens`). The `Dialect` names the flavor, and a
  `Syntax` adds the server settings that change what a quote or backslash means.
- **Values stay text** as the server prints them (`Option<Box<str>>`), which is what keeps large
  grids cheap. Each column carries a `TypeClass` (number, text, bool, date-time, json, binary,
  uuid, enum, array, other) plus the server's type name, and that drives alignment, rendering,
  editors and how a literal is written back.
- Rows are found again by their printed values, so the Postgres driver sets `extra_float_digits`,
  `DateStyle`, `IntervalStyle` and `bytea_output` on each connection to forms that lose nothing,
  over the defaults of the role and the connection's `options`. A `SET` in a query tab still works.
- A `Dialect` owns identifier quoting, literals and casts, `LIMIT`/`OFFSET`, and DDL text. Shared
  SQL generation takes a `&dyn Dialect`; nothing outside a dialect concatenates quotes by hand.

### Table browsing and queries

- A **table tab** shows `SELECT … FROM t WHERE <filters> ORDER BY <sort> LIMIT <page> OFFSET …`
  built by `TableQuery` in core. Filter and sort run on the server. Pages default to 1,000 rows
  (a setting) with previous/next in the bottom bar. The order ends with the row key, else every
  sortable column and the dialect's row locator (Postgres's `tableoid, ctid`), so pages hold
  still; a relation with neither key nor locator and a column nothing sorts shows that its pages
  may repeat or skip rows (`query::page`). Opening an object shows it in a preview
  tab that the next open replaces until it is kept.
- A **query tab** streams results as today, each statement to its own result set, with a row cap
  setting and Stop.
- **Formatting** (`format` in core) is built on the splitter's tokens, not on the `sqlformat` crate:
  (0.5) reads `#` as a comment in every dialect, which breaks Postgres's `#>`, lays out the text
  inside dollar quotes, knows no nested comments and takes `'\'` for an open string. Quary compares
  the tokens before and after and drops a rewrite that would read differently. Lines break on the
  width of a list's text, never on where it was typed, so formatting twice gives the same text. It
  is the exception to "Nothing blocks the UI thread": an ordinary script is far below a megabyte,
  and a worker needs a phase, a stop and a rule for text edited meanwhile. So a whole script of
  several megabytes makes the window wait, until later work moves it to a worker.

### Editing: the change set

Edits never run on keystroke. `ChangeSet` in core records cell updates, inserted rows, deleted rows
and structure changes for one table tab. The grid paints them (modified, inserted, deleted), ⌘S
commits them in one transaction, ⇧⌘⌫ discards them, and ⇧⌘P previews the SQL. Rows are addressed
by primary key, else a unique not-null key, else a driver row id: `rowid`, and in Postgres `ctid`
with `tableoid`, `xmin` and the table's file node, because `VACUUM` gives a freed `ctid` to a newer
row and `VACUUM FULL` or `CLUSTER` moves rows to a new file. A Postgres table that others inherit
from uses the row id even when it has a key, which does not cover their rows. A table with none of
these is read-only, as is a materialized view, and says why (`query::identity`).
`ChangeSet -> Vec<Statement>` is a pure function per dialect and the most heavily unit-tested code
in the project.

### Connections and secrets

- Saved connections live in `~/Library/Application Support/Quary/connections.json`, versioned,
  with groups, a colour, and an environment tag (local, development, staging, production).
- Passwords and passphrases live only in the macOS Keychain, keyed by connection id.
- TLS through rustls with the platform verifier; `sslmode`-style choices (disable, prefer, require,
  verify-ca, verify-full) and optional CA and client certificate files. As in libpq, a CA file makes
  `prefer` and `require` check the chain, and `verify-ca` is refused without one: it accepts any host
  name, so with the public roots anyone holding a publicly signed certificate could pose as the
  server. Only `verify-full` uses the macOS trust store, where libpq asks for `sslrootcert=system`.
- SSH tunnels by running the system `ssh -N -L` as a child process, so `~/.ssh/config`, agents and
  hardware keys work unchanged. Password auth over SSH comes later. The tunnel's socket lives in a
  private temporary folder that its process holds a lock on; a free lock marks a folder to sweep.

### Preferences and interface state

- Settings live in `~/Library/Application Support/Quary/settings.json`: table page size (1,000),
  query row cap (100,000), grid density, editor font size, keyword case for formatting (upper,
  lower, keep), appearance (system, light, dark) and keymap overrides (command id to shortcut).
- What the interface remembers per connection lives next to it in `ui-state.json`, keyed by
  connection id: column widths, hidden columns and column order per database and table, pinned and
  recent objects per database, and sidebar expansion.
- Both are versioned JSON read leniently by `quary_core::prefs`: a missing or mistyped value takes
  its default on its own, numbers are clamped, unknown keys and values this build cannot read are
  written back until they are changed, and a file that is not JSON is renamed to
  `<name>.corrupt-<time>` rather than overwritten.
- The app reads both off the UI thread at start-up and writes them off the UI thread, atomically,
  half a second after the last change and when it quits. Quitting waits up to 3 seconds for these
  files and `connections.json`, and a logout or shutdown half a second. A save that fails is
  reported once, until a save works, and tried again after a second, then ever less often, up to
  five minutes apart. Scenes keep
  preferences in memory, and a headless run leaves the real folder alone.
- A save first reads the file again and changes only what changed in this run, so edits made by hand
  or by a second running copy are normally kept, and take effect at the next start. When both
  changed the same value the last save wins; a list, such as the pinned objects of a database, is
  one value. Nothing locks the file, so when two copies save at the same moment one change can be
  lost. `connections.json` is saved whole: the last save wins.
- These files and `connections.json` share `quary_core::storage`: it writes through a symlink and
  removes partial files older than an hour that a crash left behind. A symlink into a missing folder
  is an error, not an empty file, as its disk may not be mounted.

### Diagnostics

- A log in `~/Library/Logs/Quary/` rotates at 1 MB, and a panic writes a crash report beside it.
  Both stay on the Mac: nothing is sent.
- Only `Redacted` text can be logged: text fixed in the source, or cleaned by a `Redactor` that
  knows the connection's password. SQL, server messages about a statement and panic messages with
  values in them are never written, since they can quote a row.
- Release builds keep their symbol table (`strip = "debuginfo"`), so a crash report's backtrace
  names functions.

### Query history

- Every statement a query tab ran goes into its connection's history: text, start time, duration,
  row count (and whether the row cap cut it short), error, whether it was stopped or rolled back, and
  database, never results. Metadata queries and table tabs are left out; the
  console log is where they will show.
- A saved connection's history is `history/<connection id>.jsonl` beside `connections.json`, one
  JSON object per line, readable by its owner only (`0600`, in a `0700` folder). `quary_core::history`
  keeps at most 5,000 entries and 4 MB, oldest dropped first, and leaves out a statement over 256 KB.
- One worker thread does all the reading and writing, in order. A run adds lines at the end; the
  file is replaced as a whole, through the same atomic storage as the other files, when an entry is
  deleted or a tenth of it is over the caps. Dropped entries can stay in the file until then.
- Reading a file never changes its contents. Lines this version cannot read, and fields it does not
  know, are written back with every rewrite; clearing deletes them too.
- A write or delete that failed is tried again with the next change and when the app quits. At a
  logout, restart or shutdown Rune skips `on_quit_cleanup`, so `on_quit` waits for the files, for
  500 ms at most.
- Two copies of Quary running at once do not see each other's changes. Added lines all reach the
  file, but a rewrite by one copy (a delete, or a file over the caps) drops what the other added
  since the first read it, and can bring back what the other deleted or cleared. This is a known limit.
- Clearing the history or deleting the connection deletes the file and any partial copy of it. `no_history` on a saved
  connection turns recording off. The demo, connections opened from a URL and scenes keep their
  history in memory only.
- Lines this version cannot read are kept apart from the entries: a rewrite puts them at the top, so
  a newer version later reads them as the oldest, and they count toward neither cap. This is a
  known limit; clearing the history deletes them.
- Passwords are taken out before an entry is recorded. `quary_core::history::hide_passwords` replaces
  each with a mark of one length, `[password-left-out-by-quary]`, and `Cleaned::message` takes them
  out of the server's message, with those in the query a function ran when it failed. Whatever else
  keeps SQL that ran uses the same two. The work grows with the statement's length; SQL over 256 KB
  is left out whole.
  - A statement about rows (`SELECT`, `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `REPLACE`, `VALUES`,
    `TABLE`, `WITH`, and `EXPLAIN` of them) keeps its data, except what it gives a secret. A column
    is one when `is_secret` says so of its name: it ends in `password`, `pwd`, `secret`, `token`,
    `api_key`, `credential` and the like, also with `_hash` or `_value` after it. A plain `key` or
    `id`, `customer_key` and `token_id` are none.
    - Hidden is every literal and number in an assignment to such a column, and in a condition or an
      item of a list that compares it (`=`, `<>`, `IN`, `LIKE`, `BETWEEN`, `IS DISTINCT FROM`), in
      either order and inside functions, up to the next `AND`, `OR`, comma or clause. So
      `password = crypt('…', gen_salt('bf'))` loses both. The length or count of a secret is none.
    - `INSERT` and `MERGE` with a list of columns lose what stands at the secret's place in every row
      of `VALUES`, and every literal and number of the statement when the places cannot be matched,
      as in `INSERT … SELECT`. A list after an alias, `v (id, password)`, does the same.
    - Also hidden are the arguments of a function named like a secret, such as `PASSWORD(…)` and
      `set_password(…)`; a value `set_config` gives such a setting; all literals of a call of
      `dblink` and its like when one of them names a secret; a literal right after `PASSWORD` or
      `IDENTIFIED BY`; the passwords in connection strings; and the same in SQL inside a literal or
      a comment. `key=value` counts as a connection string when a key such as `host`, `user` or
      `dbname` stands beside the secret, and a URL when it has a user or a database's scheme.
  - Any other statement that names a secret anywhere, in a word, a name, a literal or a comment, keeps
    its words and names and loses every literal and number, and a password without quotes with all
    that follows it. So `CREATE TABLE` with a `password` column loses its defaults: a harmless value
    lost is better than a password kept. The first word alone says what a statement is, and `;` parts
    the statements in a routine, each judged by itself.
  - One kind of number stays: the size of a column's type, as in `varchar(255)` and `numeric(10, 2)`.
    It has to stand right after a type from a fixed list, in parentheses with only digits, commas and
    spaces, and the type right after the column's name in the column list of a `CREATE TABLE` or in
    an `ALTER TABLE … ADD COLUMN` or `ALTER COLUMN … TYPE`. Inside a routine, a literal or a comment
    no number stays.
  - A placeholder such as `:password` is no secret. A statement whose secrets are all placeholders
    is kept as it is, and the server's message about any statement with placeholders is left out, as
    it can repeat a value.
  - A quote or comment left open next to a secret hides the rest of the SQL and the whole message.
  - Not covered, by kind: a misspelled keyword the server refuses, beyond one wrong letter in
    `PASSWORD` or `IDENTIFIED`; an `INSERT` without a list of columns; the arguments of `crypt` and
    other functions where no secret is named; a password in JSON; the parameters of an ordinary web
    address, such as `?token=…`; a password that a stray `;` splits over two statements, or a script
    puts together from pieces; one without quotes in a table's or routine's definition; and one in a
    literal that nothing there or around it calls a secret, such as `mysql -p…` in `COPY … PROGRAM`.
  - An error that still shares four characters in a row with a value left out is left out whole. A
    value of one or two characters, or one that shares four letters with a common word, does that to
    nearly every error. Messages in the tab still shows the full error.
  - A query tab refuses to run SQL that holds the mark, so opening an entry again cannot set the
    mark as the password. It says so on the statement that has it, before a run in flight is stopped
    or any result is cleared.

### App structure

```
App
├─ Welcome window: connection list, groups, search, new/edit form
└─ Workspace window (one per open connection)
   ├─ Toolbar: connection pill, database/schema switcher, commit/discard, run, panes
   ├─ Sidebar: object tree with search, pinned and recent
   ├─ Tab strip: Table · Query · Structure tabs
   ├─ Content: filter bar + grid, or editor + results, or structure
   ├─ Right panel: row detail, query history
   ├─ Console: log of every statement Quary ran
   └─ Bottom bar: Data/Structure switch, counts, pagination, timing
```

- State is a tree (`AppState → Workspace → Tab`) and each feature owns its state, keys and commands
  in its own module under `quary-app/src/`. No feature adds loose fields to the root state.
- Every user action is a **command** in one registry: id, title, default shortcut, enabled check,
  handler. The menu bar, context menus, toolbar buttons, the command palette and the shortcuts
  setting all read that registry.
- Behaviour with phases (connecting, running, editing a cell) is an explicit state machine
  (`rune::machine`), following Rune's own rule.

### Design system

`quary-app/src/ui/` wraps `rune-kit` so features never style from scratch:

- **Tokens** on top of `Kit::neutral`: accent, change-state colours (modified, inserted, deleted),
  environment colours, type-class colours for cells, grid density (compact 22 pt, regular 26 pt),
  spacing and radius scales. Light and dark, following the system.
- **Icons**: one set of 16 pt stroked icons for object kinds, actions and type classes.
- **Components**: data cell renderers, cell editors, filter row, pill and tag, empty state, form
  row and section, sheet, bottom bar, console line, tab strip, inspector panel, key hint.
- **Gallery**: every component and every screen has a headless scene (`--scene <name>`), rendered
  to PNG in CI and compared with a committed snapshot. This is how an agent checks its own UI work.

### Testing

- Unit tests in `quary-core` for everything pure.
- Driver integration tests against servers from `docker-compose.yml` (Postgres, MySQL, MariaDB)
  with one shared fixture schema; SQLite uses a temp file. They run in CI and are skipped locally
  when the server is absent.
- Headless scenes with PNG snapshots and element-tree assertions for UI.
- A `perf` example that loads a million rows and fails on a frame-time regression.

## Milestones

| # | Milestone | Outcome |
| --- | --- | --- |
| M0 | Foundations | Workspace, driver traits, persistent sessions, commands, design tokens, CI. Lands first, mostly in order. |
| M1 | Connect | Saved connections with Keychain, TLS and SSH, a welcome window, a window per connection. |
| M2 | Browse | Tabs, object tree, paged table view with server-side filter and sort, row detail, copy. |
| M3 | Edit | Staged cell and row edits with commit, discard, preview and safe mode. |
| M4 | Query | Multi-statement editor with autocomplete, history, favourites, several results, explain. |
| M5 | Structure | View and edit columns, indexes, keys and triggers; create, rename and drop objects. |
| M6 | More databases | SQLite, MySQL and MariaDB, then DuckDB and others. |
| M7 | Import and export | CSV, JSON and SQL out; CSV in; dump and restore. |
| M8 | Mac polish and ship | Menus, settings, shortcuts, accessibility, bundle, signing, updates. |

After M0, milestones M1 to M5 run in parallel; M6 can start as soon as the driver traits land.
`v0.2` is M0 to M3 on Postgres. `v1.0` is M0 to M8 with Postgres, SQLite and MySQL.

## Not planned yet

Redis and other non-relational stores, user and role management, process list, metrics dashboards,
ER diagrams, an AI assistant, sync between Macs, plugins, Windows and Linux builds. Each is open
to a later proposal.

## How issues are written

Every issue states its context, scope, what is out of scope, acceptance criteria, and the issues
it depends on. Labels: `area:*` for the part of the app, `size:S|M|L` for effort, and
`agent-ready` when an agent can start with no open question, or `needs-decision` when a person
must choose first. Each also has one type label, the one its pull request will get: `enhancement`,
`maintenance`, `documentation`, `performance` or `accessibility`.

An agent takes an `agent-ready` issue whose dependencies are closed and works on a branch named
`type/short-topic`. `main` is protected: every change arrives as a squash-merged pull request whose
title is a Conventional Commit (`type(scope): summary`, at most 72 characters, lower case,
imperative, no full stop) and whose body says `Closes #<issue>`.
