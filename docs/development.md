# Development

Setting up and checking a change.

## Setup

Quary needs macOS on Apple silicon, Xcode's command line tools and the Rust version in
`rust-toolchain.toml`, the one Rune pins. Both ways of getting it read it from there:

- **Nix**: `flake.nix` has a dev shell with that toolchain, rust-analyzer and cargo-audit. With
  [nix-direnv](https://github.com/nix-community/nix-direnv), run `direnv allow` once and the
  shell loads whenever you `cd` in; without it, run `nix develop`. The shell still compiles and
  links with Xcode's clang, so what it builds matches CI and runs on Macs without Nix.
- **rustup**: installs the toolchain with clippy and rustfmt the first time cargo runs here.

The first build compiles Rune and takes several minutes; later builds take seconds.

## Checks

```sh
scripts/check                  # fmt, size, paths, clippy, test, snapshots, audit
scripts/check clippy test      # only the steps named
```

Run it before pushing. Every check is a step in `scripts/check`: add a new one there, never only
in a workflow, so it runs the same locally and in CI.

| Step | What it runs |
| --- | --- |
| `fmt` | `cargo fmt --all -- --check`, following `rustfmt.toml` |
| `size` | `scripts/file-size.sh`: warns when a Rust file under `src` or `crates/*/src` passes 800 non-test lines and fails past 1,500 |
| `paths` | `scripts/changed-code-test`: checks that `scripts/changed-code`, which decides what CI can skip for a change, calls renames, deletions and odd file names code, and knows the paths the DuckDB driver uses |
| `clippy` | `cargo clippy --workspace --all-targets` with warnings as errors, then the same for the snapshot test, which `--all-targets` leaves out because it has `test = false` |
| `test` | `cargo test --workspace` |
| `snapshots` | `cargo test -p quary-app --test snapshots`: renders every headless scene and compares it with its reference PNG (see [Snapshots](#snapshots)) |
| `audit` | `cargo audit`; outside the Nix shell it is skipped when `cargo-audit` isn't installed (`cargo install cargo-audit`) |
| `integration` | Not run by default. `scripts/integration`: starts the fixture servers on free ports, writes their dumps with `scripts/fixture-dumps`, runs `cargo test --workspace -- --ignored` once against each Postgres fixture and the `family` test once against the servers of that profile, runs `scripts/fixture-dumps restore` and stops the servers; off macOS it leaves out `quary-app`, which needs the Keychain |
| `duckdb` | Not run by default. clippy and the tests of `quary-duckdb` with DuckDB itself, among them the conformance suite. The first run compiles DuckDB |
| `duckdb-app` | Not run by default. clippy of `quary-app` with the feature `duckdb`, and its tests of which file opens with which driver |
| `bundle` | Not run by default. `scripts/bundle`, then `scripts/bundle-check --launch`, which opens the built app (see [App bundle](#app-bundle)) |

`.github/workflows/ci.yml` runs the same steps on every pull request and push to `main`, as
parallel jobs:

| Job | Runner | Steps |
| --- | --- | --- |
| `fmt, file size` | Linux | `fmt`, `size`, `paths` |
| `audit` | Linux | `audit` |
| `clippy` | macOS, Apple silicon | `clippy` |
| `test` | macOS, Apple silicon | `test` |
| `snapshots` | macOS, Apple silicon | `snapshots`; on failure it uploads `target/snapshots/` as the `snapshots` artifact |
| `driver integration tests` | Linux | `integration` |
| `duckdb driver` | Linux | `duckdb`, on every push to `main` and on a pull request that touches what the driver uses |

A first job, `changed paths`, runs `scripts/changed-code` on what the change touches. The other
jobs are skipped only when it answers that every path is documentation: `docs/`, `LICENSE`, the
issue templates, or Markdown outside `crates/`. A rename counts as a deletion and an addition, so
moving a source file into `docs/` is still code. A skipped job counts as passed for a required
status check, so the skip fails open: when `changed paths` fails, times out or gives no answer,
every check runs.

The job `duckdb driver` asks `scripts/changed-code` a second question: whether a path is one of the driver,
`quary-core`, `quary-testkit`, `fixtures/duckdb/`, the cargo manifest and lock file, the toolchain, or CI
itself. It fails open in the same way. `.github/workflows/duckdb-app.yml` runs `duckdb-app` on macOS every
Monday, when it is started by hand, and on a pull request that changes the driver trait, how the app opens a
source or a file, the features of `quary-app`, or what it calls in `quary-duckdb`. Both compile DuckDB, whose cache is large, so only a run on
`main` saves it.

A newer push to a pull request cancels its running checks; every push to `main` runs to the end.
CI sets `QUARY_CHECK_PROFILE=ci`, which builds with `[profile.ci]` from `Cargo.toml`: no
optimization and no debug info, so a cold build is quicker. The cargo cache is keyed on
`Cargo.lock`, so a run that changes no dependency skips compiling Rune.

`.github/workflows/bundle.yml` runs the `bundle` step on a macOS runner, only for a pull request that
changes `packaging/macos/`, `scripts/bundle`, `scripts/bundle-check`, `scripts/check`, the root or
`quary-app` `Cargo.toml`, `rust-toolchain.toml` or the workflow itself, or when started by hand. It turns the release profile's optimizer and LTO off through `CARGO_PROFILE_RELEASE_*`
to keep that build short, so it checks the bundle, not the optimized binary.

`.github/workflows/audit.yml` runs the `audit` step every Monday, so an advisory published
against a dependency shows up without waiting for a pull request.

## App bundle

```sh
scripts/bundle                 # target/bundle/Quary.app, from an arm64 release build
```

`scripts/bundle` builds the release binary for the macOS version in `LSMinimumSystemVersion`, puts it
with `packaging/macos/Info.plist` and `AppIcon.icns` into `Quary.app`, takes the version from
`Cargo.toml`, signs the bundle ad hoc and runs `scripts/bundle-check` on it. That fails when the
binary is not arm64, needs a newer macOS than the `Info.plist` says, links anything outside
`/usr/lib` and `/System/Library` (so a `/nix/store` path fails it), when an icon size or the version
is missing, or when the links and file types differ from the table below. With `--launch` it also
opens the app, waits for its first window and checks its name and that macOS lists it for each URL
scheme. It then quits the copy it opened, also when no window appeared.

An ad-hoc signature is enough to run the app on the Mac that built it. It is no developer identity:
Gatekeeper stops a copy downloaded elsewhere, and the Keychain asks again after each rebuild.

`Info.plist` declares:

| What | Values |
| --- | --- |
| Bundle id | `dev.quary.app` |
| Minimum macOS | 13.0, the oldest Rune's Metal backend runs on |
| URL schemes | `quary`; `postgres`, `postgresql`, `mysql` and `mariadb` as an alternate handler, so another client that claims them by default comes first |
| File types | `.sql` (`org.iso.sql`); `.sqlite`, `.sqlite3`, `.db`, `.db3` (`org.sqlite.sqlite`), both as an alternate handler, so Quary shows under Open With without becoming the default |

`crates/quary-app/src/incoming/` handles them, and a test there reads `Info.plist`: a scheme or an
extension added to the bundle has to be handled too. No link connects before the user agrees. A
database file opens a window on it at once (`crates/quary-app/src/files.rs`).

A build outside a bundle, such as `cargo run`, hands its arguments to a copy of the same kind of build
that runs already, prints `quary: handed over to the copy that is running` and ends with status 0. To
get a copy of its own, quit the other one or set `RUNE_DIRS_ROOT` to a folder for its files.

The icon is drawn in `packaging/macos/AppIcon.svg`, and without the rows in `AppIcon-small.svg` for
16 and 32 pt. After changing either, run `scripts/app-icon`, which renders every size into
`AppIcon.icns`, and commit all of them.

### DuckDB is left out

The app is built without the feature `duckdb`, so its size and build time stay as they were. DuckDB 2.0.1
for Apple silicon is a library of 65 MB (19 MB compressed), and it is compiled from C++. A build with it:

```sh
cargo run --release -p quary-app --features duckdb
```

`libduckdb-sys` with its feature `bundled` unpacks the sources that are in the crate and compiles them. It
downloads no library and no extension; JSON, Parquet and ICU are compiled in. The feature adds 13
packages: `duckdb-neo`, `duckdb-loadable-macros`, `libduckdb-sys`, `darling`, `darling_core`,
`darling_macro` and `strsim` (MIT), and `fnv`, `ident_case`, `paste`, `tar`, `filetime` and `xattr` (MIT or
Apache-2.0). `cargo audit` warns that `paste` is no longer maintained.

Without the feature, `cargo clippy --workspace` and `cargo test --workspace` compile the dialect, the
targets and the reading of the schema, but not the engine. The job `duckdb driver` compiles the engine on
Linux, away from the macOS runners the other jobs wait for. Before the shipped app gets DuckDB, its file
types go into `Info.plist` and `scripts/bundle-check`, and the licence notices of the libraries that DuckDB
bundles go into the app: about 25 of them, compiled in from its sources.

## Snapshots

Every headless scene (`cargo run -- --list-scenes`) has a reference PNG per appearance in
`crates/quary-app/snapshots/<scene>-<theme>.png`, rendered at the window's default size (1180 × 720
points) and scale 2, or at the size `SIZES` in the test gives it.
`crates/quary-app/tests/snapshots.rs` runs the debug `quary` binary with
`--scene <scene> --theme light|dark --settle --snap … --tree …` for each, then compares the PNG with
its reference:

- A pixel has changed when one of its channels differs by more than 24 of 255, which absorbs the
  antialiasing differences between one Apple GPU and another.
- A render fails when more than 0.01 % of its pixels changed (about 340 of 2360 × 1440): a single
  pixel row across the window fails it, as does any change of size.
- A failure writes the render to `target/snapshots/actual/` and a diff image to
  `target/snapshots/diff/`: the reference faded, with every changed pixel in red.

Only that comparison writes `target/snapshots/actual/`. The tests that read a scene's element tree
or replay an input script write the tree alone, without a PNG, to a file of their own under
`target/snapshots/trees/` or `target/snapshots/scripted/`, read it and delete it: tests run in
parallel, and no test reads a file another test writes.

To accept a change, regenerate the references, look at every PNG that changed, and commit them with
the change:

```sh
UPDATE_SNAPSHOTS=1 scripts/check snapshots
git status crates/quary-app/snapshots
```

An update writes only the references that are missing, unreadable or fail the comparison, so a
second run changes nothing. A change too small to fail, such as one redrawn icon, is not written:
delete that scene's references first and the update renders them again.

Renders must not depend on the Mac that draws them. Scenes draw with Inter and IBM Plex Mono from
`crates/quary-app/assets/fonts/` (SIL Open Font License), not the system's SF Pro and SF Mono, so an
OS update on a runner changes no glyph; release builds have no scenes and carry none of those fonts.
A scene freezes whatever varies between runs: the `demo` scene shows a run time of 12 ms. The test
target has `test = false`, so `cargo test --workspace` leaves it to this step and its own CI job.

The test also asserts on the element trees through `tests/support/tree.rs`, which finds a node of
the accessibility tree by key, role or text. Behaviour that takes key presses or clicks is replayed
from Rune input scripts in `crates/quary-app/tests/scripts/` (`--script <file> --at 3 --tree …`),
and the test asserts on the tree it ends with: `tab-keys.json` opens, switches, closes and reopens
tabs from the keyboard, `run-statement.json` types a three-statement script, moves the caret
into the second statement and runs it with ⌘↩, `close-window-*.json` and `quit-*.json` send the
close button's and the system's quit request (`close_request`, `quit_request`), `transaction-*.json`
begin a transaction and close the tab, the window or the app over it, and `table-paging.json` opens a table from the
sidebar and pages forward and back with ⌘], the next-page button and ⌘[. The scripts `structure-data`,
`structure-scroll` and `structure-return` scroll a table tab's data and structure and switch between
them with ⌃⌘] and ⌃⌘[; the three `structure-cursor-*` scripts check that the page follows the cursor.

Rune at the pinned `rev` panics when a scroll viewport fades out after its commit shrank the layout,
so the workspace's `main` column drops a removed tab at once (`child_exit_motion`), the row detail
panel drops its list the same way, and the sidebar's context menu closes in an instant commit. `crates/quary-app/src/workspace/rune_exit_tests.rs` is the
smallest reproduction; it fails once a newer Rune no longer panics, and names what to remove.

## Fixture servers

The tests that need a database server are `#[ignore]`d, so `cargo test` needs none, and
`-- --ignored` asks for them. They are not behind a cargo feature: ignored tests still compile, so
`clippy` and `test` catch one that a change breaks, `cargo test` lists what it left out, and one
build serves both kinds.

`docker-compose.yml` runs one server per supported database on loopback ports a local install
doesn't use, each with user, password and database `quary`:

| Service | Image | Port | Variable |
| --- | --- | --- | --- |
| `postgres` | newest supported Postgres | 55432 | `QUARY_TEST_POSTGRES_URL` |
| `postgres-oldest` | oldest supported Postgres | 55433 | `QUARY_TEST_POSTGRES_URL` |
| `mysql` | MySQL LTS | 53306 | `QUARY_TEST_MYSQL_URL` |
| `mariadb` | MariaDB LTS | 53307 | `QUARY_TEST_MARIADB_URL` |
| `cockroach` | CockroachDB, under the `family` profile | 55438 | `QUARY_TEST_COCKROACH_URL` |
| `timescale` | Postgres 17 with TimescaleDB, under the `family` profile | 55436 | `QUARY_TEST_TIMESCALE_URL` |
| `pgbouncer` | PgBouncer in transaction mode in front of `postgres`, under the `family` profile | 55437 | `QUARY_TEST_PGBOUNCER_URL` |
| `postgres-tls` | Postgres 17 with TLS, under the `tls` profile | 55434 | `QUARY_TEST_POSTGRES_TLS_URL`, `QUARY_TEST_POSTGRES_TLS_CERTS` |
| `mysql-tls` | MySQL LTS with the same certificates, under the `tls` profile | 53316 | `QUARY_TEST_MYSQL_TLS_URL`, `QUARY_TEST_MYSQL_TLS_CERTS` |
| `postgres-restart` | Postgres 17 that tests may stop, under the `restart` profile | 55435 | `QUARY_TEST_POSTGRES_RESTART_URL` |

The ports are the defaults of `QUARY_FIXTURE_POSTGRES_PORT`, `QUARY_FIXTURE_POSTGRES_OLDEST_PORT`,
`QUARY_FIXTURE_POSTGRES_TLS_PORT`, `QUARY_FIXTURE_POSTGRES_RESTART_PORT`, `QUARY_FIXTURE_COCKROACH_PORT`,
`QUARY_FIXTURE_TIMESCALE_PORT`, `QUARY_FIXTURE_PGBOUNCER_PORT`, `QUARY_FIXTURE_MYSQL_PORT`,
`QUARY_FIXTURE_MARIADB_PORT` and `QUARY_FIXTURE_MYSQL_TLS_PORT`; an empty value takes any free port.
`scripts/check integration` sets them all empty and names its compose project after the checkout's path,
so two worktrees can run it side by side and next to servers started by hand. It removes its servers when
it ends, and on CI prints their logs first when it failed.

Each loads `fixtures/<dialect>/` on start and keeps its data in memory, so a restart starts from
the fixture again. A fixture that fails to load stops its server, and `docker compose up --wait`
fails. Every schema has a table of each common column type (with a row of extremes and a row of
`NULL`s), `event_log` without a primary key, `customers`, `orders` and `order_lines` with foreign
keys and a composite key, the `customer_orders` view (in Postgres with a
rule of two statements), the `order_totals` materialized view, the
`order_total` function, the `orders_touch_updated_at` trigger, tables with quoted and unicode
names, and `big_table`, whose 100,000 rows the server generates. MySQL and MariaDB have no
materialized views, so theirs is the table `order_totals_materialized`, filled by the
`refresh_order_totals` procedure. Postgres also has the partitioned tables `regions` and
`region_visits`, each with partitions, the second referencing the first. `timescale` loads the Postgres
schema and `pgbouncer` lends out sessions of `postgres`; CockroachDB has a schema of its own without
what it lacks (domains, ranges, `money`, `xml`, `point`, rules, partitions) and with three tables
whose keys need care: the hash-sharded `sharded`, `partly_unique` and `unique_by_expression`.

`scripts/fixture-dumps` writes real `pg_dump`, `mysqldump` and `mariadb-dump` output of these
schemas to `target/fixture-dumps/`. `crates/quary-pg/tests/dump.rs` splits the Postgres dumps in
`QUARY_TEST_POSTGRES_DUMPS` and runs every statement into an empty database.
`crates/quary-core/tests/mysql_dumps.rs` splits those in `QUARY_TEST_MYSQL_DUMPS`, and
`scripts/fixture-dumps restore` then has the servers' own clients run the split statements and compares a
dump of the result with one of the fixture.

Tests get a session from `quary-testkit`: `quary_testkit::pg()` connects to the server in
`QUARY_TEST_POSTGRES_URL`, or to the compose server when it is unset. When the compose server is
absent it prints how to start it and returns `None`, and the test returns early; `pg_url()` does the
same for a test that opens its own sessions, and `ssh::ssh_server()` for an sshd. A server named in
the variable that refuses fails the test, so CI can't pass by skipping. `scripts/check integration`
starts the servers and runs the ignored tests once against each Postgres major, those of `quary-mysql`
only the first time; the CI job `driver integration tests` runs that step on Linux, where `quary-app`
doesn't build (it uses the macOS Keychain), so its server tests run only locally on a Mac. Stop servers you
started by hand with `docker compose --profile tls --profile restart --profile family down`; without the
profiles, their servers keep running.

`crates/quary-pg/tests/conformance.rs` runs the conformance suite every driver has to pass and prints which
cases it skipped, also when it passes. [Adding a driver](drivers.md) describes the suite. A check that
any database should pass belongs there; the other files in `crates/quary-pg/tests/` are for Postgres alone,
but for `family.rs`. That one runs the suite against CockroachDB, TimescaleDB and PgBouncer, and two
clients of one pooler against each other. They start only with `--profile family`:

```sh
docker compose --profile family up -d --wait
cargo test -p quary-pg --test family -- --ignored
```

`scripts/check integration` runs it once, after the Postgres majors, and prints how long it took. That run
sets `QUARY_TEST_NO_SKIP`, with which a test that misses its server fails instead of skipping.

`crates/quary-mysql/tests/conformance.rs` runs the suite against MySQL and MariaDB, and `session.rs` beside
it holds what only they do. The user `quary` may create databases whose names start with
`quary_conformance` there.

The TLS tests in `crates/quary-pg/tests/tls.rs` use `postgres-tls`. It starts only with
`--profile tls`, after `scripts/tls-fixture` has written a throwaway CA's `ca.pem`, a `server.pem`
for `localhost` and `127.0.0.1` and a `client.pem` and `client.key` for the role `quary_cert` into
`target/tls-fixture`; the CA's key is deleted and every certificate expires in a week. Its
`pg_hba.conf` and roles are in `fixtures/postgres-tls/`: `quary_cert` logs in only with the
client certificate, `quary_tls` only over TLS, and `quary` with its password, with or without TLS. `quary_testkit::tls::pg_tls()`
finds the server and the files through `QUARY_TEST_POSTGRES_TLS_URL` and
`QUARY_TEST_POSTGRES_TLS_CERTS`, or the compose defaults, which connect to `localhost` through
`hostaddr=127.0.0.1` so the certificate's name matches while the port stays on IPv4 loopback.
`scripts/check integration` names both, so a TLS fixture that fails to start fails CI.

Those in `crates/quary-mysql/tests/tls.rs` use `mysql-tls` with the same files, through
`quary_testkit::tls::mysql_tls()`. MySQL's own certificates name no host, so the plain `mysql`
fixture only serves the modes that check nothing.

The restart tests stop `postgres-restart`, which ends every session on it; its container starts the
server again after a second, on the same port and with the same data, and it holds no fixture schema.
`docker compose --profile restart up -d --wait` starts it, and `quary_testkit::restart::pg_restart()`
finds it. `crates/quary-pg/tests/restart.rs` checks the driver and the reconnect waits and runs in
CI, once: `scripts/integration` skips the restart tests for the second Postgres version. The test that restarts it under an open window is in
`crates/quary-app/src/workspace/connection/tests.rs`, so it runs only on a Mac, with
`scripts/check integration`. The same rules run in CI against the fake server in
`crates/quary-app/src/session/restarting.rs`, which restarts, refuses and drops when a test says so.

The SSH tunnel tests need an sshd that can reach a Postgres fixture; neither compose nor CI starts
one. Name it with `QUARY_TEST_SSH_CONFIG` (an ssh config with the key, user, port and a throwaway
`UserKnownHostsFile`), `QUARY_TEST_SSH_HOST` (the host alias in it) and `QUARY_TEST_SSH_DB` (the
database's `host:port` as the sshd sees it), then run the ignored tests in
`crates/quary-core/tests/ssh_tunnel.rs`, `crates/quary-testkit/tests/ssh_tunnel.rs` and
`crates/quary-app/src/source_tests.rs`, which opens a saved connection through the tunnel as the
welcome window does. Without the variables they skip. Give the sshd `PerSourcePenalties no`: the tests
fail logins on purpose, and since OpenSSH 9.8 sshd then drops every connection from that address for
15 seconds or more. `quary-core`'s tests wait that out; the others fail.
