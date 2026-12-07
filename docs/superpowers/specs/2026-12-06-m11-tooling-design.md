# M11 Tooling: design

Status: approved 2026-12-06 (supervisor, from the M11 milestone items and the user's decisions recorded there).
Milestone: `docs/superpowers/milestones/m11-tooling.md`. Plan: `docs/superpowers/plans/2026-12-06-m11-tooling.md`.

## Intent

Every build a tester runs names its commit, CI gives the same answer for the same commit, and the repo rules (style,
private names, crate layers, no panics on untrusted bytes) are checked by machines. Agents and humans run the same
gate. Later milestones (M10 input tests, M14 memory benchmark) drive the real desktop app through an automation
channel instead of a person.

## Goals

- M11-1: version, short commit, `-dirty` and profile visible in `oxnote --version`, the desktop title bar and the web
  footer; a manual release workflow that builds, hashes, attests and (only when asked) publishes the same artifacts.
- M11-2: pinned toolchain, SHA-pinned actions, Dependabot, time limits, `--locked`, prose-only pushes skip Rust jobs.
- M11-3: `cargo xtask ci` as the one gate: fmt, clippy, tests, text check, private names, layering, lints; opt-in hooks.
- M11-4: every PNG golden family rejects deliberately wrong renders.
- M11-5: opt-in, authenticated, loopback-only JSON-lines control channel in `oxnote-desktop`, tested in CI on Linux.
- Approved test tooling: `cargo-llvm-cov` (reported, not gated) and `typos` (spelling, gated).

## Non-goals and anti-goals

- No new crates in shipped code. Allowed: workspace-internal crates, crates already approved (serde, serde_json,
  clap, uuid, thiserror, anyhow). CI tools installed in CI only: `typos-cli`, `cargo-llvm-cov` (approved 2026-12-05).
- No code signing, no nightly release builds, no auto-publishing: publishing a GitHub release stays a deliberate
  manual input.
- Anti-goal: the automation channel must never be reachable unless the user started the app with it, never from
  another host, never without the token.
- Anti-goal: private names never appear in the repo, also not as patterns in the checker.
- Anti-goal: CI must not go red on `main` because of a missing secret or an unrelated toolchain release.

## Current state (recon 2026-12-06)

- No build info anywhere; `oxnote --version` is clap's package version. Desktop title set at `app.rs` from app state;
  web has no footer (`web/index.html`, `web/main.js`). Only `oxnote-desktop` has a `build.rs` (sets `cfg(gui)`).
- CI (`ci.yml`): jobs rust (3 OS), msrv (1.95), desktop-linux (clippy + tests with `linux-gui`, never launches the
  app), wasm, web (Playwright smoke), deny, harness. Already has `permissions: contents: read` and `concurrency`.
  Missing: timeouts, `--locked`, SHA pins, path filtering, toolchain pin (uses `dtolnay/rust-toolchain@stable`).
- No `[workspace.lints]`. `unsafe` only in `oxnote-desktop` (`host/child.rs`, `local_time.rs`). Untrusted-bytes crates
  have 0 `unwrap`, 6 `expect`, 1 `panic`, roughly 70 indexing sites.
- Tracked text files are already clean (no em dash, curly quotes, BOM, CRLF).
- Canvas goldens: `crates/oxnote-canvas/tests/golden.rs`, `CHANNEL_TOLERANCE = 24`, `MAX_MISMATCH = 0.002`, 11 PNGs.
- Desktop input: `pen.rs` `PenEvent` into `oxnote_editor::route::InputRouter`; tools via `Viewer::set_tool`; offscreen
  `ReadbackHost` exists; `stats.rs` has p50/p95/max samples.

## Approaches considered

1. **xtask in Rust (chosen)**: one `xtask` workspace crate, `cargo xtask <cmd>` via `.cargo/config.toml` alias. Works
   the same on Windows, Linux, macOS and in CI; uses only serde_json and std. Hooks are two-line shell wrappers.
2. Shell scripts plus `just`/`make`: fragile on Windows (PowerShell vs Git Bash vs WSL already bit the laptop), and
   `just` is a new tool.
3. pre-commit framework: Python dependency and third-party hook repos; rejected (new tool, supply chain).

Build info: a tiny internal crate `oxnote-buildinfo` with a `build.rs` that calls `git` (chosen) vs `vergen` (new
dependency, rejected) vs CI-only env vars (local builds would show nothing, which is exactly the stale-build case).

Automation transport: loopback TCP with token (chosen; same on Windows and Linux, works from any language) vs named
pipe / Unix socket (two code paths, socket path length limits on rdev) vs stdin (only the parent process can drive it).

## Design

### Build info (M11-1)

- Crate `crates/oxnote-buildinfo` (no dependencies). `build.rs` runs `git rev-parse --short=9 HEAD` and
  `git status --porcelain --untracked-files=no` (dirty = non-empty), reads cargo's `PROFILE`, and sets
  `OXNOTE_COMMIT`, `OXNOTE_DIRTY`, `OXNOTE_PROFILE` rustc env vars. Env override `OXNOTE_BUILD_COMMIT` wins over git
  (source tarballs, CI without `.git`); no git and no override gives commit `unknown`. Reruns on `.git/HEAD`,
  the current ref file and `.git/index` changes, and on the sources (`crates/`, `xtask/`, `Cargo.toml`,
  `Cargo.lock`, `web/` without `pkg` and `node_modules`), so an unstaged edit after a clean build gives `-dirty`.
- API: `pub const VERSION: &str` (workspace version), `COMMIT: &str`, `DIRTY: bool`, `PROFILE: &str`,
  `pub fn describe() -> String` = `0.1.0 (abc123def-dirty, release)` (no `-dirty` when clean).
- Shown in: `oxnote --version` (and `oxnote -V`) prints `oxnote <describe()>`; desktop `--version` prints the same
  and the window title always ends with `oxnote <version> <commit>[-dirty]` (plus ` debug` when not release):
  `<notebook> - oxnote · oxnote <version> ...` with a notebook, the build alone without one;
  web: `oxnote-web` exports `build_info() -> String`, `web/main.js` puts it into a small footer element.
- Ruling: no About dialog; the title bar is always visible, which is what makes a stale build obvious.

### Release workflow (M11-1)

- `.github/workflows/release.yml`, `workflow_dispatch` only, inputs `publish` (bool, default false) and `tag`
  (string, required only when publishing).
- Build jobs: Windows x86_64 (`oxnote-desktop.exe`, `oxnote.exe`), Linux x86_64 (`oxnote`, `oxnote-desktop` with
  `linux-gui`), web bundle (`scripts/build-web.sh`, zipped `web/` incl. `pkg/`). All `cargo build --release --locked`.
- Artifacts named `oxnote-<shortsha>-<target>.zip` (`windows-x86_64`, `linux-x86_64`, `web`); one `SHA256SUMS` over
  all zips; `actions/attest-build-provenance` attests every zip (`id-token: write`, `attestations: write` on that
  job only).
- Publish job runs only with `publish: true`: downloads the same artifacts (never rebuilds), verifies `SHA256SUMS`,
  creates the GitHub release for `tag` at the run's commit with `gh release create` (`contents: write` on that job).
- Zips hold the binaries plus `LICENSE-*` and `README.md`. The tag input must be non-empty when publishing (no other
  validation). The publish job refuses to run when the downloaded zips do not match `SHA256SUMS`.
- Ruling: the supervisor runs the workflow with `publish: false` to verify; publishing is the user's call.

### Toolchain and CI hardening (M11-2)

- `rust-toolchain.toml` pins an exact stable version (the one CI uses today) with `clippy`, `rustfmt` and target
  `wasm32-unknown-unknown`. The MSRV job keeps 1.95 explicitly (`cargo +1.95`); fuzz keeps nightly.
- Every `uses:` pinned to a full commit SHA with `# vX.Y.Z` comment, in all workflows.
- `.github/dependabot.yml`: `github-actions` weekly; `cargo` weekly, all minor/patch updates in one group; toolchain
  bumps are done by hand in their own commit (Dependabot does not bump `rust-toolchain.toml`).
- `timeout-minutes` on every job (sized about 2x today's duration, minimum 10). Keep the existing `concurrency` and
  `permissions`; add both to `fuzz.yml`.
- `--locked` on every cargo build/test/clippy/run/install.
- Prose-only changes: a first `changes` job diffs the push/PR range with plain `git diff --name-only` and outputs
  `rust=true` unless every changed path is `*.md`, `docs/**` or `LICENSE*`; Rust jobs `needs: changes` and
  `if: needs.changes.outputs.rust == 'true'`. The cheap gate job (text, private names, spelling) always runs.
  Unknown range (new branch, force push) means `rust=true`.

### The gate (M11-3)

- Crate `xtask/` (workspace member, `publish = false`, deps: serde_json only). Alias `xtask = "run -q --locked -p
  xtask --"` in `.cargo/config.toml`.
- Commands:
  - `cargo xtask ci`: runs everything below plus fmt check, clippy (`--workspace --all-targets --locked -D warnings`)
    and tests (`--workspace --locked`); stops at the first failure with a one-line summary per check.
  - `text`: over `git ls-files` minus `testdata/**` and binary files (NUL byte or known binary extension): no
    U+2014, no U+2018/2019/201C/201D, no UTF-8 BOM, no CR. Report `path:line: <what>`. `.bat`/`.cmd` may use CRLF
    (`.editorconfig`). Also add `* text=auto eol=lf`, `*.bat eol=crlf`, `*.cmd eol=crlf` to `.gitattributes`
    (keeping `*.pdf binary`); tracked files are already LF, so no renormalization churn.
  - `private-names`: patterns are plain case-insensitive substrings, one per line, from env `OXNOTE_PRIVATE_NAMES`
    (CI secret of the same name) or the gitignored file `.private-names` at the repo root; `#` comments and blank lines
    ignored. Scans the same file set as `text`, plus file paths. No patterns: prints `private-names: skipped (no
    patterns)` and succeeds. Matches print path and line, never the pattern itself (CI logs are public): `path:line:
    private name (pattern #N)`.
  - `layers`: `cargo metadata --format-version 1 --locked`; for core crates (oxnote-core, oxnote-store, oxnote-ink,
    oxnote-editor, oxnote-canvas, oxnote-import-one, oxnote-pdf) the full normal-dependency closure must not contain
    gpui, gpui_platform, windows, web-sys or winit; wgpu is allowed only in oxnote-canvas's closure among core
    crates. Dev-dependencies and build-dependencies are not checked. The walk covers all targets (no
    `--filter-platform`, so a Windows-only leak is caught) but does not descend into `wgpu`: its platform crates
    (windows, web-sys) are its own business; only a path to a banned crate that avoids wgpu fails.
  - `commit-msg <file>`: first line matches `type(scope)?!?: subject`, type in feat, fix, docs, style, refactor, perf,
    test, build, ci, chore, revert; subject non-empty, no trailing period, at most 100 chars. `Merge `, `fixup! `,
    `squash! ` and `Revert "` lines pass. With private-name patterns loaded, a message containing one fails with
    `commit <sha>: private name (pattern #N)` (hook: `commit message:`), never printing the pattern or the subject.
  - `pre-commit`: fmt check, `text`, `private-names` (fast, no compile of the workspace beyond xtask).
  - `hooks`: `git config core.hooksPath .githooks` (opt-in, documented in README and CLAUDE.md).
  - `spell`: runs `typos` if on PATH, else prints how to install and exits 0 locally; CI installs it and fails on
    findings. Config `_typos.toml` excludes `testdata/`, `fuzz/corpus`, lock files, PNG/PDF; real typos are fixed, true
    words (German sample text, crate names) whitelisted.
  - `coverage`: runs `cargo llvm-cov --workspace --locked --summary-only` if installed. CI job `coverage` on pushes
    to main only, `continue-on-error`, writes the summary table to `$GITHUB_STEP_SUMMARY` and uploads `lcov.info`.
- `.githooks/pre-commit` and `.githooks/commit-msg`: POSIX sh, one line each calling `cargo xtask ...`.
- Lints: `[workspace.lints.rust] unsafe_code = "deny"`; every crate gets `[lints] workspace = true`;
  `oxnote-desktop` allows unsafe per module with `#![allow(unsafe_code, reason = "...")]` in `host/child.rs` and
  `local_time.rs` (Win32/libc FFI). Untrusted-bytes code (oxnote-import-one, oxnote-pdf, the oxnote-store modules
  that read logs, segments and snapshots from disk) gets `#![cfg_attr(not(test), deny(clippy::unwrap_used,
  clippy::expect_used, clippy::panic, clippy::indexing_slicing))]` at crate or module level; existing violations are
  rewritten with `get`, `?` and error variants (all of it in M11; the store modules are the ones that parse log
  lines, segment files and snapshots, named by the implementer in the commit); a site that is provably in bounds may keep indexing with
  `#[expect(clippy::indexing_slicing, reason = "...")]` naming the invariant.
- CI: the rust, msrv and desktop-linux jobs keep their matrix but call the same commands as `xtask ci`; a new `gate`
  job (ubuntu, always runs) runs `cargo xtask text`, `private-names` (with the secret), `layers`, `spell`, and checks
  commit messages with `commit-msg`: only the commits new in this push (`before..after`) or PR (`base..head`); when
  the range is unknown (new branch, force push), only HEAD. History before M11 is never checked.
- Ruling: until the user adds the `OXNOTE_PRIVATE_NAMES` secret, CI skips that check with the skipped line; the local
  `.private-names` on rdev is filled from memory.

### Golden negative controls (M11-4)

- In `crates/oxnote-canvas/tests/golden.rs`, every test that compares against a PNG also checks three wrong variants
  built from the actual render or from re-rendering with one input changed:
  - shifted: the actual image moved by 1 px right and 1 px down (edge pixel repeated);
  - aliased: every channel's alpha/coverage snapped to 0 or 255 (threshold 128 against the background);
  - wrong width: for families with strokes or rules (ink, page_header, anchored_zoomed, fixture), the page re-rendered
    with stroke widths scaled by 1.5.
- Each wrong variant must be rejected by the same comparison that accepts the real render. Where it is not, the
  family's tolerance is tightened (per-family `Tolerance { channel, max_mismatch }`), or an AA-sensitive family
  (ink, page_header, math_text, rich_text) adds a line-profile check: sum of coverage across a known stroke
  cross-section within 5 % of the golden's.
- Real goldens still pass on llvmpipe in CI; no golden PNG is regenerated unless a tolerance change requires it, and
  then only with a reason in the commit.

### Automation channel (M11-5)

- Off by default. Enabled only by the flag `--automation <info-file>`; the app binds `127.0.0.1:0` (never another
  address), generates a token with `uuid::Uuid::new_v4()` (simple form), and writes `{"port":N,"token":"...",
  "pid":P}` to `<info-file>` (created new, unix mode 0600; on Windows the caller puts it in a per-user directory).
  The file is deleted on clean exit.
- Protocol: JSON lines over TCP, one request one response, one client at a time. The first line must be
  `{"token":"..."}`; anything else, or a wrong token, gets `{"ok":false,"error":"unauthorized"}` and the connection is
  closed; after 3 failed attempts the channel stops accepting until restart. Responses are `{"ok":true,...}` or
  `{"ok":false,"error":"..."}`; an unknown command is an error, not a disconnect.
- Commands (field `cmd`): `open {path}`; `page {index}`; `tool {name}` (pen, highlighter, eraser, lasso, text, hand,
  none, as the editor's `Tool`); `pointer {kind: pen|touch|mouse, phase: down|move|up|cancel, samples: [{x, y,
  pressure, tilt_x, tilt_y, t_ms}]}` in page coordinates, fed into the same `InputRouter` path as real pen events so
  routing rules apply; `wait_idle` (returns when pending work, saves and uploads are done); `screenshot {path}` (PNG of
  the current view rendered offscreen with `oxnote-canvas` at the window's size and zoom, so it works on every
  platform, also with the Windows child-HWND host); `stats` (frame and input-to-present p50/p95/max and counts); `quit`.
- Commands run on the GPUI main thread through a channel; the listener runs on its own thread.
- Tests: unit tests for request parsing and the token check; an integration test (Linux CI, `desktop-linux` job under
  `xvfb-run` with Mesa) that copies a fixture notebook to a temp dir, starts the app with the channel, draws one pen
  stroke, `wait_idle`, `quit`, then opens the store and finds exactly one new stroke; a test that a wrong token is
  refused and the next correct one still works until the third failure.
- Ruling (GPUI under Xvfb is unproven in CI): the integration task starts with a spike launching the app under
  `xvfb-run` with Mesa in CI. If GPUI cannot start there, the app gets a `--headless` mode (no window, offscreen
  `ReadbackHost`, same `Viewer`/editor/router path, channel required) and the CI test uses it; either way the test
  gates CI.

## Left to the builder

- Exact pinned toolchain version and action SHAs (current releases on 2026-12-06).
- Timeout values, job splitting inside `ci.yml`, cache keys.
- How the desktop app exposes `wait_idle` internally and which stats it already has vs adds.
- Whether goldens need tighter tolerances at all (the negative controls decide).

## Verification (from the roadmap)

- M11-1: the release workflow run once (`publish: false`); the Windows build started on the test machine shows the
  run's commit; `gh attestation verify` passes on a downloaded zip.
- M11-2: CI green; a throwaway branch bumping `rust-toolchain.toml` to a newer toolchain with a new lint fails only
  there (the supervisor deletes the branch after).
- M11-3: each check has a test that fails on a planted violation and passes on `main`.
- M11-4: negative controls fail, real goldens pass on llvmpipe in CI.
- M11-5: the Xvfb CI test and the wrong-token test pass.
