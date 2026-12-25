# Quary plan

Quary is a native macOS database client written in Rust and drawn with
[Rune](https://github.com/anomalyco/rune). The reference for scope and feel is TablePlus: fast to
open, keyboard first, edits staged and committed on purpose. This file holds the decisions every
issue builds on. An issue may refine a decision; it should not silently contradict one.

## Where we are

One crate, about 1,200 lines. It connects to Postgres from a URL on the command line, over TLS by
default, lists tables and views, streams `SELECT` results through a server-side cursor into a
virtualized grid, sorts in memory, and runs other statements as written. Each tab keeps its connection
open, with a real cancel and reconnects. Each connection opens in a window of its own; without a URL
the app opens a welcome window listing the saved connections, which its form adds, edits and tests. A
window holds query tabs and table tabs, each with its own session; a table tab pages through a table or
view built by `TableQuery`, filtered in a bar over the rows and sorted by the headers, and its other
side shows how it is built, read-only. Its cells can be edited and its rows added, copied and deleted,
and the edits previewed, committed in one transaction or discarded. There is no other database.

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
    fn create_statement(&mut self, o: &SchemaObject) -> Result<String, DbError>; // a table's or view's, whole
    fn editable_definition(&mut self, t: &DefinitionTarget) -> Result<Option<EditableDefinition>, DbError>; // None: gone
    fn named(&mut self, o: &ObjectRef, k: ObjectKind) -> Result<Vec<SchemaObject>, DbError>; // what a CREATE made
    fn run(&mut self, sql: &str, opts: RunOptions, sink: &mut dyn FnMut(Event)) -> Result<(), DbError>;
    fn run_discarding(&mut self, sql: &str) -> Result<Finish, DbError>;    // for a SQL file: no rows kept
    fn copy_in(&mut self, sql: &str, feed: &mut CopyFeed) -> Result<Finish, DbError>; // COPY … FROM stdin
    fn syntax(&mut self, known: Syntax) -> Result<Syntax, DbError>;   // how the session reads quotes now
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
- A **workspace** owns a small set of sessions for one saved connection: one for metadata, one
  that reads table structures for the editor's suggestions, one that searches foreign keys, one per
  tab that is running something. Sessions are reused, kept alive, and reconnected on failure. The ones
  for suggestions and foreign keys close when they are idle, and give up their connection when the
  server has no room for another session: suggestions at once, a search only after its answer.
- **Cancel** is real: Postgres cancel request, `sqlite3_interrupt`, `KILL QUERY`. A driver retires
  the connection a cancelled run used, unless a transaction is open on it or the request is known to
  have landed. Inside a transaction Postgres waits until it has, in a savepoint when the statement had
  already ended. Outside one a statement that sleeps catches it, and only a single request, without a
  `statement_timeout`, counts as landed. Stopping again
  sends the request again. `Cancel::disconnect` is the way out when the server does not answer:
  Postgres runs a statement on after its client is gone, so a second connection ends the backend
  (`pg_terminate_backend`), only while it still holds that same transaction. A cancel request goes
  out beside it, since that needs no free connection. The session sends nothing after that and
  closes its connection once the statement returns. Within 2.5 seconds the driver says whether the
  connection ended or nobody knows, which the tab shows, or the log when the tab is gone. It ended
  when the server answered the statement or no longer lists the backend with that transaction: the
  signal alone says nothing of a backend that hangs.
- Closing a query tab or a window, and quitting, disconnect the editor's queries in flight, except
  a `COMMIT` in flight, and closing the window or quitting stops a SQL file that runs, which holds a
  farewell until its connection is closed. The tunnel closes only after these requests were answered
  (`session/farewell.rs` counts them), and the quit hooks wait for them as they do for the files.
- **An open transaction** ends only when the user says so. Whatever would drop its session asks
  first (`workspace/confirm.rs`), and a commit from there (`changes::commit_open`) has three
  answers: committed, not committed, and unconfirmed when the connection dropped under it. Nothing
  closes unless every commit is confirmed, there is no timeout, and the user can stop waiting. An
  answer counts only for what the question showed (`workspace/asking.rs`): when something is at risk
  that it had not shown, it is asked again and read aloud, and presses are ignored for a moment.
  Whatever else changes only updates the text. A button keeps its place from left to right, but a
  longer list moves the dialog's edge.
  While the user's own `COMMIT` may be
  running, nothing promises a rollback. A
  command that reconnects or edits the connection of an open window is refused meanwhile.
  Force Quit, a crash and a forced shutdown cannot ask.
- **Staged edits** are committed by `Workspace::request_commit`, the one way in for the shortcut, the
  preview and the closing question; what holds a commit back for a question belongs there. The tab's
  own session runs `changes::commit`, never inside a transaction it finds open. The edits are locked
  while it runs (`commit/machine.rs`). A commit leaves no transaction on that session, which the next
  page needs without one: when it is not known to have ended, also after a panic, the connection is
  closed and replaced before the tab's next job. A transaction of the user is never ended for it: the
  job says whether its session can hold one (`ApplyJob::may_meet_users_transaction`), which a table
  tab's cannot. After a refusal they stay. After a dropped connection they stay locked until
  `changes::compare` has found every row as it was read, or they are discarded; Quary never sends them
  again by itself. It counts the rows while it holds them (`Dialect::row_lock`), with a short wait and
  in a transaction it rolls back, because the server can still be busy with the `COMMIT`. It counts
  them without the lock too, since a policy of row security can hide a row from the lock alone. A mixed
  count tells nothing, and with new rows only a deleted row that is still there does, unless a new row
  can have its key. A commit that missed a row reads that row again (`table_tab/commit/conflict.rs`),
  and the user stages the edit anew on what it holds now or drops it. What a commit goes through, its
  words, its strip and its sheets do not know what the changes are about (`commit::Flow` and the views
  beside it): the owner of the changes gives the sentences and hears what to do next. The strip, the
  bar and the cells take their words from there; the closing question has its own for the same phases
  (`workspace/confirm.rs`). Closing a tab during a commit ends its connection. After a commit the page
  is read again, and the selection goes along with its row.
- A window's connection is one state machine (`workspace/connection/`): opening in stages (tunnel,
  server, schema), ready, reconnecting, lost, failed or cancelled. Retry keeps the sessions that still
  work. Cancel and a changed connection replace them all, so both are refused while a tab holds a
  transaction open, commits edits or runs a query on a connection that still works, and while a SQL
  file runs. Staged edits never go to another server than they were made on: with some, a changed
  connection is only taken when it reaches the same database the same way
  (`ConnectionConfig::same_database`). A part of the catalog that failed to load waits for a refresh or
  for the connection to come back.
- After a drop, a run that can write is **never** sent by itself on the new connection, because that
  one lost the tab's `search_path`, role, other settings, temporary tables and transaction, and the
  same statement could reach another table. It stops, says that the connection was replaced, and Run
  sends it again. Only a single query that just reads, in a tab whose session had no changed settings
  as far as its SQL shows, waits for the new connection and runs on it, read-only and once at most;
  a commit of staged edits of which nothing was sent yet waits as well;
  when that cannot be known, as after a call to an unknown function, Quary asks too. This narrows
  issue #23, where every run waited. A tab gives the number of the last loss it showed back with each
  run, so a run asked for before the tab heard of it is refused, not run outside its transaction.
  A read that replaces a waiting one takes over its wait.
- A connection given up after a Stop counts as a lost one. When it cut off a `COMMIT` that got no answer, the tab says that the transaction can have
  been saved or not, never that it was rolled back (`session/course.rs`).
- An idle connection is looked at after another one dropped: with an empty query and a time limit, or,
  when it may hold a transaction, by listening only, since a query would take the transaction's
  snapshot. Where a transaction stands always comes from the driver's report. TCP keepalives notice a
  silent connection within a minute, but not while data sent on it is unanswered: there the system's
  own retransmission limit applies, which macOS offers no safe way to shorten. Stop frees the tab, and
  its next run waits behind the old one.
- `Event` stays a stream (`Begin(columns)`, `Rows`, `Notice`, `Finished(status)`), and a script can
  produce several result sets. A script runs one statement at a time on its tab's session
  (`quary_core::script`), which adds `Statement(index)` before each statement's events and
  `Failed(error)` for a statement that fails, and stops there or goes on as the run asked. Error
  positions count characters in the statement as it was given, and map back into the editor
  through the splitter's spans. A driver that can tell sends `Transaction(state)` after each
  statement (idle, open or failed), and finishes a `COMMIT` or `PREPARE TRANSACTION` of a failed
  transaction as `RolledBack`, since the server rolls it back. The Postgres library does not pass on
  the state the server reports, so the driver asks for it, and never with a query before the
  transaction's first one: that would fix its snapshot and refuse `SET TRANSACTION`. It therefore
  learns which backend holds a transaction right before the first statement known to take a
  snapshot. While another one comes first, such as a `LOCK TABLE` that waits, a disconnect can only
  cancel that statement, not end the backend.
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
  may repeat or skip rows (`query::page`). Filters are typed values written through the `Dialect`; the
  user's own `WHERE` is checked not to leave its place (`query::raw`) and runs read-only, as every
  page does. A filter is remembered per table until the window closes, and
  `Workspace::open_filtered` is the one way to open a table with a given filter. Opening an object
  shows it in a preview tab that the next open replaces until it is kept. The tab's other side shows
  the structure, read on the metadata session the first time it is shown; both sides stay mounted,
  so each keeps its scroll. The driver writes its `CREATE` statement, from the server's own text
  under an empty `search_path`, and names in a comment what that leaves out.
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
- **Run SQL File** (`quary_core::sql_file`) streams a file through `StatementReader` on a session
  opened for it and closed after it, so its settings reach no tab and what it left open is rolled
  back. Nothing is kept but counts and the first 100 errors. The driver methods it uses never open a
  new connection, and nothing is repeated after a cancel or a lost connection.
  - It stops at the first error, continues, or wraps the file in a single transaction. Continuing
    inside a single transaction is not offered: it takes a savepoint per statement, which the server
    keeps until the end, and would save half of a file that was asked for whole. The single
    transaction needs `transactional_ddl`, and refuses a file with transactions of its own.
  - Outside it the file's own `BEGIN` and `COMMIT` run as written. A `COMMIT` of a failed transaction
    counts as an error, and the report says when a transaction was left open.
  - A `COPY` that fails ends the run in every mode, and its connection is closed. For a `COPY` that
    the server refuses before it reads rows, `tokio-postgres` still sends their end, which the server
    answers as well: every later answer would be taken for that of the statement after it, and
    errors reported on the wrong lines. The driver has no way back in step, and Quary does not patch
    it. The driver holds the end of the rows back until 5 ms after the server took the statement, so
    that what it refuses at once keeps its own words. A refusal that comes later, from a slow trigger, can
    lose them to the second answer: it is still reported as a refusal that saved nothing. In a
    transaction that already failed the server would refuse the `COPY` as it does everything else, so
    there it is not sent: a `SELECT 1` gets that answer without costing the connection, the `COPY`
    counts as failed with it, and a run that continues passes over the rows and goes on.
  - After a cancel only an answer of the server counts as cancelled. A connection lost during a
    `COMMIT` is reported as unknown, never as rolled back.
  - The file's length and modification time, and the bytes read, are compared at its end, before the
    last statement or `COPY` and before the `COMMIT` around it: half a file is never committed. They
    are compared once more when everything that was read has run. A change found then has its own end
    (`End::Changed`) and its own words, since running the file again would do its work twice.
  - A psql command such as `\connect` or `\gexec` ends the run in every mode, wherever it stands,
    since what follows it can be meant for another database. `\restrict` and `\unrestrict` are
    skipped. So does a `SET` or `set_config` of `client_encoding` to anything but UTF-8: the driver
    sends UTF-8, which the server would then store as other characters without an error. One hidden
    in a function, a `DO` block or an `UPDATE` of `pg_settings` is not seen.
  - `FileRun::send` is the only way a statement of a file reaches the server: safe mode checks there.
- A **definition** is edited in a query tab, as the `CREATE OR REPLACE` text the driver writes under
  an empty `search_path`; only a run changes anything, and Quary never drops and creates by itself.
  Right before a run that changes the schema, the tab's session reads the definition again and holds
  the run back when it changed or is gone, or when the SQL creates another object or drops one, until
  the user saves it anyway. A definition of several statements, a trigger's with the state a replace
  resets, runs in one transaction, or in a savepoint of the user's own. The session itself says
  whether a transaction is open. After a new object was made, the editor keeps the user's text. A
  save is never sent on a connection that took the place of the tab's: it is held back once, since
  the settings of the old one are gone, and that is how the tab hears of the loss.
  ⌘S saves to the server. Routine arguments are listed under the same settings, as they are what finds
  an overload again.

### Editing: the change set

Edits never run on keystroke. `ChangeSet` in core records cell updates, inserted rows and deleted rows
for one table tab; structure changes are kept apart from it and commit through the same `apply`, where
each statement says how many rows it has to report. The grid paints them (modified, inserted, deleted),
⌘S commits them in one transaction, ⇧⌘⌫ discards them, and ⇧⌘P previews the SQL. Rows are addressed by
primary key, else a unique not-null key, else a driver row id: `rowid`, and in Postgres `ctid` with
`tableoid`, `xmin` and the table's file node, because `VACUUM` gives a freed `ctid` to a newer row and
`VACUUM FULL` or `CLUSTER` moves rows to a new file. A Postgres table that others inherit from uses the
row id even when it has a key, which does not cover their rows. A table with none of these is read-only,
as is a materialized view, and says why (`query::identity`). An update also requires the columns it
writes to hold the values they were read with, and a delete every column that was read, so a commit
never overwrites someone else's change: a row edit that does not touch exactly one row rolls everything
back. Deletes run first, then updates, then inserts, except that a row gives up a key, a unique value or
a reference before another statement needs it gone (`quary_core::changes`). When deleting a row can
delete or change others of the table through foreign keys, every delete runs before the updates, so a
delete never silently takes an edited row along; moving a row away from a deleted one then takes two
commits. Rows that trade their keys cannot be committed at once, nor can a changed key and a new
reference within the table when the foreign key clears references to a changed key. The commit (#45)
reads the table's structure again first, because these rules follow its foreign keys. A cell editor
starts from the whole value the server sent, or the staged one, and stages its text under the row's key
when it closes. A type the server prints but does not read back (`Dialect::reads_back`) and a value over
32 KB are not edited in the grid; text and JSON up to 256 KB open in a larger editor, a dialog over the
same edit, because a row can scroll away or be read again under a popover. JSON is checked by a reader
in core (`quary_core::json`) that names the first fault and never rewrites the text. The box of a
foreign key of one column searches the referenced table (`query::Lookup`), with literals the dialect
writes, at most 20 rows, in a read-only run on one session that all tabs of a workspace share. A new text
or a closed editor stops the search before it. The rows that are the text come first, then those that
start with it, then those that contain it, and only the start of a long text is read. What is typed stays
a key. For a text that cannot be one, Return takes a row only when its key or text is that text or starts
with it; any other row has to be gone to, and stays chosen while answers arrive. The session is extra:
when it gets no connection the box says so and the window stays as it is. A larger editor with something
typed is never closed by a page that fails or no longer has its row. The text is checked against the
column's type before it is staged (`Dialect::form`, by the type behind a domain). Only what every
supported server refuses is refused; a spelling that is in doubt is the server's to judge, and what was
typed is never rewritten. A boolean and an enum are chosen from a list, so a boolean is staged as `true`
or `false`; an enum value that was added after the table was read needs a refresh, which reads the labels
again. A type is known by its name and its class, so an enum that is called `date` is not checked as one.
"Now" is written as the value it is, so the staged edit shows what will be saved. Random UUIDs are version 4 from
`/dev/urandom`, without a dependency. A new row has an id of its own instead of a key and is shown
after the rows of whichever page is shown, since the server has given it no place yet. A copy takes the
values as shown, except numbered and generated columns, types that do not read back, and the part of a key that
has a new default for each row (`changes::CopyPlan`): the numbers and UUIDs when it has any, else every
default that can differ. Of any other key it says that the copy repeats it, but not of a partial index.
Deleting rows names the tables whose foreign keys make the server delete or change rows along
(`changes::Spread`), from the structure alone and one step far. Where the database has no `DEFAULT`
among values (`Dialect::default_value`), an `INSERT` leaves such a column out, so rows with other
columns left out get a statement of their own. Staged rows keep their columns by name, never by their
place on screen. A paste is planned as a whole before anything is staged (`table_tab/edit/paste/`): each
value is checked against its column as a typed one is, and one fault refuses all of it. Beside plain
text a copy of cells puts a format of its own on the clipboard (`grid::CELLS`), in which an unquoted
empty field is `NULL` and `""` is empty text; `quary_core::pasted` reads that one and the text of other
programs, where an empty field does not say which it is and the column decides, also in a new row: it
does not become `DEFAULT` there. The format's name follows the bundle id, since macOS refuses any other
form of name and then copies nothing. Lines with commas and no tab can be a column of values or CSV,
which the text alone does not tell, so the paste asks (`pasted::Reading`). The new rows a paste adds
come after the page, so it asks first when the table goes on there. Each action of the user is one step
of the change set's history, however many rows it touches, a paste too. The history holds the last 1,000
steps or 1,000,000 rows and starts empty after a commit or a discard. A step keeps its column by name
and its row by key, never by a place on screen. The grid takes ⌘Z and ⇧⌘Z for it
(`table_tab/edit/history.rs`), an open editor keeps them for its text, and nothing is undone while a
commit runs or its outcome is unknown. There is one Undo and one Redo in the menu bar, the system's:
they send their keys to what has the focus, and are renamed (`rune::set_labels`) while that is the grid.
`ChangeSet -> Vec<Statement>` is a pure function per dialect and the most heavily unit-tested code in
the project.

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
  query row cap (100,000), grid density and stripes, editor font size, tab width and auto-close, keyword
  case for formatting (upper, lower, keep), appearance (system, light, dark), accent (system or one of the
  macOS colours) and keymap overrides (command id to shortcut). The settings window (⌘,) changes all but the
  keymap, and lists only settings that something reads.
- What the interface remembers per connection lives next to it in `ui-state.json`, keyed by
  connection id: column widths, hidden columns and column order per database and table, pinned and
  recent objects per database, and sidebar expansion. Hidden and moved columns only change how a
  grid is shown: its rows stay as the server sent them, a value is found by the column's `Ordinal` and
  never by the number it is shown at, and a page is still filtered and ordered by hidden columns.
- A first run is one without `settings.json`, `ui-state.json` and `connections.json`. The welcome
  window then introduces the demo database, which writes nothing. Opening the demo or dismissing the
  introduction is remembered in `ui-state.json` (`intro_dismissed`); saving a connection or a setting
  ends it too.
- Both are versioned JSON read leniently by `quary_core::prefs`: a missing or mistyped value takes
  its default on its own, numbers are clamped, unknown keys and values this build cannot read are
  written back until they are changed, and a file that is not JSON is renamed to
  `<name>.corrupt-<time>` rather than overwritten.
- The app reads both off the UI thread at start-up and writes them off the UI thread, atomically,
  half a second after the last change and when it quits. Quitting waits up to 3 seconds for these
  files, `connections.json` and the servers asked to end a connection, and a logout or shutdown half
  a second. A save that fails is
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
- A SQL file that runs is logged as started and as ended, with the SQLSTATE of its first error, and
  never by its name or contents. The query history gets nothing of it.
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
    `api_key`, `credential` and the like, or its last part is `pass` or `pw`, also with `_hash` or
    `_value` after it. A plain `key` or `id`, `customer_key`, `bypass` and `token_id` are none.
    - Hidden is every literal and number in an assignment to such a column, and in a condition or an
      item of a list that compares it (`=`, `<>`, `IN`, `LIKE`, `BETWEEN`, `IS DISTINCT FROM`), in
      either order and inside functions, up to the next `AND`, `OR`, comma or clause. So
      `password = crypt('…', gen_salt('bf'))` loses both. A subquery or `CASE` that gives a secret
      counts as one. The length or count of a secret is none.
    - `INSERT` and `MERGE` with a list of columns lose what stands at the secret's place in every row
      of `VALUES`, and every literal and number of the statement when the places cannot be matched,
      as in `INSERT … SELECT` and rows followed by a `UNION`. A list after an alias,
      `v (id, password)`, does the same.
    - A secret's name can be a value itself, as in a table of settings. In a row of `VALUES`, or the
      `SET` of an `INSERT`, a whole literal such as `'smtp_password'` hides the rest of that row. In
      an `UPDATE`, an upsert or a `MERGE`, such a literal outside of the `SET` hides all that the
      `SET` gives. It does nothing in a query, so one on `information_schema` stays whole.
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
    `PASSWORD` or `IDENTIFIED`; an `INSERT` without a list of columns, not yet; the arguments of
    `crypt` and other functions that are compared with no secret, also when one of them is a secret;
    a secret's name and its value as arguments of a function or items of a `SELECT`, and any other
    name that is not a column's own or one whole literal, as in a pattern or a `CASE`; a password in
    JSON; the parameters of an ordinary web address, such as `?token=…`; a password that a stray `;`
    splits over two statements, or a script puts together from pieces; one without quotes in a
    table's or routine's definition; and one in a literal that nothing there or around it calls a
    secret, such as `mysql -p…` in `COPY … PROGRAM`.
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
  when the server is absent. One conformance suite in `quary-testkit` runs against every driver; what a
  database cannot do comes from its `Capabilities`, and a new driver is done when it passes
  ([Adding a driver](drivers.md)).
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
