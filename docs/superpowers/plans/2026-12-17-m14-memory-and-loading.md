# M14 Memory and Loading Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** opening and scrolling through a large real notebook (P2: 105 pages, 179,806 blocks, 17.37 M ink points, 464
assets) stays under **300 MB** steady RAM on Windows (down from 2,406 - 3,106 MB), with warm open faster than today,
no scroll/fling frame over **16.7 ms p99**, no empty holes during flinging, zero M10 latency regressions, and full
sync folder format compatibility (`FOLDER_FORMAT = 1`).

**Architecture:** compact canonical ink storage (`StrokePoints`, 10 B/pt) and a lightweight `NotebookIndex` (< 100 KiB)
eliminate redundant copies across desktop, CLI, and web; a page-lazy `Store` backed by a crash-safe copy-on-write
binary page-partitioned local cache (`SNAPSHOT_FORMAT = 4`, zero new deps) keeps only the active page and 1-2
prefetched neighbours in RAM; `oxnote-canvas` drops CPU `Scene::shapes` after upload, builds tiled Level 0 ink directly
into compact `packed` spatial GPU tiles with always-resident scissor-clipped Level 1 fallback in global stroke order,
streams images on demand at the displayed mip tier with separate CPU (16 MiB) and GPU (64 MiB) LRU caches, skips PDF
printout previews when PDF tiles are active, caps PDF tiles (48 MiB, 16 MiB page-switch trim) and open `hayro` PDFs
(32 MiB), and prefetches along scroll velocity; web loads assets lazily after `async_images` is live;
`oxnote-import-one` streams assets straight to disk via `AssetSink`.

**Tech Stack:** Rust (MSRV 1.95, `unsafe_code = "deny"`), wgpu 30, GPUI (git pin), `windows` crate (Win32 memory
counters on Windows only), `hayro` 0.10, `yrs` 0.28, wasm-bindgen + `web/main.js`, Playwright CDP
(`web/test/smoke.js`), goldens on llvmpipe, bench on Intel iGPU, Xvfb + Mesa for desktop GUI tests. **Zero new
dependencies.**

**Spec:** `docs/superpowers/specs/2026-12-17-m14-memory-and-loading-design.md` (binding; its constants and budgets are
copied below where a task needs them).

## Global Constraints

- Work on `main`, no worktree; push every commit right away (`git push origin main`; a change under
  `.github/workflows/` over SSH: `git push git@github.com:anweisen/oxnote.git main`). Another agent may work in the
  same checkout: stage only your files, `git pull --rebase` before pushing.
- `export PATH=$HOME/.cargo/bin:$PATH`, then `cargo xtask ci` green before every commit.
- Commit subject: Conventional Commits ending with `(M14-1)`, e.g. `perf(store): page-lazy store and v4 binary local
  cache (M14-1)`; a blank line, then the trailer lines the supervisor gives (`Co-Authored-By:` and `Claude-Session:` /
  `Agent-Session:`).
- **No new dependencies** (crates or npm) without the user's OK: stop with NEEDS_CONTEXT.
- **Sync folder format (`FOLDER_FORMAT = 1`) stays 100 % compatible.** Only the local cache (`SNAPSHOT_FORMAT` 3 -> 4)
  may break; older v3 caches are ignored with a warning and rebuilt automatically.
- Every change ships tests; a bug fix gets a regression test that fails without it. Every existing llvmpipe golden
  stays byte-identical.
- **No private sample names (P1, P2 only), machine names, or account names** in the repo or commit messages.
- `.editorconfig` + rustfmt (2 spaces, 120 cols), no em dashes, no curly quotes, minimal comments.
- Desktop GUI tests: `crates/oxnote-desktop/tests/automation.rs` style (`#[cfg_attr(not(gui_test), ignore = ...)]`),
  run locally with `OXNOTE_GUI_TEST=1 xvfb-run -a cargo test -p oxnote-desktop --features linux-gui`.
- Web tests: `web/test/smoke.js` (CI job builds the wasm and runs `node smoke.js`); locally as in `README.md`.
- Bench (Intel iGPU, release): `WGPU_BACKEND=vulkan WGPU_ADAPTER_NAME=intel cargo run --release -q -p oxnote-canvas
  --example bench -- --synthetic-large` and `--memory`, 3 runs, numbers to the report.
- Item status changes in `docs/superpowers/milestones/m14-memory-and-loading.md` in the commit that does the work.
- Report: full report to the report file you are given; return status (DONE / DONE_WITH_CONCERNS / NEEDS_CONTEXT /
  BLOCKED), commits, one-line test summary, concerns. No subagents.
- Implementer: each task names `opus` (Claude Opus on Claude Code) or `neon` (Gemini 4 Neon on Antigravity, only for
  contained, fully specified tasks). Plan review and its disposition:
  `.superpowers/sdd/2026-12-17-m14-memory/plan-review.md` (local, gitignored).

## Review Focus

1. **Crash-safe v4 cache, M6 `DeleteWon` parity, and undo/redo on evicted pages:** copy-on-write
   `pages/<id>.<hash16>.bin` verified against `index.bin` `page_hashes`, `staged/` spills for dirty evictions,
   `(BlockId, PageId)` retained in `blocks.<hash16>.bin` across `DeletePage`, `page_last_write` recomputed on
   `DeleteBlock`, and `Editor::undo`/`redo` loading evicted pages: Task 3
   `corrupt_page_cache_rebuilds_from_logs`, `dirty_evicted_page_survives_before_write_snapshot`,
   `delete_page_conflict_after_snapshot_reopen_with_deleted_block`,
   `op_on_block_of_deleted_page_after_snapshot_reopen`, `undo_redo_across_evicted_page`.
2. **Spatial Level 0 ink tiles vs `owners.rs`, z-order, `lift_survives_set_prepared`, and Level 1 global order:**
   separate `Cmd::Shapes` vs `Cmd::InkTiles`, Level 1 stays in global stroke order (scissor-clipped per missing tile
   for fallback), `Canvas` stores `lifted_strokes` so `lift_survives_set_prepared` works after CPU shapes are dropped,
   and current-frame tiles are protected from LRU eviction: Task 5 `paged_ink_matches_contiguous_exact`,
   `missing_l0_tile_falls_back_to_level_1`, `erased_stroke_stays_hidden_after_tile_eviction`,
   `unlift_restore_matches_after_cpu_shapes_dropped`, existing `lift_survives_set_prepared` and
   `coarse_full_page_close_to_full_detail`.
3. **Async images: zero `rAF` spin, staged upload queue, broken-image placeholder, and PDF preview fallback:**
   `Canvas::is_loading()` stays `false` while `ImageWorker` decodes off-thread, `PageCache` treats
   `pdf_missing || images_missing || ink_loading` as incomplete, `image_failed` draws a grey placeholder, and
   `images_files_pdf` stays byte-identical: Task 6 `pdf_preview_skipped_when_pdf_asset_present`,
   `async_image_draws_thumbnail_until_sharp_arrives`, `failed_image_draws_placeholder`, existing `images_files_pdf`.
4. **Web lazy assets after `async_images` + PDF retry (worker & inline) + `TileCache` trim + velocity sign:**
   `add_asset_meta` registers into `Opened::baseline` (never in `changed_files()`), lazy-unloaded PDFs emit
   `pdf_tile_unavailable` (never `tile_failed`) in both worker and inline modes, `trim_to_thumbnails` is a no-op below
   target without clamping against `self.budget` (preserving `pdf_tiles_survive_cached_frames`), and upward touch pan
   (`dy_px < 0`) yields positive `velocity_pt_per_s.y` extending `prefetch_rect.bottom()`: Task 7
   `lazy_assets_report_sync_status_without_reading_bytes`, `lazy_pdf_retries_without_blacklisting`,
   `navigator_velocity_sign_and_decay`, existing `pdf_tiles_survive_cached_frames`.
5. **CI debug vs release soak separation:** CI `memory_and_scroll_budget` runs fast on 2-vCPU debug lavapipe with
   deterministic page-count/cache-cap/RSS invariants (no 16.7 ms wall-clock flake); release Intel iGPU and Windows
   W3/W5 enforce `memory_and_scroll_full` and `<= 16.7 ms p99`: Tasks 2 and 9.

## Windows tester requests

Sent by the supervisor to the Windows session after the named tasks, on a release build of `main`. Results as
pass/fail per line plus measured MB and ms numbers; no screenshots or names of private pages.

- **W1 P2 cold & warm open (after Task 4).** Open P2 folder cold (delete local cache for P2 first), then close and
  reopen warm. Record: cold open-to-first-page ms, warm open-to-first-page ms, steady Working Set and Private Bytes on
  page #1. Expected: page #1 steady well under 200 MB (vs 2,406 MB baseline), warm open faster than baseline.
- **W2 P2 heavy pages #83, #29, #104 (after Task 6).** Open P2 `--largest` (page #83), then switch to page #29 (7
  large images) and page #104 (15 PDF printouts). Record steady and peak Working Set / Private Bytes on each page.
  Expected: every page under **300 MB** steady; images and PDFs stream in crisply without freezing input or showing
  blank frames once thumbnails load.
- **W3 P2 105-page walk + scroll & fling smoothness (after Task 7 & 9).** Walk all 105 pages of P2, then rapidly scroll
  with wheel and touch-fling up and down across page #83 and page #104. Record: peak MB during walk, steady MB after
  walk, and visual smoothness (any stutters or empty holes). For M14-4 repeat on the affected dense import
  at absolute 30 %, 60 %, 70 %, 80 %, 90 %, 100 % and 125 % zoom. Record scaling and input device. Compare the first
  pass and repeat passes with OneNote. Measure the delay from input to visible motion separately from frame
  duration, including any movement after a middle drag stops. With `--automation`, reset `stats` before
  each pass. Compare `frame_ms` and `input_to_present_ms`. The latter measures from the oldest pending
  input handler to host paint return, excluding time in the native event queue and display scanout. Also run
  `cargo test --release -p oxnote-desktop --test automation memory_and_scroll_full -- --ignored --nocapture`.
  Expected: steady MB after walk under **300 MB** (target ~210 - 265 MB vs 2,772 - 3,106 MB baseline), smooth 60+ fps
  scrolling/flinging (`<= 16.7 ms p99`) with zero holes.
- **W4 P1 multi-section notebook + CLI `import`/`info`/`render` (after Task 8 & 9).** Open P1 folder in desktop and
  walk pages; run `oxnote info` (warm) and `oxnote render --page 83` on P2 and `oxnote import` on P1. Record: P1
  desktop steady MB (< 300 MB), CLI wall times and peak MB vs baseline.
- **W5 M10 regression check + Web Edge check (after Task 9).** Run
  `cargo test --release -p oxnote-desktop --test automation latency_full -- --ignored --nocapture`; verify writing,
  lasso, selection drag, smooth zoom, and touch fling on P2 #83 feel unchanged from M10. Open a multi-page notebook
  folder in Edge web viewer, verify lazy asset loading works for both images and PDFs (worker and `?pdf=inline`),
  pages switch smoothly, and DevTools memory stays bounded without OOM.

---

### Task 1: Compact `StrokePoints`, raw `packed` codec, `NotebookIndex`, and flat `StrokeIndex` (M14-1)

Implementer: opus

**Files:**
- Modify: `crates/oxnote-core/src/ink.rs` (`StrokePoints`, `StrokeExtras`, hand-implemented `PartialEq`, `pub mod
  packed`),
  `crates/oxnote-core/src/asset.rs` (`AssetSource::has_asset`),
  `crates/oxnote-core/src/notebook.rs` (`Notebook::index`),
  `crates/oxnote-core/src/lib.rs` (export `index`, `StrokePoints`, `NotebookIndex`, `PageSummary`, `PageResources`,
  `PageContext`),
  `crates/oxnote-core/src/synthetic.rs`
- Create: `crates/oxnote-core/src/index.rs`
- Modify: `crates/oxnote-store/src/points.rs` (wrap `oxnote_core::ink::packed` with base64url; keep public
  `encode(&[InkPoint]) -> String` and `decode(&str) -> Result<Vec<InkPoint>, PointsError>` intact for
  `fuzz/fuzz_targets/stroke_points.rs`, plus `encode_points(&StrokePoints)` / `decode_points(&str) ->
  Result<StrokePoints, PointsError>` for `compact.rs`),
  `crates/oxnote-store/src/compact.rs`, `crates/oxnote-store/src/store.rs` (`has_asset`)
- Modify: `crates/oxnote-ink/src/index.rs` (flat `pts` arena, `compact()` rebuilding the flat `pts` arena and
  rewriting live `Entry::range`s, `from_strokes` bulk build with `shrink_to_fit`), `crates/oxnote-ink/src/hit.rs`,
  `crates/oxnote-ink/src/curve.rs`, `crates/oxnote-ink/src/builder.rs`
- Modify (compile updates for `Stroke::points: StrokePoints` / `PageContext`):
  `crates/oxnote-canvas/src/lib.rs`, `crates/oxnote-canvas/src/scene.rs`, `crates/oxnote-canvas/src/shape.rs`,
  `crates/oxnote-canvas/src/detail.rs`, `crates/oxnote-canvas/examples/bench.rs`,
  `crates/oxnote-canvas/tests/golden.rs`, `crates/oxnote-export/src/svg.rs`,
  `crates/oxnote-import-one/src/ink.rs`, `crates/oxnote-import-one/tests/fixtures.rs`,
  `crates/oxnote-cli/src/probe.rs`, `crates/oxnote-desktop/src/app.rs`, `crates/oxnote-desktop/src/pen.rs`,
  `crates/oxnote-desktop/tests/automation.rs`, `crates/oxnote-store/tests/*.rs`,
  `crates/oxnote-editor/src/editor.rs`

**Interfaces (produces, used by Tasks 2-9):**
- `oxnote_core::StrokePoints`:
  - Internal layout: `xy: Vec<[f32; 2]>`, `pressure: Option<Vec<u16>>` (`0..=16384` = `quant::pressure_value(q)`,
    `u16::MAX` = `None`), `extras: Option<Box<StrokeExtras>>` (`exact_pressure`, `tilt`, `azimuth`, `t_ms`; `None` when
    all unused).
  - Hand-implemented `PartialEq` compares point-by-point (`self.len() == other.len() && self.iter().eq(other.iter())`)
    so packed `Quant` and `Exact` representations of equal grid values compare equal.
  - Methods: `new()`, `with_capacity(usize)`, `len()`, `is_empty()`, `get(usize) -> Option<InkPoint>`, `first()`,
    `last()`, `iter() -> impl ExactSizeIterator<Item = InkPoint> + '_`, `push(InkPoint)`, `extend(...)`,
    `truncate(usize)`, `clear()`, `set(usize, InkPoint)`, `xy(&self) -> &[[f32; 2]]`, `pressure_at(&self, usize) ->
    Option<f32>`, `has_pressure(&self) -> bool`, `canonicalize(&mut self)`, `translate(&mut self, dx: f32, dy: f32)`,
    `to_vec(&self) -> Vec<InkPoint>`, `heap_bytes(&self) -> usize`.
  - Traits: `Clone, Debug, Default, PartialEq`, `From<Vec<InkPoint>>`, `FromIterator<InkPoint>`, `Serialize`,
    `Deserialize` (JSON array of `InkPoint`, byte-identical to today's model JSON).
  - `Stroke::points` becomes `pub points: StrokePoints` (field name stays `points`).
- `oxnote_core::ink::packed`:
  - `pub enum PackedError { Truncated, Varint, Flags(u8), Value, Trailing(usize) }`
  - `pub fn encode_raw(points: &StrokePoints) -> Vec<u8>`
  - `pub fn decode_raw(bytes: &[u8]) -> Result<StrokePoints, PackedError>` (decodes directly into `xy` + packed `u16`
    `pressure`, zero intermediate `Vec<InkPoint>`).
- `oxnote_core::index`:
  - `NotebookIndex`, `IndexEntry::{ Group(IndexGroup), Section(IndexSection) }`, `PageSummary { id, title, level,
    created_ms, modified_ms, author, background, counts: BlockCounts, ink_points: usize }` with `display_title()`,
    `PageResources { pub assets, pub documents }`, `pub trait PageContext` (`asset`, `document`, default
    `resolve_pdf_page`, `is_pdf_page_removed`), implemented for `Notebook`, `NotebookIndex`, `PageResources`.
    `Canvas::set_page` and `PagePreparer::prepare` take `context: &impl PageContext` (existing `&Notebook` callers
    compile unchanged).
- `AssetSource::has_asset(&self, hash: &ContentHash) -> bool` (default `self.asset_bytes(hash).is_some()`; overridden
  in `MemoryAssetStore` and `Store`).
- `oxnote_ink::StrokeIndex`: flat `pts: Vec<[f32; 3]>` arena, `Entry { key, range: Range<u32>, bounds }`,
  `compact()` rebuilds `pts` from live entries and rewrites every live `Entry::range`, plus
  `pub fn from_strokes<'a>(iter: impl IntoIterator<Item = (K, &'a Stroke, Point)>) -> Self` shrinking cell vectors.

- [ ] **Step 1: failing tests**
  - In `oxnote-core/src/ink.rs`: `stroke_points_roundtrip_all_channels` (every combination of pressure/tilt/azimuth/t_ms
    none/all/some, exact vs canonical, proving `PartialEq` treats `Quant` == `Exact` on grid values),
    `canonical_pressure_stroke_is_ten_bytes_per_point` (10,000 canonical points with pressure -> `heap_bytes() ==
    100_000`, `extras.is_none()`), `packed_raw_roundtrip_and_strict_reject` (mutated, truncated, overlong varint,
    off-grid values rejected cleanly).
  - In `oxnote-core/src/index.rs`: `notebook_index_matches_notebook_tree_and_counts`.
  - In `oxnote-ink/src/index.rs`: `from_strokes_matches_incremental_insert` and `compact_rebuilds_flat_point_arena`
    (insert 200 strokes, remove 150 to trigger `compact()`, assert `pts.len()` equals remaining strokes' point count
    and `hit_segment`/`in_rect`/`bounds` match brute force).
  Run `cargo test -p oxnote-core -p oxnote-ink`: FAIL.
- [ ] **Step 2: implement** `StrokePoints`, `packed`, `index.rs`, `has_asset`, flat `StrokeIndex`, and update all
  workspace callers; verify `fuzz/fuzz_targets/stroke_points.rs` still compiles cleanly (`oxnote_store::points::decode`
  / `encode` signature preserved). Run `cargo test --workspace` and `cargo check -p oxnote-web --target
  wasm32-unknown-unknown`: PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(core): compact StrokePoints, packed codec, NotebookIndex and flat
  StrokeIndex (M14-1)`.

---

### Task 2: Synthetic multi-page memory/scroll benchmark and baseline harness (M14-1)

Implementer: neon

**Files:**
- Create: `crates/oxnote-desktop/src/mem.rs` (process memory reader: `/proc/self/status` on Linux;
  `K32GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX` on Windows reporting `working_set_bytes`,
  `peak_working_set_bytes`, `private_bytes`; `None` elsewhere)
- Modify: `crates/oxnote-desktop/Cargo.toml` (add `Win32_System_ProcessStatus`, `Win32_System_Threading` to existing
  `windows` crate features; no new crates!)
- Modify: `crates/oxnote-desktop/src/main.rs` (`mod mem;`, hidden `--synthetic-memory-notebook <dir>`),
  `crates/oxnote-desktop/src/app/automation.rs` (add `memory` object to `stats` response: `rss_bytes`, `hwm_bytes`,
  `private_bytes`, `store_loaded_pages`, `store_cached_bytes`, `pdf_cache_bytes`, `image_cache_bytes`,
  `ink_gpu_bytes`),
  `crates/oxnote-desktop/tests/automation.rs` (add CI `memory_and_scroll_budget` and `#[ignore]`
  `memory_and_scroll_full` GUI tests)
- Modify: `crates/oxnote-canvas/examples/bench.rs` (add `--memory` mode measuring 100 % scroll & 8 px/ms fling p50/p95/
  p99 frame times and cache byte counters on `LARGE_STROKES`),
  `crates/oxnote-canvas/src/lib.rs` (add `image_cache_bytes(&self) -> u64` and `ink_gpu_bytes(&self) -> u64` reporting
  current uploaded image & shape buffer bytes)
- Modify: `web/test/smoke.js` (add multi-page memory & scroll-fling section recording timing/heap stats, budget
  assertions tightened in Task 9)
- Modify: `docs/superpowers/milestones/m14-memory-and-loading.md` (add synthetic baseline table alongside the P1/P2
  baseline)

**Interfaces (produces, used by Tasks 3-9):**
- `oxnote-desktop/src/mem.rs`:
  ```rust
  #[derive(Clone, Copy, Debug, PartialEq, Eq)]
  pub struct ProcessMemory {
    pub rss_bytes: u64,            // Linux VmRSS / Windows WorkingSetSize
    pub hwm_bytes: u64,            // Linux VmHWM / Windows PeakWorkingSetSize
    pub private_bytes: Option<u64>, // Windows PrivateUsage / None on Linux
  }
  pub fn current() -> Option<ProcessMemory>
  ```
- Synthetic multi-page notebook generator (`write_synthetic_memory_notebook(dir: &Path, full: bool)`):
  - `full = false` (for fast CI debug runs on 2-vCPU lavapipe): 12 pages in 2 sections (8 ink pages of 80 strokes each,
    1 larger ink page of 1,500 strokes, 2 image pages with 4 fast low-entropy solid/band 800x600 RGBA PNGs each, 1 PDF
    page with 4 `pdf_page` blocks from `oxnote_pdf::testpdf` + 4 low-entropy 600x800 preview PNGs). Builds in < 1 s in
    debug mode.
  - `full = true` (`--synthetic-memory-notebook <dir>` and `#[ignore] memory_and_scroll_full` for release Intel iGPU &
    Windows W3/W5): 24 pages in 2 sections (18 ink pages of 300 strokes each, 1 huge 10,000-stroke ink page + 4
    1600x1200 PNGs, 3 image pages of 6 1600x1200 RGBA PNGs each with opaque + transparent mix, 2 PDF pages of 6
    `pdf_page` blocks each from a 12-page `testpdf` + 1200x1600 preview PNGs).
- Automation `stats` response gains `"memory": { "rss_bytes", "hwm_bytes", "private_bytes", "store_loaded_pages",
  "store_cached_bytes", "pdf_cache_bytes", "image_cache_bytes", "ink_gpu_bytes" }`.
- Desktop GUI tests (mirroring M10's `latency_relative` / `latency_full` split):
  - `memory_and_scroll_budget` (`#[cfg_attr(not(gui_test), ignore = ...)]`, runs in CI debug): uses `full = false`,
    walks all 12 pages, scripts wheel scrolls and 1 touch fling, reads `stats.memory` (assertions tightened in Tasks 4
    and 9; no 16.7 ms wall-clock assertion on software lavapipe).
  - `memory_and_scroll_full` (`#[ignore]` always, run locally on release Intel iGPU and Windows W3): uses `full = true`,
    walks all 24 pages, scripts 40 wheel scrolls + 3 upward/downward touch flings on the huge page, records open-to-
    first-page ms, peak/steady memory, and scroll/fling p50/p95/p99 frame times.

- [ ] **Step 1: failing tests**
  - Unit tests in `mem.rs`: `parses_linux_proc_status` (VmRSS + VmHWM KiB -> exact bytes),
    `current_returns_nonzero_on_linux`.
  - Unit test in `main.rs`: `synthetic_memory_notebook_has_expected_counts` (`full = false`: 12 pages, 1,500-stroke
    page, 8 images, 4 PDF pages with previews).
  Run `cargo test -p oxnote-desktop`: FAIL.
- [ ] **Step 2: implement** `mem.rs`, `--synthetic-memory-notebook`, `stats.memory`, `bench -- --memory`,
  `memory_and_scroll_budget`, `memory_and_scroll_full`, and the `web/test/smoke.js` scroll/walk measurement section.
- [ ] **Step 3: measure baseline** on Linux (`OXNOTE_GUI_TEST=1 xvfb-run -a cargo test --release -p oxnote-desktop
  --features linux-gui --test automation memory_and_scroll -- --include-ignored --nocapture`, plus 3 runs of
  `WGPU_BACKEND=vulkan WGPU_ADAPTER_NAME=intel cargo run --release -q -p oxnote-canvas --example bench -- --memory`).
  Record baseline numbers in `docs/superpowers/milestones/m14-memory-and-loading.md`.
- [ ] **Step 4:** `cargo xtask ci`. Commit `test(desktop): synthetic multi-page memory and scroll benchmark baseline
  (M14-1)`.

---

### Task 3: Page-lazy `Store`, crash-safe v4 binary local cache (`SNAPSHOT_FORMAT = 4`), partitioned conflicts, and `Editor` (M14-1)

Implementer: opus

**Files:**
- Create: `crates/oxnote-store/src/cache_codec.rs` (hand-written binary encoder/decoder for `index.bin`,
  `pages/<id>.<hash16>.bin`, `blocks.<hash16>.bin`, `staged/<id>.bin` with SHA-256 tail check; `#![cfg_attr(not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing))]`)
- Modify: `crates/oxnote-store/src/store.rs` (bump `SNAPSHOT_FORMAT` to `4`, page-lazy `Store` with LRU `PageCache`,
  `open_with_optional_cache`, `read_page(&self)`, `block_page(&self)`, `text_update(&mut self, ...)`,
  `needs_snapshot()`, `insert_prefetched_page()`, streaming single-device replay with clock-monotonicity check +
  k-way multi-device fallback, copy-on-write `write_snapshot()`),
  `crates/oxnote-store/src/state.rs` (`MetaState`, `PageState` with cached `counts`/`ink_points`/`empty` and derived
  `has_pdf(&self) -> bool { self.counts.pdf_page > 0 }`, `PageData`),
  `crates/oxnote-store/src/conflict.rs` (split into global `ConflictTracker` + `page_last_write` + per-page
  `PageConflicts`; recompute `page_last_write[page]` on `DeleteBlock`; retain `(BlockId, PageId)` across `DeletePage`),
  `crates/oxnote-store/src/op.rs` (update `REVIEWED` to format `4`),
  `crates/oxnote-store/src/status.rs`, `crates/oxnote-store/src/lib.rs`
- Modify (all `.state()` / `text_update` / snapshot call sites):
  `crates/oxnote-store/tests/log.rs`, `crates/oxnote-store/tests/conflicts.rs`,
  `crates/oxnote-store/tests/convergence.rs`, `crates/oxnote-store/tests/text_merge.rs`,
  `crates/oxnote-editor/src/editor.rs` (use `MetaState` + pinned `PageData`; `run_block` & `run_strokes` load target
  page before `cur != from` check; replace `state().text_update(...)` with `store.text_update(...)`; add
  `Editor::index()`, `Editor::meta()`, `Editor::without_store_owned()`, `Editor::prefetch_page_spec()`,
  `Editor::insert_prefetched_page()`),
  `crates/oxnote-editor/src/editor/pdf.rs` (`&self` queries iterate `meta().pages` where `ps.has_pdf()` and read via
  `read_page(page_id)`),
  `crates/oxnote-editor/tests/editor.rs`, `crates/oxnote-editor/tests/pdf.rs`,
  `crates/oxnote-desktop/src/app.rs` (`.state()` -> `.meta()` for `name`/`assets`/`documents`),
  `crates/oxnote-web/src/notebook.rs`, `crates/oxnote-web/src/viewer.rs` (`.state()` -> `.meta()`),
  `crates/oxnote-cli/tests/store_cli.rs` (update snapshot file check from `<device>.json` to `v4/<device>/index.bin`)

**Interfaces (produces, used by Tasks 4, 8, 9):**
- `oxnote_store::SNAPSHOT_FORMAT = 4`; `FOLDER_FORMAT = 1` unchanged.
- `oxnote_store::DEFAULT_PAGE_CACHE_BYTES: usize = 32 * 1024 * 1024`.
- `Store<S, C>` methods:
  - `pub fn open_with_optional_cache(storage: S, cache: Option<C>, device: Uuid) -> Result<Self, StoreError>` (lets
    `Store<FsStorage, FsStorage>` open cleanly when `snapshot_dir()` is `None` or `--no-cache` is passed)
  - `pub fn meta(&self) -> &MetaState`
  - `pub fn index(&self) -> NotebookIndex` (reads `meta` only; loads 0 pages)
  - `pub fn pin_page(&mut self, id: Option<PageId>) -> Result<(), StoreError>` (loads & pins `id`, unpins previous page
    and runs LRU eviction, spilling dirty evicted pages to `v4/<device>/staged/<page_id>.bin`)
  - `pub fn read_page(&self, id: PageId) -> Result<Option<PageData>, StoreError>` (immutable `&self` page read from LRU
    or `staged/` / `pages/<id>.<hash16>.bin`, verifying SHA-256 against `index.page_hashes` / `staged_pages`)
  - `pub fn page(&mut self, id: PageId) -> Result<Option<Page>, StoreError>`
  - `pub fn page_data(&self, id: PageId) -> Option<&PageData>` (zero-clone access to a loaded/pinned page)
  - `pub fn block_page(&self, id: BlockId) -> Result<Option<PageId>, StoreError>` (resolves via loaded pages,
    `pending_block_pages`, or `blocks.<hash16>.bin`, retaining blocks of deleted pages until `DeleteBlock`)
  - `pub fn text_update(&mut self, block: BlockId, new: &TextContent, client: u64) -> Result<Option<Op>, StoreError>`
  - `pub fn notebook(&self) -> Notebook` (keeps `&self` signature by streaming unloaded pages via `read_page`, so
    `fuzz/fuzz_targets/replay_segment.rs` and tests compile unchanged)
  - `pub fn needs_snapshot(&self) -> bool` (true after cold open/rebuild or any dirty/staged change since last
    `write_snapshot`)
  - `pub fn prefetch_spec(&self, id: PageId) -> Option<(String, ContentHash)>` +
    `pub fn decode_cached_page(bytes: &[u8], expected: ContentHash) -> Option<PageData>` +
    `pub fn insert_prefetched_page(&mut self, id: PageId, data: PageData)` (enables off-UI-thread page prefetch!)
  - `pub fn loaded_page_count(&self) -> usize`, `pub fn cached_page_bytes(&self) -> usize`,
    `pub fn set_page_cache_budget(&mut self, bytes: usize)`, `pub fn cache_warm(&self) -> bool`
- Copy-on-write local cache commit protocol in `write_snapshot()`:
  1. Write dirty/staged pages to `v4/<device>/pages/<page_id>.<new_hash16>.bin` and record `page_hashes[id] = hash`.
  2. Write `v4/<device>/blocks.<new_hash16>.bin` and record `blocks_hash`.
  3. Atomically `replace` `v4/<device>/index.bin` LAST.
  4. Only after `index.bin` commits, remove superseded `pages/<id>.<old_hash16>.bin`, old `blocks.<old_hash16>.bin`,
     and `staged/` files.
- Single-device streaming cold replay: checks `seg_min_clock >= prev_max_clock` (and monotonic within segment); if any
  clock decreases, aborts streaming fast path and falls back to sorted multi-segment k-way replay.
- `Editor<S, C>`:
  - `pub fn index(&self) -> NotebookIndex`, `pub fn meta(&self) -> &MetaState`,
    `pub fn without_store_owned(notebook: Notebook) -> Self`.
  - `run_block` ensures `page` is loaded before `self.placed(id)`; `run_strokes` resolves `block_page(block)` and
    ensures that page is loaded before `self.stroke_of(block, id)`.
  - `editor/pdf.rs` `&self` queries iterate `meta().pages` where `ps.has_pdf()` and read via `read_page`.

- [ ] **Step 1: failing tests** in `oxnote-store/tests/log.rs`, `conflicts.rs`, and `oxnote-editor/tests/editor.rs`:
  - `v4_cache_loads_index_without_loading_pages`: import 20-page notebook, `write_snapshot`, reopen ->
    `loaded_page_count() == 0`, `needs_snapshot() == false`, `index()` has exact `BlockCounts` and `ink_points`.
  - `page_lru_evicts_unpinned_pages_to_budget`: tiny budget, walk 20 pages -> `loaded_page_count() <= 2`, reopening
    evicted pages yields exact blocks.
  - `old_v3_json_snapshot_ignored_and_rebuilt`: v3 `<device>.json` ignored with warning, `write_snapshot` writes
    `v4/<device>/index.bin`.
  - `corrupt_page_cache_rebuilds_from_logs`: flip a byte in `pages/<id>.<hash16>.bin` (hash mismatch against
    `index.bin`) and delete another -> store warns, calls `replay_all()`, returns exact page without panic.
  - `dirty_evicted_page_survives_before_write_snapshot`: edit page 1, pin page 2 with tiny budget (spilling dirty page
    1 to `staged/`), simulate crash before `write_snapshot` (old `index.bin` still opens cleanly to pre-edit state from
    intact old page blob + replays log to post-edit state!), and in live session switch back to page 1 -> edits intact.
  - `remote_block_op_on_unloaded_page_resolves_via_block_index`: Device A opens warm (page 2 unloaded), Device B sends
    `AddStrokes`, `UpdateBlock`, `TextUpdate`, and `DeleteBlock` on page 2 -> converges identically to full replay.
  - `delete_page_conflict_after_snapshot_reopen_with_deleted_block`: Device A creates block on page 2, deletes that
    block, writes snapshot, reopens warm; Device B concurrently deletes page 2 -> `DeleteWon` NOT spuriously reported
    from the already-deleted block (matches full replay exact).
  - `op_on_block_of_deleted_page_after_snapshot_reopen`: Device A creates block on page 2, deletes page 2, writes
    snapshot, reopens warm; Device B concurrently sends `UpdateBlock`/`AddStrokes` on that block (and a concurrent
    `CreateBlock` on deleted page 2 followed by `UpdateBlock`) -> `DeleteWon` reported on page 2 identically to full
    replay!
  - `single_device_non_monotonic_clock_falls_back_to_sorted_replay`: single-device segments where segment 1 has lower
    clock than segment 0 -> falls back cleanly and converges identically.
  - Editor tests: `undo_redo_across_evicted_page` (edit page 1, switch to page 2..5 with tiny cache budget evicting
    page 1, call `undo()` and `redo()` for both block and stroke changes -> edits revert and reapply cleanly!),
    `pdf_replace_works_on_unloaded_pdf_page` (open warm on page 1 while PDF lives on unloaded page 2 -> `plan_replace`
    and `delete_pdf_pages` work identically).
  Run `cargo test -p oxnote-store -p oxnote-editor`: FAIL.
- [ ] **Step 2: implement** `cache_codec.rs`, page-lazy `Store`, partitioned `ConflictTracker`, streaming cold replay,
  `Editor` & workspace `.state()` updates. Verify all store tests (`convergence`, `conflicts`, `partial`, `roundtrip`,
  `text_merge`, `log`), `oxnote-editor` tests, `oxnote-cli` tests, `cargo check -p oxnote-web --target
  wasm32-unknown-unknown`, and `cargo check --manifest-path fuzz/Cargo.toml` (if fuzz toolchain available; else verify
  `replay_segment.rs` API compatibility by inspection) PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(store): page-lazy store, crash-safe v4 binary cache and partitioned
  conflicts (M14-1)`.

---

### Task 4: Eliminate redundant notebook copies across Desktop, CLI & Web + Desktop local cache (M14-1)

Implementer: opus

**Files:**
- Modify: `crates/oxnote-desktop/src/load.rs` (remove `Loaded::notebook`, wire `Store::open_with_optional_cache` with
  `oxnote_store::local::snapshot_dir`, warn-and-continue on unwritable cache dir, persist cache on cold open when
  `needs_snapshot()`, `Editor::without_store_owned` for `.one`, `FolderAssets::has_asset`),
  `crates/oxnote-desktop/src/tree.rs` (operate on `&NotebookIndex` and `PageId`),
  `crates/oxnote-desktop/src/app.rs` (delete `Doc::notebook`, use `Doc::index`, `largest_page` from `PageSummary`,
  `rebuild_tree` via `doc.editor.index()`, gate `write_snapshot()` behind `store.needs_snapshot()` on page switch /
  shutdown, off-UI-thread neighbour page prefetch reading `pages/<id>.<hash16>.bin` on `background_executor` and
  inserting via `insert_prefetched_page`, pass `PageResources` to `PagePreparer`),
  `crates/oxnote-desktop/src/app/automation.rs` (wire real `store_loaded_pages` and `store_cached_bytes` into
  `stats.memory`)
- Modify: `crates/oxnote-cli/src/source.rs` (eliminate `store.notebook()` clone; expose `Opened::Store` / `Imported`),
  `crates/oxnote-cli/src/main.rs` (`info` from `index()`, `convert` via `store.notebook()` keeping `oxnote-export`'s
  `&Notebook` API unchanged),
  `crates/oxnote-cli/src/render.rs` (`find_page` on `NotebookIndex`, load 1 page only),
  `crates/oxnote-cli/src/edit.rs` (`insert_pdf` wires `open_with_optional_cache` + `--no-cache` and resolves target
  page via `index()`),
  `crates/oxnote-cli/src/probe.rs` (iterate pages one at a time via `Store::page`)
- Modify: `crates/oxnote-web/src/notebook.rs` (add `tree_from_index(&NotebookIndex)`, use
  `Editor::without_store_owned` for `.one`),
  `crates/oxnote-web/src/viewer.rs` (call `tree_from_index(&opened.editor.index())` instead of
  `tree(&opened.editor.notebook())`; **keep all existing Web asset loading untouched until Task 7** so Web images and
  PDFs stay 100 % working on this commit!)

**Interfaces:**
- Consumes: Task 1 (`NotebookIndex`, `PageSummary`, `PageResources`, `AssetSource::has_asset`), Task 3 (page-lazy
  `Store`, `open_with_optional_cache`, `needs_snapshot`, `prefetch_spec`/`decode_cached_page`/`insert_prefetched_page`,
  `Editor::index`, `Editor::without_store_owned`).
- Produces:
  - `oxnote-desktop/src/load.rs`: `pub type NotebookEditor = Editor<FsStorage, FsStorage>;` and
    `pub struct Loaded { pub assets: Box<dyn AssetSource + Send + Sync>, pub warnings: Vec<String> }`.
  - `oxnote-desktop/src/tree.rs`: `rows(index: &NotebookIndex) -> Vec<Row>`, `pages(index: &NotebookIndex) ->
    Vec<PageId>`, `page(index: &NotebookIndex, id: PageId) -> Option<&PageSummary>`.
  - Zero calls to `Store::notebook()` or `Editor::notebook()` remain in `oxnote-desktop/src/`, `oxnote-web/src/`,
    `oxnote-cli/src/main.rs` (`info`), `oxnote-cli/src/render.rs`, or `oxnote-cli/src/edit.rs`.

- [ ] **Step 1: failing tests**
  - In `oxnote-desktop/src/tree.rs`: `tree_builds_from_notebook_index_without_blocks`.
  - In `oxnote-desktop/src/load.rs`: `unwritable_cache_dir_warns_and_opens_uncached`.
  - In `oxnote-desktop/tests/automation.rs`: assert in `memory_and_scroll_budget` that after walking all 12 pages,
    `stats.memory.store_loaded_pages <= 3` and `store_cached_bytes <= 34 * 1024 * 1024`.
  - In `oxnote-web/src/notebook.rs`: `tree_from_index_matches_tree`.
  - In `oxnote-cli/tests/store_cli.rs`: `insert_pdf_honors_no_cache_and_updates_v4_cache`.
  Run `cargo test -p oxnote-desktop -p oxnote-web -p oxnote-cli`: FAIL.
- [ ] **Step 2: implement** Desktop, CLI, and Web copy elimination + Desktop v4 cache + off-UI-thread neighbour
  prefetch. Run `cargo test --workspace`, desktop GUI tests
  (`OXNOTE_GUI_TEST=1 xvfb-run -a cargo test -p oxnote-desktop --features linux-gui`), and `web/test/smoke.js`: PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(apps): eliminate duplicate notebook copies and wire desktop v4 cache
  (M14-1)`.

---

### Task 5: Drop CPU `Scene::shapes` and page Level 0 ink in spatial GPU tiles (M14-1)

Implementer: opus

**Files:**
- Create: `crates/oxnote-canvas/src/ink_tiles.rs` (spatial tile partitioning, compact `oxnote_core::ink::packed` CPU
  backing, `InkTileCache` LRU with byte budget, current-frame protection, per-frame upload budget, hidden-stroke
  tracking across eviction)
- Modify: `crates/oxnote-canvas/src/scene.rs` (pre-pass segment count before allocating `shapes[0]`; separate
  `Cmd::Shapes` for non-ink shapes vs `Cmd::InkTiles(usize)` for tiled ink layers preserving exact z-order; keep
  Levels 1 & 2 in global stroke order; `Scene::drop_cpu_shapes()`),
  `crates/oxnote-canvas/src/render.rs` (`PageGpu` tiled Level 0 cache + always-resident global-order Levels 1 & 2,
  `show_slices` replacing `show(&scene)`, per-frame tile upload within `ink_upload_budget`, scissor-clipped Level 1
  fallback per missing visible tile, `ink_gpu_bytes()`, current-frame tile protection in eviction),
  `crates/oxnote-canvas/src/lib.rs` (copy `ink_tile_threshold` into `Prep`; `set_prepared` drops CPU `Scene::shapes` &
  `Scene::highlighter`; store `lifted_strokes: Vec<(BlockId, Point, Stroke)>` on `Canvas` so `lift_survives_set_prepared`
  and tiled L0 `unlift(restore=true)` work cleanly; `set_ink_budget`, `ink_gpu_bytes`, `set_ink_tile_threshold`,
  `set_ink_upload_budget`, `cpu_shape_bytes`, `#[doc(hidden)] render_step_to_rgba`, `is_loading` includes pending ink
  tiles),
  `crates/oxnote-canvas/tests/golden.rs`, `crates/oxnote-canvas/examples/bench.rs`

**Interfaces (produces, used by Tasks 7, 9):**
- Constants in `oxnote_canvas::ink_tiles`:
  - `pub const INK_TILE_PT: f32 = 1024.0;`
  - `pub const INK_TILE_THRESHOLD_SHAPES: usize = 65_536;` (~3 MiB; pages at or below use single contiguous L0 buffer)
  - `pub const DEFAULT_INK_GPU_BUDGET: u64 = 24 * 1024 * 1024;` (24 MiB)
  - `pub const DEFAULT_INK_UPLOAD_BUDGET: u64 = 4 * 1024 * 1024;` (4 MiB/frame)
- `Canvas` additions:
  - `pub fn set_ink_budget(&mut self, bytes: u64)`
  - `pub fn ink_gpu_bytes(&self) -> u64`
  - `#[doc(hidden)] pub fn set_ink_tile_threshold(&mut self, shapes: usize)` (propagated to `self.prep` and
    `PagePreparer`)
  - `#[doc(hidden)] pub fn set_ink_upload_budget(&mut self, bytes: u64)`
  - `#[doc(hidden)] pub fn cpu_shape_bytes(&self) -> usize` (asserts 0 after `set_prepared`!)
  - `#[doc(hidden)] pub fn render_step_to_rgba(device, queue, canvas, view) -> Vec<u8>` (renders 1 frame WITHOUT
    overriding `upload_budget` or `ink_upload_budget`, while `render_to_rgba` continues to render a complete page with
    `u64::MAX` budgets)
- Invariants:
  - Pre-pass in `Scene::build` counts Level 0 ink segments before allocating `shapes[0]`; when `> ink_tile_threshold`,
    builds `InkTileLayer` directly in compact `packed` form with zero full-page `Vec<Shape>` allocation!
  - `Cmd::Shapes` (non-ink) and `Cmd::InkTiles(usize)` (tiled ink) stay separate in `Scene::cmds`, preserving exact
    z-order against images, text, PDFs, and non-ink shapes.
  - Every stroke lives 100 % intact inside one `(layer_idx, tx, ty)` tile so `owners::link_strokes` (`NEIGHBOURS = 8`)
    is never broken.
  - Levels 1 and 2 remain in global stroke order (preserving `coarse_full_page_close_to_full_detail` exact). Missing
    visible Level 0 tiles draw the layer's Level 1 range under a GPU scissor rect clipped to that tile's screen bounds
    (zero holes, zero reordering) and mark `ink_loading = true` (skipping `PageCache` store).
  - Eviction protects tiles drawn on the current frame (`last_frame == self.frame`), so full-page Level 0 renders never
    evict in-frame tiles.
  - `Canvas::lift` stores `lifted_strokes: Vec<(BlockId, Point, Stroke)>`. `set_prepared` re-hides them in the new
    scene; `unlift(restore=true)` expands them into current `scene.strokes` for contiguous buffers and un-hides +
    invalidates affected resident tiles for tiled Level 0.

- [ ] **Step 1: failing tests**
  - Unit tests in `ink_tiles.rs`: `tile_partition_keeps_every_stroke_whole`,
    `tile_lru_evicts_to_budget_protecting_current_frame`, `upload_respects_per_frame_budget`.
  - Golden tests in `crates/oxnote-canvas/tests/golden.rs`:
    - `cpu_shapes_dropped_after_upload`: after `set_page`, `canvas.cpu_shape_bytes() == 0`.
    - `unlift_restore_matches_after_cpu_shapes_dropped`: thin translucent + fit-to-curve + highlighter strokes lifted,
      dragged, `unlift(restore=true)` -> byte-identical pixels to pre-lift (coverage links intact).
    - `paged_ink_matches_contiguous_exact`: force `set_ink_tile_threshold(1)` on a multi-stroke page with images, text,
      table borders, and overlapping thin strokes (strokes within tiles + distinct tiles) -> pixels match contiguous
      Level 0 (`threshold = usize::MAX`) exact (0 mismatch)!
    - `missing_l0_tile_falls_back_to_level_1`: set `set_ink_upload_budget(0)` + `render_step_to_rgba` on frame 1 ->
      visible region renders scissor-clipped Level 1 (non-blank, close to full detail, `is_loading() == true`, page
      cache not populated), then restore budget -> frame 2 renders exact Level 0.
    - `erased_stroke_stays_hidden_after_tile_eviction` and `lifted_stroke_restored_after_tiled_eviction`: remove /
      lift a stroke in tile A, evict tile A with tiny `ink_budget`, pan back -> removed stays gone, `unlift(restore =
      true)` restores lifted stroke exact!
  Run `cargo test -p oxnote-canvas`: FAIL.
- [ ] **Step 2: implement** `ink_tiles.rs`, `scene.rs`, `render.rs`, `lib.rs`. Verify every existing golden
  (including `lift_survives_set_prepared` and `coarse_full_page_close_to_full_detail`) is byte-identical and all new
  tests PASS.
- [ ] **Step 3: bench** on Intel iGPU (3 runs):
  - `bench -- --synthetic-large`: 100 % zoom mean <= 8.97 ms, full page mean <= 37.7 ms, wet-only mean <= 2.0 ms.
  - `bench -- --memory`: `ink_gpu_bytes <= 24 MiB`, scroll/fling p99 <= 16.7 ms.
- [ ] **Step 4:** `cargo xtask ci`. Commit `perf(canvas): drop CPU shapes and page Level 0 ink in spatial GPU tiles
  (M14-1)`.

---

### Task 6: Canvas & Desktop async images, PDF preview skip, zero-alpha fast path, and separate CPU/GPU LRU (M14-1)

Implementer: opus

**Files:**
- Modify: `crates/oxnote-canvas/src/images.rs` (zero-alpha scan fast path, drop `base` before linear mip loop,
  streaming level-by-level `to_srgb`, `tier_side_for(displayed_px, max_side)`, cap > 4 MP decode concurrency to 2
  threads, `ImageCpuCache` LRU with `DEFAULT_IMAGE_CPU_BUDGET = 16 MiB`),
  `crates/oxnote-canvas/src/scene.rs` (`ImageQuad` carries `hash: ContentHash`, `max_side: u32`, `texture: Option<usize>`,
  `pending_size: bool` for lazy `size: None` images; `BlockContent::PdfPage` skips `p.preview` when
  `prefer_pdf_tiles && has_pdf_asset`),
  `crates/oxnote-canvas/src/render.rs` (`ImageGpuCache` LRU with `DEFAULT_IMAGE_GPU_BUDGET = 64 MiB`, staged
  `pending_image_uploads` drained up to `DEFAULT_UPLOAD_BUDGET = 8 MiB/frame`, drops CPU `Decoded` immediately after
  `queue.write_texture`, best-cached-tier fallback for zero holes, grey placeholder box drawn on `image_failed`,
  `PageCache` treats `pdf_missing || images_missing || ink_loading` as incomplete),
  `crates/oxnote-canvas/src/lib.rs` (`CanvasOptions::{ prefer_pdf_tiles, async_images }`, `ImageKey`, `ImageRequest`,
  `take_image_requests`, `set_image`, `image_unavailable`, `image_failed`, `set_image_budget`, `image_cache_bytes`,
  `decode_image`; `Canvas::is_loading()` true ONLY for local GPU upload queues, never while host decodes off-thread!),
  `crates/oxnote-canvas/tests/golden.rs`
- Create: `crates/oxnote-desktop/src/image_worker.rs` (background image decoder with 16 MiB CPU thumbnail LRU)
- Modify: `crates/oxnote-desktop/src/main.rs` (`mod image_worker;`),
  `crates/oxnote-desktop/src/host/mod.rs` (`canvas_options()` sets `async_images: true, prefer_pdf_tiles: true`),
  `crates/oxnote-desktop/src/app.rs` (drive `take_image_requests()` -> `ImageWorker` -> `set_image`, track
  `image_jobs`),
  `crates/oxnote-desktop/src/app/automation.rs` (include `self.image_jobs > 0` in `pending()`)

**Interfaces (produces, used by Tasks 7, 9):**
- `CanvasOptions` gains:
  - `pub prefer_pdf_tiles: bool` (default `true`; skips `PdfPageContent.preview` when `context.resolve_pdf_page` finds
    a document whose asset satisfies `assets.has_asset(&asset.hash)`)
  - `pub async_images: bool` (default `false` so synchronous goldens/`oxnote render`/`bench` stay unchanged; `true` in
    desktop `host::canvas_options()` and in Task 7 for web)
- Constants:
  - `pub const DEFAULT_IMAGE_GPU_BUDGET: u64 = 64 * 1024 * 1024;` (64 MiB)
  - `pub const DEFAULT_IMAGE_CPU_BUDGET: u64 = 16 * 1024 * 1024;` (16 MiB)
  - `pub const DEFAULT_UPLOAD_BUDGET: u64 = 8 * 1024 * 1024;` (8 MiB/frame interactive)
  - `pub const IMAGE_THUMB_SIDE: u32 = 256;`
  - Tiers: `[256, 512, 1024, 2048, 4096]` (rounded up from `max(rect.w, rect.h) * px_per_pt`, clamped to `max_side`).
- `oxnote_canvas`:
  - `pub struct ImageKey { pub hash: ContentHash, pub max_side: u32 }`
  - `pub struct ImageRequest { pub key: ImageKey, pub asset: AssetId, pub priority: u8 }` (0 = visible thumbnail, 1 =
    visible sharp, 2 = prefetch thumbnail, 3 = prefetch sharp)
  - `Canvas::take_image_requests(&mut self) -> Vec<ImageRequest>`
  - `Canvas::set_image(&mut self, key: ImageKey, decoded: Decoded)` (stages into `pending_image_uploads`; `render()`
    drains up to `upload_budget` bytes/frame into `ImageGpuCache` and drops CPU `Decoded` right after
    `queue.write_texture`)
  - `Canvas::image_unavailable(&mut self, key: ImageKey)` / `Canvas::image_failed(&mut self, key: ImageKey)`
  - `Canvas::set_image_budget(&mut self, bytes: u64)` / `Canvas::image_cache_bytes(&self) -> u64`
  - `pub fn decode_image(bytes: &[u8], max_side: u32, srgb: bool) -> Option<Decoded>`
- Semantics:
  - `Canvas::is_loading()` is `false` while `ImageWorker` decodes off-thread (preventing infinite `rAF` spin); it is
    `true` only while `pending_image_uploads` or pending ink tiles remain to be uploaded on GPU.
  - `PageCache` never caches a frame when `pdf_missing || images_missing || ink_loading`.

- [ ] **Step 1: failing tests**
  - Unit tests in `images.rs`:
    - `opaque_rgba_png_takes_fast_path_losslessly`: exact equality vs `Rgba16` linear path at unscaled mip level 0, AND
      exact equality vs an equivalent opaque RGB PNG across all downscales and mip levels.
    - `transparent_rgba_srgb_premultiplies_linearly`: semi-transparent pixel matches exact linear premultiplication.
    - `tier_side_selection_rounds_up_and_clamps`, `image_cpu_cache_evicts_to_budget`.
  - Golden/canvas tests in `crates/oxnote-canvas/tests/golden.rs`:
    - `pdf_preview_skipped_when_pdf_asset_present`: PDF page with BOTH real PDF asset in store and a preview PNG ->
      0 image textures decoded/uploaded when `prefer_pdf_tiles: true`; when PDF asset is absent -> preview IS decoded
      (and existing `images_files_pdf` golden stays byte-identical!).
    - `async_image_draws_thumbnail_until_sharp_arrives`: `async_images: true`, frame 1 (`render_step_to_rgba`) emits
      thumb + sharp (`is_loading() == false` while host hasn't delivered yet, `PageCache` not cached); deliver thumb ->
      frame 2 draws thumb (non-blank); deliver sharp -> frame 3 matches `async_images: false` exact!
    - `failed_image_draws_placeholder`: `image_failed` -> renders grey placeholder box matching missing-image style,
      never re-requests.
    - `image_gpu_cache_evicts_offscreen_to_budget`: set tiny `image_budget`, scroll across 10 images ->
      `image_cache_bytes() <= budget`, visible images stay sharp.
    - `decoded_cpu_pixels_dropped_after_upload`: `Arc::strong_count` of `Decoded::levels` drops immediately after GPU
      upload.
  Run `cargo test -p oxnote-canvas`: FAIL.
- [ ] **Step 2: implement** canvas image cache/fast-path, PDF preview skip, desktop `host::canvas_options()` +
  `ImageWorker` + `app.rs` wiring. Run `cargo test --workspace` and desktop GUI tests
  (`OXNOTE_GUI_TEST=1 xvfb-run -a cargo test -p oxnote-desktop --features linux-gui`): PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(canvas): async viewport image cache, zero-alpha fast path and PDF
  preview skip (M14-1)`.

---

### Task 7: Web lazy assets & async PDF/images + tight PDF/`hayro` LRU caps + `TextRenderer` trim + velocity prefetch (M14-1)

Implementer: opus

**Files:**
- Modify: `crates/oxnote-canvas/src/pdf.rs` (lower `DEFAULT_BUDGET` from 256 MiB to `48 MiB`, add
  `PAGE_SWITCH_THUMB_BUDGET = 16 MiB`, add `TileCache::trim_to_thumbnails(target_bytes: u64)` which is a no-op when
  `self.bytes <= target_bytes` and does NOT clamp against `self.budget`),
  `crates/oxnote-canvas/src/nav.rs` (track `last_now_ms: Option<f64>` on `Fling`, add `Navigator::velocity_pt_per_s`
  with negated pan sign + exponential decay, add `pub fn prefetch_rect(visible: Rect, velocity_pt_per_s: Point) ->
  Rect`),
  `crates/oxnote-canvas/src/render.rs` (shrink `self.text` to `max(text_batches, 4)` on page switch; derive frame-to-
  frame pan velocity when wheel/drag scrolling),
  `crates/oxnote-canvas/src/lib.rs` (call `pdf_tiles.trim_to_thumbnails(PAGE_SWITCH_THUMB_BUDGET)` on `set_prepared` /
  `clear_page`; `Canvas::set_scroll_velocity`; wire `prefetch_rect` into Level 0 ink tile, image, and PDF thumbnail
  scheduling)
- Modify: `crates/oxnote-desktop/src/pdf_tiles.rs` (byte-budgeted LRU: `DEFAULT_PDF_FILE_BUDGET = 32 MiB`,
  `MAX_OPEN_PDFS = 6`, min 1 open),
  `crates/oxnote-desktop/src/app.rs` (pass `self.nav.velocity_pt_per_s(&self.view)` to `canvas.set_scroll_velocity`)
- Modify: `crates/oxnote-web/src/tiles.rs` (same byte-budgeted LRU `DEFAULT_PDF_FILE_BUDGET = 32 MiB`,
  `MAX_OPEN_PDFS = 6`, min 1 open on `TileRenderer`),
  `crates/oxnote-web/src/notebook.rs` (`PageStorage` lazy asset metadata map `asset_sizes`, `has_asset`, 32 MiB LRU
  clean asset byte cache `DEFAULT_WEB_ASSET_BYTES = 32 MiB`, register `add_asset_meta` paths in `Opened::baseline` so
  fetched read-only assets NEVER appear in `changed_files()`!),
  `crates/oxnote-web/src/viewer.rs` (enable `async_images: true, prefer_pdf_tiles: true`; pass scroll velocity; expose
  `add_asset_meta(path, size)`, `take_asset_requests() -> String`, `provide_asset(path, bytes)`,
  `asset_unavailable(path, error)`; handle `take_image_requests()` with lazy fetch; handle lazy-unloaded PDFs in BOTH
  worker mode and inline `render_pdf_tiles` via `pdf_tile_unavailable` + `take_asset_requests`, NEVER permanent
  `tile_failed`!; re-prepare on `provide_asset` if an image on the open page had `size: None`),
  `web/main.js` (keep `File` handles in JS, pass `add_asset_meta` for `assets/**` at open, fulfill
  `take_asset_requests()` asynchronously with `await file.arrayBuffer()`, distinguish lazy-unloaded PDFs from missing
  PDFs in `sendTiles()` so worker mode never blacklists lazy PDFs!),
  `web/test/smoke.js` (verify lazy asset fetch count, `sync_status` without reading assets, worker + `?pdf=inline` PDF
  rendering with lazy assets, and `changed_files` clean after browsing!)

**Interfaces (produces, used by Task 9):**
- `oxnote_canvas::pdf`:
  - `pub const DEFAULT_BUDGET: u64 = 48 * 1024 * 1024;`
  - `pub const PAGE_SWITCH_THUMB_BUDGET: u64 = 16 * 1024 * 1024;`
  - `TileCache::trim_to_thumbnails(&mut self, target_bytes: u64)` (no-op when `self.bytes <= target_bytes`; drops sharp
    tiles first, oldest first, then oldest thumbnails until `<= target_bytes`; never clamps against `self.budget`)
- `oxnote_canvas::nav`:
  - `pub const PREFETCH_MARGIN_FRAC: f32 = 0.25;`
  - `pub const PREFETCH_LOOKAHEAD_SECS: f32 = 0.35;`
  - `pub const PREFETCH_MAX_FRAC: f32 = 1.5;`
  - `pub fn prefetch_rect(visible: Rect, velocity_pt_per_s: Point) -> Rect`
  - `Navigator::velocity_pt_per_s(&self, view: &View) -> Point` (`(-vx, -vy) * exp(-elapsed / FLING_TAU_MS) * 1000.0 /
    view.px_per_pt()` during fling, `Point::ZERO` otherwise)
- `Canvas::set_scroll_velocity(&mut self, velocity_pt_per_s: Point)`
- `oxnote_desktop::pdf_tiles::PdfTiles::with_budget(bytes: u64, max_files: usize)` and
  `oxnote_web::tiles::TileRenderer::with_budget(bytes: u64, max_files: usize)` (defaults: 32 MiB, 6 files).
- `oxnote_web::notebook::PageStorage`: `add_asset_meta(&mut self, path: &str, size: u64)`,
  `provide_asset(&mut self, path: &str, bytes: Vec<u8>)`, `has_asset_meta(&self, path: &str) -> bool`,
  `DEFAULT_WEB_ASSET_BYTES = 32 * 1024 * 1024`.

- [ ] **Step 1: failing tests**
  - In `oxnote-canvas/src/pdf.rs`: `default_budget_is_48_mib`, `trim_to_thumbnails_drops_sharp_before_thumbs`,
    `trim_to_thumbnails_is_noop_below_target_even_when_budget_is_zero`.
  - In `oxnote-canvas/src/nav.rs`: `prefetch_rect_expands_symmetrically_when_still`,
    `prefetch_rect_extends_leading_edge_with_velocity_and_clamps`,
    `navigator_velocity_sign_and_decay` (upward `touch_pan` with `dy_px = -20.0` -> `release` -> step -> assert
    `velocity_pt_per_s.y > 0.0`, decays exponentially on later `step`, and `prefetch_rect` extends `bottom()` rather
    than `top()`!).
  - In `oxnote-desktop/src/pdf_tiles.rs` and `oxnote-web/src/tiles.rs`: `pdf_file_lru_evicts_by_bytes_and_count`.
  - In `oxnote-web/src/notebook.rs`:
    - `lazy_assets_report_sync_status_without_reading_bytes`: open with `add_asset_meta` only -> `sync_status()`
      reports 0 problems when sizes match, reports incomplete/missing when sizes differ or absent, 0 asset bytes in
      RAM; `provide_asset` keeps `changed_files()` empty (registered in `baseline`!) and evicts oldest clean assets
      above 32 MiB while keeping newly inserted unsaved assets.
    - `lazy_pdf_retries_without_blacklisting`: PDF present in `asset_sizes` but not loaded yet -> requesting PDF bytes
      reports "lazy pending" (NOT absent), so caller calls `pdf_tile_unavailable` + queues asset fetch rather than
      `pdf_tile_failed`.
  Run `cargo test -p oxnote-canvas -p oxnote-desktop -p oxnote-web`: FAIL.
- [ ] **Step 2: implement** PDF caps, `TextRenderer` trim, `Navigator` velocity + `prefetch_rect`, and Web lazy assets
  (both image and PDF worker + inline paths + `size: None` re-prepare). Run `cargo test --workspace`, desktop GUI
  tests, and `web/test/smoke.js` (verifying both default PDF worker AND `?pdf=inline`, plus existing `golden.rs`
  `pdf_tiles_survive_cached_frames`): PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(web): lazy web assets, PDF cache caps and velocity scroll prefetch
  (M14-1)`.

---

### Task 8: Streaming OneNote import via `AssetSink` and streaming v4 cache write (M14-1)

Implementer: neon

**Files:**
- Modify: `crates/oxnote-import-one/src/lib.rs` (add `pub trait AssetSink`, `pub struct StreamedImport { pub notebook:
  Notebook, pub warnings: Vec<Warning> }`, `import_path_with_sink`; default `impl AssetSink for MemoryAssetStore`;
  `Importer<S: AssetSink>`),
  `crates/oxnote-import-one/src/content.rs` (`PageCtx<'a, S: AssetSink>`),
  `crates/oxnote-import-one/src/printout.rs` (generic over `S: AssetSink`),
  `crates/oxnote-import-one/tests/fixtures.rs`
- Modify: `crates/oxnote-store/src/import.rs` & `lib.rs` (add `pub fn into_page_op_batches(nb: Notebook) -> (Vec<Op>,
  Vec<Vec<Op>>)`),
  `crates/oxnote-cli/src/main.rs` (`StoreAssetSink` wrapping `FsStorage::new(out)` directly, writing
  `assets/<h0h1>/<sha256>` via temp + rename before `nb.id` is known; then `Store::create` + attach v4 `FsStorage`
  cache + apply `into_page_op_batches` per page + `write_snapshot()`),
  `crates/oxnote-cli/tests/store_cli.rs`

**Interfaces (produces):**
- `oxnote_import_one::AssetSink`:
  ```rust
  pub trait AssetSink {
    fn put(&mut self, data: Vec<u8>) -> Result<ContentHash, ImportError>;
    fn get(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>>;
  }
  ```
- `#[cfg(any(unix, windows))] pub fn import_path_with_sink(path: &Path, sink: &mut impl AssetSink) ->
  Result<StreamedImport, ImportError>`
- `oxnote_store::into_page_op_batches(nb: Notebook) -> (Vec<Op>, Vec<Vec<Op>>)` (header/entries/assets/documents ops
  first, then one `Vec<Op>` per page so `oxnote import` applies and spills one page at a time into the v4 cache).
- Note: `onenote_parser::parse_notebook` still builds its multi-section AST in memory (tracked upstream); `AssetSink`
  eliminates the 917 MiB `MemoryAssetStore` duplicate on P1 and `into_page_op_batches` eliminates the 165-256 MiB
  snapshot write buffer spike.

- [ ] **Step 1: failing tests**
  - In `oxnote-import-one/tests/fixtures.rs`: `import_path_with_sink_matches_import_path_exact` (on a fixture with
    images and PDF printouts, sink receives every asset byte, PDF page sizes resolve through `sink.get`, and
    `StreamedImport::notebook` + `warnings` equal `import_path` exact).
  - In `crates/oxnote-cli/tests/store_cli.rs`: `streaming_import_writes_v4_cache_and_identical_notebook` (import
    multi-section fixture, verify `v4/<device>/index.bin` and per-page files exist, `info`/`probe`/`convert` match
    source exact).
  Run `cargo test -p oxnote-import-one -p oxnote-cli`: FAIL.
- [ ] **Step 2: implement** `AssetSink`, `import_path_with_sink`, `into_page_op_batches`, and `StoreAssetSink` in CLI
  `import`. Run `cargo test --workspace`: PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(import-one): stream assets straight to store via AssetSink during
  import (M14-1)`.

---

### Task 9: CI memory and scroll/fling budget enforcement + Linux/iGPU verification (M14-1)

Implementer: neon

**Files:**
- Modify: `crates/oxnote-desktop/tests/automation.rs`:
  - In CI debug test `memory_and_scroll_budget`: tighten deterministic assertions (`store_loaded_pages <= 3`,
    `store_cached_bytes <= 34 MiB`, `image_cache_bytes <= 64 MiB`, `pdf_cache_bytes <= 48 MiB`, `ink_gpu_bytes <= 24
    MiB`, RSS delta over empty shell bounded, zero page-walk leak; NO 16.7 ms wall-clock check on 2-vCPU debug
    lavapipe).
  - In `#[ignore]` release soak `memory_and_scroll_full`: assert all cache caps + warm open time <= baseline + scroll/
    fling frame `p99 <= 16.7 ms` (on real GPU; printed and asserted).
- Modify: `crates/oxnote-canvas/examples/bench.rs` (add explicit budget pass/fail summary for `--memory`: scroll &
  fling `p99 <= 16.7 ms`, `ink_gpu_bytes <= 24 MiB`, `image_cache_bytes <= 64 MiB`, `pdf_cache_bytes <= 48 MiB`)
- Modify: `web/test/smoke.js` (assert lazy asset fetch count matches only viewed pages, `sync_status` clean without
  fetching assets, `changed_files` empty after browsing, page walk + fling stays bounded)
- Modify: `docs/superpowers/milestones/m14-memory-and-loading.md` (record after-M14 synthetic CI, Intel iGPU, and
  anonymized P1/P2 Linux release measurements; set M14-1 status to `needs check (Windows: W1-W5)`)
- Modify: `README.md` (document `stats.memory` in the automation section and `--synthetic-memory-notebook` /
  `bench -- --memory`)

**Interfaces:**
- Consumes: Tasks 1-8.
- CI gates:
  - Desktop CI (`OXNOTE_GUI_TEST=1 xvfb-run -a cargo test -p oxnote-desktop --features linux-gui --test automation
    memory_and_scroll_budget`) fails if page cache, GPU tile/image/PDF caps, or RSS delta exceed budget.
  - Web CI (`web/test/smoke.js`) fails if lazy assets are eagerly loaded, `changed_files` flags read-only assets, or
    page walk leaks unbounded memory.

- [ ] **Step 1: add strict budget assertions** to `memory_and_scroll_budget`, `memory_and_scroll_full`, and
  `web/test/smoke.js`. Verify they fail if a budget is temporarily lowered (sanity check) and pass at the spec budgets.
- [ ] **Step 2: full Linux & Intel iGPU verification:**
  - Run `OXNOTE_GUI_TEST=1 xvfb-run -a cargo test -p oxnote-desktop --features linux-gui --test automation
    memory_and_scroll_budget -- --nocapture` (debug, as CI runs it).
  - Run `OXNOTE_GUI_TEST=1 xvfb-run -a cargo test --release -p oxnote-desktop --features linux-gui --test automation
    memory_and_scroll_full -- --ignored --nocapture` (release soak).
  - Run `OXNOTE_GUI_TEST=1 xvfb-run -a cargo test --release -p oxnote-desktop --features linux-gui --test automation
    latency_relative -- --nocapture` (verify zero M10 latency regression!).
  - Run 3x `WGPU_BACKEND=vulkan WGPU_ADAPTER_NAME=intel cargo run --release -q -p oxnote-canvas --example bench --
    --synthetic-large` (verify all M10-4 budgets: 100 % zoom <= 8.97 ms, full page <= 37.7 ms, wet <= 2.0 ms).
  - Run 3x `WGPU_BACKEND=vulkan WGPU_ADAPTER_NAME=intel cargo run --release -q -p oxnote-canvas --example bench --
    --memory` (verify scroll & fling p99 <= 16.7 ms, `ink_gpu_bytes <= 24 MiB`).
  - Run web test (`web/test/smoke.js`).
  - If local P1/P2 folders are available on the Linux dev machine, measure release `oxnote info` (warm/cold), `oxnote
    render --page 1 / 83 / 29`, and `oxnote import` (P1/P2) and record anonymized numbers in the milestone file.
- [ ] **Step 3:** update `docs/superpowers/milestones/m14-memory-and-loading.md` (status `needs check (Windows: W1-W5)`
  + measured Linux/iGPU table). `cargo xtask ci`. Commit `test(desktop): enforce M14 memory and scroll budgets in CI
  (M14-1)`.

---

### Task 10: Windows verification on P2/P1 and close (M14-1)

Implementer: opus (supervisor runs Steps 1 and 3; any Windows DX12 / iGPU / Working Set fix goes to an opus
implementer)

- [ ] **Step 1:** supervisor sends W1-W5 to the Windows session (W1 can go right after Task 4, W2 after Task 6, W3-W5
  after Task 9); collects pass/fail and MB/ms measurements on P2 and P1 release builds.
- [ ] **Step 2:** any Windows failure or budget miss (> 300 MB steady on P2/P1, > 16.7 ms p99 scroll/fling, empty hole,
  or M10 regression) becomes a targeted fix with a regression test.
- [ ] **Step 3:** final whole-branch review clean, `cargo xtask ci` green; record final Windows P2/P1 release numbers
  in `docs/superpowers/milestones/m14-memory-and-loading.md`, set M14-1 to `done (<commit>)`, and close M14 in both
  `docs/superpowers/milestones/m14-memory-and-loading.md` and `docs/superpowers/roadmap.md` (1-3 line result summary).
  Commit `docs(milestones): close m14 memory and loading (M14-1)`.
