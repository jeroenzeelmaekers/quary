<h1 align="center">Quary</h1>

<p align="center">A native Postgres, MySQL, MariaDB and SQLite client for macOS, written in Rust.</p>

<p align="center">
  <a href="#run">Run</a> ·
  <a href="#connecting">Connecting</a> ·
  <a href="#shortcuts">Shortcuts</a> ·
  <a href="#development">Development</a>
</p>

Quary lists a database's tables and views, pages through any of them a thousand rows at a time,
and runs the SQL you write in its editor. Results show up in a grid that stays responsive with
hundreds of thousands of rows.

The interface is drawn on the GPU with Metal. Each connection opens in a window of its own, with
a sidebar of tables, table tabs that page through a table, and query tabs with a SQL editor,
the result grid and a status line.

## Features

- **Object tree**: the sidebar lists the schemas outside `pg_catalog` and `information_schema`,
  and in each its tables, views, materialized views, functions, procedures, sequences and types,
  grouped by kind, with the planner's row estimate next to each table (`2.5k`, `1.2M`). A schema
  is read only when it is first opened, on the sidebar's own session, and shows *Loading…* until
  it arrives; a database with one schema lists its groups at the top. `public` opens with its
  tables. The filter field above the tree keeps the objects whose names hold its letters in
  order (`ordln` finds `order_lines`), with the groups above them open, reading every schema
  as it looks. Double-clicking a table or view, or pressing <kbd>↩</kbd> on it, shows it in the
  preview tab, which the next table opened replaces; ⌘-double-clicking or choosing Open in New
  Tab opens a tab that stays. A table already open in a tab is shown there, and an untouched empty
  query tab is used in place. A row's context menu has Open in New Tab, Copy Name, Copy Qualified
  Name, Copy SELECT Statement, Refresh (that schema) and Refresh All. What cannot be read shows why
  in its place, and is read again by a refresh or once Quary has connected again.
- **Table tabs**: a table or view shows one page of 1,000 rows, read on the tab's own session
  with `LIMIT` and `OFFSET` and ordered by its primary key, else by a unique key over `NOT NULL`
  columns. Without either it is ordered by every column the server can sort (arrays too, when
  their elements sort), then, for a table or materialized view, by the row's place
  (`tableoid, ctid`), so every row is on exactly one page; a row updated between two pages can
  still move. A SQLite table without a key is ordered by its `rowid` alone, which stays with the
  row until a `VACUUM`; an edit of such a row checks every column, also hidden ones, so it never
  lands on another row that took the number, unless that row looks the same in every column. A view
  with a column nothing sorts, or a table with a foreign partition, has no such order (nor has a table
  whose rows have no such place: a TimescaleDB hypertable, or any on CockroachDB and Redshift, with
  such a column), and a line under the rows says *Row order isn't stable — pages may repeat or skip rows*. The bottom bar shows the rows on screen against the planner's estimate (`rows 1–1,000 of ~1.2M`), Count for the exact number
  (asked for at once when the estimate is under 50,000 rows), counted on a second session so
  paging never waits for it, with Stop while it runs, the column count and how long the page
  took, the page size (100 to 10,000 rows), Refresh, and the previous and next page. The page
  shown stays, faded, until the next one has arrived; an error shows in its place with Retry.
  Copy Page SQL and Open SQL in Query Tab in the Table menu hand on the page's `SELECT`. Paging
  or resizing a preview tab keeps it, as do double-clicking it and Keep Tab Open.
- **Table structure**: ⌃⌘], or Structure at the left of the bottom bar, turns a table tab over to
  how the table is built, read-only: its comment, row estimate and size, then a grid each for its
  columns, indexes, foreign keys, the keys of other tables that point at it, checks and triggers.
  An index that is not finished is marked *invalid*. A view shows its columns and its definition.
  Types, defaults and trigger text in the grids leave out schemas that are on the connection's
  `search_path`; the definition and the copied SQL name them. A table that another session keeps
  locked gives an error with Retry after 3 seconds. For a view that is locked, the columns still
  show, its definition and its `CREATE` statement show the error in place, and Refresh tries again.
  ⌃⌘[ goes back to the rows, and each side stays where it was scrolled to.
- **Copy CREATE Statement**, on the structure side, copies the SQL that makes the table or view
  again, from the server's own text: columns with their collations and identity options, every
  constraint, indexes, triggers, storage parameters, view options, comments and the sequence behind
  a `serial` column. Names outside `pg_catalog` carry their schema, so it means the same whatever
  the `search_path`. What the table or view has that the SQL leaves out is named in a comment at its
  top:
  - an owner other than you, grants, security labels, row-level security and its policies, rules;
  - inheritance, being a partition, made from a type, temporary or part of an extension;
  - invalid indexes, storage parameters of a key's index, tablespaces, the access method, the index
    it is clustered on, foreign key checks that are switched off;
  - storage and statistics settings of columns and indexes, extended statistics, replica identity,
    publications, column defaults of a view, whether a sequence is logged when its table is not;
  - comments on constraints, indexes and triggers, grants and comments on the sequence of a `serial`
    or identity column, and sequences a default reads but no column owns.

  Three things it does not detect: the types, functions and other tables the SQL refers to, which
  have to exist already; the keys of other tables that point here; and how far a sequence has
  counted. The rows are never in it. Copying is off, with the reason as its tooltip, while the
  structure loads or could not be read again, and for partitioned and foreign tables.
- **Editor**: SQL with syntax highlighting and line numbers. ⌘↩ runs the selection, or the
  statement under the caret when nothing is selected; the statement splitter finds it, so
  semicolons in strings, comments and dollar quotes don't end it. ⇧⌘↩ runs the whole script, and
  Run Selection in the Query menu runs only the selection. A script runs one statement at a time,
  and the statement that is running is marked in the editor. Quary finds the statements the way
  your session reads quotes and backslashes, also after a script changes
  `standard_conforming_strings` or `sql_mode`. If it read them differently before, it runs nothing
  and asks you to check and run again. When the text before the caret names one of these settings
  and the statement at the caret depends on it, Quary asks you to select it. The colors in the
  editor do not follow these settings.
- **Formatting**: Format (⌃⌥F) lays the selection, or the whole editor when nothing is selected,
  out with one clause per line, indented lists and subqueries, and keywords in capitals, or as the
  Keywords setting says. Uppercase
  Keywords changes only the keywords, and Minify to One Line puts each statement on one line, all
  in the Query menu and each one undo step. A `CASE`, a list in parentheses or an
  `ALTER TABLE` of more than 100 characters gets several lines. Names, strings and comments stay as they are, except that minifying
  turns `--` comments into `/* … */`. MySQL and SQLite name a result column without an alias after
  its text, so that name follows the new spacing and case. A statement whose meaning a new layout
  could change is left alone, a routine body with a `;` in it keeps its lines, and a selection that
  starts inside a word, a string or a comment changes nothing.
- **Streaming results**: a single `SELECT`, `WITH`, `VALUES` or `TABLE` query that changes no data
  is read through a server-side cursor in a transaction that commits when the run ends, so
  `FOR UPDATE` and functions such as `nextval()` behave as they would on their own. The first 500
  rows come back right away so the grid fills quickly, and the rest follow in batches of 10,000.
- **Row cap**: a result set stops at 100,000 rows. The rest stays unread on the server, and a
  notice above the grid says the grid shows only the first rows.
- **Stop**: sends the server a cancel request, which stops the statement it is running (a query or
  a script), and keeps the rows that have already loaded. Outside a transaction the tab keeps its
  connection and settings once the server has answered the request. When Quary cannot be sure of
  that, as with a `statement_timeout`, the tab gets a new connection, so a late cancel can never
  reach its next run. Running a new query replaces the one in flight.
  Inside an open transaction Stop keeps the connection, so the transaction stays, and Postgres marks
  it as failed, which the status line shows. There Run is unavailable until the query in flight has
  ended, since replacing it would fail the transaction: the status line says to stop it first.
  When the server does not answer, Stop again sends the request again and offers to disconnect:
  Quary then asks the server, over a second connection, to end the first one, which rolls back. When
  the server does not confirm that within 2.5 seconds, the status line says that the transaction may
  still be open.
- **Sessions**: each tab keeps its own connection open between runs, beside one for the sidebar.
  When a connection drops, Quary opens a new one after 0.25 s, 1 s and 4 s, and shows the connection
  as lost once every try has failed. Only a query that just reads waits for the new connection and
  runs on it by itself, read-only and once at most; so does a commit of edits of which nothing was
  sent yet. Stop ends the wait. A run that may change data stops at once and says that the
  connection was replaced: Run sends it again. So does every run in a tab that had settings,
  temporary tables or a transaction on the old connection, or ran something that may have, since
  those are gone; a call to a function Quary does not know counts as that. The same goes for the
  first run after a Stop that cost the tab its connection.
- **Connection states**: a window opens at once and shows what it waits for: the SSH tunnel, the
  server, then the schema, with Cancel, which also ends the tunnel. When it cannot connect it shows
  the error and a hint on what to try, with Retry (Return) and Edit Connection; Escape is Cancel
  while the window opens. A server that accepts a
  connection and then says nothing is given up on after twice the connect timeout, 20 s in all
  unless the connection sets `connect_timeout`. Edit Connection opens the
  form of a saved connection, and saving it connects the same window again under the tabs it has. A
  connection that drops later shows a banner over the tabs, which keep their SQL and rows, with
  Cancel, Retry, which tries now instead of after the next wait, and Edit Connection. Cancel and Edit
  Connection end every tab's connection, so they are unavailable while a tab holds a transaction,
  commits edits or runs a query on a connection that still works, and while a SQL file runs. While a
  tab has edits that were not committed, the form saves another user or password, but not another
  host, port, SSH route or database: the edits were made there. A tab whose transaction went with its
  connection says so in the status line; when a Stop or a drop cut off its `COMMIT`, it says that the
  transaction can have been saved or not, so look before you run it again.
- **Result tabs**: each statement that returns rows gets a result tab of its own under the editor,
  with its own row cap notice and time in the status line. Pin a result tab with the pin button or
  Pin Result in the Query menu, and the next run keeps it.
- **Messages**: the Messages tab lists every statement of the last run with how it ended: its
  rows, "N rows affected" for a write, "OK" for DDL, how long it took, the server's notices and
  warnings (`RAISE NOTICE`), and its error with the server's detail and hint. It opens by itself
  when a run fails or returns no rows.
- **Errors**: a script stops at the first statement that fails, unless Continue on error is
  ticked above the results (or chosen in the Query menu) for the runs after it. The failed
  statement is marked in the editor, with the place the server points at (Postgres's error
  position) underlined, also when the statement ran from a selection or the middle of a script.
  Jump to Error (⇧⌘E) puts the caret there.
- **Transactions**: statements of a script share the tab's connection, so `BEGIN` … `COMMIT`
  spans them, and a query inside the script's transaction reads through its cursor without
  ending it. A "Transaction open" badge in the status line shows a transaction a run left open
  until a `COMMIT` or `ROLLBACK` ends it, and a `COMMIT` or `PREPARE TRANSACTION` of a failed
  transaction reads as ROLLBACK in Messages, as the server rolled it back. Closing a tab or a
  window, or quitting, asks about every open transaction first: Commit, Roll Back and Close (or Quit), or Cancel, which
  <kbd>↩</kbd> and <kbd>esc</kbd> press too. When what would be lost changes while it asks, it shows
  that and ignores the buttons for a moment, so a click never answers a question it was not meant
  for. Commit closes only once the server has confirmed every commit; when one is refused, or its
  connection drops so that nobody knows, everything stays open and the dialog says which of the two
  it was. Stop Waiting ends the wait for a server that does not answer. A transaction that failed or
  whose query still runs can only be rolled back, and while a script runs that commits it, closing
  leaves unknown whether it was saved. When its connection is lost under a run, the tab says that
  the transaction is gone and the run is not repeated. Closing asks the server to end a query that
  still runs, with its transaction: an SSH tunnel stays open until it has answered, and quitting
  waits up to 3 seconds. When it does not answer, that is only noted in the log. Logging out or
  shutting down is stopped while Quary asks; do it again after you answer. A forced shutdown, Force
  Quit or a crash cannot ask: the server then rolls the transaction back.
- **Run SQL File**: ⇧⌘O picks a `.sql` file of any size and runs it one statement at a time over a
  connection of its own, without opening it in the editor, so a `SET` in it never reaches a tab. The
  file is read in pieces and the rows its queries return are dropped, so memory grows with its longest
  statement and not with the file: a statement can be 256 MB, and takes about four times its length
  while it is sent. `COPY … FROM stdin` rows are sent as they are read, so the plain-text dumps of
  `pg_dump` run as they are. Choose to stop at the first error, to continue and list the first 100
  errors, or to use a single transaction that saves the whole file or nothing; a file with a `BEGIN`
  or `COMMIT` of its own is refused in a single transaction. A `COPY` that fails ends the run even
  when it is to continue, because its connection cannot be used after it; one in a transaction that
  had already failed is passed over with its rows, and the run goes on. The sheet names the
  connection, its database and its environment, and Return does not start a file on a production
  connection. While the file runs it shows how far it is, the statement it is running and its line,
  and it can be hidden. An error names its line and statement, also inside `COPY` rows. Cancel stops
  the statement that is running; after a cancel or a lost connection nothing is sent again. A file
  that changes while it is read ends the run before its last statement and before a `COMMIT` around
  it; when it changes after its last statement was sent, the sheet says that everything it had read
  ran. The file must be UTF-8 and may not set another `client_encoding`, with `SET` or
  `set_config`, and a psql command such as
  `\connect` or `\gexec` stops the run (`\restrict` and `\unrestrict` are skipped).
- **Query history**: every statement a query tab runs is kept with the time, how long it took, its
  rows or its error, and the database; never its results. ⌘Y opens a panel that lists them by day,
  newest first, and searches their SQL for every word you type. <kbd>↩</kbd> or a double-click puts
  one at the editor's caret, ⌘↩ opens it in a new tab, and the panel deletes one or clears all. A
  statement you stop, or that closing its tab or window or quitting stops, is kept as stopped; one
  that runs when Quary crashes or is force quit is not kept, and at a logout or shutdown Quary waits
  half a second at most for the file. Turn off Record history there to stop recording a connection;
  a saved connection remembers it. A saved connection keeps its 5,000 most recent statements, up to
  4 MB, in a file only you can read, until you delete them or the connection; statements over 256 KB
  are left out. Passwords are left out: `[password-left-out-by-quary]` stands
  in their place, in the server's error too, and Quary refuses to run a statement that still has it
  until you replace it. A statement that is not about rows and names a secret anywhere, such as
  `ALTER ROLE app PASSWORD '…'`, `SET app.api_key = '…'` or a `CREATE TABLE` with a `password`
  column, keeps its words and names and loses its literals and numbers; only the size of a column's
  type, as in `varchar(255)`, stays. `SELECT`, `INSERT`,
  `UPDATE` and `DELETE` keep their data, except what they give a column whose name says it is a
  secret, or compare it with: `password`, `db_pass`, `reset_token`, `api_key` and `password_hash`
  are, and `key` and `token_id` are not. A value stored under such a name, as in
  `VALUES ('smtp_password', '…')`, goes too. They also lose the passwords in connection strings, in `set_config`, in
  functions such as `PASSWORD(…)` and in SQL in quotes. An `INSERT` that does not list its columns, a
  password in JSON and one put together from pieces are kept. The
  server's whole error is left out when it may hold a part of what was left out; a very short password does that to
  nearly every error.
  The demo and connections opened from a URL keep their history in memory until the window closes.
- **Grid**: sort a query's result by clicking a column header (numbers sort as numbers), and see
  `NULL`, empty text and values told apart. JSON is shown on one line, a boolean as `true` or
  `false`, and a binary value as its size and first bytes. A long value is cut short with `…`. A
  line break shows as `↵`, a tab as `⇥`, a carriage return as `␍`, and other characters that show as
  nothing or as a space, such as a zero-width or a no-break space, as their code. These marks are
  dimmed, which tells them from the same text typed out. Joiners and variation selectors that a
  script or an emoji uses are not marked. A table tab marks the columns of its primary and foreign
  keys.
- **Selecting and copying**: click a cell, a row number or, in a table tab, a column header; drag
  or <kbd>⇧</kbd>-click for a range, and click the corner over the row numbers for everything.
  <kbd>⌘</kbd> <kbd>C</kbd> copies tab-separated text, and a single cell as it is. The context menu
  and the Edit menu copy as CSV, JSON, a Markdown table, a SQL `INSERT` or a SQL `IN (…)` list,
  with or without headers, and copy a row as JSON or a column's name. A large copy is written in
  the background.
- **Editing cells**: in a table tab, press <kbd>↩</kbd> or <kbd>F2</kbd>, double-click a cell, or
  type to replace its value (a space or an input method starts no edit by itself). <kbd>↩</kbd> keeps
  the edit and moves down, <kbd>⇥</kbd> moves right and <kbd>⎋</kbd> drops it; <kbd>⌥</kbd>
  <kbd>↩</kbd> or <kbd>⇧</kbd> <kbd>↩</kbd> starts a new line. The context menu and the Edit menu set
  the selected cells to `NULL`, empty text or the column's default, and revert them. Text left as it
  was is no edit, and a number, a date or another value that cannot be empty is not kept empty: use
  Set NULL. Edited cells are tinted with a bar at their left, have the value before in their tooltip,
  and stay with their row when you page or refresh. A refresh leaves an open editor as it is.
  Revert Row takes back everything on the selected rows. A table without a key that tells its rows
  apart, a view, a column the server computes or numbers, and a value over 32 KB
  cannot be edited; the bottom bar says why when you try.
- **Adding, duplicating and deleting rows**: <kbd>⌘</kbd> <kbd>I</kbd> or the + button in the bottom bar
  adds a row after those of the page, with every column at its `DEFAULT`; it stays at the end of
  whichever page is shown until you commit. <kbd>⌘</kbd> <kbd>D</kbd> copies the selected rows as they
  are shown, without what the server numbers or computes. The part of a key that is new for each row,
  such as an id or `gen_random_uuid()`, starts at its default, and the rest of that key is copied; a key
  without such a part starts at every default that can differ, such as `now()`. When a copy repeats a
  value that has to be unique, the bottom bar names the column. <kbd>⌫</kbd> or <kbd>⌦</kbd> marks the
  rows of the selected cells for deletion: they are struck through until you commit, and the same key,
  Restore Row or Revert Row keeps them again. When the server then also deletes or changes rows of other
  tables, the bottom bar, the preview and the question on closing name those that reference this one
  directly. On a new row <kbd>⌫</kbd> takes it away and selects the next new one; after the last,
  nothing is selected, and an arrow key starts at the first cell. A held key deletes or adds once. A new
  row has a + for its number. Copied as a SQL `INSERT` a `DEFAULT` stays `DEFAULT`; in any other copy it
  is `NULL`. All of it needs a table whose cells can be edited.
- **Undoing edits**: <kbd>⌘</kbd> <kbd>Z</kbd> in the grid takes the last change back and
  <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>Z</kbd> brings it back again, and while the grid has the focus the
  Edit menu says which: Undo Edit of "total". Setting or reverting many cells at once is one change,
  and so is adding, copying or deleting many rows. The cell is selected and scrolled into view; when
  its row is not among the rows shown, the bottom bar says which row it was. While a cell is being
  edited the keys undo its text. Each tab remembers the last 1,000 changes, fewer when they are very
  large, and starts empty after a commit or a discard. Nothing can be undone while a commit runs or
  before you know whether it was saved.
- **Committing edits**: edits stay in the tab until <kbd>⌘</kbd> <kbd>S</kbd> commits them all in
  one transaction; the toolbar and the bottom bar count the rows added, deleted and changed.
  <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>P</kbd> shows the SQL first, to copy or commit. <kbd>⇧</kbd>
  <kbd>⌘</kbd> <kbd>⌫</kbd> lists the changed rows, also those on other pages, to revert one or
  discard all. Before it sends anything Quary reads the table's structure again, and holds the
  commit back when that changed. When the server refuses an edit, or a row was changed or deleted by
  someone else meanwhile, nothing is saved, the edits stay, and the row and, where the server says
  which, the cell are marked. Rows cannot be edited while a commit runs. When someone else changed a
  row, the strip over the bottom bar shows what each value was, theirs and yours. Keep My Edit saves
  your values over theirs at the next <kbd>⌘</kbd> <kbd>S</kbd>, in the columns you edited, and Use
  Theirs drops your edit. The edits of a row that is gone can only be reverted. While the structure
  is in front the strip offers Show Data, which brings the rows back. When the connection drops
  before the server confirms, the commit is not sent again by itself and the edits are locked.
  Compare Rows then holds the rows for a moment and tells whether they still are as they were read:
  when they all are, you can commit again, and else look at the page and discard the edits. It
  cannot tell while the server is still busy with the commit, about new rows, or when you may not
  update the table. With a rule that turns an update into something else Quary goes by the rows the
  server counts: it reports a commit although the row can stay as it was, or refuses one that counts
  none. Closing the tab or the window and quitting ask to commit or discard the edits, which are
  only in memory: a crash loses them, and a tab you reopen starts without them.
- **Row detail**: a panel beside the grid (⌥⌘I, or the toolbar's last button) lists the columns of
  the selected row with their types and their values in full: text over as many lines as it takes,
  JSON laid out and coloured, and bytes in hexadecimal, with the grid's marks for characters that
  would not show. A dimmed ↳ stands where a very long line is cut to draw it, which is not a line
  break of the value. The panel follows the selection, says how much is selected when that is more
  than one row, and copies a value as the server sent it. Edits that are not committed show in it
  as they do in the grid. Select text in a value to copy part of it, without the marks; ⌘A takes
  the whole value. ⇧⌘I filters the fields by name or by what their values show, and ⎋ goes back to
  the grid. JSON that is nested very deep, or beyond 256 KB in a row, is shown as it was sent, and
  512 KB of a row's values are searched, the shortest first; the panel says when either happens.
  Drag its edge to resize it. In a window too narrow for both, it takes the place of the sidebar.
  Each window keeps its own panel until it closes. The query history
  opens in the same place, so showing one hides the other.
- **Status line**: row and column counts, how long the query took, and the server's error
  message when a query fails.
- **Tabs**: each window holds query and table tabs, each with its own connection, and each query
  tab with its own SQL and results, so a query keeps streaming into a tab that is not in front. A
  dot marks a tab whose SQL changed since it was opened or whose rows have edits, and a spinner one
  whose query or page is loading. Closing a tab with a dot, a running query or an open transaction
  asks first, and closing a tab stops what it runs.
  Closing the window or quitting asks once, listing every such tab and a SQL file that runs. Drag a
  tab to reorder it, and reopen the last ones closed. Closing the last tab closes the window, and
  asks as that does while a SQL file runs.
- **Saved connections**: the welcome window lists them by group, each with its database, host and
  environment tag. Type to filter, move with the arrow keys, press <kbd>↩</kbd> or double-click to
  connect, and right-click to connect, duplicate, copy its URL or delete it. Drag a connection to
  reorder it within its group. A connection's password is read from the Keychain when it connects
  and deleted from it with the connection. When a server asks for a password and none could be sent,
  the window says so, and whether the connection has none or the Keychain refused it. Quary does not
  read `~/.pgpass` or `PGPASSWORD`. A connection with an SSH tunnel opens the tunnel before its
  sessions connect and connects only through it: if the tunnel fails, the window shows why and never
  falls back to the database host. The tunnel restarts when ssh dies and stops when the window
  closes. A database the SSH server refuses to reach is named as the reason, and opening a tunnel
  removes the private socket folders a killed Quary left behind.
- **The connection pill**: the toolbar names the window's connection with its colour, database and
  environment tag. The window's title gives the connection and its database (`Orders — shop`).
  Clicking the pill, or choosing Connection Info in the Connection menu, shows the driver and the
  server's version. A production connection also has a red line under the toolbar. In a narrow
  window the pill shortens the names, which its tooltip gives in full, and Run, Stop or Refresh
  Rows becomes an icon, so the tag stays in view. A connection opened from a URL has no tag, since
  the URL doesn't say what it points at.
  The pill's popover also names the server the window is on. Saving an edit to a connection's name,
  colour or environment changes its open windows too, but never where they connect, also when they
  reconnect. Only Edit Connection, chosen in a window that is not connected, connects that window as
  the connection now says.
  An open window can end up marked stricter than its server deserves, not less strict: it takes
  over a stricter environment from any edit, also one that points the connection elsewhere, and a
  less strict one only when the edit changes the environment and not the server, SSH route, user
  or database. The order is no environment, Local, Development, Staging, Production. Edits to
  another saved connection on the same server don't count. Connect again to use a connection that
  moved. Deleting a connection leaves its open windows as they are.
- **The connection form**: New Connection and Edit Connection open a sheet with the name and kind,
  a URL that fills the fields as it is pasted (and follows them as they change), host, port, user,
  password and database; colour, environment, group and safe mode (its levels are saved but
  not enforced yet: statements still run without a check); the TLS mode with CA,
  certificate and key files; and an SSH tunnel. Problems show beside their fields when saving, and
  a URL that is refused has to be put right before the form saves or tests.
  Test Connection connects on a worker, through the tunnel when there is one, and shows the server
  version or the error; Stop drops a test still running. The password goes only to the Keychain,
  or with "Don't save in the Keychain" stays in memory until Quary quits. A password in a pasted
  URL moves to the password field and out of the URL. A URL with `sslpassword` is refused: Quary
  reads only unencrypted client keys, so decrypt the key and drop the passphrase. Cancel drops the edits; closing the sheet
  with edits asks first, and so does quitting.
- **Opening a URL**: a connection opened from the command line or `DATABASE_URL` is temporary, and
  its window offers to save it. Save…, or Save This Connection in the Connection menu, opens the
  form filled from the URL, with the password in its own field. New Connection from URL (⇧⌘N)
  opens the form ready to paste into, and pasting a URL in the welcome window's search field, or
  typing one there and pressing <kbd>↩</kbd>, opens it filled. When you change the server, user,
  database or tunnel while saving, the window stays on the old one, so it keeps its name and the
  offer. Options such as `sslmode` fill their fields. One that Quary has no field for and that could
  send the connection elsewhere, such as `hostaddr`, can't be saved. A saved connection that has one
  doesn't connect until you edit it and remove the option from its URL.
- **Links and files from outside**: Quary asks before it connects to a `postgres://`, `postgresql://`,
  `mysql://` or `mariadb://` URL opened from another app, a web page or `open`, or to a saved connection
  from `quary://connect?id=…`. The question shows the host, port, user, database and TLS, whether the
  link holds a password (never the password itself), and what is weaker than usual, such as TLS that
  is off. Cancel has the focus, and Connect does nothing in the question's first half second. A URL
  with the server, user and database of a saved connection opens that connection, with its own
  settings and password. A link to a connection that is open already brings its window forward.
  Four links wait at most; the ones after that are ignored and counted, and Cancel All ends them. A
  `.sql` file opens as text, without running, in the workspace that was in front last; without one,
  Quary asks which saved connection to open it with. Files are UTF-8 and at most 5 MB, 20 at a time.
  A SQLite file opens in a window of its own, without a question; one named by a second launch from the command line is asked about, as its URL would be.
- **Export and import**: Export Connections in the File menu writes the connections you tick, with
  their groups, to a JSON file that never holds passwords or passphrases. Import Connections adds
  the ones you don't have, matched by id, from a file of at most 1 MB. When a saved connection has
  other settings than the file, Quary asks first. It lists the old and the new address of each and
  every other setting that changes, and says for how many the TLS checks, the SSH tunnel, the safe
  mode or the channel binding would get weaker. Those come first. Of the extra options it shows the
  names, and the values only of a few known ones, such as `connect_timeout`. Keep Saved changes
  nothing, Keep Both adds the file's as a copy, and Replace takes over the file's settings but keeps
  the password in the Keychain. The answer goes for every connection that differs, and Cancel
  imports nothing. The question shows names and paths from the file on one line, without their
  middle when they are long and with a `?` for characters that hide or turn text around. Of an
  address and an SSH tunnel it always shows the whole host and port. A name is
  saved as the file has it, with a space for a line break.
- **SQLite**: a connection to a file, chosen in the connection form, or opened without saving it by
  dropping a `.sqlite`, `.sqlite3`, `.db` or `.db3` file on a window, opening it from the Finder or
  naming it on the command line. Quary opens files that exist and never makes one by a typing error.
  Any column can hold values of any type, so each value is shown as what it is: `5`, `5.0`, text, or
  a blob as `X'00FF'`. What you type or copy is read the same way, by how it looks. Two cases look
  alike: in a column without a type the text `12` is copied as the number 12, and text that is
  spelled like a blob, `X'00FF'`, is copied as that blob. An edit writes such a value as the kind the
  cell held, so the text `12` becomes the text `13`; typed into a text column, it stays text. A
  database that a query tab attaches is there in that tab only. A statement that writes runs to its
  end also when it returns more rows than are shown. A statement waits five seconds for a file that
  another program has locked, or until Stop. In a database in memory an open transaction that writes
  makes the other tabs wait too, also to read.
  SQLite is built in, so its version does not depend on macOS; foreign keys are checked unless a tab
  turns `PRAGMA foreign_keys` off.
- **DuckDB**, only in a build with the feature `duckdb` ([DuckDB](#duckdb)): a `.duckdb` or `.ddb` file, a
  database in memory, or a `.parquet`, `.csv` or `.tsv` file, which opens as one view to query. Lists,
  structs and maps are shown as DuckDB writes them, `[1, 2]` or `{'a': 1}`, and typed in the same way. A
  union shows which of its members it is, `union_value("num" := '1')`; a union inside another value, and
  a `VARIANT`, show only their text and are changed with SQL, not in the grid. A value longer than 16 MB is cut, and says so at its end.
- **The demo database**: generated tables to look around in without a server. It returns sample rows
  and does not run SQL, which the Messages tab says once for every run. On a first run the welcome
  window introduces it, until you open the demo, choose Don’t Show Again, or save a connection or a
  setting.
- **Windows**: a welcome window lists the saved connections and opens the demo database, and
  every connection opened from it gets a window of its own, with its own sessions. Closing a
  connection's window stops its queries and closes its sessions, after asking when that would lose
  something; closing the last one brings the welcome window back. The menu bar and shortcuts act
  on the window in front, and wait while a dialog or a menu is open over it.
- **Diagnostics**: Quary keeps a log in `~/Library/Logs/Quary/quary.log` of when it starts, its
  connections and what fails, moving on to a new file at 1 MB and keeping three older ones. If it
  panics it writes a crash report with a backtrace beside the log, and offers to reveal it on the
  next launch. Neither holds passwords, connection URLs with credentials, SQL or rows: a failed
  statement is logged by its SQLSTATE alone. In the log and in a crash report, a failed connection's
  message can name the server and the user. Copy Diagnostics in the Help menu copies the version,
  the kinds of database that are open and the last 200 log lines without those names; Reveal Logs
  shows the log in the Finder. Nothing is sent anywhere.

Not built yet: creating groups.

## Run

Quary needs macOS on Apple silicon. There is no packaged release yet, so build it from source.
[Development](#development) covers the toolchain. The first build compiles every dependency and
takes a few minutes.

```sh
cargo run --release -- --url postgres://user:password@localhost:5432/mydb
cargo run --release -- --demo     # generated data, no database needed
```

`scripts/bundle` builds the same binary into `target/bundle/Quary.app`, an app to double-click or
move to `/Applications`. It needs macOS 13 or later.

## Connecting

Quary opens a window on the first of these that is given:

| Source | Example |
| --- | --- |
| `--demo` | Generated tables (`customers`, `orders`, `order_lines`, …) instead of a database |
| `<url>` or `--url <url>` | `quary postgres://user:password@host:5432/db`, `quary mysql://user:password@host:3306/db`, or for a SQLite file its path: `quary ~/shop.db`. `quary://connect?id=…` asks first |
| `DATABASE_URL` | `DATABASE_URL=postgres://… cargo run` |

The URL can also be a libpq connection string, such as `"host=localhost dbname=shop"`. That opens without
the offer to save it, and so does a URL with an option like `hostaddr`.

A URL on the command line that can't be opened, such as one with an option Quary doesn't know, or an
unknown flag ends the program with an error and exit status 2. A `DATABASE_URL` that can't be opened
leaves a notice in the welcome window. Neither message repeats the URL, which may hold a password.

What happens when Quary runs already depends on how it is started:

| Started with | What happens |
| --- | --- |
| A link or a file opened from another app, or `open <url>` | The running Quary asks first |
| The program of a build outside a bundle, such as `cargo run -- <url>` | It hands its arguments to the running copy of the same kind of build, debug or release, says so on stderr and ends: a URL gets the question a link gets, `--demo` opens the demo, and no arguments bring Quary forward |
| The program inside `Quary.app`, or `open -n` | A second copy starts beside the first and does what its arguments say, so a database URL connects without a question |

A build outside a bundle also starts a second copy with `DATABASE_URL`, a libpq connection string or
`RUNE_DIRS_ROOT`, which gives a copy files of its own.

With none of them, it opens the welcome window. That lists the saved connections in
`~/Library/Application Support/Quary/connections.json` and opens the demo database, as the
File menu does. A saved connection connects with the password stored for it in the Keychain, if any. New Connection adds
one there. The query history of each saved connection is in the `history` folder beside it, one
`<connection id>.jsonl` each.

A Postgres URL is a standard
[libpq connection URI](https://www.postgresql.org/docs/current/libpq-connect.html#LIBPQ-CONNSTRING-URIS).
A MySQL or MariaDB URL starts with `mysql://` or `mariadb://` and takes only the options under
[TLS](#tls). A host that is a path, written as `%2Ftmp%2Fmysql.sock`, is the server's Unix socket.

### MySQL and MariaDB

Quary connects to MySQL 8.0.16 and MariaDB 10.5 or newer. It is tested on the MySQL 8.4 and MariaDB 11.8
series.

The sidebar lists the databases of the server where Postgres has schemas, without the server's own.
What works differently from Postgres:

- `CREATE`, `ALTER` and `DROP` save an open transaction, and cannot be rolled back.
- A table without a primary or unique key is read-only, because the servers have no address for a row.
- `CALL` shows the first result of a procedure and says how many it left out. It runs to its end, also
  past the row cap.
- `FLOAT` values are shown with the six digits that the server prints.
- `BOOLEAN` is another name for `tinyint(1)` there, so it shows `0` and `1`.
- A row with a `TIMESTAMP` in its key is found by the text of it among the days around it. In the hour that a
  change of the clocks repeats, two rows can print the same, and Quary then changes neither.
- Quary follows `NO_BACKSLASH_ESCAPES` and `ANSI_QUOTES` in the `sql_mode` of your session when it reads a
  script, and keeps that mode for everything you run.
- A change to the structure of a table is several statements, and each is saved on its own: when one fails,
  those before it stay, and Quary says how many. New types, defaults, comments and `NOT NULL` on the columns
  that exist are one statement; names, places, new columns and dropped ones are others.
  Quary makes the `sql_mode` strict for it, so that a value which does not fit stops the change, waits three
  seconds for a table that someone uses, and puts both settings back. What it cannot change without a loss it
  refuses, such as a column whose default the server prints with a `?`. [Adding a
  driver](docs/drivers.md#mysql-and-mariadb) has the list.
- Stop and the row cap send `KILL QUERY` over a second connection. When none can be opened, Quary closes
  the connection of a query that runs outside a transaction, says so, and ends the script it was in.
- A query that is stopped by the row cap or by Stop is undone with everything its functions wrote in
  tables with transactions, so not in one of MyISAM. Quary says so when the query itself calls a stored
  function that may write.

### SQLite

A SQLite database is its path, or a URL with options:

| URL | Opens |
| --- | --- |
| `sqlite:///path/to/shop.db` | The file, for writing when it can be written, else for reading |
| `sqlite:///path/to/shop.db?mode=ro` | The file, only for reading |
| `sqlite:///path/to/shop.db?mode=rwc` | The file, which is created when it does not exist; the only way Quary creates one |
| `sqlite:///path/to/shop.db?immutable=1` | A file that nothing changes, without locks: for a database in a folder that cannot be written. Its write-ahead log is not read, so Quary refuses this when a `-wal` or `-journal` file with anything in it lies beside the file, also a journal that `journal_mode = PERSIST` left behind; copy both to a folder you can write to |
| `sqlite::memory:` | An empty database in memory, one for the whole app, that is gone when its last session closes |

Quary cannot open encrypted SQLite databases. On the database in memory, `ATTACH` takes a file as
`'file:/path/to/shop.db?vfs=unix'`.

### Servers that speak Postgres's protocol

Quary asks the server what it is, and hides what it does not have:

| Server | What differs |
| --- | --- |
| Postgres | Nothing. The tests run against the oldest and the newest supported major |
| TimescaleDB | A hypertable without a primary or unique key is read-only |
| CockroachDB | A table without a primary or unique key is read-only, errors have no place in the statement, and a `CREATE`, `ALTER` or `DROP` commits the transaction around it |
| YugabyteDB, Greenplum | Treated as Postgres, but a table without a key is read-only. Not tested |
| Amazon Redshift | Every table is read-only, since the server does not check keys. Functions and foreign keys are not listed. Written from its documentation only, not tested |

A pooler such as PgBouncer works in session and in transaction mode. Quary cannot tell which, so when
one may be in between the window says so, and Quary refuses a statement that would leave something
in a session for its next user: `SET`, `LISTEN`, `PREPARE`, a temporary table that outlives its
transaction, a session's advisory lock. `SET LOCAL` and whatever else ends with the transaction work. A SQL
file is held to the same, so one that starts with a `SET`, as those of `pg_dump` do, stops there.
Add `pooler=session` to the URL when the pooler keeps one server session for each connection, and
nothing is refused. On a pooler that does share its sessions, that option turns this protection off, and
nothing that rests on a setting of the session can be relied on, a read-only connection included.
Statement mode never works, since nothing can run in a transaction there. PgBouncer
before 1.21, or with `max_prepared_statements` at 0, does not work in transaction mode in front of
Postgres 15 or older, CockroachDB or Redshift.

### DuckDB

The app does not include DuckDB, a library of 65 MB. A build from source has it with
`cargo run --release -p quary-app --features duckdb`; the first such build compiles DuckDB and takes much longer.

| URL | Opens |
| --- | --- |
| `duckdb:///path/to/shop.duckdb` | The file, for writing |
| `duckdb:///path/to/shop.duckdb?mode=ro` | The file, only for reading |
| `duckdb:///path/to/shop.duckdb?mode=rwc` | The file, which is created when it does not exist; the only way Quary creates one |
| `duckdb:///path/to/shop.duckdb?external_access=true` | The file, whose SQL may read and write other files and use the network |
| `duckdb:///path/to/sales.parquet` | A view on that file (also `.csv` and `.tsv`) in a database in memory |
| `duckdb::memory:` | An empty database in memory, one for the whole app, that is gone when its last session closes |

A path without a scheme works too, by its extension. A DuckDB file that ends in `.db` needs the scheme
`duckdb:`, since a bare path to one is taken for SQLite.

- **One program at a time.** While a program has a DuckDB file open for writing, no other can open it, also
  not to read it. Quary then says that the file is in use. Any number of programs can read it when each of
  them opens it for reading only. Quary's own tabs share the file, and open it one way at a time.
  It cannot be opened under a second name, a hard link, while it is open. An `ATTACH` of such a second name
  is not caught and can lose rows. After an error that DuckDB cannot
  go on from, such as a full disk, close every tab and window on the file and open it again.
- **What SQL can reach.** A file can hold views and macros written by someone else, so SQL in a file cannot
  read or write other files, attach databases or use the network unless its URL has
  `external_access=true`. The database in memory can, since it holds only what you put there;
  `?external_access=false` turns that off. A file that
  you `ATTACH` there gets the same reach through its views and macros, so attach only files you trust. A Parquet or CSV file reaches only itself. Quary never installs
  or loads an extension by itself; JSON, Parquet and ICU are built in.
- **Versions.** Quary has DuckDB 2.0.1. It reads the files of older versions and keeps their format. A file
  that Quary creates cannot be read by a DuckDB before 2.0. Quary says so when a file was written by a newer
  version than it can read.
- **Tables without a key** are edited by DuckDB's `rowid`, and only when every column still holds what was
  read, since DuckDB can give a row another number.

### TLS

Connections use TLS through rustls. For Postgres, libpq's options in the URL set it:

| Option | Does |
| --- | --- |
| `sslmode=disable` | Never uses TLS |
| `sslmode=prefer` | The default. Uses TLS without checking the certificate, or checks it as `verify-ca` does when `sslrootcert` is set; connects unencrypted only when the server answers that it has no TLS |
| `sslmode=require` | Requires TLS without checking the certificate, or checks it as `verify-ca` does when `sslrootcert` is set |
| `sslmode=verify-ca` | Requires TLS and a certificate signed by the CA in `sslrootcert`, for any host name; refused without `sslrootcert` |
| `sslmode=verify-full` | Requires TLS and a certificate that is signed by a trusted CA and names the host, or lists the IP address, connected to |
| `sslrootcert=<file>` | The PEM file of the CA to trust instead of the macOS trust store; `system` means the trust store and `verify-full` |
| `sslcert=<file>`, `sslkey=<file>` | A client certificate and its unencrypted PEM key, for servers that ask for one |

Where Quary is stricter than libpq:

- `prefer` never retries unencrypted after a failed TLS handshake.
- A `sslrootcert` file that is missing is an error in every mode but `disable`.
- A server that uses a CA certificate as its own, as a self-signed one from `openssl req -x509` often
  is, is refused whenever the certificate is checked, even with that certificate in `sslrootcert`. Give
  the server a certificate signed by the CA instead.

Example: `postgres://app@db.example.com/app?sslmode=verify-full&sslrootcert=/etc/ssl/db-ca.pem`.

MySQL and MariaDB take the options of MySQL's own client:

| Option | Does |
| --- | --- |
| `ssl-mode=DISABLED` | Never uses TLS |
| `ssl-mode=PREFERRED` | The default. Uses TLS when the server has it, and connects unencrypted when it says that it has none, also with `ssl-ca`. The server's version in Quary then ends in "without TLS" |
| `ssl-mode=REQUIRED` | Requires TLS |
| `ssl-mode=VERIFY_CA` | Requires TLS and a certificate signed by the CA in `ssl-ca`, for any host name |
| `ssl-mode=VERIFY_IDENTITY` | Requires TLS and a certificate that is signed by a trusted CA and names the host |
| `ssl-ca=<file>` | The PEM file of the CA to trust; `PREFERRED` and `REQUIRED` then check the certificate too |
| `ssl-cert=<file>`, `ssl-key=<file>` | A client certificate and its unencrypted PEM key |

With `PREFERRED` or `REQUIRED` and no CA, a connection over TLS is encrypted, but the server is not
verified: somebody between you and the server can pose as it and read your password. Use `VERIFY_IDENTITY`
to be sure.

## Settings

<kbd>⌘</kbd> <kbd>,</kbd> opens the settings window. A change shows at once in every open window and
is kept in `~/Library/Application Support/Quary/settings.json`:

| Pane | Setting | Key in `settings.json` | Values | Default |
| --- | --- | --- | --- | --- |
| Appearance | Appearance | `appearance` | `system`, `light`, `dark` | `system` |
| Appearance | Accent colour | `accent` | `system`, `blue`, `purple`, `pink`, `red`, `orange`, `yellow`, `green`, `graphite` | `system` |
| Appearance | Table row height | `grid_density` | `compact`, `regular` | `regular` |
| Appearance | Alternating row colours | `grid_stripes` | `true`, `false` | `true` |
| Editor | Font size | `editor_font_size` | 8 to 32 points, in halves | 13 |
| Editor | Tab width | `editor_tab_width` | 1 to 8 spaces | 4 |
| Editor | Close brackets and quotes | `editor_auto_close` | `true`, `false` | `false` |
| Editor | Keywords | `keyword_case` | `upper`, `lower`, `keep` (as typed) | `upper` |
| Data | Rows per page | `table_page_size` | 10 to 100,000 | 1,000 |
| Data | Rows per query result | `query_row_cap` | 100 to 10,000,000 | 100,000 |

Rows per page counts for tables opened after the change, and rows per query result from a query's
next run. An edit made to the file while Quary runs is kept and takes effect at the next start. If
the settings cannot be read or saved, every window says why.

A number counts when you leave its field, press Return or close the window. One outside its range
becomes the nearest one allowed, and what is not a number gives way to the one that was there. The
thousands of a whole number may be grouped, as in `10,000`, `10.000` or `10 000`; the font size takes a
comma as well as a point for its decimals.

## Shortcuts

| Key | Does |
| --- | --- |
| <kbd>⌘</kbd> <kbd>↩</kbd> · <kbd>⌘</kbd> <kbd>R</kbd> | Run the selection, or the statement under the caret |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>↩</kbd> | Run every statement in the editor |
| <kbd>⌘</kbd> <kbd>.</kbd> | Stop the query that is running; again, inside a transaction the server does not answer for, disconnect |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>E</kbd> | Put the caret where the last run failed |
| <kbd>⌃</kbd> <kbd>⌥</kbd> <kbd>F</kbd> | Format the selection, or the whole editor |
| <kbd>⌘</kbd> <kbd>[</kbd> · <kbd>⌘</kbd> <kbd>]</kbd> | In a table tab: show the previous or the next page |
| <kbd>⌘</kbd> <kbd>R</kbd> (table tab in front) | Load the table tab's page again, or its structure while that is shown |
| <kbd>⌃</kbd> <kbd>⌘</kbd> <kbd>]</kbd> · <kbd>⌃</kbd> <kbd>⌘</kbd> <kbd>[</kbd> | In a table tab: show its structure or its data |
| <kbd>↑</kbd> <kbd>↓</kbd> <kbd>←</kbd> <kbd>→</kbd> · <kbd>⇥</kbd> | In a grid: move by a cell, or to the next cell; with <kbd>⇧</kbd> the arrows extend the selection and <kbd>⇥</kbd> goes back |
| <kbd>⌘</kbd> <kbd>↑</kbd> <kbd>↓</kbd> <kbd>←</kbd> <kbd>→</kbd> · <kbd>Home</kbd> <kbd>End</kbd> | In a grid: move to the edge, or to the start or end of the row; <kbd>⌘</kbd> <kbd>Home</kbd> and <kbd>⌘</kbd> <kbd>End</kbd> go to the first and last cell |
| <kbd>Page Up</kbd> <kbd>Page Down</kbd> | In a grid: move by a screen of rows |
| <kbd>⇧</kbd> <kbd>Space</kbd> · <kbd>⌃</kbd> <kbd>Space</kbd> | In a grid: select the whole rows or columns of the selection |
| <kbd>⌘</kbd> <kbd>A</kbd> · <kbd>⌘</kbd> <kbd>C</kbd> · <kbd>⎋</kbd> | In a grid: select everything, copy the selection, go back to one cell |
| <kbd>⌘</kbd> <kbd>Z</kbd> · <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>Z</kbd> | In a table tab's grid: undo or redo a change that was not committed |
| <kbd>⌘</kbd> <kbd>S</kbd> | In a table tab: commit the edited rows |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>P</kbd> · <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>⌫</kbd> | In a table tab: preview the SQL of the edits, or discard them after asking |
| <kbd>↩</kbd> · <kbd>F2</kbd> · any character but a space | In a table tab's grid: edit the active cell, or replace its value |
| <kbd>⌘</kbd> <kbd>I</kbd> · <kbd>⌘</kbd> <kbd>D</kbd> | In a table tab: add a row, or duplicate the selected rows |
| <kbd>⌫</kbd> · <kbd>⌦</kbd> | In a table tab's grid: delete the rows of the selected cells, or keep them when all are marked for deletion |
| <kbd>↩</kbd> · <kbd>⇥</kbd> · <kbd>⇧</kbd> <kbd>⇥</kbd> · <kbd>⎋</kbd> | While editing a cell: keep the edit and move down, right or left, or drop it; <kbd>⌥</kbd> <kbd>↩</kbd> or <kbd>⇧</kbd> <kbd>↩</kbd> starts a new line |
| <kbd>⌃</kbd> <kbd>⌘</kbd> <kbd>S</kbd> · <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>B</kbd> | Show or hide the sidebar |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>F</kbd> | Filter the sidebar's objects |
| <kbd>⌥</kbd> <kbd>⌘</kbd> <kbd>I</kbd> | Show or hide the row detail panel |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>I</kbd> · <kbd>⎋</kbd> | Filter the row detail panel's fields, go back to the grid |
| <kbd>↑</kbd> <kbd>↓</kbd> · <kbd>←</kbd> <kbd>→</kbd> · <kbd>↩</kbd> | In the sidebar: move, close or open a schema or group, open a table or view in the preview tab |
| <kbd>⌘</kbd>-double-click (sidebar) | Open a table or view in a tab that stays |
| <kbd>⌘</kbd> <kbd>R</kbd> (sidebar, its filter or a row's menu focused) | Read the schema under the cursor again |
| <kbd>⌘</kbd> <kbd>Y</kbd> | Show or hide the query history |
| <kbd>↑</kbd> <kbd>↓</kbd> · <kbd>↩</kbd> · <kbd>⌘</kbd> <kbd>↩</kbd> | In the history: move, insert the statement at the caret, open it in a new tab |
| <kbd>⌘</kbd> <kbd>⌫</kbd> · <kbd>⎋</kbd> | In the history: delete the statement the arrows, a click or a search chose, or the one next to the last deleted (search empty), clear the search or close the panel |
| <kbd>⌘</kbd> <kbd>T</kbd> | Open a new query tab |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>O</kbd> | Run a SQL file, or show the one that is running |
| <kbd>⌘</kbd> <kbd>W</kbd> | Close the tab, and the window with its last tab; a window without tabs closes |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>T</kbd> | Reopen the tab closed last |
| <kbd>⌃</kbd> <kbd>⇥</kbd> · <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>]</kbd> | Show the next tab |
| <kbd>⌃</kbd> <kbd>⇧</kbd> <kbd>⇥</kbd> · <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>[</kbd> | Show the previous tab |
| <kbd>⌘</kbd> <kbd>1</kbd> … <kbd>⌘</kbd> <kbd>8</kbd> | Show that tab |
| <kbd>⌘</kbd> <kbd>9</kbd> | Show the last tab |
| <kbd>⌘</kbd> <kbd>N</kbd> | Show the welcome window |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>N</kbd> | Start a connection from a URL |
| <kbd>⌘</kbd> <kbd>`</kbd> | Move to the next window |
| <kbd>⌘</kbd> <kbd>,</kbd> | Show the settings window |
| <kbd>⌘</kbd> <kbd>F</kbd> | Search the saved connections (welcome window) |
| <kbd>↑</kbd> <kbd>↓</kbd> · <kbd>↩</kbd> | Select a saved connection, connect to it (welcome window) |
| <kbd>⌘</kbd> <kbd>D</kbd> | Duplicate the selected connection (welcome window) |
| <kbd>⌘</kbd> <kbd>⌫</kbd> | Delete the selected connection, after asking (welcome window, search empty) |

Every action is also in the menu bar, with the keys it has now and disabled while it cannot run:

- **Quary**, after About: Settings….
- **File**: Welcome Window, New Connection, New Connection from URL, Open Demo Database, New Tab,
  Open in New Tab, Reopen Closed Tab, Run SQL File (Show SQL File while one is hidden), Cancel SQL
  File, Keep Tab Open, Close Tab, Import Connections and Export Connections.
- **Edit**, after the system's own items, of which Undo and Redo name the change while the grid of a
  table has the focus: Edit Cell, Set NULL, Set Empty, Set Default, Revert Cell, Revert Row, Add
  Row, Duplicate Row, Delete or Restore Row, Copy Name, Copy Qualified Name, Copy SELECT Statement,
  Copy Cells, the Copy as formats, Include Headers in Copy As (checked while it is on), Copy Row as
  JSON, Copy Column Name, Select Row, Select Column and Copy Field Value (from the row detail panel).
- **View**: Show or Hide Sidebar, Find in Sidebar, Show or Hide Query History, Show or Hide Row
  Detail, Find in Row Detail, Refresh and Refresh All.
- **Query**: Run, Run Selection, Run All, Stop, Continue on Error (checked while it is on), Jump to
  Error, Pin or Unpin Result, Format, Uppercase Keywords, Minify to One Line, Insert from History,
  Open from History in New Tab, Delete from History, Record History (checked while it is on) and
  Clear History.
- **Table**: Previous Page, Next Page, Refresh Rows, Refresh Structure, Commit Changes, Preview Changes,
  Discard Changes, Stop Commit, Compare Rows, Show Refused Row, Keep My Edit, Use Theirs, Count Rows,
  Stop Counting, Show Structure, Show Data, Copy Page SQL, Copy CREATE Statement and Open SQL in Query Tab.
- **Connection**: Connection Info, Retry Connection, Cancel Connecting, Edit This Window's Connection,
  Find, Connect, Edit, Duplicate, Copy URL and Delete, and the form's Save, Save and Connect, Test, Stop
  Testing and Discard while it is open, and Save This Connection.
- **Window**, between the system's own items and the list of open windows, except that the system's
  Bring All to Front comes after them: Cycle Through Windows, Show Next Tab, Show Previous Tab and
  Show Tab 1 to Show Last Tab.
- **Help**: Quary Help opens this page, Report an Issue opens a new issue on GitHub, and Copy
  Diagnostics and Reveal Logs help to describe a problem.

Each acts on the window in front; the sidebar's act on the row its cursor is on. In the form
<kbd>↩</kbd> saves and <kbd>⎋</kbd> closes it.

## Development

Quary uses Rust 1.99.1. `rust-toolchain.toml` sets it, and you can get it
either way:

- **Nix**: `flake.nix` provides a dev shell with that toolchain, rust-analyzer and cargo-audit.
  With [nix-direnv](https://github.com/nix-community/nix-direnv), run `direnv allow` once and the
  shell loads every time you `cd` into the project. Without it, run `nix develop`. The shell
  still compiles and links with Xcode's clang, so what you build runs on Macs without Nix.
- **rustup**: installs the toolchain with clippy and rustfmt the first time cargo runs here.

```sh
cargo test --workspace            # unit tests, no database needed
cargo clippy --workspace --all-targets
cargo fmt --all                   # follows rustfmt.toml
```

The driver tests that need a server are ignored by default. `docker-compose.yml` starts the
fixture servers, each loaded with its schema from `fixtures/`; then ask for the ignored tests, or
run `scripts/check integration`, which does both against each Postgres major:

```sh
scripts/tls-fixture                         # a throwaway CA and certificates in target/tls-fixture
docker compose --profile tls up -d --wait
cargo test --workspace -- --ignored
docker compose --profile tls down
```

`scripts/check integration` starts servers of its own on free ports and stops them when it ends, so
several checkouts can run it at once. An ignored test skips itself with a message when its fixture
server is absent. To use another server, name it in `QUARY_TEST_POSTGRES_URL`; a named server that
refuses fails the test. The tests against CockroachDB, TimescaleDB and PgBouncer need
`--profile family` as well.

The code is a Cargo workspace. The root `Cargo.toml` holds the dependency versions, the lints and
the build profiles that every crate shares.

| Crate | What it holds |
| --- | --- |
| `crates/quary-core` | The domain, with no interface and no database driver |
| `crates/quary-pg` | The Postgres driver |
| `crates/quary-mysql` | The MySQL and MariaDB driver, with a client of its own for their protocol |
| `crates/quary-sqlite` | The SQLite driver, with SQLite itself built in |
| `crates/quary-duckdb` | The DuckDB driver, with DuckDB itself built in by the feature `engine` |
| `crates/quary-app` | The `quary` binary: the interface and its state |
| `crates/quary-testkit` | Test-only helpers that open sessions on the fixture servers, and the conformance suite every driver has to pass ([docs/drivers.md](docs/drivers.md)) |

| File | What it holds |
| --- | --- |
| `crates/quary-core/src/grid.rs` | The result set: columns, rows and sorting |
| `crates/quary-core/src/display.rs` | How a cell writes a value of each type on one line |
| `crates/quary-core/src/marks.rs` | The marks for characters that would not show |
| `crates/quary-core/src/detail/` | A row with its values in full, as the row detail panel lists it: long text in pieces, JSON laid out, bytes in hexadecimal, and the search |
| `crates/quary-core/src/widths.rs` | How wide a column starts out |
| `crates/quary-core/src/selection.rs` | What is selected in a grid, and how keys and clicks move it |
| `crates/quary-core/src/row_format.rs` | Rows written as tab-separated text, CSV, JSON, Markdown, `INSERT` statements and `IN` lists |
| `crates/quary-core/src/query/` | The `TableQuery` behind a table tab, and in `page.rs` the order that keeps its pages stable and what it knows of the row count, and in `identity.rs` how a row is addressed |
| `crates/quary-core/src/schema/create.rs` | The `CREATE` statements of a table or view, from the server's text for each part |
| `crates/quary-pg/src/introspect/source.rs` | That text, read from Postgres as `pg_dump` reads it, and what the statements leave out |
| `crates/quary-core/src/changes/` | The `ChangeSet`: edits staged on a table with their undo history, the SQL they become, and committing it in one transaction |
| `crates/quary-core/src/alter/` | Changes to a table's structure: staging, order, warnings, the SQL they become, and committing them |
| `crates/quary-core/src/sql.rs` | SQL text helpers: quoting identifiers, telling queries from other statements |
| `crates/quary-core/src/format/` | Formatting SQL: which words are keywords, where lines break, and the check that a new layout reads the same |
| `crates/quary-core/src/session.rs` | What keeps sessions open: their health, reconnect waits, the stop handle of a run |
| `crates/quary-pg/src/lib.rs` | Postgres access on worker threads: listing tables, streaming results |
| `crates/quary-pg/src/ddl.rs` | How Postgres changes a table, and which changes rewrite it |
| `crates/quary-mysql/src/wire/` | The protocol of MySQL and MariaDB: connecting, TLS, signing in, and results row by row. `PREFERRED` and `REQUIRED` without a CA are encrypted, but the server is not verified |
| `crates/quary-mysql/src/session.rs` | A MySQL or MariaDB session: running statements, the row cap, notices and where the transaction stands |
| `crates/quary-mysql/src/cancel.rs` | Stopping its statement or ending its connection from another thread |
| `crates/quary-mysql/src/introspect/` | What a server holds, from `information_schema`, and its `CREATE` statements |
| `crates/quary-pg/src/tls.rs` | TLS through rustls: the certificate checks each `sslmode` asks for, and handshake errors |
| `crates/quary-sqlite/src/target.rs` | Which file or database in memory a SQLite URL names, and opening it |
| `crates/quary-sqlite/src/session.rs` | A SQLite session: running statements, waiting for locks, cancelling |
| `crates/quary-sqlite/src/value.rs` | How a stored value prints, and which values a printed text can stand for |
| `crates/quary-sqlite/src/alter.rs` | How SQLite changes a table with a statement of its own |
| `crates/quary-sqlite/src/rebuild/` | The changes SQLite only makes by making the table again: reading its `CREATE TABLE`, changing the text, copying the rows |
| `crates/quary-sqlite/src/ddl.rs` | What only the text of a `CREATE` statement says: checks, constraint names, trigger timing |
| `crates/quary-duckdb/src/target.rs` | Which file or database in memory a DuckDB URL names, and what its SQL may reach |
| `crates/quary-duckdb/src/engine.rs` | The databases this process has open, which their sessions share |
| `crates/quary-duckdb/src/session.rs` | A DuckDB session: running statements, cancelling, the state of the transaction |
| `crates/quary-duckdb/src/value.rs` | How a value prints, and the text a union is written back from |
| `crates/quary-app/src/duckdb.rs` | The DuckDB driver of a build that has it, and what a build without it says |
| `crates/quary-app/src/files.rs` | Database files opened from the Finder or dropped on a window |
| `crates/quary-app/src/main.rs` | Startup, the command line and the headless scenes |
| `crates/quary-app/src/state.rs` | The root of the state tree: the open workspaces, the windows, and how a handler finds one again |
| `crates/quary-app/src/view.rs` | A window: the workspace it shows, or the welcome screen |
| `crates/quary-app/src/windows/` | The welcome window and one window per workspace: opening, closing, focus and the workspace commands act on |
| `crates/quary-app/src/incoming/` | Links, files and second launches: the questions they get, the window that asks and its scenes |
| `crates/quary-core/src/connection/link.rs` | What a link asks for, what a question shows of it, and the saved connection it matches |
| `crates/quary-app/src/welcome/` | The welcome window: the saved connections, their commands, the Keychain reads and deletes, and its scenes |
| `crates/quary-app/src/connection_form/` | The sheet that creates, edits and tests a connection, its commands and its scenes |
| `crates/quary-core/src/connection/draft.rs` | A connection as the form edits it: the checks, and the URL both ways |
| `crates/quary-core/src/connection/form.rs` | What the form asks for each kind of database: its fields, defaults and examples |
| `crates/quary-core/src/capabilities.rs` | What a database supports, which decides what the interface offers |
| `crates/quary-app/src/commands/` | The command registry, the keymap from shortcuts to commands, and the menu bar built from both |
| `crates/quary-app/src/workspace/connection/` | How a window's connection stands: its state machine, page, banner and commands |
| `crates/quary-app/src/workspace/` | One open connection: connecting, its tables, its tabs and their commands, the tab strip, and the toolbar around the active tab |
| `crates/quary-app/src/sidebar/` | The object tree: its outline of the catalog, filter, context menu and commands |
| `crates/quary-core/src/script.rs` | Running a script one statement at a time, and mapping a server's error position into it |
| `crates/quary-app/src/grid/` | Selecting in a grid and copying from it: keys, pointer, context menu, commands and scenes |
| `crates/quary-app/src/row_detail/` | The panel that shows the selected row: what it follows, its search, copying a value, commands and scenes |
| `crates/quary-core/src/sql_file.rs` | Running a SQL file from a stream: its modes, transactions, errors and what was saved |
| `crates/quary-app/src/sql_file/` | Run SQL File: the run's state machine, its worker, the sheet and the line above the tabs, its commands and scenes |
| `crates/quary-app/src/table_tab/` | The tab that pages through a table: its loading state machine, paging, counting, bottom bar, commands and scenes; `edit/` edits its cells |
| `crates/quary-app/src/table_tab/structure/` | A table tab's structure side: its loading state machine, sections, definition, commands and scenes |
| `crates/quary-app/src/query_tab/` | The tab with the editor, result tabs, messages and status line: what each run command sends, the run's state machine, error marks, pinning, cancelling, sorting and its scenes |
| `crates/quary-app/src/history/` | The query history panel, its commands and scenes, and the thread that keeps the history files |
| `crates/quary-core/src/history/` | What a history keeps: its entries, caps, search and file |
| `crates/quary-app/src/ui/` | What every view draws with: the design tokens, icons, shared view helpers, the component gallery and the fonts scenes render with |
| `crates/quary-app/snapshots/` | The reference PNG of every headless scene, in light and dark |
| `crates/quary-app/tests/snapshots.rs` | Renders every scene and compares it with its reference, and replays the input scripts in `tests/scripts/` |
| `crates/quary-core/src/diagnostics/` | Taking credentials out of text, the rotating log file, and crash reports |
| `crates/quary-app/src/diagnostics/` | What is logged, the panic hook, the Help commands and the question after a crash |
| `crates/quary-app/src/source.rs` | Where a workspace's data comes from: a driver and its target |
| `crates/quary-app/src/session/` | A workspace's open sessions: a worker and a state machine each, cancel and reconnect |
| `crates/quary-app/src/demo.rs` | The generated data behind `--demo` |

## License

MIT. See [LICENSE](LICENSE).
