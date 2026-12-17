# M14 Memory and Loading Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** opening and scrolling through a large real notebook (P2: 105 pages, 179,806 blocks, 17.37 M ink points, 464
assets) stays under **300 MB** steady RAM on Windows (down from 2,406 - 3,106 MB), with warm open faster than today,
no scroll/fling frame over **16.7 ms p99**, no empty holes during flinging, zero M10 latency regressions, and full
sync folder format compatibility (`FOLDER_FORMAT = 1`).

**Architecture:** compact canonical ink storage (`StrokePoints`, 10 B/pt) and a lightweight `NotebookIndex` (< 100 KiB)
eliminate redundant copies across desktop, CLI, and web; a page-lazy `Store` backed by a hand-written binary
page-partitioned local cache (`SNAPSHOT_FORMAT = 4`, zero new deps) keeps only the active page and 1-2 prefetched
neighbours in RAM; `oxnote-canvas` drops CPU `Scene::shapes` after upload, pages Level 0 ink in spatial GPU tiles with
always-resident Level 1 fallback, streams images on demand at the displayed mip tier with separate CPU (16 MiB) and
GPU (64 MiB) LRU caches, skips PDF printout previews when PDF tiles are active, caps PDF tiles (48 MiB, 16 MiB
page-switch trim) and open `hayro` PDFs (32 MiB), and prefetches along scroll velocity; `oxnote-import-one` streams
assets straight to disk via `AssetSink`.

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
  contained, well-specified tasks).

## Review Focus

1. **Page-lazy store convergence, conflicts, and Yrs merge on evicted/unloaded pages:** a remote op targeting a block
   on an unloaded page, a concurrent `DeletePage` against a block write on an unloaded page, and a corrupt or truncated
   `pages/<id>.bin` must all produce exact M2/M6 semantics without panicking: Task 3
   `remote_block_op_on_unloaded_page_resolves_via_block_index`, `delete_page_conflict_without_loading_page`,
   `corrupt_page_cache_rebuilds_from_logs`.
2. **Spatial Level 0 ink tiles vs `owners.rs`, z-order, erasing, and lifted selection restore:** a stroke never splits
   across GPU tile buffers, erasing or lifting a stroke stays hidden after a tile is evicted and re-uploaded, and
   `unlift(restore=true)` reproduces exact pre-lift pixels after CPU `Scene::shapes` are dropped: Task 5
   `paged_ink_matches_contiguous_exact`, `erased_stroke_stays_hidden_after_tile_eviction`,
   `unlift_restore_matches_after_cpu_shapes_dropped`.
3. **Zero empty holes and zero stalls during fast scrolling / flinging:** an un-uploaded Level 0 ink tile draws its
   always-resident Level 1 range instead of blank space; an image decoding its sharp tier draws its cached thumbnail
   instead of blank space; uploads obey per-frame byte budgets: Task 5 `missing_l0_tile_falls_back_to_level_1`,
   Task 6 `async_image_draws_thumbnail_until_sharp_arrives`, Task 9 `memory_and_scroll_budget`.
4. **PDF preview skip preserves fallback when PDF asset is absent:** skipping OneNote printout previews saves 172 MiB
   on real PDF pages while keeping the `images_files_pdf` golden byte-identical and preserving previews for still-syncing
   PDFs: Task 6 `pdf_preview_skipped_when_pdf_asset_present`, existing golden `images_files_pdf`.
5. **Web lazy asset loading preserves `sync_status()` without reading asset bytes:** missing, incomplete, and
   unreadable assets are still reported accurately at open while 0 asset bytes enter wasm linear memory until a page
   requests them: Task 4 `lazy_assets_report_sync_status_without_reading_bytes` and `web/test/smoke.js`.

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
  walk, and visual smoothness (any stutters or empty holes). Expected: steady MB after walk under **300 MB** (target
  ~210 - 265 MB vs 2,772 - 3,106 MB baseline), smooth 60+ fps scrolling/flinging with zero holes.
- **W4 P1 multi-section notebook + CLI `import`/`info`/`render` (after Task 8 & 9).** Open P1 folder in desktop and
  walk pages; run `oxnote info` (warm) and `oxnote render --page 83` on P2 and `oxnote import` on P1. Record: P1
  desktop steady MB (< 300 MB), CLI wall times and peak MB vs baseline.
- **W5 M10 regression check + Web Edge check (after Task 9).** Run
  `cargo test --release -p oxnote-desktop --test automation latency_full -- --ignored --nocapture` and
  `memory_and_scroll_budget`; verify writing, lasso, selection drag, smooth zoom, and touch fling on P2 #83 feel
  unchanged from M10. Open a multi-page notebook folder in Edge web viewer, verify pages switch smoothly and DevTools
  memory stays bounded without OOM.

---

### Task 1: Compact `StrokePoints`, raw `packed` codec, `NotebookIndex`, and flat `StrokeIndex` (M14-1)

Implementer: opus

**Files:**
- Modify: `crates/oxnote-core/src/ink.rs` (`StrokePoints`, `StrokeExtras`, `pub mod packed`),
  `crates/oxnote-core/src/asset.rs` (`AssetSource::has_asset`),
  `crates/oxnote-core/src/notebook.rs` (`Notebook::index`),
  `crates/oxnote-core/src/lib.rs` (export `index`, `StrokePoints`, `NotebookIndex`, `PageSummary`, `PageResources`,
  `PageContext`),
  `crates/oxnote-core/src/synthetic.rs`
- Create: `crates/oxnote-core/src/index.rs`
- Modify: `crates/oxnote-store/src/points.rs` (wrap `oxnote_core::ink::packed` with base64url; keep public API & wire
  format 100 % unchanged), `crates/oxnote-store/src/compact.rs`, `crates/oxnote-store/src/store.rs` (`has_asset`)
- Modify: `crates/oxnote-ink/src/index.rs` (flat `pts` arena + `from_strokes` bulk build), `crates/oxnote-ink/src/hit.rs`,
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
  - Methods: `new()`, `with_capacity(usize)`, `len()`, `is_empty()`, `get(usize) -> Option<InkPoint>`, `first()`,
    `last()`, `iter() -> impl ExactSizeIterator<Item = InkPoint> + '_`, `push(InkPoint)`, `extend(...)`,
    `truncate(usize)`, `clear()`, `set(usize, InkPoint)`, `xy(&self) -> &[[f32; 2]]`, `pressure_at(&self, usize) ->
    Option<f32>`, `has_pressure(&self) -> bool`, `canonicalize(&mut self)`, `translate(&mut self, dx: f32, dy: f32)`,
    `to_vec(&self) -> Vec<InkPoint>`, `heap_bytes(&self) -> usize`.
  - Traits: `Clone, Debug, Default, PartialEq`, `From<Vec<InkPoint>>`, `FromIterator<InkPoint>`, `Serialize`,
    `Deserialize` (JSON array of `InkPoint`, byte-identical to today's model JSON).
  - `Stroke::points` becomes `pub points: StrokePoints` (field name stays `points`, so `op.rs` field review stays
    happy; `Stroke::canonicalize` packs `exact_pressure` into `Vec<u16>` and drops `extras` if empty).
- `oxnote_core::ink::packed`:
  - `pub enum PackedError { Truncated, Varint, Flags(u8), Value, Trailing(usize) }`
  - `pub fn encode_raw(points: &StrokePoints) -> Vec<u8>` (exact binary payload of `oxnote-store::points` before
    base64url)
  - `pub fn decode_raw(bytes: &[u8]) -> Result<StrokePoints, PackedError>` (decodes directly into `xy` + packed `u16`
    `pressure`, zero intermediate `Vec<InkPoint>`)
- `oxnote_core::index`:
  - `NotebookIndex { id, name, color, entries: Vec<IndexEntry>, assets: BTreeMap<AssetId, Asset>, documents:
    Vec<PdfDocument> }`
  - `IndexEntry::{ Group(IndexGroup), Section(IndexSection) }`, `PageSummary { id, title, level, created_ms,
    modified_ms, author, background, counts: BlockCounts, ink_points: usize }` with `display_title(&self) -> &str`
  - `PageResources { pub assets: BTreeMap<AssetId, Asset>, pub documents: Vec<PdfDocument> }`
  - `pub trait PageContext` (`asset`, `document`, default `resolve_pdf_page`, `is_pdf_page_removed`), implemented for
    `Notebook`, `NotebookIndex`, `PageResources`. `Canvas::set_page` and `PagePreparer::prepare` take
    `context: &impl PageContext` (existing `&Notebook` callers compile unchanged).
- `AssetSource::has_asset(&self, hash: &ContentHash) -> bool` (default `self.asset_bytes(hash).is_some()`; overridden
  in `MemoryAssetStore` and `Store` to check presence/len without reading bytes).
- `oxnote_ink::StrokeIndex`: flat `pts: Vec<[f32; 3]>` arena, `Entry { key, range: Range<u32>, bounds }`, plus
  `pub fn from_strokes<'a>(iter: impl IntoIterator<Item = (K, &'a Stroke, Point)>) -> Self` which calls
  `shrink_to_fit()` on cell vectors.

- [ ] **Step 1: failing tests**
  - In `oxnote-core/src/ink.rs`: `stroke_points_roundtrip_all_channels` (every combination of pressure/tilt/azimuth/t_ms
    none/all/some, exact vs canonical), `canonical_pressure_stroke_is_ten_bytes_per_point` (10,000 canonical points
    with pressure -> `heap_bytes() == 100_000`, `extras.is_none()`), `packed_raw_roundtrip_and_strict_reject` (mutated,
    truncated, overlong varint, off-grid values rejected cleanly).
  - In `oxnote-core/src/index.rs`: `notebook_index_matches_notebook_tree_and_counts` (groups, sections, sub-pages,
    `BlockCounts`, `ink_points`, `PageContext` lookups).
  - In `oxnote-ink/src/index.rs`: `from_strokes_matches_incremental_insert` (exact same `hit_segment`, `in_rect`, and
    `bounds` on seeded strokes, flat `pts.len()` equals total points).
  Run `cargo test -p oxnote-core -p oxnote-ink`: FAIL.
- [ ] **Step 2: implement** `StrokePoints`, `packed`, `index.rs`, `has_asset`, flat `StrokeIndex`, and update all
  workspace callers; `oxnote-store::points` wraps `packed` with base64url. Run `cargo test --workspace` and
  `cargo check -p oxnote-web --target wasm32-unknown-unknown`: PASS (every existing golden and store roundtrip test
  unchanged).
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(core): compact StrokePoints, packed codec, NotebookIndex and flat
  StrokeIndex (M14-1)`.

---

### Task 2: Synthetic multi-page memory/scroll benchmark and baseline harness (M14-1)

Implementer: neon

**Files:**
- Create: `crates/oxnote-desktop/src/mem.rs` (process RSS/HWM reader: `/proc/self/status` on Linux,
  `K32GetProcessMemoryInfo` on Windows, `None` elsewhere)
- Modify: `crates/oxnote-desktop/Cargo.toml` (add `Win32_System_ProcessStatus`, `Win32_System_Threading` to existing
  `windows` crate features; no new crates!)
- Modify: `crates/oxnote-desktop/src/main.rs` (`mod mem;`, hidden `--synthetic-memory-notebook <dir>`),
  `crates/oxnote-desktop/src/app/automation.rs` (add `memory` object to `stats` response: `rss_bytes`, `hwm_bytes`,
  `store_loaded_pages`, `store_cached_bytes`, `pdf_cache_bytes`, `image_cache_bytes`, `ink_gpu_bytes`),
  `crates/oxnote-desktop/tests/automation.rs` (add `memory_and_scroll_budget` GUI test)
- Modify: `crates/oxnote-canvas/examples/bench.rs` (add `--memory` mode measuring 100 % scroll & 8 px/ms fling p50/p95/
  p99 frame times and cache byte counters on `LARGE_STROKES`),
  `crates/oxnote-canvas/src/lib.rs` (placeholder `image_cache_bytes(&self) -> u64` and `ink_gpu_bytes(&self) -> u64`
  reporting current uploaded image & shape buffer bytes)
- Modify: `web/test/smoke.js` (add multi-page memory & scroll-fling section recording timing/heap stats, budget
  assertions tightened in Task 9)
- Modify: `docs/superpowers/milestones/m14-memory-and-loading.md` (add synthetic baseline table alongside the P1/P2
  baseline)

**Interfaces (produces, used by Tasks 3-9):**
- `oxnote-desktop/src/mem.rs`: `#[derive(Clone, Copy, Debug)] pub struct ProcessMemory { pub rss_bytes: u64, pub
  hwm_bytes: u64 }`, `pub fn current() -> Option<ProcessMemory>` (`parse_proc_status(&str) -> Option<ProcessMemory>`
  unit-tested on every OS).
- `write_synthetic_memory_notebook(dir: &Path)` (also invoked by `oxnote-desktop --synthetic-memory-notebook <dir>`):
  deterministic `SplitMix64` generator writing an `.oxnote` folder (with `oxnote_pdf::testpdf` and procedural PNGs via
  existing `image` crate) containing:
  - 24 pages in 2 sections:
    - 18 ink pages (300 strokes each, mix of pressure and `fit_to_curve`),
    - 1 huge ink page (`10_000` strokes via `oxnote_core::synthetic::ink_page(10_000)`, plus 4 1600x1200 RGBA PNGs),
    - 3 image-heavy pages (6 1600x1200 RGBA PNGs each, 2 with real transparency and 4 opaque RGBA),
    - 2 PDF printout pages (6 `pdf_page` blocks each from a 12-page `testpdf` PDF, each with a 1200x1600 preview PNG!).
- Automation `stats` response gains `"memory": { "rss_bytes", "hwm_bytes", "store_loaded_pages", "store_cached_bytes",
  "pdf_cache_bytes", "image_cache_bytes", "ink_gpu_bytes" }`.
- Desktop GUI test `memory_and_scroll_budget` (`#[cfg_attr(not(gui_test), ignore = ...)]`): opens the synthetic memory
  notebook, records open-to-first-page ms, walks all 24 pages via `page` + `wait_idle`, switches to the huge ink page,
  scripts 40 wheel scrolls and 3 upward/downward touch flings, reads `stats` (peak `hwm_bytes`, steady `rss_bytes`,
  cache bytes, frame p50/p95/p99), and prints the summary (assertions added in Tasks 4, 5, 6, 7, 9).

- [ ] **Step 1: failing tests**
  - Unit tests in `mem.rs`: `parses_linux_proc_status` (VmRSS + VmHWM KiB -> exact bytes), `current_returns_nonzero_on_linux`.
  - Unit test in `main.rs`: `synthetic_memory_notebook_has_expected_counts` (24 pages, 1 huge page, 22 images, 12 PDF
    pages with previews).
  - Run `cargo test -p oxnote-desktop`: FAIL.
- [ ] **Step 2: implement** `mem.rs`, `--synthetic-memory-notebook`, `stats.memory`, `bench -- --memory`,
  `memory_and_scroll_budget`, and the `web/test/smoke.js` scroll/walk measurement section.
- [ ] **Step 3: measure baseline** on Linux (`OXNOTE_GUI_TEST=1 xvfb-run -a cargo test --release -p oxnote-desktop
  --features linux-gui --test automation memory_and_scroll_budget -- --nocapture`, plus 3 runs of
  `WGPU_BACKEND=vulkan WGPU_ADAPTER_NAME=intel cargo run --release -q -p oxnote-canvas --example bench -- --memory`).
  Record baseline numbers in `docs/superpowers/milestones/m14-memory-and-loading.md`.
- [ ] **Step 4:** `cargo xtask ci`. Commit `test(desktop): synthetic multi-page memory and scroll benchmark baseline
  (M14-1)`.

---

### Task 3: Page-lazy `Store`, v4 binary local cache (`SNAPSHOT_FORMAT = 4`), partitioned conflicts, and `Editor` (M14-1)

Implementer: opus

**Files:**
- Create: `crates/oxnote-store/src/cache_codec.rs` (hand-written binary encoder/decoder for `index.bin`, `pages/<id>.bin`,
  `blocks.bin` with SHA-256 tail check; `#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used,
  clippy::panic, clippy::indexing_slicing))]`)
- Modify: `crates/oxnote-store/src/store.rs` (bump `SNAPSHOT_FORMAT` to `4`, page-lazy `Store` with LRU `PageCache`,
  streaming single-device & k-way multi-device cold replay, incremental `write_snapshot`),
  `crates/oxnote-store/src/state.rs` (`MetaState`, `PageState` with cached `counts`/`ink_points`/`has_pdf`/`empty`,
  `PageData`, `State` compatibility helper if needed for tests),
  `crates/oxnote-store/src/conflict.rs` (split into global `ConflictTracker` + `page_last_write` + per-page
  `PageConflicts`),
  `crates/oxnote-store/src/op.rs` (update `REVIEWED` to format `4`),
  `crates/oxnote-store/src/status.rs`, `crates/oxnote-store/src/lib.rs`
- Modify: `crates/oxnote-store/tests/log.rs`, `crates/oxnote-store/tests/conflicts.rs`,
  `crates/oxnote-store/tests/convergence.rs`, `crates/oxnote-store/tests/text_merge.rs`
- Modify: `crates/oxnote-editor/src/editor.rs` (use `MetaState` + pinned `PageData`, `Editor::index()`,
  `Editor::prefetch_page()`, `Editor::without_store_owned()`),
  `crates/oxnote-editor/src/editor/pdf.rs` (only load pages where `PageState::has_pdf`),
  `crates/oxnote-editor/tests/editor.rs`
- Modify: `crates/oxnote-cli/tests/store_cli.rs` (update snapshot file check from `<device>.json` to
  `v4/<device>/index.bin`)

**Interfaces (produces, used by Tasks 4, 8, 9):**
- `oxnote_store::SNAPSHOT_FORMAT = 4`; `FOLDER_FORMAT = 1` unchanged.
- `oxnote_store::DEFAULT_PAGE_CACHE_BYTES: usize = 32 * 1024 * 1024`.
- `Store<S, C>` new/updated methods:
  - `pub fn meta(&self) -> &MetaState`
  - `pub fn index(&self) -> NotebookIndex` (reads `meta` only; loads 0 pages!)
  - `pub fn pin_page(&mut self, id: Option<PageId>) -> Result<(), StoreError>` (loads & pins `id`, unpins previous page
    and runs LRU eviction)
  - `pub fn prefetch_page(&mut self, id: PageId) -> Result<(), StoreError>` (loads into LRU without pinning)
  - `pub fn page(&mut self, id: PageId) -> Result<Option<Page>, StoreError>` (loads via LRU cache and materializes that
    1 page)
  - `pub fn page_data(&self, id: PageId) -> Option<&PageData>` (zero-clone access to a loaded/pinned page's blocks &
    Yrs `TextDocs`)
  - `pub fn notebook(&self) -> Notebook` (keeps `&self` signature by streaming unloaded pages from `self.cache`)
  - `pub fn loaded_page_count(&self) -> usize` and `pub fn cached_page_bytes(&self) -> usize`
  - `pub fn set_page_cache_budget(&mut self, bytes: usize)`
  - `pub fn cache_warm(&self) -> bool` (whether `open_with_cache` started from a valid v4 cache without full replay)
- Local cache files under `C`: `v4/<device>/index.bin` (magic `OXNI`), `v4/<device>/blocks.bin` (magic `OXNB`, sorted
  `(BlockId, PageId)`), `v4/<device>/pages/<page_id>.bin` (magic `OXNP`, ink via `oxnote_core::ink::packed`, non-ink
  via length-prefixed JSON, per-page `SavedTextDocs`, per-page `PageConflicts`, trailing 32-byte `ContentHash`).
  `write_snapshot()` writes dirty page files, deletes removed page files, writes `blocks.bin`, then atomically
  `replace`s `index.bin` last.
- `Editor<S, C>`:
  - `pub fn index(&self) -> NotebookIndex`
  - `pub fn meta(&self) -> &MetaState`
  - `pub fn prefetch_page(&mut self, id: PageId) -> Result<(), EditorError>`
  - `pub fn without_store_owned(notebook: Notebook) -> Self` (moves `notebook` with zero clone; `without_store(&nb)`
    delegates to `without_store_owned(nb.clone())`)
  - `Editor::open_page(id)` pins `id` in `Store` and builds `PageCache` strictly from `page_data(id)`.

- [ ] **Step 1: failing tests** in `oxnote-store/tests/log.rs` & `conflicts.rs`:
  - `v4_cache_loads_index_without_loading_pages`: import 20-page notebook, `write_snapshot`, reopen with cache ->
    `loaded_page_count() == 0`, `index()` has all 20 pages with exact `BlockCounts` and `ink_points`.
  - `page_lru_evicts_unpinned_pages_to_budget`: set budget tiny, walk 20 pages via `pin_page` ->
    `loaded_page_count() <= 2` at every step, pinned page always readable, reopening any evicted page yields exact
    blocks.
  - `old_v3_json_snapshot_ignored_and_rebuilt`: place a v3 `<device>.json` in cache -> ignored with warning, notebook
    opens identically from logs, `write_snapshot()` writes `v4/<device>/index.bin`.
  - `corrupt_page_cache_rebuilds_from_logs`: flip a byte in `v4/<device>/pages/<id>.bin` and truncate another -> store
    detects checksum/parse error, warns, falls back to log replay, returns exact page without panic.
  - `remote_block_op_on_unloaded_page_resolves_via_block_index`: Device A opens warm (page 2 unloaded), Device B sends
    `AddStrokes`, `UpdateBlock`, `TextUpdate`, and `DeleteBlock` on page 2 -> Device A `refresh()` resolves page 2 via
    `blocks.bin`, applies all ops, converges identically with fresh replay.
  - `delete_page_conflict_without_loading_page`: Device A opens warm (page 2 unloaded), Device B concurrently deletes
    page 2 after Device A created a block on page 2 -> `DeleteWon` reported on page 2 identically to full replay!
  - `dirty_evicted_page_survives_before_write_snapshot`: edit page 1, pin page 2 with tiny budget (evicting dirty page
    1), switch back to page 1 -> edits preserved!
  - Editor test: `editor_open_page_pins_active_and_unpins_previous`.
  Run `cargo test -p oxnote-store -p oxnote-editor`: FAIL.
- [ ] **Step 2: implement** `cache_codec.rs`, page-lazy `Store`, partitioned `ConflictTracker`, streaming cold replay,
  and `Editor` updates. Verify all existing store tests (`convergence`, `conflicts`, `partial`, `roundtrip`,
  `text_merge`, `log`) and `oxnote-editor` tests PASS, and `cargo check -p oxnote-web --target wasm32-unknown-unknown`
  PASSES.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(store): page-lazy store, v4 binary local cache and partitioned
  conflicts (M14-1)`.

---

### Task 4: Eliminate redundant notebook copies in Desktop, CLI & Web + Desktop local cache + Web lazy assets (M14-1)

Implementer: opus

**Files:**
- Modify: `crates/oxnote-desktop/src/load.rs` (remove `Loaded::notebook`, wire `Store::open_with_cache` with
  `oxnote_store::local::snapshot_dir`, persist cache on cold open, `Editor::without_store_owned` for `.one`,
  `FolderAssets::has_asset`),
  `crates/oxnote-desktop/src/tree.rs` (operate on `&NotebookIndex` and `PageId`),
  `crates/oxnote-desktop/src/app.rs` (delete `Doc::notebook`, use `Doc::index`, `largest_page` from `PageSummary`,
  `rebuild_tree` via `doc.editor.index()`, neighbour page prefetch, incremental `write_snapshot` on page switch / close,
  pass `PageResources` to `PagePreparer`),
  `crates/oxnote-desktop/src/app/automation.rs` (wire real `store_loaded_pages` and `store_cached_bytes` into
  `stats.memory`)
- Modify: `crates/oxnote-cli/src/source.rs` (eliminate `store.notebook()` clone; expose `Opened::Store` / `Imported`),
  `crates/oxnote-cli/src/main.rs` (`info` from `index()`, `convert` streaming per page),
  `crates/oxnote-cli/src/render.rs` (`find_page` on `NotebookIndex`, load 1 page only),
  `crates/oxnote-cli/src/edit.rs` (`insert_pdf` resolves page via `index()`),
  `crates/oxnote-cli/src/probe.rs` (iterate pages one at a time via `Store::page`)
- Modify: `crates/oxnote-web/src/notebook.rs` (`tree_from_index`, `PageStorage` lazy asset metadata map + 32 MiB LRU
  asset byte cache + `has_asset`),
  `crates/oxnote-web/src/viewer.rs` (stop calling `opened.editor.notebook()`, expose `add_asset_meta(path, size)`,
  `take_asset_requests() -> String`, `provide_asset(path, bytes)`, `asset_unavailable(path, error)`),
  `web/main.js` (keep `File` handles in JS, pass `add_asset_meta` for `assets/**` at open, fulfill
  `take_asset_requests()` asynchronously with `await file.arrayBuffer()`),
  `web/test/smoke.js` (add lazy-asset verification check)

**Interfaces:**
- Consumes: Task 1 (`NotebookIndex`, `PageSummary`, `PageResources`, `AssetSource::has_asset`), Task 3 (page-lazy
  `Store`, `Editor::index`, `Editor::prefetch_page`, `Editor::without_store_owned`).
- Produces:
  - `oxnote-desktop/src/load.rs`: `pub type NotebookEditor = Editor<FsStorage, FsStorage>;` and
    `pub struct Loaded { pub assets: Box<dyn AssetSource + Send + Sync>, pub warnings: Vec<String> }`.
  - `oxnote-desktop/src/tree.rs`: `rows(index: &NotebookIndex) -> Vec<Row>`, `pages(index: &NotebookIndex) ->
    Vec<PageId>`, `page(index: &NotebookIndex, id: PageId) -> Option<&PageSummary>` (or `PageRef` wrapping `PageId`).
  - `oxnote-web`: `PageStorage::add_asset_meta(&mut self, path: &str, size: u64)`,
    `PageStorage::provide_asset(&mut self, path: &str, bytes: Vec<u8>)` (evicts oldest clean read-only assets above
    `DEFAULT_WEB_ASSET_BYTES = 32 * 1024 * 1024`; unsaved newly inserted assets are pinned until `mark_saved`).
  - Zero calls to `Store::notebook()` or `Editor::notebook()` remain in `oxnote-desktop/src/`, `oxnote-web/src/`,
    `oxnote-cli/src/main.rs` (`info`), `oxnote-cli/src/render.rs`, or `oxnote-cli/src/edit.rs`.

- [ ] **Step 1: failing tests**
  - In `oxnote-desktop/src/tree.rs`: `tree_builds_from_notebook_index_without_blocks`.
  - In `oxnote-desktop/tests/automation.rs`: assert in `memory_and_scroll_budget` that after walking all 24 pages,
    `stats.memory.store_loaded_pages <= 3` and `store_cached_bytes <= 34 * 1024 * 1024`.
  - In `oxnote-web/src/notebook.rs`: `lazy_assets_report_sync_status_without_reading_bytes` (open notebook with only
    `add_asset_meta` for assets -> `sync_status()` reports 0 problems when sizes match, reports incomplete/missing when
    a size differs or asset is absent, 0 asset bytes loaded in `PageStorage`; `provide_asset` evicts LRU above budget
    while keeping unsaved assets).
  - In `web/test/smoke.js`: verify opening a folder reads `oxnote.json` + `log/**` only, and only fetches assets of
    pages actually viewed.
  Run `cargo test -p oxnote-desktop -p oxnote-web -p oxnote-cli`: FAIL.
- [ ] **Step 2: implement** Desktop, CLI, and Web changes. Run `cargo test --workspace`, desktop GUI tests
  (`OXNOTE_GUI_TEST=1 xvfb-run -a cargo test -p oxnote-desktop --features linux-gui`), and `web/test/smoke.js`: PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(apps): remove duplicate notebook copies, wire desktop v4 cache and
  web lazy assets (M14-1)`.

---

### Task 5: Drop CPU `Scene::shapes` and page Level 0 ink in spatial GPU tiles (M14-1)

Implementer: opus

**Files:**
- Create: `crates/oxnote-canvas/src/ink_tiles.rs` (spatial tile partitioning, compact `oxnote_core::ink::packed` CPU
  backing, `InkTileCache` LRU with byte budget & per-frame upload budget, hidden-stroke tracking across eviction)
- Modify: `crates/oxnote-canvas/src/scene.rs` (partition Level 0 ink into `InkTileMap` when total Level 0 shapes >
  `INK_TILE_THRESHOLD_SHAPES`, store matching per-tile ranges in Level 1 for zero-hole fallback, keep non-ink shapes
  in contiguous per-command base slices, `Scene::drop_cpu_shapes()`),
  `crates/oxnote-canvas/src/render.rs` (`PageGpu` tiled Level 0 cache + always-resident Levels 1 & 2, `show_slices`
  replacing `show(&scene)`, per-frame tile upload within `ink_upload_budget`, Level 1 fallback for un-uploaded visible
  tiles, `ink_gpu_bytes()`),
  `crates/oxnote-canvas/src/lib.rs` (`set_prepared` drops CPU `Scene::shapes` & `Scene::highlighter`; `lift` builds
  `lifted_restore` slices for only lifted strokes; `unlift(restore=true)` writes `lifted_restore` back;
  `set_ink_budget`, `ink_gpu_bytes`, `set_ink_tile_threshold` test hook, `is_loading` includes pending ink tiles;
  `render_to_rgba` uploads all visible L0 tiles with `u64::MAX` budget),
  `crates/oxnote-canvas/tests/golden.rs`, `crates/oxnote-canvas/examples/bench.rs`

**Interfaces (produces, used by Tasks 7, 9):**
- Constants in `oxnote_canvas::ink_tiles`:
  - `pub const INK_TILE_PT: f32 = 1024.0;`
  - `pub const INK_TILE_THRESHOLD_SHAPES: usize = 65_536;` (~3 MiB; pages at or below use single contiguous L0 buffer)
  - `pub const DEFAULT_INK_GPU_BUDGET: u64 = 24 * 1024 * 1024;` (24 MiB)
  - `pub const DEFAULT_INK_UPLOAD_BUDGET: u64 = 4 * 1024 * 1024;` (4 MiB/frame)
- `Canvas` additions:
  - `pub fn set_ink_budget(&mut self, bytes: u64)`
  - `pub fn ink_gpu_bytes(&self) -> u64` (sum of resident L0 tile + L1/L2 + highlighter GPU shape buffer bytes)
  - `#[doc(hidden)] pub fn set_ink_tile_threshold(&mut self, shapes: usize)` (test hook to force tiled path on small
    golden pages)
  - `#[doc(hidden)] pub fn set_ink_upload_budget(&mut self, bytes: u64)` (test hook to test Level 1 fallback on 1st
    frame)
  - `#[doc(hidden)] pub fn cpu_shape_bytes(&self) -> usize` (asserts 0 after `set_prepared`!)
- Invariants:
  - Every stroke lives 100 % intact inside one `(cmd_idx, tx, ty)` tile so `owners::link_strokes` (`NEIGHBOURS = 8`) is
    never broken.
  - Non-ink shapes (header rule, table borders, placeholders, frames) stay in each `Cmd::Shapes` in exact z-order with
    images, text, and PDFs.
  - When a visible tile's Level 0 GPU buffer is not yet uploaded on the current frame, `render_page` draws that tile's
    exact sub-range from the always-resident Level 1 GPU buffer (zero empty holes, zero double-draw) and marks the
    frame not cacheable + `is_loading() == true`.
  - Erasing (`remove_strokes`) or lifting (`lift`) records `(BlockId, StrokeId)` in `hidden_strokes`, zeroes it in
    resident L0/L1/L2 GPU buffers, and skips it if a tile is later evicted and re-uploaded; `unlift(restore=true)`
    unmarks it and writes back `lifted_restore` slices.

- [ ] **Step 1: failing tests**
  - Unit tests in `ink_tiles.rs`: `tile_partition_keeps_every_stroke_whole`, `tile_lru_evicts_to_budget_keeping_visible`,
    `upload_respects_per_frame_budget`.
  - Golden tests in `crates/oxnote-canvas/tests/golden.rs`:
    - `cpu_shapes_dropped_after_upload`: after `set_page`, `canvas.cpu_shape_bytes() == 0`.
    - `unlift_restore_matches_after_cpu_shapes_dropped`: thin translucent + fit-to-curve + highlighter strokes lifted,
      dragged, `unlift(restore=true)` -> byte-identical pixels to pre-lift (coverage links intact).
    - `paged_ink_matches_contiguous_exact`: force `set_ink_tile_threshold(1)` on a multi-stroke page with images, text,
      and overlapping thin strokes -> pixels match contiguous Level 0 (`threshold = usize::MAX`) exact (0 mismatch)!
    - `missing_l0_tile_falls_back_to_level_1`: set `ink_upload_budget(0)` on frame 1 -> visible region renders Level 1
      (non-blank, close to full detail, `is_loading() == true`), then allow upload -> frame 2 renders exact Level 0.
    - `erased_stroke_stays_hidden_after_tile_eviction`: remove a stroke in tile A, set tiny `ink_budget`, pan to tile B
      (evicting A), pan back to tile A -> removed stroke stays gone!
  Run `cargo test -p oxnote-canvas`: FAIL.
- [ ] **Step 2: implement** `ink_tiles.rs`, `scene.rs`, `render.rs`, `lib.rs`. Verify every existing golden is
  byte-identical and all new tests PASS.
- [ ] **Step 3: bench** on Intel iGPU (3 runs):
  - `bench -- --synthetic-large`: 100 % zoom mean <= 8.97 ms, full page mean <= 37.7 ms, wet-only mean <= 2.0 ms.
  - `bench -- --memory`: `ink_gpu_bytes <= 24 MiB`, scroll/fling p99 <= 16.7 ms.
- [ ] **Step 4:** `cargo xtask ci`. Commit `perf(canvas): drop CPU shapes and page Level 0 ink in spatial GPU tiles
  (M14-1)`.

---

### Task 6: Skip PDF previews when PDF tiles active, zero-alpha decode fast path, and viewport-driven async image cache (M14-1)

Implementer: opus

**Files:**
- Modify: `crates/oxnote-canvas/src/images.rs` (zero-alpha scan fast path, drop `base` before linear mip loop,
  streaming level-by-level `to_srgb`, `tier_side_for(displayed_px, max_side)`, bounded large-image concurrency,
  `ImageCpuCache` LRU with `DEFAULT_IMAGE_CPU_BUDGET = 16 MiB`),
  `crates/oxnote-canvas/src/scene.rs` (`ImageQuad` carries `hash: ContentHash`, `max_side: u32`, `texture: Option<usize>`
  for sync vs async; `BlockContent::PdfPage` skips `p.preview` when `prefer_pdf_tiles && has_pdf_asset`),
  `crates/oxnote-canvas/src/render.rs` (`ImageGpuCache` LRU with `DEFAULT_IMAGE_GPU_BUDGET = 64 MiB`, drops CPU
  `Decoded` immediately after `queue.write_texture`, `DEFAULT_UPLOAD_BUDGET = 8 MiB/frame` interactive, fallback to
  best cached tier for zero holes),
  `crates/oxnote-canvas/src/lib.rs` (`CanvasOptions::{ prefer_pdf_tiles, async_images }`, `ImageKey`, `ImageRequest`,
  `take_image_requests`, `set_image`, `image_unavailable`, `image_failed`, `set_image_budget`, `image_cache_bytes`),
  `crates/oxnote-canvas/tests/golden.rs`
- Create: `crates/oxnote-desktop/src/image_worker.rs` (background image decoder with 16 MiB CPU thumbnail LRU)
- Modify: `crates/oxnote-desktop/src/main.rs`, `crates/oxnote-desktop/src/host/readback.rs`,
  `crates/oxnote-desktop/src/host/child.rs` (set `async_images: true`, `prefer_pdf_tiles: true`),
  `crates/oxnote-desktop/src/app.rs` (drive `take_image_requests()` -> `ImageWorker` -> `set_image`, track
  `image_jobs` in `automation::pending()`)
- Modify: `crates/oxnote-web/src/viewer.rs` (set `async_images: true`, `prefer_pdf_tiles: true`, decode visible image
  requests within per-frame budget + lazy JS asset fetch)

**Interfaces (produces, used by Tasks 7, 9):**
- `CanvasOptions` gains:
  - `pub prefer_pdf_tiles: bool` (default `true`; skips `PdfPageContent.preview` when `context.resolve_pdf_page` finds
    a document whose asset satisfies `assets.has_asset(&asset.hash)`)
  - `pub async_images: bool` (default `false` so synchronous goldens/`oxnote render`/`bench` stay unchanged; `true` in
    desktop and web)
- Constants:
  - `pub const DEFAULT_IMAGE_GPU_BUDGET: u64 = 64 * 1024 * 1024;` (64 MiB)
  - `pub const DEFAULT_IMAGE_CPU_BUDGET: u64 = 16 * 1024 * 1024;` (16 MiB)
  - `pub const IMAGE_THUMB_SIDE: u32 = 256;`
  - Tiers: `[256, 512, 1024, 2048, 4096]` (rounded up from `max(rect.w, rect.h) * px_per_pt`, clamped to `max_side`).
- `oxnote_canvas`:
  - `pub struct ImageKey { pub hash: ContentHash, pub max_side: u32 }`
  - `pub struct ImageRequest { pub key: ImageKey, pub asset: AssetId, pub priority: u8 }` (0 = visible thumbnail, 1 =
    visible sharp, 2 = prefetch thumbnail, 3 = prefetch sharp)
  - `Canvas::take_image_requests(&mut self) -> Vec<ImageRequest>`
  - `Canvas::set_image(&mut self, device, queue, key: ImageKey, decoded: Decoded)` (uploads to `ImageGpuCache`, drops
    CPU `decoded` right after upload)
  - `Canvas::image_unavailable(&mut self, key: ImageKey)` / `Canvas::image_failed(&mut self, key: ImageKey)`
  - `Canvas::set_image_budget(&mut self, bytes: u64)` / `Canvas::image_cache_bytes(&self) -> u64`
  - `pub fn decode_image(bytes: &[u8], max_side: u32, srgb: bool) -> Option<Decoded>` (public helper for host workers)

- [ ] **Step 1: failing tests**
  - Unit tests in `images.rs`: `opaque_rgba_png_takes_fast_path_losslessly` (opaque RGBA PNG matches linear path exact
    without `Rgba16`), `transparent_rgba_srgb_premultiplies_linearly` (semi-transparent pixel matches exact linear
    value), `tier_side_selection_rounds_up_and_clamps`, `image_cpu_cache_evicts_to_budget`.
  - Golden/canvas tests in `crates/oxnote-canvas/tests/golden.rs`:
    - `pdf_preview_skipped_when_pdf_asset_present`: PDF page with BOTH real PDF asset in store and a preview PNG ->
      0 image textures decoded/uploaded when `prefer_pdf_tiles: true`; when PDF asset is absent -> preview IS decoded
      (and existing `images_files_pdf` golden stays byte-identical!).
    - `async_image_draws_thumbnail_until_sharp_arrives`: `async_images: true`, frame 1 requests thumb + sharp; deliver
      thumb -> frame 2 draws thumb (non-blank); deliver sharp -> frame 3 matches `async_images: false` exact!
    - `image_gpu_cache_evicts_offscreen_to_budget`: set tiny `image_budget`, scroll across 10 images ->
      `image_cache_bytes() <= budget`, visible images stay sharp.
    - `decoded_cpu_pixels_dropped_after_upload`: strong count of `Decoded::levels` drops immediately after GPU upload.
  Run `cargo test -p oxnote-canvas`: FAIL.
- [ ] **Step 2: implement** canvas image cache/fast-path, PDF preview skip, desktop `ImageWorker`, and web async image
  wiring. Run `cargo test --workspace`, desktop GUI tests, and `web/test/smoke.js`: PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(canvas): async viewport image cache, zero-alpha fast path and PDF
  preview skip (M14-1)`.

---

### Task 7: Tight PDF tile & `hayro` LRU caps, `TextRenderer` trim, and velocity-directed scroll prefetch (M14-1)

Implementer: neon

**Files:**
- Modify: `crates/oxnote-canvas/src/pdf.rs` (lower `DEFAULT_BUDGET` from 256 MiB to `48 MiB`, add
  `DEFAULT_PAGE_SWITCH_TRIM_BYTES = 16 MiB`, add `TileCache::trim_to_thumbnails(budget: u64)` evicting non-thumbnail
  tiles first),
  `crates/oxnote-canvas/src/nav.rs` (add `pub fn prefetch_rect(visible: Rect, velocity_pt_per_s: Point) -> Rect` and
  `Navigator::velocity_pt_per_s(&self, view: &View) -> Point`),
  `crates/oxnote-canvas/src/render.rs` (shrink `self.text` to `max(text_batches, 4)` on page switch; track previous
  view origin/timestamp for scroll velocity),
  `crates/oxnote-canvas/src/lib.rs` (call `pdf_tiles.trim_to_thumbnails` on `set_prepared` / `clear_page`; pass
  `prefetch_rect` into Level 0 ink tile, image, and PDF thumbnail scheduling; accept optional velocity from
  `Navigator` or derive from view delta)
- Modify: `crates/oxnote-desktop/src/pdf_tiles.rs` (byte-budgeted LRU on `PdfTiles`: `DEFAULT_PDF_FILE_BUDGET = 32 MiB`,
  `MAX_OPEN_PDFS = 6`, min 1 open; track source PDF byte length per asset)
- Modify: `crates/oxnote-web/src/tiles.rs` (same byte-budgeted LRU `DEFAULT_PDF_FILE_BUDGET = 32 MiB`, `MAX_OPEN_PDFS
  = 6`, min 1 open on `TileRenderer`)
- Modify: `crates/oxnote-desktop/src/app.rs` and `crates/oxnote-web/src/viewer.rs` (pass `nav.velocity_pt_per_s(&view)`
  to `canvas.set_scroll_velocity(...)` before `render`)

**Interfaces (produces, used by Task 9):**
- `oxnote_canvas::pdf`:
  - `pub const DEFAULT_BUDGET: u64 = 48 * 1024 * 1024;` (48 MiB)
  - `pub const PAGE_SWITCH_THUMB_BUDGET: u64 = 16 * 1024 * 1024;` (16 MiB)
  - `TileCache::trim_to_thumbnails(&mut self, budget: u64)` (drops sharp tiles first, oldest first, then oldest
    thumbnails until `bytes <= budget`)
- `oxnote_canvas::nav`:
  - `pub const PREFETCH_MARGIN_FRAC: f32 = 0.25;`
  - `pub const PREFETCH_LOOKAHEAD_SECS: f32 = 0.35;`
  - `pub const PREFETCH_MAX_FRAC: f32 = 1.5;`
  - `pub fn prefetch_rect(visible: Rect, velocity_pt_per_s: Point) -> Rect`
  - `Navigator::velocity_pt_per_s(&self, view: &View) -> Point`
- `Canvas::set_scroll_velocity(&mut self, velocity_pt_per_s: Point)`
- `oxnote_desktop::pdf_tiles::PdfTiles::with_budget(bytes: u64, max_files: usize)` and
  `oxnote_web::tiles::TileRenderer::with_budget(bytes: u64, max_files: usize)` (defaults: 32 MiB, 6 files).

- [ ] **Step 1: failing tests**
  - In `oxnote-canvas/src/pdf.rs`: `default_budget_is_48_mib`, `trim_to_thumbnails_drops_sharp_before_thumbs` (fill
    with thumbnails + sharp tiles -> trim keeps thumbnails and drops sharp tiles until <= budget).
  - In `oxnote-canvas/src/nav.rs`: `prefetch_rect_expands_symmetrically_when_still`,
    `prefetch_rect_extends_leading_edge_with_velocity_and_clamps` (downward, upward, sideways, huge speed clamped at
    `1.5 * viewport`), `navigator_reports_fling_velocity_and_zero_when_idle`.
  - In `oxnote-desktop/src/pdf_tiles.rs` and `oxnote-web/src/tiles.rs`: `pdf_file_lru_evicts_by_bytes_and_count`
    (opening 8 PDFs evicts oldest to <= 6 and <= byte budget; least-recently-rendered evicted first; re-accessing an
    evicted asset reloads cleanly).
  Run `cargo test -p oxnote-canvas -p oxnote-desktop -p oxnote-web`: FAIL.
- [ ] **Step 2: implement** PDF caps, `TextRenderer` trim, `prefetch_rect`, and scroll velocity wiring. Run
  `cargo test --workspace`, desktop GUI tests, and `web/test/smoke.js`: PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(canvas): cap PDF caches, trim text renderers and prefetch along scroll
  velocity (M14-1)`.

---

### Task 8: Streaming OneNote import via `AssetSink` and streaming v4 cache write (M14-1)

Implementer: neon

**Files:**
- Modify: `crates/oxnote-import-one/src/lib.rs` (add `pub trait AssetSink`, `pub struct StreamedImport { pub notebook:
  Notebook, pub warnings: Vec<Warning> }`, `import_path_with_sink`; default `impl AssetSink for MemoryAssetStore`;
  `Importer` generic over `S: AssetSink`),
  `crates/oxnote-import-one/tests/fixtures.rs`
- Modify: `crates/oxnote-cli/src/main.rs` (`import` uses `StoreAssetSink` writing assets straight to
  `assets/<h0h1>/<sha256>` on disk without buffering them in `MemoryAssetStore`, attaches v4 `FsStorage` cache before
  applying ops in per-page chunks so pages spill during import, then calls `write_snapshot()`),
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
- `oxnote_store::into_page_op_batches(nb: Notebook) -> (Vec<Op>, Vec<Vec<Op>>)` (notebook/entries/assets/documents ops
  first, then one `Vec<Op>` per page so `oxnote import` applies and spills one page at a time!).

- [ ] **Step 1: failing tests**
  - In `oxnote-import-one/tests/fixtures.rs`: `import_path_with_sink_matches_import_path_exact` (on a fixture with
    images and PDF printouts, sink receives every asset byte and `StreamedImport::notebook` + `warnings` equal
    `import_path` exact; `MemoryAssetStore` never populated).
  - In `crates/oxnote-cli/tests/store_cli.rs`: `streaming_import_writes_v4_cache_and_identical_notebook` (import
    multi-section fixture, verify `v4/<device>/index.bin` and per-page files exist, `info`/`probe`/`convert` match
    source exact).
  Run `cargo test -p oxnote-import-one -p oxnote-cli`: FAIL.
- [ ] **Step 2: implement** `AssetSink`, `import_path_with_sink`, `into_page_op_batches`, and CLI `import` streaming.
  Run `cargo test --workspace`: PASS.
- [ ] **Step 3:** `cargo xtask ci`. Commit `perf(import-one): stream assets straight to store via AssetSink during
  import (M14-1)`.

---

### Task 9: CI memory and scroll/fling budget enforcement + Linux/iGPU verification (M14-1)

Implementer: neon

**Files:**
- Modify: `crates/oxnote-desktop/tests/automation.rs` (tighten `memory_and_scroll_budget` assertions: `store_loaded_pages
  <= 3`, `store_cached_bytes <= 34 MiB`, `image_cache_bytes <= 64 MiB`, `pdf_cache_bytes <= 48 MiB`, `ink_gpu_bytes <=
  24 MiB`, peak RSS delta budget over empty desktop shell, warm open time <= baseline, scroll/fling frame budget)
- Modify: `crates/oxnote-canvas/examples/bench.rs` (add explicit budget pass/fail summary for `--memory`: scroll &
  fling p99 <= 16.7 ms, `ink_gpu_bytes <= 24 MiB`, `image_cache_bytes <= 64 MiB`, `pdf_cache_bytes <= 48 MiB`)
- Modify: `web/test/smoke.js` (assert lazy asset fetch count matches only viewed pages, assert page walk + fling stays
  within frame/memory bounds)
- Modify: `docs/superpowers/milestones/m14-memory-and-loading.md` (record after-M14 synthetic CI, Intel iGPU, and
  anonymized P1/P2 Linux release measurements; set M14-1 status to `needs check (Windows: W1-W5)`)
- Modify: `README.md` (document `stats.memory` field in the automation section and `--synthetic-memory-notebook` /
  `bench -- --memory` if appropriate)

**Interfaces:**
- Consumes: Tasks 1-8.
- Locks in CI failure gates:
  - Desktop CI (`OXNOTE_GUI_TEST=1 xvfb-run -a cargo test -p oxnote-desktop --features linux-gui --test automation
    memory_and_scroll_budget`) fails if page cache, GPU tile/image/PDF caps, or peak RSS delta exceed budget.
  - Web CI (`web/test/smoke.js`) fails if lazy assets are eagerly loaded or page walk leaks unbounded memory.

- [ ] **Step 1: add strict budget assertions** to `memory_and_scroll_budget` and `web/test/smoke.js`. Verify they fail
  if a budget is temporarily lowered (sanity check) and pass at the spec budgets.
- [ ] **Step 2: full Linux & Intel iGPU verification:**
  - Run `OXNOTE_GUI_TEST=1 xvfb-run -a cargo test --release -p oxnote-desktop --features linux-gui --test automation
    memory_and_scroll_budget -- --nocapture`.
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
