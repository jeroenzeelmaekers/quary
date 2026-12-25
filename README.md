<h1 align="center">Quary</h1>

<p align="center">A native Postgres client for macOS, written in Rust.</p>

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
  still move. A view with a column nothing sorts or with text whose collation takes different values
  for equal, or a table with a foreign partition, has no such order, and a line under the rows says
  *Row order isn't stable — pages may repeat or skip rows*. The bottom bar shows the rows on screen
  against the planner's estimate (`rows 1–1,000 of ~1.2M`), Count for the exact number (asked for at
  once when the estimate is under 50,000 rows), counted on a second session so paging never waits
  for it, with Stop while it runs, the column count and how long the page took, the page size (100
  to 10,000 rows), Refresh, and the previous and next page. The page shown stays, faded, until the
  next one has arrived; an error shows in its place with Retry, which reads the table's columns
  again when one was missing. Stop gives up a page that takes too long, which then shows as an error
  does. Copy Page SQL and Open SQL in Query Tab in the Table menu hand on the page's `SELECT`.
  Paging, sorting, filtering or resizing a preview tab keeps it, as do double-clicking it and Keep
  Tab Open.
- **Sorting a table**: click a column header in a table tab to sort the whole table on the server by it,
  ascending, then descending, then not at all; <kbd>⇧</kbd>-click adds the column to the ones sorted by
  already, and the headers show each direction and place. A new sort starts at the top of the first
  page. Rows that tie follow the order above, so sorting keeps every row on exactly one page where
  that order does; for a view it may not, and the bottom bar then says so. `NULL` goes where the
  server puts it (last in Postgres, first when descending). Sort Ascending and Sort Descending,
  which sort by one column alone, and Clear Sort are in the header's context menu and, for the
  active cell's column, in the Table menu. When a sort fails or is stopped, Clear Sort goes back to
  the order before. A column whose type has no order, such as `point`, does not sort. Without an
  index a sort of a large table takes time; Stop ends it.
- **Filtering a table**: <kbd>⌘</kbd> <kbd>F</kbd> in a table tab opens the filter bar over the
  rows. Each filter has a checkbox, a column or *Any column*, an operator that fits the column's
  type, and a value; AND or OR joins them. <kbd>↩</kbd> applies the ticked filters, <kbd>⌘</kbd>
  <kbd>↩</kbd> ticks and applies them all, and <kbd>⎋</kbd> closes the bar and keeps them: the
  bottom bar then says how many are active, with Clear beside it. The server does the filtering,
  over the whole table. *Any column* searches the text of every column without an index, which is
  slow on a large table; Stop ends it, and the filtered rows are counted unasked only when the whole
  table is small. SQL in the bar takes a condition of your own for the `WHERE`, run read-only and
  sent as written, without comments or semicolons; it replaces the filters while it is applied, and
  a setting it changes ends with the page. An error from the server shows under the bar, over the
  rows of before, and a notice it sends with a filtered page shows there too: the demo database says
  that way that it does not look at the filter, or at a sort. A cell's context menu has Filter by
  This Value, Exclude This Value and Filter NULL. They narrow the rows shown: they join the filters
  applied with AND, filters that were not applied are no longer ticked, and conditions joined by OR
  or written in SQL become SQL with the new condition after them. A table keeps its filter until its
  window closes. Edits that are not committed stay with their rows when a filter leaves those out,
  and a cell's filter goes by the value the cell shows, edited or not. `<>`, `not in` and `not like`
  leave out rows that are `NULL`, as in SQL. `=` on a `real` or `double precision` column finds the
  value the grid shows, so `0.1` finds `0.1`. A type without a usable equality, such as `point`,
  `xml`, `money` or a composite that holds `json`, is compared by its text, and a domain like the
  type it is over. Pages are read without letting them change data, so a view that writes when it is
  read says so and opens from a query tab. A cell's filter is not written over SQL in the bar that
  was typed and not applied: the bar asks to apply or clear it first.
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
- **Definitions**: a view, materialized view, function, procedure or trigger opens as the statement
  that defines it, in a query tab marked as a definition. Double-click a function or procedure in
  the sidebar, choose Edit Definition in a row's menu or on a view's structure side, or choose Edit
  Selected Trigger there. Nothing changes until it runs: Save to Server (⌘S) runs the whole text,
  and the sidebar reads the schema again; an open table tab does so on Refresh. ⌘S writes no file.
  New View and New Function, in the File menu and in a schema's row menu, start from a template that
  fails if the name is taken. Once the object is created, and a transaction you opened for it is
  committed, its tab is a definition like any other. The editor keeps your text; Replace Text with
  Server's Version, in the Query menu, puts the server's in its place, which undo takes back. The
  sidebar shows what a function takes and returns.
  - A line over the editor says what a replace keeps and what it cannot change: a view's existing
    columns, a function's return type or argument names, and materialized views and constraint
    triggers at all. When the server refuses, it says what dropping the object and creating it again
    would lose, such as its owner and its rights. Quary never drops anything by itself.
  - Before a run that changes the schema, the definition is read again on the tab's own connection.
    The save is held back, with the reason, when the definition changed on the server or is gone,
    when a `CREATE` of a view, routine or trigger may make another object than the one opened, when a
    statement starts with `DROP`, or when a `CREATE OR REPLACE` in a new tab finds the name taken.
    Save Anyway goes on, and Open Server's Version shows the other text in a tab of its own.
  - The first save on a new connection is held back too, after the old one was lost, stopped or
    disconnected, or its tab was closed and opened again: the `search_path`, the role and other
    settings are the defaults again. Save again to go on.
  - The check does not look into other statements, such as `ALTER`, `DO` or `CREATE TABLE`. Someone
    else can still change the object between the check and the run. In a `REPEATABLE READ` or
    `SERIALIZABLE` transaction that you opened, the tab cannot see what others changed since it
    began, and asks first.
  - A replace makes a trigger fire like a new one. For a trigger that is disabled, or fires only on
    replicas or always, on its table or on a partition, the text sets that back. Those statements run
    in one transaction, or in a savepoint of the one you have open: all of them hold, or none.
    Replacing a trigger needs Postgres 14 or later.
  - The text names every schema outside `pg_catalog`. A name you type without a schema follows the
    tab's own `search_path`, and so do the names inside a function's quoted body when it is called.
  - Aggregates, event triggers and rules cannot be edited this way.
- **Editor**: SQL with syntax highlighting and line numbers. ⌘↩ runs the selection, or the
  statement under the caret when nothing is selected; the statement splitter finds it, so
  semicolons in strings, comments and dollar quotes don't end it. ⇧⌘↩ runs the whole script, and
  Run Selection in the Query menu runs only the selection. A script runs one statement at a time,
  and the statement that is running is marked in the editor.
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
- **Suggestions**: typing a name in the editor lists what fits it: tables, views and schemas after
  `FROM`, `JOIN`, `INTO` and `UPDATE`, the columns of a table or its alias after `alias.`, columns,
  functions and keywords in an expression, and after `JOIN x` the `ON` condition of a foreign key.
  Letters that are not together match when they appear in order and the first one starts the name.
  <kbd>↑</kbd> and <kbd>↓</kbd> choose, <kbd>↩</kbd> or <kbd>⇥</kbd> inserts the name, quoted when
  it has to be, and <kbd>esc</kbd> closes the list. Where the word may as well be a new name, such
  as an alias, or once columns that loaded later took the first place in a list you asked for,
  <kbd>↩</kbd> stays a new line until you press an arrow. A name you finished yourself closes the
  list when the server takes it as you wrote it. ⌃Space or ⌥Esc lists suggestions before
  anything is typed, or says that there are none; when macOS uses ⌃Space to switch input sources, or
  ⌥Esc to speak the selection, Show Suggestions in the Query menu still works. A name gets its
  schema unless the search path a new connection starts with finds it, and always once the tab's
  text or something it ran mentions `search_path`. What changes the path in another way, such as
  `SET SCHEMA`, `SET ROLE` or a function, is not noticed, nor is a temporary table, which hides the
  table a name without a schema stands for; and the columns listed for a name you wrote without a
  schema are those of the path a new connection starts with. Without a schema before it, a name is
  looked for only in the schemas that were read: those of the search path, and those opened or
  filtered in the sidebar. Columns are read the first time a statement names their table, on a
  connection of their own, which closes after 30 seconds without use and when the server has no room
  for another session. One that failed, or whose table another session had locked for 3 seconds, is
  read again only when you ask for suggestions or refresh.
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
  tab has edits that were not committed, the form saves another password, and another user when the
  connection names a database, but not another host, port, SSH route or database: the edits were made
  there. A tab whose transaction went with its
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
- **Selecting and copying**: click a cell or a row number, drag or <kbd>⇧</kbd>-click for a range,
  and click the corner over the row numbers for everything. A right-click on a column header selects
  the column; for several, drag over a cell in each and press <kbd>⌃</kbd> <kbd>Space</kbd>, or choose
  Select Column in the Edit menu.
  <kbd>⌘</kbd> <kbd>C</kbd> copies tab-separated text, and a single cell as it is; Quary itself pastes
  the cells back exactly, with `NULL` and empty text told apart. The context menu
  and the Edit menu copy as CSV, JSON, a Markdown table, a SQL `INSERT` or a SQL `IN (…)` list,
  with or without headers, and copy a row as JSON or a column's name. A large copy is written in
  the background.
- **Editing cells**: in a table tab, press <kbd>↩</kbd> or <kbd>F2</kbd>, double-click a cell, or type
  to replace its value (a space or an input method starts no edit by itself). <kbd>↩</kbd> keeps the
  edit and moves down, <kbd>⇥</kbd> moves right and <kbd>⎋</kbd> drops it; <kbd>⇧</kbd> <kbd>↩</kbd>
  starts a new line. The context menu and the Edit menu set the selected cells to `NULL`, empty text or
  the column's default, and revert them. Text left as it was is no edit, and a number, a date or
  another value that cannot be empty is not kept empty: use Set NULL. Until its text can be kept, an editor
  stays open and its cell selected, whatever else is clicked or pressed in the grid. A boolean and an enum list their
  values: type to narrow them down or use <kbd>↑</kbd> <kbd>↓</kbd>, and <kbd>↩</kbd> takes the marked
  one. <kbd>Space</kbd> sets the selected booleans to true, false and, where the column takes it,
  `NULL`. A foreign key of one column lists rows of the table it points at, each by its key and its
  first text: type a key or a part of the text. For a text that is no key, <kbd>↩</kbd> takes the row
  whose key or text is what you typed, or else the first one that starts with it; go to any other row
  with <kbd>↑</kbd> <kbd>↓</kbd> or click it. <kbd>⌥</kbd> <kbd>↩</kbd> or the button in the editor
  opens JSON and text in a larger editor, which colours JSON and says where it is wrong; <kbd>⌘</kbd>
  <kbd>↩</kbd> or Done keeps the edit and <kbd>⎋</kbd> or Cancel drops it. It stays open with your text
  when its page fails or its row is gone. A text over 32 KB always opens there. Set Now (<kbd>⌘</kbd>
  <kbd>;</kbd>) writes the date or time of your Mac's clock, and Generate UUID a random one in each
  cell. A text the server would surely refuse, such as a number with letters, a day that does not exist
  or JSON with a comma missing, is not kept, and the bottom bar says why; anything in doubt is left to
  the server. A value added to an enum is listed after a refresh. Edited cells are tinted with a bar at
  their left, have the value before in their tooltip, and stay with their row when you page or refresh.
  A refresh leaves an open editor as it is. Revert Row takes back everything on the selected rows. A table
  without a key that tells its rows apart, a view, a column the server computes or numbers, a text or
  JSON over 256 KB and any other value over 32 KB cannot be edited; the bottom bar says why when you
  try.
- **Pasting cells**: <kbd>⌘</kbd> <kbd>V</kbd>, or Paste in the grid's menu, puts tab-separated text or
  CSV over the cells of a table tab from the first selected one on, as edits you still commit; one
  value fills the whole selection, and one Undo takes the whole paste back. A field in quotes can
  hold tabs and line breaks; quotes around a value without them are part of it, unless every value of
  a column is in quotes. A header row is pasted as a row like any other, and text on one line without
  a tab is a single value, commas included. Several lines with commas can be CSV or one column of
  values such as `1,5`: Quary asks which, and says what is wrong when they are no good CSV. It does
  not ask for cells copied with their table, as a spreadsheet does, nor for two columns of good CSV
  where only one can be pasted in. `\N` is pasted as those two characters, and semicolons separate
  nothing. Values are kept as they are written. A value another program left empty becomes empty text
  where the column takes that and `NULL` elsewhere, and the bottom bar says which. A `DEFAULT` copied
  in Quary is pasted as `NULL`. When a value has no place, such as an empty one in a column that needs
  a value or one on a row marked for deletion, or would be refused when typed, such as a word in a
  column of numbers, nothing is pasted and a sheet lists the first ones. Text with more columns than
  are left, or over a column that cannot be edited, is refused too. Rows past the end of the page become new
  rows; Quary asks first when the table goes on after the page or when they are more than 5. One paste
  holds up to 100,000 cells and 8 MB, also when one value fills a selection. In an open editor
  <kbd>⌘</kbd> <kbd>V</kbd> pastes text. In an empty table, add a row first.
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

Not built yet: creating groups, and testing or opening other databases than Postgres.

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
| `<url>` or `--url <url>` | `quary postgres://user:password@host:5432/db` |
| `DATABASE_URL` | `DATABASE_URL=postgres://… cargo run` |

The URL can also be a libpq connection string, such as `"host=localhost dbname=shop"`. That opens without
the offer to save it, and so does a URL with an option like `hostaddr`.

A URL on the command line that can't be opened, such as one with an option Quary doesn't know, or an
unknown flag ends the program with an error and exit status 2. A `DATABASE_URL` that can't be opened
leaves a notice in the welcome window. Neither message repeats the URL, which may hold a password.

With none of them, it opens the welcome window. That lists the saved connections in
`~/Library/Application Support/Quary/connections.json` and opens the demo database, as the
File menu does. A saved connection connects with the password stored for it in the Keychain, if any. New Connection adds
one there. The query history of each saved connection is in the `history` folder beside it, one
`<connection id>.jsonl` each.

The URL is a standard
[libpq connection URI](https://www.postgresql.org/docs/current/libpq-connect.html#LIBPQ-CONNSTRING-URIS).

### TLS

Connections use TLS through rustls, set with libpq's options in the URL:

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
| <kbd>⌘</kbd> <kbd>S</kbd> (definition in front) | Save the definition to the server: run its whole text |
| <kbd>⌘</kbd> <kbd>.</kbd> | Stop the query that is running; again, inside a transaction the server does not answer for, disconnect |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>E</kbd> | Put the caret where the last run failed |
| <kbd>⌃</kbd> <kbd>⌥</kbd> <kbd>F</kbd> | Format the selection, or the whole editor |
| <kbd>⌃</kbd> <kbd>Space</kbd> · <kbd>⌥</kbd> <kbd>esc</kbd> | In the editor: show suggestions at the caret |
| <kbd>↑</kbd> <kbd>↓</kbd> · <kbd>↩</kbd> <kbd>⇥</kbd> · <kbd>esc</kbd> (suggestions open) | Choose a suggestion, insert it (<kbd>↩</kbd> after an alias only once chosen), close the list |
| <kbd>⌘</kbd> <kbd>[</kbd> · <kbd>⌘</kbd> <kbd>]</kbd> | In a table tab: show the previous or the next page |
| <kbd>⌘</kbd> <kbd>R</kbd> (table tab in front) | Load the table tab's page again, or its structure while that is shown |
| <kbd>⌘</kbd> <kbd>.</kbd> (table tab in front) | Stop loading the page |
| <kbd>⌘</kbd> <kbd>F</kbd> (table tab in front) | Open the filter bar, or go to its first filter |
| <kbd>↩</kbd> · <kbd>⌘</kbd> <kbd>↩</kbd> · <kbd>⎋</kbd> | In the filter bar: apply the ticked filters, tick and apply them all, close the bar and keep the filters; with SQL, <kbd>⇧</kbd> <kbd>↩</kbd> starts a new line |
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
| <kbd>⌘</kbd> <kbd>V</kbd> | In a table tab's grid: paste cells from the first selected one on, or one value in all of them |
| <kbd>⌘</kbd> <kbd>I</kbd> · <kbd>⌘</kbd> <kbd>D</kbd> | In a table tab: add a row, or duplicate the selected rows |
| <kbd>⌫</kbd> · <kbd>⌦</kbd> | In a table tab's grid: delete the rows of the selected cells, or keep them when all are marked for deletion |
| <kbd>↩</kbd> · <kbd>⇥</kbd> · <kbd>⇧</kbd> <kbd>⇥</kbd> · <kbd>⎋</kbd> | While editing a cell: keep the edit and move down, right or left, or drop it; <kbd>⇧</kbd> <kbd>↩</kbd> starts a new line |
| <kbd>⌥</kbd> <kbd>↩</kbd> | In a table tab: edit the active JSON or text cell in the larger editor; there <kbd>⌘</kbd> <kbd>↩</kbd> keeps the edit |
| <kbd>↑</kbd> <kbd>↓</kbd> | While editing a boolean, an enum or a foreign key: go through the list |
| <kbd>Space</kbd> | In a table tab's grid: set the selected booleans to true, false or `NULL` |
| <kbd>⌘</kbd> <kbd>;</kbd> | In a table tab's grid: set the selected dates and times to now |
| <kbd>⌃</kbd> <kbd>⌘</kbd> <kbd>S</kbd> · <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>B</kbd> | Show or hide the sidebar |
| <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>F</kbd> | Filter the sidebar's objects |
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
  File, New View, New Function, Save Definition to Server, Keep Tab Open, Close Tab, Import
  Connections and Export Connections.
- **Edit**, after the system's own items, of which Undo and Redo name the change while the grid of a
  table has the focus: Edit Cell, Edit in Larger Editor, Paste Cells, Set NULL, Set Empty, Set
  Default, Set Now, Generate UUID, Revert Cell, Revert Row, Add Row, Duplicate Row, Delete or Restore
  Row, Copy Name, Copy Qualified Name, Copy SELECT Statement, Copy Cells, the Copy as formats, Include
  Headers in Copy As (checked while it is on), Copy Row as JSON, Copy Column Name, Select Row and
  Select Column.
- **View**: Show or Hide Sidebar, Find in Sidebar, Show or Hide Query History, Refresh and Refresh
  All.
- **Query**: Run, Run Selection, Run All, Stop, Continue on Error (checked while it is on), Jump to
  Error, Pin or Unpin Result, Format, Uppercase Keywords, Minify to One Line, Show Suggestions,
  Insert from History, Open from History in New Tab, Delete from History, Record History (checked
  while it is on) and Clear History, and for a definition Save Anyway, Open Server's Version, Replace
  Text with Server's Version and Read Definition Again.
- **Table**: Previous Page, Next Page, Refresh Rows, Stop Loading, Refresh Structure, Filter Rows,
  Filter with SQL (checked while it is on), Apply Filters, Apply All Filters, Clear Filters, Hide
  Filter Bar, Filter by This Value, Exclude This Value, Filter NULL, Sort Ascending, Sort Descending,
  Clear Sort, Commit Changes, Preview Changes, Discard Changes, Stop Commit, Compare Rows, Show
  Refused Row, Keep My Edit, Use Theirs, Count Rows, Stop Counting, Show Structure, Show Data, Edit
  Definition of Sidebar Selection, Edit Definition, Edit Selected Trigger, Copy Page SQL, Copy
  CREATE Statement and Open SQL in Query Tab.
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
server is absent. To use another
server, name it in `QUARY_TEST_POSTGRES_URL`; a named server that refuses fails the test.

The code is a Cargo workspace. The root `Cargo.toml` holds the dependency versions, the lints and
the build profiles that every crate shares.

| Crate | What it holds |
| --- | --- |
| `crates/quary-core` | The domain, with no interface and no database driver |
| `crates/quary-pg` | The Postgres driver |
| `crates/quary-app` | The `quary` binary: the interface and its state |
| `crates/quary-testkit` | Test-only helpers that open sessions on the fixture servers, and the conformance suite every driver has to pass ([docs/drivers.md](docs/drivers.md)) |

| File | What it holds |
| --- | --- |
| `crates/quary-core/src/grid.rs` | The result set: columns, rows and sorting |
| `crates/quary-core/src/display.rs` | How a cell writes a value of each type on one line |
| `crates/quary-core/src/marks.rs` | The marks for characters that would not show |
| `crates/quary-core/src/widths.rs` | How wide a column starts out |
| `crates/quary-core/src/selection.rs` | What is selected in a grid, and how keys and clicks move it |
| `crates/quary-core/src/row_format.rs` | Rows written as tab-separated text, CSV, JSON, Markdown, `INSERT` statements and `IN` lists |
| `crates/quary-core/src/query/` | The `TableQuery` behind a table tab, and in `page.rs` the order that keeps its pages stable and what it knows of the row count, in `identity.rs` how a row is addressed, and in `filter.rs`, `raw.rs` and `list.rs` its filters, the user's own `WHERE` and lists of values |
| `crates/quary-core/src/schema/create.rs` | The `CREATE` statements of a table or view, from the server's text for each part |
| `crates/quary-pg/src/introspect/source.rs` | That text, read from Postgres as `pg_dump` reads it, and what the statements leave out |
| `crates/quary-core/src/form.rs` | How the text of a value of each type is written: what the server surely refuses, now, and a random UUID |
| `crates/quary-core/src/json.rs` | Where a text stops being JSON, and why |
| `crates/quary-core/src/query/lookup.rs` | The rows a foreign key can point at, searched by key and first text |
| `crates/quary-core/src/changes/` | The `ChangeSet`: edits staged on a table with their undo history, the SQL they become, and committing it in one transaction |
| `crates/quary-core/src/schema/definition.rs` | What an edited definition defines, and whether its SQL creates something else or drops something |
| `crates/quary-pg/src/introspect/definition.rs` | The definition of a view, routine or trigger to edit, and what a replace of it keeps and cannot change |
| `crates/quary-core/src/sql.rs` | SQL text helpers: quoting identifiers, telling queries from other statements |
| `crates/quary-core/src/format/` | Formatting SQL: which words are keywords, where lines break, and the check that a new layout reads the same |
| `crates/quary-core/src/session.rs` | What keeps sessions open: their health, reconnect waits, the stop handle of a run |
| `crates/quary-pg/src/lib.rs` | Postgres access on worker threads: listing tables, streaming results |
| `crates/quary-pg/src/tls.rs` | TLS through rustls: the certificate checks each `sslmode` asks for, and handshake errors |
| `crates/quary-app/src/main.rs` | Startup, the command line and the headless scenes |
| `crates/quary-app/src/state.rs` | The root of the state tree: the open workspaces, the windows, and how a handler finds one again |
| `crates/quary-app/src/view.rs` | A window: the workspace it shows, or the welcome screen |
| `crates/quary-app/src/windows/` | The welcome window and one window per workspace: opening, closing, focus and the workspace commands act on |
| `crates/quary-app/src/welcome/` | The welcome window: the saved connections, their commands, the Keychain reads and deletes, and its scenes |
| `crates/quary-app/src/connection_form/` | The sheet that creates, edits and tests a connection, its commands and its scenes |
| `crates/quary-core/src/connection/draft.rs` | A connection as the form edits it: the checks, and the URL both ways |
| `crates/quary-core/src/connection/form.rs` | What the form asks for each kind of database: its fields, defaults and examples |
| `crates/quary-core/src/capabilities.rs` | What a database supports, which decides what the interface offers |
| `crates/quary-app/src/commands/` | The command registry, the keymap from shortcuts to commands, and the menu bar built from both |
| `crates/quary-app/src/workspace/connection/` | How a window's connection stands: its state machine, page, banner and commands |
| `crates/quary-app/src/workspace/` | One open connection: connecting, its tables, its tabs and their commands, the tab strip, and the toolbar around the active tab |
| `crates/quary-app/src/sidebar/` | The object tree: its outline of the catalog, filter, context menu and commands |
| `crates/quary-core/src/complete/` | What can be typed at a caret: tables, columns in scope, join conditions, functions and keywords, ranked by how well they fit |
| `crates/quary-core/src/script.rs` | Running a script one statement at a time, and mapping a server's error position into it |
| `crates/quary-app/src/grid/` | Selecting in a grid and copying from it: keys, pointer, context menu, commands and scenes |
| `crates/quary-core/src/sql_file.rs` | Running a SQL file from a stream: its modes, transactions, errors and what was saved |
| `crates/quary-app/src/sql_file/` | Run SQL File: the run's state machine, its worker, the sheet and the line above the tabs, its commands and scenes |
| `crates/quary-app/src/table_tab/` | The tab that pages through a table: its loading state machine, paging, counting, bottom bar, commands and scenes; `filter/` is the filter bar, `sort.rs` sorts by its headers and `edit/` edits its cells |
| `crates/quary-app/src/table_tab/structure/` | A table tab's structure side: its loading state machine, sections, definition, commands and scenes |
| `crates/quary-app/src/query_tab/` | The tab with the editor, result tabs, messages and status line: what each run command sends, the run's state machine, error marks, pinning, cancelling, sorting, the suggestions under the caret and its scenes |
| `crates/quary-app/src/query_tab/definition/` | A query tab that edits a definition: its strip, commands, templates and scenes |
| `crates/quary-app/src/session/around.rs` | The transaction or savepoint around the statements of one definition |
| `crates/quary-app/src/session/guard.rs` | The check of a definition right before its SQL runs |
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
