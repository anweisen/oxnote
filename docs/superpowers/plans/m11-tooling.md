# M11 Tooling Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan
> task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** traceable builds, reproducible hardened CI, one machine-checked gate, golden tests with negative controls,
and an automation channel for the desktop app.

**Architecture:** an internal `oxnote-buildinfo` crate feeds every binary; an `xtask` crate is the single gate that CI,
git hooks and agents run; workflows are pinned and split by a cheap change-detection job; the desktop app gets an
opt-in loopback JSON-lines channel that drives the existing editor and input-router path.

**Tech Stack:** Rust 2024 workspace, GitHub Actions, serde_json, uuid, GPUI desktop, wasm-bindgen web, Mesa llvmpipe.

**Spec:** `docs/superpowers/specs/m11-tooling.md` (binding; read the section your task names).

## Global Constraints

- No new crates in shipped code. Allowed: workspace-internal crates and serde, serde_json, clap, uuid, thiserror,
  anyhow. CI-only tools: `typos-cli`, `cargo-llvm-cov`. Anything else: stop and report NEEDS_CONTEXT.
- Work directly on `main`; commit and push every commit right away (`git push`). Commits: Conventional Commits subject
  ending with the item id, e.g. `feat: show build commit in title bar (M11-1)`, then a blank line and the trailers
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and
  `Claude-Session: https://claude.ai/code/session_0186hW7VuksaEduVwQVssSTJ`.
- Before each commit: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace` (on rdev: `export PATH=$HOME/.cargo/bin:$PATH`). From Task 3 on, `cargo xtask ci`.
- Style: 2-space indent, 120 columns, no em dashes, no curly quotes, minimal comments.
- Never put private names (the user's notebooks, sections, people) in the repo, also not as checker patterns.
- MSRV stays 1.95 and must keep building.
- Roadmap: when a task finishes an item's last part, set that item's `Status:` line in
  `docs/superpowers/roadmap.md` in the same commit (`done (<date>)` only after its Verify passed; else
  `in progress`). The supervisor closes the milestone.
- Report contract: write the full report to the report file named in your dispatch; return only status, commits, a
  one-line test summary and concerns. Do not dispatch subagents.

## Review Focus

- A build from a source tree without `.git` (tarball, Docker COPY) must still compile and show `unknown`, not fail.
- `cargo xtask text` must not choke on binary or non-UTF-8 tracked files (PNG, PDF, `.one`): skip them, never panic.
- A private-names match must never print the pattern in CI logs.
- The automation channel must refuse non-loopback binds and wrong tokens, and must not exist without the flag.
- CI on a prose-only push must still run the gate job (text, spelling), and an unknown diff range must run everything.

---

### Task 1: Build info in every binary (M11-1, part 1)

**Files:**
- Create: `crates/oxnote-buildinfo/{Cargo.toml,build.rs,src/lib.rs}`
- Modify: `crates/oxnote-cli/src/main.rs` (clap `version`), `crates/oxnote-desktop/src/main.rs` (`--version`),
  `crates/oxnote-desktop/src/app.rs` (window title), `crates/oxnote-web/src/lib.rs`, `web/index.html`, `web/main.js`,
  `README.md` (one line on how to read the build)

**Interfaces:**
- Produces: `oxnote_buildinfo::{VERSION, COMMIT, DIRTY, PROFILE, describe(), title_suffix()}`:
  `pub const VERSION: &str`, `pub const COMMIT: &str`, `pub const DIRTY: bool`, `pub const PROFILE: &str`,
  `pub fn describe() -> String` (`0.1.0 (abc123def-dirty, release)`), `pub fn title_suffix() -> String`
  (`oxnote 0.1.0 abc123def-dirty debug`; `-dirty` only when dirty, ` debug` only when not release).
  Web: `#[wasm_bindgen] pub fn build_info() -> String` returning `describe()`.

- [ ] **Step 1: tests** in `crates/oxnote-buildinfo/src/lib.rs`: `describe_formats_clean` and `describe_formats_dirty`
  test a pure `fn format(version, commit, dirty, profile) -> String` (and `format_title`) with fixed inputs:
  `format("0.1.0","abc123def",false,"release") == "0.1.0 (abc123def, release)"`,
  `format("0.1.0","abc123def",true,"debug") == "0.1.0 (abc123def-dirty, debug)"`,
  `format_title(..,false,"release") == "oxnote 0.1.0 abc123def"`, `format_title(..,true,"debug") ==
  "oxnote 0.1.0 abc123def-dirty debug"`. `commit_is_short_hash_or_unknown`: `COMMIT == "unknown"` or 9 hex chars.
  CLI test in `crates/oxnote-cli/tests/`: `oxnote --version` stdout starts with `oxnote 0.1.0 (` and contains
  `oxnote_buildinfo::COMMIT`.
- [ ] **Step 2: run, expect FAIL.**
- [ ] **Step 3: implement** `build.rs` per spec (git via `std::process::Command`; `OXNOTE_BUILD_COMMIT` override;
  `unknown` fallback when git is missing or fails; `cargo:rerun-if-changed` on `.git/HEAD`, the ref it points to,
  `.git/index`; `cargo:rerun-if-env-changed=OXNOTE_BUILD_COMMIT`; find `.git` by walking up from
  `CARGO_MANIFEST_DIR`). Wire CLI, desktop (title = existing title + ` · ` + `title_suffix()`, also when no notebook
  is open), web footer element `<footer id="build">` filled from `build_info()` in `main.js`. Add to wasm job crate list
  in `.github/workflows/ci.yml` if that list is explicit.
- [ ] **Step 4: verify** tests pass; build once with `.git` hidden (`GIT_DIR=/nonexistent cargo build -p
  oxnote-buildinfo`) succeeds; `cargo build --target wasm32-unknown-unknown -p oxnote-web` succeeds.
- [ ] **Step 5: commit** `feat: show version and commit in cli, desktop title and web footer (M11-1)`; push.

### Task 2: Pinned toolchain and hardened CI (M11-2)

**Files:**
- Create: `rust-toolchain.toml`, `.github/dependabot.yml`
- Modify: `.github/workflows/{ci.yml,fuzz.yml,onenote.yml}`, `README.md` (Tests and CI), roadmap M11-2 status

- [ ] **Step 1:** `rust-toolchain.toml`: `channel` = the exact current stable (e.g. `"1.9x.y"`, check
  `rustup check`/release notes), `components = ["clippy", "rustfmt"]`, `targets = ["wasm32-unknown-unknown"]`,
  `profile = "minimal"`. Replace `dtolnay/rust-toolchain@stable` steps with nothing (rustup reads the file) or with the
  pinned action at the file's version; MSRV job uses `cargo +1.95` after installing 1.95; fuzz keeps nightly
  explicitly.
- [ ] **Step 2:** pin every `uses:` in all workflows to a full 40-char SHA with `# vX.Y.Z` comment (resolve with
  `gh api repos/<owner>/<repo>/git/ref/tags/<tag>`, dereferencing annotated tags).
- [ ] **Step 3:** `timeout-minutes` on every job; `concurrency` + `permissions: contents: read` on `fuzz.yml`;
  `--locked` on every cargo build/test/clippy/run/install.
- [ ] **Step 4:** `changes` job per spec (plain `git diff --name-only`, `fetch-depth: 0`; output `rust`); every
  Rust job `needs: changes` + `if: needs.changes.outputs.rust == 'true'`. Unknown/zero `before` SHA means `rust=true`.
- [ ] **Step 5:** `.github/dependabot.yml`: `github-actions` weekly; `cargo` weekly with one group `cargo-minor`
  (`update-types: [minor, patch]`); `fuzz/` cargo directory too.
- [ ] **Step 6: verify:** push and watch the run with `gh run watch --exit-status` (on rdev `gh` needs
  `export PATH=$(dirname $(~/.local/bin/mise which gh)):$PATH`); all jobs green. Then push a docs-only commit (the roadmap status
  line) and confirm Rust jobs are skipped and the run is green.
- [ ] **Step 7: commits** `ci: pin toolchain and actions, add timeouts, locked builds and change detection (M11-2)`,
  `ci: add dependabot for actions and cargo (M11-2)`. Do not run the new-lint branch experiment; the supervisor does.

### Task 3: xtask gate: ci, text, private-names (M11-3, part 1)

**Files:**
- Create: `xtask/{Cargo.toml,src/main.rs,src/text.rs,src/private_names.rs,src/files.rs}`, `.cargo/config.toml`
- Modify: root `Cargo.toml` (members add `"xtask"`), `.gitignore` (`/.private-names`), `.gitattributes`,
  `CLAUDE.md` (Workflow: run `cargo xtask ci` before committing), `README.md`

**Interfaces:**
- Produces: `files::tracked_text_files(root: &Path) -> Vec<PathBuf>` (git ls-files minus `testdata/**`, minus files
  with a NUL byte in the first 8 KB or a binary extension png/pdf/one/onepkg/onetoc2/onebin/ico/ttf/otf/woff2/zip);
  `text::check(path: &Path, bytes: &[u8]) -> Vec<Finding>`; `private_names::load(root: &Path) -> Vec<String>`
  (env `OXNOTE_PRIVATE_NAMES` first, else `.private-names`), `private_names::check(path, bytes, patterns) ->
  Vec<Finding>`; `struct Finding { path: PathBuf, line: usize, what: String }` with `Display` `path:line: what`.
  CLI: `cargo xtask <ci|fmt|text|private-names>`; exit code 1 on findings. Later tasks add subcommands to the same
  `match` in `main.rs`.

- [ ] **Step 1: tests** (unit, in each module): `text_flags_em_dash` (`"a \u{2014} b"` -> one finding line 1, what
  contains `em dash`), `text_flags_curly_quotes`, `text_flags_bom`, `text_flags_crlf`, `text_allows_crlf_in_bat`,
  `text_passes_clean`, `text_skips_non_utf8` (bytes `[0xff,0xfe,0x00]` -> no panic, no finding),
  `private_names_case_insensitive` (pattern `secret` matches `SeCrEt` on line 2), `private_names_never_prints_pattern`
  (finding `what` == `private name (pattern #1)`), `private_names_skips_comments_and_blank`, `private_names_matches_path`.
  Integration `xtask/tests/main_clean.rs`: `text` over the real repo returns no findings.
- [ ] **Step 2: run, expect FAIL.**
- [ ] **Step 3: implement**; `ci` runs fmt check, clippy (`--workspace --all-targets --locked -- -D warnings`), tests
  (`--workspace --locked`), `text`, `private-names`, printing `ok`/`FAILED` per check and stopping at the first failure.
  No patterns -> `private-names: skipped (no patterns)`, exit 0. `.gitattributes` per spec.
- [ ] **Step 4:** create the local, gitignored `/.private-names` only if the supervisor gave you patterns; otherwise
  leave it absent (supervisor fills it).
- [ ] **Step 5: verify** `cargo xtask ci` passes; plant an em dash in a scratch file under `xtask/tests/` fixtures in a
  test, never in tracked docs.
- [ ] **Step 6: commit** `feat: add cargo xtask gate with text and private-name checks (M11-3)`; push.

### Task 4: Layering check and unsafe lint (M11-3, part 2)

**Files:**
- Create: `xtask/src/layers.rs`
- Modify: `xtask/src/main.rs`, root `Cargo.toml` (`[workspace.lints.rust] unsafe_code = "deny"`), every crate's
  `Cargo.toml` (`[lints] workspace = true`), `crates/oxnote-desktop/src/host/child.rs` and `src/local_time.rs`
  (`#![allow(unsafe_code, reason = "...")]` or the item-level equivalent if they are not module roots)

**Interfaces:**
- Consumes: `Finding` from Task 3.
- Produces: `layers::check(metadata: &serde_json::Value) -> Vec<String>` (violations as `crate -> path -> banned`),
  subcommand `layers` (runs `cargo metadata --format-version 1 --locked`), included in `ci`.

- [ ] **Step 1: tests** with hand-built metadata JSON (packages + resolve.nodes with `dep_kinds`):
  `layers_pass_on_clean_graph`, `layers_flag_direct_gpui` (oxnote-editor -> gpui), `layers_flag_transitive_windows`
  (oxnote-store -> foo -> windows), `layers_ignore_dev_and_build_deps`, `layers_do_not_descend_into_wgpu`
  (oxnote-canvas -> wgpu -> windows passes), `layers_flag_wgpu_outside_canvas` (oxnote-editor -> wgpu fails).
  Integration: `layers` on the real workspace passes.
- [ ] **Step 2: run, expect FAIL. Step 3: implement** per spec (core list and banned list as consts).
- [ ] **Step 4:** lints; `cargo xtask ci` passes on Linux and `cargo clippy --target x86_64-pc-windows-msvc` is not
  possible on rdev, so make the allow attributes `cfg`-independent and rely on CI's Windows job.
- [ ] **Step 5: commit** `feat: check crate layering and deny unsafe outside the desktop ffi (M11-3)`; push; watch CI
  (`gh run watch --exit-status`) because Windows-only `unsafe` is only compiled there.

### Task 5: No panics on untrusted bytes (M11-3, part 3)

**Files:**
- Modify: `crates/oxnote-import-one/src/lib.rs` (crate attr), `crates/oxnote-pdf/src/lib.rs` (crate attr), the
  `oxnote-store` modules that parse log lines, segments and snapshots (module attr), and the violating sites.

- [ ] **Step 1:** add `#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic,
  clippy::indexing_slicing))]` at the three places; run clippy to list violations.
- [ ] **Step 2:** fix each: `get`/`?`/error variants; provably-bounded indexing may keep
  `#[expect(clippy::indexing_slicing, reason = "<invariant>")]`. Behaviour must not change except panics becoming
  errors.
- [ ] **Step 3: tests:** for every `expect`/`panic` site you turn into an error reachable from input bytes, a test
  feeding the bad input (truncated segment, malformed log line, truncated PDF) asserting `Err`, not a panic. Existing
  suites and the harness fast tier (`dotnet run --project tools/onenote-harness -- run` if dotnet is present, else
  note it) must still pass.
- [ ] **Step 4:** no planted-violation test here: clippy with `-D warnings` is the check and fails on any new
  `unwrap` in these modules (ruling in the ledger). Name in the commit body the store modules covered.
- [ ] **Step 5: commit** `refactor: deny panics on untrusted bytes in importer, store reader and pdf (M11-3)`; push.

### Task 6: Hooks, commit messages, spelling, coverage, CI gate job (M11-3, part 4; approved tools)

**Files:**
- Create: `xtask/src/commit_msg.rs`, `.githooks/pre-commit`, `.githooks/commit-msg`, `_typos.toml`
- Modify: `xtask/src/main.rs` (`commit-msg <file>`, `pre-commit`, `hooks`, `spell`, `coverage`),
  `.github/workflows/ci.yml` (`gate` job, `coverage` job), `README.md`, `CLAUDE.md` (hooks are opt-in:
  `cargo xtask hooks`), roadmap M11-3 status

**Interfaces:**
- Produces: `commit_msg::check(subject: &str) -> Result<(), String>`.

- [ ] **Step 1: tests:** `commit_msg_accepts` (`feat: x`, `fix(store): y (M6-1)`, `refactor!: z`, `Merge branch 'a'`,
  `fixup! feat: x`, `Revert "feat: x"`), `commit_msg_rejects` (`Update stuff`, `feat:`, `feat: x.`, `wip: x`,
  a 101-char subject, `Feat: x`).
- [ ] **Step 2: run, expect FAIL. Step 3: implement**; hooks are POSIX sh calling `cargo xtask pre-commit` and
  `cargo xtask commit-msg "$1"`; `hooks` sets `core.hooksPath=.githooks`.
- [ ] **Step 4:** `spell` with `typos` (install locally with `cargo install typos-cli --locked` into `~/.cargo/bin`
  on rdev to run it once); fix real typos, whitelist true words in `_typos.toml`; exclude `testdata/`, `fuzz/corpus`,
  `*.lock`, binaries.
- [ ] **Step 5:** CI `gate` job (always runs, no `needs: changes` condition): install typos via pinned
  `taiki-e/install-action` (`tool: typos-cli`), run `cargo xtask text`, `private-names` (env
  `OXNOTE_PRIVATE_NAMES: ${{ secrets.OXNOTE_PRIVATE_NAMES }}`), `layers`, `spell`, and `commit-msg` over the range
  per spec. `coverage` job: push to main only, Rust-changes only, `continue-on-error: true`, install
  `cargo-llvm-cov` via the same action, `cargo llvm-cov --workspace --locked --lcov --output-path lcov.info` and
  `--summary-only` into `$GITHUB_STEP_SUMMARY`, upload `lcov.info`. Make the existing rust/msrv/desktop-linux jobs
  call the same flags as `xtask ci` (they may keep calling cargo directly).
- [ ] **Step 6: verify:** push, `gh run watch --exit-status` green incl. gate; coverage summary present.
- [ ] **Step 7: commit** `feat: add opt-in git hooks, commit message, spelling and coverage checks (M11-3)`; push.

### Task 7: Release workflow (M11-1, part 2)

**Files:**
- Create: `.github/workflows/release.yml`
- Modify: `README.md` (how to run and verify a release build)

- [ ] **Step 1:** workflow per spec (inputs `publish`, `tag`; jobs `windows`, `linux` (apt packages as
  desktop-linux, `--features linux-gui`), `web`, `sums` (download all, `sha256sum` -> `SHA256SUMS`, attest every zip
  with pinned `actions/attest-build-provenance`), `publish` (`if: inputs.publish`, verifies sums, `gh release create
  "$TAG" --target "$GITHUB_SHA"` with the zips and `SHA256SUMS`)). Pinned SHAs, timeouts, least-privilege per job,
  `--locked`, `OXNOTE_BUILD_COMMIT` not needed (checkout has `.git`).
- [ ] **Step 2: verify:** `gh workflow run release.yml -f publish=false`, `gh run watch --exit-status`, download
  the Windows zip and `gh attestation verify <zip> -R anweisen/oxnote` passes; unzip the Linux zip and
  `./oxnote --version` shows the run's commit. Write the run id and Windows artifact name into the report.
- [ ] **Step 3: commit** `ci: add release workflow with checksums and provenance (M11-1)`; push. Leave M11-1 `in
  progress` (Windows check pending).

### Task 8: Golden negative controls (M11-4)

**Files:**
- Modify: `crates/oxnote-canvas/tests/golden.rs`, roadmap M11-4 status

**Interfaces:**
- Produces (test-local): `fn shifted(rgba: &[u8], w: u32, h: u32) -> Vec<u8>`, `fn aliased(rgba, w, h, bg: [u8;4])
  -> Vec<u8>`, `struct Tolerance { channel: u8, max_mismatch: f64 }`, `fn check_with(name, size, rgba, tol)`,
  `fn assert_rejected(name, size, wrong_rgba, tol)` (computes the same mismatch as `check` against the golden and
  asserts it exceeds `tol`).

- [ ] **Step 1:** for every PNG-backed golden test add the shifted and aliased controls, and the 1.5x-width re-render
  for ink, page_header, anchored_zoomed, fixture_page; run (llvmpipe: `OXNOTE_REQUIRE_GPU=1 cargo test -p
  oxnote-canvas --test golden`).
- [ ] **Step 2:** for any control that passes the comparison, tighten that family's `Tolerance` or add the line-profile
  check (spec) until the control fails and the real render still passes. Record per family which control needed what
  in the report.
- [ ] **Step 3:** no golden PNG rewrite unless needed (then say why in the commit body).
- [ ] **Step 4: verify** locally on llvmpipe and in CI (`gh run watch --exit-status`).
- [ ] **Step 5: commit** `test: add negative controls to canvas goldens (M11-4)`; push.

### Task 9: Automation channel (M11-5, part 1)

**Files:**
- Create: `crates/oxnote-desktop/src/automation/{mod.rs,protocol.rs,server.rs}`
- Modify: `crates/oxnote-desktop/src/main.rs` (`--automation <info-file>`, USAGE), `src/app.rs` (command execution on
  the main thread), `src/stats.rs` if needed, `crates/oxnote-desktop/Cargo.toml` (serde, serde_json, uuid if missing:
  all approved)

**Interfaces:**
- Produces: `protocol::Request` (serde enum tagged by `cmd`: `Open{path}`, `Page{index}`, `Tool{name}`,
  `Pointer{kind, phase, samples: Vec<WireSample>}`, `WaitIdle`, `Screenshot{path}`, `Stats`, `Quit`),
  `WireSample { x: f32, y: f32, pressure: f32, tilt_x: f32, tilt_y: f32, t_ms: f64 }`,
  `protocol::Response` serialising to `{"ok":true,...}` / `{"ok":false,"error":"..."}`;
  `server::Server::start(info_file: &Path) -> io::Result<(Server, Receiver<(Request, Sender<Response>)>)>`
  (binds 127.0.0.1:0 only, token `Uuid::new_v4().simple()`, info file created new with 0600 on unix, removed on drop);
  `server::authenticate(line: &str, token: &str) -> bool`.

- [ ] **Step 1: tests** (unit, no GUI): `parses_every_command`, `rejects_unknown_command_as_error_response`,
  `pointer_samples_roundtrip`, `wrong_token_unauthorized`, `three_failures_stop_accepting`, `binds_loopback_only`
  (local_addr is 127.0.0.1), `info_file_mode_0600` (unix), `info_file_removed_on_drop`, and a socket test that sends
  token + `{"cmd":"stats"}` through a stub executor.
- [ ] **Step 2: run, expect FAIL. Step 3: implement** per spec: listener thread; requests forwarded to the GPUI main
  thread (poll the receiver from the app's existing tick/timer); `pointer` converts to `oxnote_ink::Sample` +
  `PointerKind` and goes through the same `InputRouter` path as `PenEvent`s; `screenshot` renders the current view
  offscreen with `oxnote-canvas` and writes PNG (the `image` crate is approved); `stats` returns the existing
  `stats.rs` p50/p95/max plus counts; `wait_idle` answers once no work is pending (define "pending" as the app
  already tracks it; document in the report); `quit` exits cleanly.
- [ ] **Step 4: verify:** `cargo test -p oxnote-desktop --features linux-gui`, clippy for `linux-gui`, `cargo xtask ci`.
- [ ] **Step 5: commit** `feat: add opt-in automation channel to the desktop app (M11-5)`; push; watch CI (Windows job
  compiles the Windows path).

### Task 10: Automation channel CI test under Xvfb (M11-5, part 2)

**Files:**
- Create: `crates/oxnote-desktop/tests/automation.rs`
- Modify: `.github/workflows/ci.yml` (desktop-linux: `xvfb`, `mesa-vulkan-drivers`, run the test under `xvfb-run -a`),
  possibly `crates/oxnote-desktop/src/main.rs` + `app.rs` (`--headless`, only if needed per the spec ruling), roadmap
  M11-5 status, `README.md` Tests and CI

**Interfaces:**
- Consumes: Task 9 protocol and `--automation`.

- [ ] **Step 1: spike:** in CI (a commit that adds the job steps), start the app under `xvfb-run -a` with
  `--automation` and send `stats` + `quit`. If GPUI fails to start, implement `--headless` per spec and use it. Record
  the result in the report.
- [ ] **Step 2: tests** (`#[ignore]` unless env `OXNOTE_GUI_TEST=1`, which the CI step sets):
  `draws_a_stroke_through_the_channel` (copy a small fixture notebook built with `oxnote import
  testdata/onenote-rs/"New Section 1.one"` into a temp dir, start the binary from `env!("CARGO_BIN_EXE_oxnote-desktop")`,
  wait for the info file, auth, `tool pen`, `pointer` down/move x10/up with pressure 0.5, `wait_idle`, `quit`, wait
  for exit 0, open the store with `oxnote-store` and assert exactly one more stroke than before);
  `wrong_token_is_refused` (wrong token -> unauthorized + closed; correct token on a new connection works; after three
  wrong attempts a correct one is refused).
- [ ] **Step 3: verify** in CI (`gh run watch --exit-status`) and locally under Xvfb if the rdev GUI image is usable
  (`~/memory/projects/anweisen/oxnote/rdev-gui-testing.md` describes it; optional).
- [ ] **Step 4: commit** `test: drive the desktop app through the automation channel in ci (M11-5)`; push. Set
  M11-5 done once CI is green.
