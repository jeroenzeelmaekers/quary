# Adding a driver

A driver is a crate that implements the traits in `crates/quary-core/src/driver.rs` for one database.
It is done when the conformance suite in `crates/quary-testkit/src/conformance/` passes against a real
database.

## Steps

1. **Crate.** Add `crates/quary-<name>` to the workspace. It depends on `quary-core` and the database
   library, never on Rune, and has `quary-testkit` as a dev-dependency.
2. **Kind.** Add a `DriverKind` if there is none, with its URL schemes and the `FormDescriptor` that the
   connection form reads.
3. **Dialect.** Implement `Dialect`: quoting, literals, `LIMIT`, how a value is stored and found again,
   and the `Flavor` that the statement splitter reads scripts with. Unit-test it in the crate. When
   the database can address a row without a key, `row_locator` says how; else such a table is
   read-only. Set `stays` when that is a number the row keeps, which a later row can get again, and
   `TableStructure::has_no_locator` for a table it does not reach. `default_value` is `None` when an
   `UPDATE` and a list of values have no word for a column's default; an edit then writes the column's
   own default expression, and copy as `INSERT` leaves the column out. `replacing` is for a database whose columns hold values
   of several kinds, and `or_fail` with `TableStructure::resolves_conflicts` for one whose tables can
   delete another row to make room for a change.
   For changes to a structure:
   - `alter` writes each `Step`, or answers `Unsupported`, as the default does for all of them. It
     never writes something that does more or less than the step. `alter::common` has the usual
     spelling, which takes the lock to keep readers out: clear `Written::blocks_reads` where the
     database lets them go on. `MoveColumns` has to happen in the order it is in; write the moves as
     one statement where the database takes that. A step that repeats a whole column, as MySQL's
     `MODIFY`, drops what is not repeated, and `NewColumn` does not hold everything a column can have.
     Say so with `repeats_columns`, which gives all changes to the columns in one `RepeatColumns`. Then
     give the text of each column in `written_columns`, find it back in `NewColumn::kept`, and keep the
     rest or refuse;
   - `rebuild` is for what only a new table can do, such as another type for a column in SQLite. It gets
     the text of the table and of what uses it from `TableStructure::source`, which the driver fills;
     refuse what is not certain to survive. Anything still needed goes through `alter` after it. It can
     also give checks alone, for a statement that breaks something without an error. The words of
     `Proof::refused` take the place of an error with an SQLSTATE of class 42 only, so give one for a
     statement that is not understood. What fails before the change goes in `TableSource::failing` and
     gets a caution, not a check;
   - `hold_structure` gives the statement that keeps others from changing the table while its
     structure is read again, and `limit_lock_wait` the one that ends a wait for a lock. An error for
     a wait that took too long has the SQLSTATE `55P03`. Where every statement commits by itself neither
     can hold: `structure_settings` then has the settings a commit runs under, such as a limit for locks
     and a mode that refuses a value that does not fit. They are put back after it. `Setting::keeps` names
     the words of such a mode that stay as the session has them, so that typed SQL means the same;
   - `locks_linked_tables` says whether a foreign key locks the table at its other end too, and
     `longest_name` how many bytes or characters a name can have. `fills_new_columns` and
     `keeps_views_working` choose the warnings: whether a new `NOT NULL` column without a default gets an
     empty value in the rows that exist, and whether views follow a new name. `cautions` has the warnings
     where dropping, renaming or retyping a column does something else than in Postgres.
4. **Capabilities.** Claim only what works. The interface hides or disables the rest, and the suite skips
   it.
5. **Session.** Implement every method of `Session` that has a default which only fails, such as
   `schema_objects` and `table_structure`. Calls block. Four things are easy to miss:
   - a value is the text the server prints, and printing must lose nothing, since a row is found again by
     its values. Where the server prints less than it holds, as MySQL does for a `float`, `holds` compares
     the printed text;
   - a cancelled run finishes as `Finish::Cancelled`, not as an error, and a cancel while nothing runs
     does nothing. The statement has to stop on the server, not only in the driver;
   - the events of a statement come in the order `Begin`, `Rows`, `Transaction`, `Finished`, with
     notices anywhere before `Finished`, which is the last one. A statement that fails returns its error
     instead of sending `Finished`;
   - `transaction_state` tells the truth after every statement, a failed one too, and
     `Event::Transaction` says the same.
6. **Fixture.** Write the schema in `fixtures/<name>/` with the same tables as the others (see
   [Fixture servers](development.md#fixture-servers)). A server also gets a service in
   `docker-compose.yml`, a `Server` in `quary-testkit` and its variable in `scripts/integration`, so
   that CI fails when it is missing. A database in a file is loaded into a temporary file by the test. A database
   library that takes minutes to compile goes behind a feature with a step of its own in `scripts/check`, as
   DuckDB's does.
7. **Suite.** Add `crates/quary-<name>/tests/conformance.rs`, as below.
8. **App.** Make the driver available in `quary-app`, and list the database in `README.md`.

## A server that speaks another's protocol

One driver can reach several servers. `ServerInfo::profile` is what a session learned of the one that
answered: its `Capabilities`, its `Dialect`, and a `note` in plain words about what does not work, which
the window shows until it is dismissed. Without a profile the driver answers for it. The interface and the suite ask
`Workspace::capabilities()` and `dialect()`, or the same methods of `ServerInfo`, and never the driver.
Tell a server by what it says of itself, never by its host or port. A table that cannot be edited says why in its
`TableStructure`: `has_no_locator` when the dialect's row locator does not hold for it, and
`has_unchecked_keys` when the server does not check its keys.

`quary-pg` reads `version()`, `server_version` and the installed TimescaleDB extension
(`crates/quary-pg/src/server.rs`):

| Server | What Quary does differently | Checked by |
| --- | --- | --- |
| TimescaleDB | No row locator on a hypertable: compressed rows have no `ctid`. Its `CREATE` statement says that it leaves the hypertable out. Chunks are not listed as tables | The suite |
| CockroachDB | No row locator and no `transactional_ddl`; `SHOW transaction_status` tells the transaction; the hidden `rowid` and shard columns are left out; a `CREATE` statement is the server's own `SHOW CREATE`, with the triggers added, and does not say that grants are missing. It lists no backends that Quary could end, so a disconnect only cancels, and says when nothing confirmed it. No change to a structure is offered, since none was tried | The suite |
| YugabyteDB, Greenplum | No row locator: `ctid` does not name one row of a table spread over servers | Unit tests of the detection |
| Redshift | See below | Unit tests; its documentation |

Redshift only runs in AWS, so nothing here ran against it. By its documentation: it has no `ctid`; keys are
not enforced, so every table is read-only; its catalog is read from `svv_all_tables`, `svv_all_columns` and
`pg_constraint`; `DECLARE` takes no `NO SCROLL`, and one `FETCH` returns at most 1,000 rows on a single node;
a backslash in a string is an escape; `TRUNCATE` commits; `SHOW TABLE` and `SHOW VIEW` give the `CREATE` statement. Nothing asks it where the transaction stands, so the session
follows the statements it sends. Functions and foreign keys are not listed.
No change to a structure is offered, since none was tried.

### Poolers

A pooler in transaction mode gives each transaction another server session. `crates/quary-pg/src/pooler.rs`
finds out: the connection asks the server to remember a mark in its `options`, which PgBouncer refuses or
drops. PgDog gives each client its own mark back on a shared session, so the server also has to say that
another setting in those options came from the client (`pg_settings.source`). CockroachDB does not list that
one, so there the mark alone counts. Options the user gave are never changed: then a second connection, with the mark in their place, asks.
Without the mark the connection counts as shared. That is the careful answer, since nothing tells a pooler
that keeps a session for each client from one that has several backends to spare. The user can say so with
`pooler=session` in the URL, which `crates/quary-pg/src/target.rs` takes out before connecting; every refusal
names it.

On a shared session:

- each query and its cursor run in one transaction, and the settings that print values exactly are sent
  with `SET LOCAL` after each `BEGIN`, so no fallback to `LIMIT` is needed;
- nothing is prepared under a name outside a transaction. In front of Postgres 16 or newer the server tells a
  query's columns through `PREPARE` and `DEALLOCATE` in that transaction. Older servers, CockroachDB and
  Redshift cannot, so there the client library's own prepared statements need PgBouncer 1.21 or newer with
  `max_prepared_statements` above 0;
- a statement that would leave something behind (`SET`, `LISTEN`, `PREPARE`, `LOAD`, a temporary table, a
  cursor `WITH HOLD`, a session's advisory lock) is refused before it is sent, with what to write instead, in a
  tab and in a SQL file. The
  module's text lists what its text cannot show, such as what a function or a `DO` block does inside.

`disconnect` ends a backend only while one statement finds it holding the same transaction, by process id
and start time. So a backend the pooler has given to someone else is left alone, and what cannot be confirmed is said to be unconfirmed. A cancel request goes by the
pooler's own key, and the pooler decides which statement it reaches.

## MySQL and MariaDB

Every change to a structure is a statement that is saved on its own, under `STRICT_ALL_TABLES` and with three
seconds for each lock. Before it the driver looks at which server answers and at the session's `sql_mode`.

What Quary refuses, since it could lose or change something without an error:

- a column with a `?` in its default, its labels, its expression or its check: the server prints a character
  that its own character set does not have as one, and nothing tells the two apart. In a comment it can stay,
  and a new default or type without one is taken;
- a definition that is not understood to the last word;
- a comment with an emoji or another character of four bytes, which the servers save as `?`;
- a default that uses a column which is new in the same commit, since that is added later;
- typed SQL with a backslash while the session has `NO_BACKSLASH_ESCAPES`. MySQL writes the expressions of all
  columns again with an `ALTER TABLE`, and doubles their backslashes under that mode, so a commit runs without
  it. `ANSI_QUOTES`, `PIPES_AS_CONCAT`, `REAL_AS_FLOAT`, `IGNORE_SPACE` and `HIGH_NOT_PRECEDENCE` stay;
- in MariaDB, an index on an expression, `NOT NULL` on a computed column, dropping a check that is written with
  its column, and any other change to a `json` column together with its new name.

What the servers refuse, with their own error and nothing changed by that statement:

- both: dropping a column that a foreign key, a check with another column or a computed column uses;
- MySQL: renaming a column that a check or a computed column uses, and a new column with `DEFAULT (uuid())`
  while the server keeps a binary log;
- MariaDB: dropping a column of a key on several columns, another type for a column of a foreign key,
  and any change to a table with system versioning, unless `system_versioning_alter_history` is `KEEP`.

What happens without an error, so the commit warns of it:

- a value that is converted can lose a part: a `datetime` its time, a `char` the spaces at its end. A label of
  an `ENUM` that becomes a number is its place in the list;
- a new `NOT NULL` column without a default gets `0`, an empty text, `0000-00-00` or the first label;
- a row without a value gets the present time when its column becomes a `timestamp` and `NOT NULL` at once,
  whatever its default is. MariaDB does that too for a `timestamp` that keeps its type, where MySQL refuses;
- the value for the rows of a new column is its default until a second statement takes that away.

A `timestamp` is changed with `explicit_defaults_for_timestamp` on. A user who may not set that gets the error of
the server when it is off, before anything is changed.

## The conformance suite

The test builds a `Fixture` and asserts on the report. `crates/quary-pg/tests/conformance.rs` is the
example to copy:

```rust
#[test]
#[ignore = "needs a Postgres server"]
fn the_postgres_driver_passes_every_case() {
    let Some(url) = quary_testkit::pg_url() else { return };
    let report = run(&fixture(&PgDriver, &url, "quary \"it\" conformance"));
    report.assert_passed();
    let nothing: [&str; 0] = [];
    assert_eq!(report.unchecked(), nothing);
}
```

`Report::unchecked` lists every case that was skipped and every part of one that was left out. Pin that
list in the test: without it, a driver that stops claiming something still passes.

A test for a server is `#[ignore]`d, and `quary_testkit::connect` decides whether an absent server skips
it or fails it. One for a file needs neither.

The fixture holds what only the database's own SQL can say:

| Field | What to give |
| --- | --- |
| `schema`, `scratch` | The schema of the fixture's tables, and the one the suite makes its own tables in; `None` without schemas, and the same one twice when the user cannot create another |
| `prepare`, `cleanup` | Statements around the whole run, such as the ones that create and drop the scratch schema |
| `refused` | Targets that do not connect, with what the error has to name. Put `SECRET` as the password, also in one that reaches the server and is refused for it |
| `types`, `missing_classes` | A type with values for every `TypeClass`, spelled as the server prints them, or the class as missing |
| `slow_query` | One query that runs at least ten seconds; without a sleep function, a recursive query that counts far enough |
| `running` | How a second session asks the server whether a session is still running a statement, to prove that a cancel stopped it; `None` only for a database inside the process |
| `cascades`, `triggers` | Whether a foreign key can have `ON DELETE CASCADE`, and whether there are triggers |
| `error_positions` | Whether the server says where in a statement an error is. When it does not, the suite checks that the error has none |
| `scripts` | Scripts with the quoting, comments and bodies the splitter has to read right, and what each statement returns |
| `create_trigger` | The statements that create the trigger `conformance_touch` on `{table}`; empty when the driver does not claim triggers. The suite commits every other claimed `StructureChange` through `Dialect::alter`, and checks that one that is not claimed is `Unsupported` |
| `explain` | The statement for each claimed `ExplainFormat` |

Everything else is the same SQL for every database, written through the `Dialect`, with the types
`integer`, `varchar(n)` and `decimal(p, s)`.

The suite reads what a database cannot do from its `Capabilities` and never from its kind. A case for
something that is not claimed is skipped; one for something that is claimed has to pass, so a driver that
claims too much fails. What has no capability is told by the fixture instead: missing type classes, error
positions, cascades and triggers. A driver whose `table_structure` gives no `kind` gets a
note that this part was left out. The suite opens a second connection to see what was committed, so a
database in memory has to be one that two connections can share. The report goes to the terminal also
when the test passes:

```
conformance of the Sqlite driver on 3.55.0: 37 passed, 1 skipped, 0 failed
  skipped  databases: the driver does not claim databases
  left out type classes: the database has no type of class Uuid
```

The time limit on the endless query of `row cap` works by cancelling it, so it cannot stop a driver that
reads everything and claims no cancel.

Each case has a session of its own and drops its tables, so one that fails does not stop the others.
While working on one, run it alone with `run_only(&fixture, &["paging by key"])`.

What the suite does not check belongs in the driver's own tests: its type names, notices, TLS, a
connection that drops, two sessions that wait for each other, `RunOptions::read_only`, and objects only
that database has.

## Adding a case

A new method on `Session` or a new capability comes with a case: a function that takes the `Bench` and
panics when the driver is wrong, and a line in `CASES` with what it needs the driver to claim. The case
`every claim is checked` takes `Capabilities` apart, so a new field does not compile until someone has
looked there.

For a new method, also add a forward and a stub to `StubbedSession` in
`crates/quary-pg/tests/conformance.rs`, which proves that the suite notices when the method does nothing.
The compiler does not ask for it: a method with a default that `StubbedSession` leaves out quietly runs
the default instead of the driver's own.
