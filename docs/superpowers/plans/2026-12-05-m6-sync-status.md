# M6 Sync Status Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Partially synced notebook folders open without errors and a structured sync status (devices, missing
assets, unreadable files, placeholders, resolved conflicts) is shown in the CLI, the desktop app and the web app.

**Architecture:** All detection lives in `oxnote-store`: the read path records unreadable files and cloud placeholders
instead of failing, a `seen` frontier in the log envelope lets replay tell concurrent from sequential edits, and
`Store::sync_status()` returns one `SyncStatus` value with its own display lines. The shells only render
`SyncStatus::summary()` and `SyncStatus::lines()`.

**Tech Stack:** Rust (`oxnote-store`, `oxnote-cli`, `oxnote-desktop` on GPUI, `oxnote-web` on wasm32), plain JS,
Playwright 1.65.0 (test tooling).

**Spec:** `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md` (decisions, API, exact rules); format and
merge rules: `docs/superpowers/specs/2026-12-04-m2-store-design.md`. Repo rules: `CLAUDE.md`.

## Global Constraints

- No new dependencies (yrs, serde, serde_json, uuid, thiserror are already in `oxnote-store`).
- Folder format stays `{"format":1}`; `seen` is optional and omitted when absent
  (`#[serde(default, skip_serializing_if = "Option::is_none")]`); logs written before it must load unchanged.
- Placeholder names exactly: `.<name>.icloud` where `<name>` is a segment name (`\d{8}\.jsonl`) in `log/<device>/` or
  a 64-hex asset name in `assets/<h0h1>/`. Other dot files stay ignored.
- Unreadable = any `io::Error` other than `NotFound` on `list`, `len` or `read_from` of a log folder, segment or asset.
  It never fails `open` or `refresh`; `oxnote.json` errors still fail `open`.
- Missing asset check compares file length with `Asset.size`; it never hashes.
- Conflicts: kinds `overwritten`, `delete_won`, `text_merged`; at most 200 kept, newest first, plus `conflict_count`;
  the concurrency rule is the spec's (latest `seen` at or before the op's seq; Lamport fallback
  `B.clock <= A.clock`; otherwise not reported).
- Display copy (exact): summary `in sync (1 device)` or `in sync (N devices)` when `problems() == 0`, else `N sync problems`; with conflicts
  appended as `, M merged` (e.g. `in sync (2 devices), 3 merged`). `problems()` = missing assets + unreadable files +
  placeholders + seq gaps + torn + broken segments. Line texts are fixed in Task 2.
- Relay, iOS file coordination (M7), garbage collection and refresh on the web are out of scope.
- MSRV 1.95; `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace`,
  `cargo build --target wasm32-unknown-unknown -p oxnote-store -p oxnote-web` pass after every task; CI job `web`
  stays green.
- Every task ships its tests and updates README "Tests and CI" when it adds a test kind.
- Style: 2 spaces, 120 columns, no em dashes anywhere, minimal comments. No private notebook names or machine paths in
  repo files.
- Commits on `main`, `git pull --rebase` then push right after each commit; Conventional Commits subject, blank line,
  trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. A device that never refreshed (offline from the start) edits the same title as another: its first batch carries
   `seen: {}`, so the overwrite is reported as a conflict even though its Lamport clock is higher. Test in Task 3.
2. A segment that was unreadable at open becomes readable later and holds ops that sort before already applied ones:
   refresh must do a full replay (existing rule) and drop the unreadable entry. Test in Task 1.
3. A placeholder next to the real file (sync client finished the download but left the stub for a moment): the real
   file wins, no placeholder is reported. Test in Task 1.
4. Two installations sharing a device id write different `seen` maps for the same seq range: replay must not panic
   and must keep the first copy, as for ops. Test in Task 3.
5. Desktop with the sync panel open on a notebook with thousands of assets: status every 2 s must stay cheap (length
   checks only); measure `sync_status()` on the largest testdata notebook and note the time in the task report.
   Task 4.

## Verification on a Linux dev machine

`export PATH=$HOME/.cargo/bin:$PATH`, then the cargo commands above. Desktop GUI checks run under Xvfb in the docker
image `oxnote-gui-dev` (helpers `gui.sh`, `e2e/act.sh`, `e2e/run.sh` from the maintainer's GUI testing notes; dind
needs `DOCKER_HOST=tcp://127.0.0.1:2376` and `--dns 1.1.1.1`; test data must sit under the home directory the image
mounts). Build there with `cargo build -p oxnote-desktop --features linux-gui`; `act.sh <notebook> <outdir>
<actions>` drives the app with xdotool lines and `shot NAME` screenshots. The web test runs in
`mcr.microsoft.com/playwright:v1.65.0-noble` exactly as in `docs/superpowers/plans/2026-12-05-m8-web.md`
(Verification on a Linux dev machine).

---

### Task 1: Unreadable files and cloud placeholders never fail open

**Files:**
- Modify: `crates/oxnote-store/src/store.rs` (`read_new`, `read_segment`, `init_own_log`, `warnings`)
- Create: `crates/oxnote-store/tests/partial.rs`
- Modify: `crates/oxnote-store/tests/common/mod.rs` (test storage wrapper)

**Interfaces:**
- Produces (crate-internal, used by Task 2): `Store` keeps `unreadable: BTreeMap<String, String>` (path -> error
  text) and `placeholders: BTreeSet<String>` (the path the real file would have, e.g. `log/<device>/00000003.jsonl`),
  both rebuilt on every `read_new`; `fn placeholder_target(dir: &str, name: &str) -> Option<String>` (free function,
  `None` unless `name` is `.<segment or 64 hex>.icloud`).
- Produces in `tests/common/mod.rs`: `pub struct Flaky { pub inner: MemoryStorage, pub fail: BTreeSet<String> }`
  implementing `Storage`, returning `io::Error::other("unavailable offline")` for `list`, `len`, `read_from` on any
  path in `fail`, otherwise forwarding.
- `warnings()` gains one entry per unreadable path (`"<error>, will retry"`) and per placeholder
  (`"not downloaded yet (cloud placeholder)"`).

- [ ] **Step 1: Failing tests** in `tests/partial.rs`:
  `unreadable_segment_is_skipped_and_heals` (device B's `00000000.jsonl` in `fail`: `Store::open` succeeds, A's ops
  are there, B's are not, a warning names the path; remove it from `fail`, `refresh()` brings B's ops and the warning
  is gone), `unreadable_log_folder_is_skipped` (`log/<B>` in `fail`), `unreadable_segment_sorting_early_replays`
  (B's ops have lower clocks than applied ones; after healing, the notebook equals a fresh open),
  `placeholder_for_last_segment_is_reported` (`log/<B>/.00000001.jsonl.icloud` with `00000000.jsonl` present: warning
  for `log/<B>/00000001.jsonl`, no seq gap warning), `placeholder_beside_real_file_is_ignored`,
  `asset_placeholder_is_not_an_asset` (`assets/ab/.<hex>.icloud` never read, `asset_bytes` is `None`),
  `own_log_unreadable_starts_a_new_segment` (this device's newest segment unreadable: the next `apply` writes the
  next segment number, never appends to the unreadable one).
- [ ] **Step 2:** `cargo test -p oxnote-store --test partial` fails.
- [ ] **Step 3: Implement** in `store.rs`: errors other than `NotFound` from storage calls in the read path go into
  `unreadable` and the item is skipped; listing a log folder also collects placeholders via `placeholder_target`;
  `init_own_log` treats an unreadable own segment as damaged.
- [ ] **Step 4:** `cargo test -p oxnote-store` passes (all existing tests unchanged), fuzz target `replay_segment`
  still builds (`cargo check --manifest-path fuzz/Cargo.toml` if nightly is not available, else `cargo +nightly fuzz
  build replay_segment`).
- [ ] **Step 5: Commit and push.** `feat(store): skip unreadable files and cloud placeholders instead of failing`

### Task 2: `SyncStatus` from the store and `oxnote status`

**Files:**
- Create: `crates/oxnote-store/src/status.rs`
- Modify: `crates/oxnote-store/src/lib.rs` (exports), `crates/oxnote-store/src/store.rs` (per-device last envelope)
- Modify: `crates/oxnote-cli/src/main.rs` (subcommand `Status { path: PathBuf }`)
- Test: `crates/oxnote-store/tests/partial.rs`, `crates/oxnote-cli/tests/store_cli.rs`

**Interfaces:**
- Consumes: Task 1's `unreadable` and `placeholders`; existing `SeqSet::gaps`, segment `torn`/`broken`.
- Produces: the types and methods in the spec's API block, exactly as named there (`SyncStatus`, `DeviceStatus`,
  `MissingAsset`, `AssetProblem`, `Unreadable`, `Conflict`, `ConflictKind`, `StatusLine`, `Level`,
  `Store::sync_status`, `SyncStatus::{problems, summary, lines}`). In this task `conflicts` is always empty and
  `conflict_count` 0 (Task 3 fills them). `Store` records per device the envelope with the highest seq read
  (`seq`, `clock`, `time`).
- Line copy (exact, one line each, in this order):
  `this device: N ops, last seq S` / `device <first 8 hex of uuid>: N ops, last seq S` (Level Ok; `no ops` when
  none); `device <8 hex>: operations A to B missing` (Problem); `<path>: not downloaded yet` (Problem, placeholders of
  segments and assets); `<path>: last line incomplete, still syncing` (Problem); `<path>: unreadable from line L`
  (Problem); `<path>: cannot be read: <error>` (Problem); `asset <path>: missing` / `: not downloaded yet` /
  `: incomplete (<have> of <want> bytes)` (Problem); conflicts (Info, Task 3).

- [ ] **Step 1: Failing tests** in `tests/partial.rs`: `status_of_a_clean_two_device_folder` (summary
  `in sync (2 devices)`, two device lines, `problems() == 0`), `status_lists_missing_incomplete_and_placeholder_assets`
  (three assets: file removed, truncated by 1 byte, replaced by `.<hex>.icloud`; problems 3, exact line texts),
  `status_counts_gaps_torn_and_unreadable` (summary `3 sync problems`), `status_serializes_to_json`
  (`serde_json::to_value(&status)` has keys `devices`, `missing_assets`, `unreadable`, `conflicts`). In
  `store_cli.rs`: `status_reports_a_removed_asset_and_a_torn_segment` (import with `--device`, remove one asset file,
  append half a line to the log: output contains `2 sync problems` and both paths; exit code 0).
- [ ] **Step 2:** the new tests fail.
- [ ] **Step 3: Implement** `status.rs` and the CLI subcommand (prints `summary()` then `lines()` one per line).
- [ ] **Step 4:** `cargo test -p oxnote-store -p oxnote-cli` passes; README "Tests and CI" store row mentions sync
  status, CLI usage lists `status`.
- [ ] **Step 5: Commit and push.** `feat(store): structured sync status and oxnote status`

### Task 3: `seen` frontier and resolved conflicts

**Files:**
- Modify: `crates/oxnote-store/src/op.rs` (`Envelope.seen`), `crates/oxnote-store/src/store.rs` (write `seen`, feed
  the tracker in `apply_sorted`), `crates/oxnote-store/src/status.rs` (fill conflicts, Info lines)
- Create: `crates/oxnote-store/src/conflict.rs` (`ConflictTracker`)
- Modify: `docs/superpowers/specs/2026-12-04-m2-store-design.md` (envelope field `seen` and the conflict report
  under "Operation log")
- Test: `crates/oxnote-store/tests/conflicts.rs`, `crates/oxnote-store/tests/convergence.rs`

**Interfaces:**
- Produces: `Envelope { ..., pub seen: Option<BTreeMap<Uuid, u64>> }`.
- Produces in `conflict.rs`: `pub(crate) struct ConflictTracker` with `fn observe(&mut self, key: OrderKey, seen:
  Option<&BTreeMap<Uuid, u64>>, op: &Op, state: &State)` called before `state.apply(op)`, `fn conflicts(&self) ->
  &VecDeque<Conflict>` (newest first, capped at 200), `fn count(&self) -> u64`, `fn last_seen_of(&self, device:
  Uuid) -> Option<&BTreeMap<Uuid, u64>>` (Store uses it at open to know what it wrote last). It records writers of
  `update_*`/`set_notebook` fields (field names as in the op JSON, e.g. `title`, `position`), deletes and
  `text_update`s as `(Uuid, field) -> OrderKey`; creates are not recorded. `NewOp` carries the `seen` of its
  envelope. A full replay resets the tracker.
- `Conflict.item` is the id the op names (notebook id for `set_notebook`); `winner` is the op later in total order.
- Info line copy: `<kind text> on <item 8 hex>[ <field>]: device <winner 8 hex> over device <loser 8 hex>`, kind text
  `edited on two devices, later edit kept` / `edit lost to a delete` / `typed on two devices, merged`; and when
  `conflict_count` > 200: `and N earlier`.

- [ ] **Step 1: Failing tests** in `conflicts.rs`: `concurrent_title_edits_report_one_overwrite` (A and B rename a
  page without syncing in between, then sync both ways: each store reports one `Overwritten` with field `title`,
  same winner and loser), `sequential_edits_across_devices_are_no_conflict` (A renames, sync to B, B renames:
  none), `offline_device_with_higher_clock_still_conflicts` (B makes 50 other ops first, Review Focus 1),
  `edit_on_concurrently_deleted_page_is_delete_won`, `concurrent_typing_is_text_merged`,
  `old_logs_without_seen_use_the_lamport_rule` (hand-written segments without `seen`: equal clocks report, higher
  clock of the overwriting op does not), `seen_is_written_once_per_change` (two `apply` batches without a refresh in
  between: only the first envelope has `seen`; after a refresh with new ops the next batch has it again),
  `shared_device_id_with_different_seen_keeps_first` (no panic, first copy wins). In `convergence.rs`: after full
  exchange, opening every replica from scratch gives equal `sync_status().conflicts`.
- [ ] **Step 2:** the new tests fail.
- [ ] **Step 3: Implement** `Envelope.seen`, writing it in `Store::apply` (frontier = max applied seq per other
  device), `ConflictTracker`, and the status lines.
- [ ] **Step 4:** `cargo test -p oxnote-store` passes; `cargo test -p oxnote-cli` (probe snapshots unchanged: `seen`
  is not part of the notebook); fuzz target `replay_segment` builds; the m2 spec documents `seen`.
- [ ] **Step 5: Commit and push.** `feat(store): report conflicts resolved by last writer wins and text merges`

### Task 4: Sync panel in the desktop app

**Files:**
- Modify: `crates/oxnote-desktop/src/app.rs` (header button, panel column, recompute points)
- Create: `crates/oxnote-desktop/src/sync_panel.rs` (GPUI-free row model, tested)
- Modify: `crates/oxnote-desktop/src/main.rs` (module)

**Interfaces:**
- Consumes: `Store::sync_status`, `SyncStatus::{summary, lines, problems}`, `Level`; the editor's store through
  `Editor::store()`.
- Produces in `sync_panel.rs`: `pub struct PanelRow { pub text: String, pub color: u32 }` and `pub fn rows(status:
  &SyncStatus) -> Vec<PanelRow>` (colors: Ok `0x9aa0aa`, Info `0xe6e6e6`, Problem `0xe5a50a`); `pub fn label(status:
  Option<&SyncStatus>) -> String` (`Sync: <summary>`, `Sync: read-only` for OneNote imports).
- App: `sync: Option<SyncStatus>`, `sync_open: bool`. Recompute on load, after `refresh()` returned `n > 0`, and on
  every poll while `sync_open`. The panel is a 320 px column right of the canvas inside the main flex row (not an
  overlay), scrollable, rows from `rows()`.

- [ ] **Step 1: Failing tests** in `sync_panel.rs`: `problem_rows_are_highlighted`, `label_of_a_clean_folder`
  (`Sync: in sync (1 device)`), `label_of_a_onenote_import`.
- [ ] **Step 2:** `cargo test -p oxnote-desktop sync_panel` fails.
- [ ] **Step 3: Implement** the module and the app wiring.
- [ ] **Step 4: GUI check under Xvfb** (image `oxnote-gui-dev`, `--features linux-gui`): make a notebook with the CLI
  (`oxnote import` of a `testdata/onenote-rs` section, `--device` fixed), delete one asset file and append half a line
  to the log, run `act.sh` with lines: `wait 8`, a click on the `Sync` button (`mousemove X Y`, `click 1`), `wait 2`,
  `shot sync`. The screenshot shows the panel with `2 sync problems`, the asset line and the torn segment line, and
  the canvas still draws beside it. Report the screenshot path (outside the repo) and the measured `sync_status()`
  time for the largest testdata notebook (Review Focus 5).
- [ ] **Step 5:** cargo fmt, clippy, tests pass (the desktop crate's non-GUI tests run without the feature).
- [ ] **Step 6: Commit and push.** `feat(desktop): sync status panel`

### Task 5: Sync status on the web

**Files:**
- Modify: `crates/oxnote-web/src/notebook.rs` (`Opened::sync_status`, unreadable files from the page),
  `crates/oxnote-web/src/viewer.rs`, `web/index.html`, `web/main.js`, `web/test/smoke.js`

**Interfaces:**
- Produces in `notebook.rs`: `impl Opened { pub fn sync_status(&self) -> Option<SyncStatus> }` (`None` for OneNote
  imports) and `open_files` gains `unreadable: Vec<(String, String)>` (path, error), merged into the status as
  `Unreadable` entries with the notebook root stripped.
- Produces on `Viewer`: `add_unreadable(path: String, error: String)`; `sync_status() -> Option<String>` (JSON of
  `{summary, problems, lines: [{level, text}]}`).
- Page: `open()` reads each file in a `try`; a failing `arrayBuffer()` goes to `add_unreadable` instead of aborting.
  A `Sync` header button showing the summary opens a side panel (`<aside id="sync">`) listing the lines; problem lines
  get a warning color.

- [ ] **Step 1: Failing native tests** in `notebook.rs`: `sync_status_of_a_folder_with_a_missing_asset` (one
  problem, line names the asset), `unreadable_files_from_the_page_are_listed` (path relative to the notebook root),
  `onenote_import_has_no_sync_status`.
- [ ] **Step 2:** `cargo test -p oxnote-web` fails.
- [ ] **Step 3: Implement** Rust side and page.
- [ ] **Step 4: Browser test:** a copy of the test notebook with one asset file left out, a
  `log/<uuid>/.00000001.jsonl.icloud` stub added and one file whose `File` read rejects (in the `fs-stub.js` folder
  from the M8 plan, a file handle whose `getFile()` returns a `File` subclass with a rejecting `arrayBuffer`). Checks:
  the notebook opens, the `Sync` button reads `3 sync problems`, the panel lists the three paths, no page errors.
- [ ] **Step 5: Verify** cargo tests, wasm build, browser test in the Playwright image (all `ok`).
- [ ] **Step 6: Commit and push.** `feat(web): sync status panel`

### Task 6: Docs and closing M6

**Files:**
- Modify: `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md` (status done, any decision changed during the
  work), `docs/superpowers/specs/2026-12-04-m2-store-design.md` ("Out of scope for M2" points at the M6 spec),
  `README.md` (Tests and CI rows:
  partial folders, sync status, conflicts; CLI `status`), `CLAUDE.md` (files table: `m6-sync-status.md`, read when
  touching sync status, placeholders, conflicts; Decisions: one line for `seen` and conflict reporting)

- [ ] **Step 1:** Update the docs; no em dashes, no machine paths.
- [ ] **Step 2: Closing criteria** with evidence in the report: CI green on the last commit (`gh run list --branch
  main --limit 5`); every spec Tests bullet has a test; milestone text items are covered or listed as out of scope
  (relay, iOS file coordination in M7).
- [ ] **Step 3: Commit and push.** `docs(store): close m6`
- [ ] **Step 4:** Close milestone 6 after CI is green: set M6 to `closed` in
  `docs/superpowers/milestones/m6-sync-status.md` and `docs/superpowers/roadmap.md`. The milestone goal names
  "Evaluate Automerge vs Loro": answered by `docs/research/text-crdt.md` (Yrs chosen); say so in the closing report.

## Needs user approval

None. The `seen` envelope field is a backward compatible format addition decided in the spec; flag it to the user in
the milestone report.
