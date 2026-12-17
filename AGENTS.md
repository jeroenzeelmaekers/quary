# Quary Contributor Guide

The engineering contract for Quary. `README.md` describes what users see; [docs/PLAN.md](docs/PLAN.md) holds the
product and architecture decisions every issue builds on. Read the plan before your first change.

## From issue to pull request

1. Take an `agent-ready` issue whose dependencies are closed (`gh issue view <n>`) and stay inside its scope; report
   anything else you find instead of fixing it.
2. Branch from the latest `origin/main` as `type/short-topic` (`feat/dialect-trait`), in your own worktree.
3. Make the change with its tests, and update `README.md` and `docs/` alongside it.
4. Run `scripts/check` until it passes; for a UI change, render the affected scenes before and after.
5. Push the branch and open the pull request as described under [Commits and pull requests](#commits-and-pull-requests).
   Done is a pull request with every check green; a person merges it.

## Verification

- Run `scripts/check` before pushing and say so in the PR; CI runs its steps as parallel jobs. Name steps to run a
  slice (`scripts/check clippy test`); add a new check as a step there, never only in `ci.yml`.
- The toolchain is pinned once, in `rust-toolchain.toml`; the `flake.nix` dev shell (loaded by direnv) and rustup both
  read it. Run cargo inside that shell (`nix develop -c …` when direnv hasn't loaded it), not with a global cargo.
  The first build compiles Rune and takes minutes.
- The dev shell links with Xcode's `/usr/bin/clang`, not Nix's clang: a binary linked against `/nix/store` won't run
  on other Macs. Keep `otool -L` on the built binary free of `/nix/store` paths.
- Everything pure gets unit tests. Driver integration tests skip themselves when their server is absent.
- Code shape: when a Rust file nears 800 non-test lines, split a module out (`scripts/file-size.sh` fails it at 1,500).
  Outside tests, return errors instead of calling `unwrap` or `expect`.
- Write code, scripts, workflows and config comment-free: carry the reason in names, tests or `docs/`. Doc comments
  on public items stay. The Claude hook `.claude/hooks/strip_comments.py` removes whole-line comments Claude adds.

## Headless scenes

Debug builds render any prepared state with Rune's real renderer, without a window or a display. Snapshot the
interface before and after every UI change and look at both PNGs; use the element tree to assert on layout and labels.

```sh
cargo run -- --list-scenes
cargo run -- --scene demo --snap target/scenes/demo.png
cargo run -- --scene demo --tree target/scenes/demo.json
```

- `--snap OUT.png` and `--tree OUT.json` take `--scene NAME`, `--theme dark|light`, `--size WxH` (points), `--scale N`
  (default 2), `--at SECONDS` and `--settle` (finish layout callbacks before the capture).
- The tree JSON holds `elements` (each with its key, path, role, rect and style) and the `accessibility` tree.
- Scenes render with Inter and IBM Plex Mono from `crates/quary-app/assets/fonts/`, not the system's fonts, and
  freeze anything time-based (the `demo` scene's run time), so a render is the same on every Mac.
- The `gallery` scene shows every design token and component. `scripts/check snapshots` renders every scene in light
  and dark and compares it with `crates/quary-app/snapshots/<scene>-<theme>.png`; a failure writes the render and a
  diff image (changes in red) under `target/snapshots/`. Look at the diff; when the change is intended, run
  `UPDATE_SNAPSHOTS=1 scripts/check snapshots`, look at the new references and commit them with the change.
- Assert on the element tree with the helpers in `crates/quary-app/tests/support/tree.rs` (find by key, role or text).
- A new component or screen ships with its own scene, added to the gallery or to `SCENES` in the snapshot test. The remaining flags (`--script`, `--video`, `--window`) are in
  the "Agent tooling" section of Rune's `crates/rune/README.md`, under `~/.cargo/git/checkouts/rune-*/` at the `rev`
  pinned in `Cargo.toml`; read Rune's and `rune-kit`'s READMEs there before guessing an API.

## Architecture

- The crates under `crates/` depend one way, and the compiler enforces it:
  `quary-app` → driver crates (`quary-pg`, later `quary-sqlite`, `quary-mysql`) → `quary-core`.
  - `quary-core` is the domain: driver traits, values, schema model, SQL generation, connection config. It depends on
    std and serde only: no Rune, no driver crate.
  - A driver crate depends on core and its database library, never on Rune.
  - `quary-app` is the binary: Rune UI, state, commands and the design system in `src/ui/`.
- Whatever can be tested without a window or a server lives in `quary-core`.
- SQL text comes from a `Dialect`: quote identifiers and write literals through it, in every crate.
- Drivers block, so they run on worker threads and post results back; the UI thread only draws.
- Each feature owns its state, keys and commands in its own module under `crates/quary-app/src/`, hung off the
  `AppState → Workspace → Tab` tree rather than added as fields on the root state.
- Every user action is a command in the one registry (id, title, default shortcut, enabled check, handler); menus,
  toolbar buttons, the command palette and shortcut settings read it.
- Behaviour with phases (connecting, running, editing a cell) is an explicit `rune::machine` state machine.
- Features build their interface from the tokens and components in `src/ui/`.

## Public repository

- Everything committed or posted here is public: code, tests, fixtures, snapshots, commit messages, issues and PRs.
  Keep them free of secrets, connection URLs with credentials, absolute home paths, machine and host names, and
  session ids. Use `localhost`, `~` and generated data in examples.

## Commits and pull requests

- Commit subjects and PR titles are Conventional Commits: `type(scope): summary`, at most 72 characters, lower
  case, imperative, no full stop. The scope is the crate without its prefix or the module (`core`, `pg`, `app`,
  `grid`, …), or none when the change spans several. `scripts/commit-title` is the rule; the Claude hook and
  `.github/workflows/pr.yml` run it.
- `main` is protected and squash-merged, so the PR title becomes the commit on `main`. Rebase on `origin/main` before
  opening the PR.
- Write the body from `.github/pull_request_template.md`, with `Closes #<issue>`, and tick only what was done. The
  type label is applied by `pr.yml`; add `accessibility` yourself when it applies.

## Docs

- Update `README.md` and `docs/` in the same change when shortcuts, settings, CLI flags, env vars or file paths
  change. Check every command and label against the source.
- A change that departs from `docs/PLAN.md` updates the plan in the same pull request and says so.
