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
   read-only. `default_value` is `None` when a list of values has no word for a column's default;
   copy as `INSERT` then leaves such columns out.
4. **Capabilities.** Claim only what works. The interface hides or disables the rest, and the suite skips
   it.
5. **Session.** Implement every method of `Session` that has a default which only fails, such as
   `schema_objects` and `table_structure`. Calls block. Four things are easy to miss:
   - a value is the text the server prints, and printing must lose nothing, since a row is found again by
     its values;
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
   that CI fails when it is missing. A database in a file is loaded into a temporary file by the test.
7. **Suite.** Add `crates/quary-<name>/tests/conformance.rs`, as below.
8. **App.** Make the driver available in `quary-app`, and list the database in `README.md`.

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
| `error_positions` | Whether the server says where in a statement an error is |
| `scripts` | Scripts with the quoting, comments and bodies the splitter has to read right, and what each statement returns |
| `change` | The statements for each claimed `StructureChange`; `standard_change` has the usual spelling, and `{table_name}` and `{parent_name}` stand for the tables without their schema |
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
