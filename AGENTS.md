# OpenIDEA — contributor guide

Rust desktop IDE with full-featured, multi-language code intelligence. The only app is the native
GPUI one (`crates/ide-gpui`, binary `openidea-gpui`); the old Tauri app and its web frontend were removed.
Visual style: rounded content islands on a grey frame, low-contrast greys, one cool accent;
Islands Light is the default theme. `crates/ide-gpui/src/theme.rs` holds the colours and metrics;
`DESIGN.md` and `PRODUCT.md` describe the design system and who the product is for.

## Layout

- `crates/ide-gpui` — the native app: GPUI windows, views and dialogs, one module per feature in
  `src/` (`main.rs` starts it, `lib.rs` lists the modules). UI built on the vendored `gpui-kit`.
- `crates/ide-*` — backend crates; one domain each. Depend on `ide-core` for shared
  types; never reach into another crate's internals. `ide-gpui` calls them directly.
- `crates/ide-host` — the `ops` the app and the server share, the `openidea-server` binary for
  remote development and the `openidea-plugin` CLI (plugin starter templates live in its `templates.rs`).
- `languages/<id>.toml` — language definitions (detection, comments, LSP, DAP).
- `sdk/`, `wit/` — plugin SDK and interface definitions; `plugins/` — sample and bundled plugins.
  Plugin docs: `plugins/README.md`, `plugins/themes.md`.
- `java/` — JDT LS extension bundles (`java-usages`, `kotlin-bridge`) and the patched
  Lombok agent, embedded into the app by `ide-sdk` / `ide-tools`.
- `vendor/` — vendored GPUI and gpui-component (see `vendor/README.md`); `packaging/` — macOS and Linux bundles.
- `fixtures/` — sample projects per language for manual and automated testing.
- `docs/` — the Mintlify documentation site (`docs.json` navigation, `en/` and `zh/` pages);
  preview with `npx mint dev` in `docs/`.

## Rules

- Coordinates: 0-based lines, **UTF-16** columns/offsets everywhere (`ide-core::text`).
- Operations return `IdeResult<T>`; convert internal errors at the crate edge.
- Declare an `ide-host` operation once, on its implementation: `#[command(trust = …)]` in `ide-host::ops`
  plus its module's `domain!` list (the server handler is derived).
- Cancellable work takes a `CancellationToken` or a UI-allocated `RequestId`; backend → UI
  notifications go through `EventSink`.
- Long work never blocks the UI thread: use `spawn_blocking`/rayon or a background task,
  honour `CancellationToken`.
- All user-invocable behaviour is an action with a stable id (`ide-gpui/src/actions.rs`); default
  shortcuts live in `keymap.rs`.
- Colours and metrics come from `theme.rs`, never literals in views. Icons come from `ide-gpui/src/icons`,
  never emoji.
- Keep comments sparse and purposeful; match surrounding style.
- Tests that open GPUI windows need a display; on Linux run them under `xvfb-run`.

## UX changes

A change to what users see or how they interact must look and behave like the rest of the IDE.

- `DESIGN.md` (colours, type, layout, components, Do's and Don'ts) and `PRODUCT.md`
  (users, principles, accessibility) are the reference. Build from the existing views and
  `gpui-kit` widgets; don't create a one-off control, colour or spacing when an existing one fits.
- Check both themes (Islands Light and Islands Dark) and narrow sizes (e.g. the Commit tool window
  at its default width, a small window).
- Everything works from the keyboard; focus is visible and lands somewhere sensible when a
  popup or dialog closes. Icon-only buttons have a tooltip.
- Follow the conventions users of this kind of IDE already know: the same action keeps the
  same name, place and shortcut across views. Don't invent a new pattern for an existing one.
- Agent and MCP features follow good agent-tool practice: restrained, predictable, reversible.
- Restructuring a page layout or navigation, or changing a default behaviour, needs a
  maintainer's decision first: ask in the issue and label it `needs-decision`.

## Issues & PRs

Follow `CONTRIBUTING.md` and `.github/pull_request_template.md`: one problem per PR
(`Closes #<n>` when it resolves an issue), reproduce first, keep the diff focused, short plain
description. Unclear product decisions → `needs-decision` and stop.

Every PR carries evidence a reviewer can accept without re-running everything, in
**How it was verified**. It must come from the final version of the branch:

| Change                                          | Evidence                                                                                                                               |
| ----------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| Bug fix                                         | A test that fails before the fix and passes after, or exact reproduction steps with before/after result                                |
| Visible UI                                      | Before/after screenshots at the same state and window size; each theme the change touches                                              |
| Interaction (multi-step, drag, keyboard, focus) | A short recording or numbered screenshots                                                                                              |
| Code intelligence / language support            | The fixture used and `language_smoke` output                                                                                          |
| Run / debug                                     | A test or a log of the run and debug session on the fixture                                                                            |
| Performance                                     | Before/after numbers on the same machine (`cargo bench` or a stated measurement), plus proof the results are unchanged                 |
| Windows / Linux only                            | The platform's CI job, and a screenshot or log from a real machine                                                                     |
| Backend                                         | Test output                                                                                                                            |
| Remote development                              | The flow against a real `openidea-server` host                                                                                         |
| Plugin API / `wit/`                             | `plugins/build.sh` run and `dist/` committed; a sample plugin using the change                                                         |
| Settings / persisted data                       | Behaviour when starting from data written by the previous version                                                                      |
| Copy, docs, refactor                            | The commands run; "No visible change" when nothing users see changed                                                                   |

Attach screenshots and recordings to the PR description; never commit them. The `pr` skill
has the full checklist.

## Skills

Shared agent skills live in `.agents/skills/` (`.claude/skills/` links to them):
`pr` prepares a pull request — checks to run, evidence for the kind of change, description.

## Commands

- Optional: `mise install` provisions the Rust toolchain pinned in `mise.toml`.
  See [Development setup](docs/en/contribute/setup.mdx).
- `cargo run -p ide-gpui` — run the app (binary `openidea-gpui`); `cargo build --release -p ide-gpui`
  for a release build, `packaging/macos/bundle.sh [--dmg]` for the macOS app bundle.
- `cargo nextest run --workspace` (or `cargo test --workspace`), `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo fmt --all`.
- `cargo build -p ide-host --bin openidea-server` — the remote development server.
- `cargo test -p ide-host --test language_smoke -- --ignored --exact <language>` — code intelligence
  on `fixtures/` with that language's real server installed (CI: `Real-server e2e`, pinned versions in
  `.github/tool-versions.env`).

## Before opening a PR

CI builds on Linux and macOS. Linux runs the workspace tests, with the GPUI exclusions in
`.github/linux-test-skips.txt` run on macOS. A nightly workflow (`platform-tests.yml`) runs the whole test suite
on Windows and macOS. Formatting and Clippy are local contributor checks.

Before submitting, run the checks for the parts you touched.

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo nextest run --workspace`.
- Changed a `pub fn` signature in a crate: run that crate's whole `cargo test`, not one test.
- UI or runtime behaviour: run the app (`cargo run -p ide-gpui`) and collect the evidence
  above (`.agents/skills/pr`).

## Pitfalls

- Don't run clippy while iterating. Run `cargo fmt --all` +
  `cargo clippy -p <crate> --all-targets -- -D warnings` once, right before committing.
  A cold build cache can take around 5 minutes (gpui is compiled from source). Run long checks one at
  a time, not chained in one shell call that may hit the 10-minute tool timeout.
- Clippy only checks the code, so a passing clippy doesn't make the first launch fast.

## Parallel worktrees

Several worktrees can be developed side by side.

- Create one per task: `git worktree add ../<name> -b <branch> origin/main`.
- Keep each worktree's Cargo output directory separate; do not point `CARGO_TARGET_DIR` or
  `target` symlinks at a shared directory.
- Each worktree's first build is cold (several minutes) and `cargo build` output takes
  around 9 GB; tests, clippy and incremental builds add more. Avoid running several heavy builds on one machine at the same time.
- Stop only processes started for the current worktree/session. Never use broad
  process-name kills such as `pkill openidea-gpui`.
- When done: delete the worktree's build output, then `git worktree remove ../<name>`.
