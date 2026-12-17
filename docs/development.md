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
scripts/check                  # fmt, size, paths, clippy, test, audit
scripts/check clippy test      # only the steps named
```

Run it before pushing. Every check is a step in `scripts/check`: add a new one there, never only
in a workflow, so it runs the same locally and in CI.

| Step | What it runs |
| --- | --- |
| `fmt` | `cargo fmt --all -- --check`, following `rustfmt.toml` |
| `size` | `scripts/file-size.sh`: warns when a Rust file under `src` or `crates/*/src` passes 800 non-test lines and fails past 1,500 |
| `paths` | `scripts/changed-code-test`: checks that `scripts/changed-code`, which decides whether CI can skip a change, calls renames, deletions and odd file names code |
| `clippy` | `cargo clippy --workspace --all-targets` with warnings as errors |
| `test` | `cargo test --workspace` |
| `audit` | `cargo audit`; outside the Nix shell it is skipped when `cargo-audit` isn't installed (`cargo install cargo-audit`) |

`.github/workflows/ci.yml` runs the same steps on every pull request and push to `main`, as
parallel jobs:

| Job | Runner | Steps |
| --- | --- | --- |
| `fmt, file size` | Linux | `fmt`, `size`, `paths` |
| `audit` | Linux | `audit` |
| `clippy` | macOS, Apple silicon | `clippy` |
| `test` | macOS, Apple silicon | `test` |
| `driver integration tests` | Linux | switched off until the fixtures land |

A first job, `changed paths`, runs `scripts/changed-code` on what the change touches. The other
jobs are skipped only when it answers that every path is documentation: `docs/`, `LICENSE`, the
issue templates, or Markdown outside `crates/`. A rename counts as a deletion and an addition, so
moving a source file into `docs/` is still code. A skipped job counts as passed for a required
status check, so the skip fails open: when `changed paths` fails, times out or gives no answer,
every check runs.

A newer push to a pull request cancels its running checks; every push to `main` runs to the end.
CI sets `QUARY_CHECK_PROFILE=ci`, which builds with `[profile.ci]` from `Cargo.toml`: no
optimization and no debug info, so a cold build is quicker. The cargo cache is keyed on
`Cargo.lock`, so a run that changes no dependency skips compiling Rune.

`.github/workflows/audit.yml` runs the `audit` step every Monday, so an advisory published
against a dependency shows up without waiting for a pull request.

The `driver integration tests` job is the slot for tests against real database servers. To switch
it on, add an `integration` step to `scripts/check`, start the servers in the job and drop the
`false &&` from its `if`.
