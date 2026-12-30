# M14 Memory and loading: design

Milestone: [m14-memory-and-loading.md](../milestones/m14-memory-and-loading.md). Builds on the M2 store
([2026-12-04-m2-store-design.md](2026-12-04-m2-store-design.md)), the M6 sync status
([2026-12-05-m6-sync-status-design.md](2026-12-05-m6-sync-status-design.md)) and the M10 canvas UX
([2026-12-16-m10-canvas-ux-design.md](2026-12-16-m10-canvas-ux-design.md)).

## Intent

Opening and browsing a real notebook must use memory on OneNote's order of magnitude (under 300 MB steady with P2 open
and scrolled through) without giving up render and input latency, open speed, or smooth scrolling and flinging on huge
pages. Today, opening P2 (105 pages, 179,806 blocks, 17.37 M ink points, 464 assets) takes the desktop app to 2,406 MB
at page #1, 2,798 MB on page #83 (3,013 MB peak), and 3,106 MB peak (2,772 MB retained) during a 105-page walk, while
OneNote stays around 300 MB with several notebooks open.

## Measured baseline (2026-12-17)

Measured before any M14 change: Linux x86_64 release (`9be38bb`, Intel iGPU Vulkan) and Windows DX12 iGPU release
(`99a54c5` / `4e14da4`). Private sample names are anonymized (`P1`, `P2`, 1-based page indices `#1..#105`).

### Corpus profile

- **P2** (540 MiB `.one` single section): 105 pages, 179,806 blocks (`ink` 179,259, 99.2 % with 1 stroke each; `image`
  278; `text` 192; `pdf_page` 70; `file` 7), 180,968 strokes (50,150 `fit_to_curve`, 1,083 `highlighter`), 17,370,582
  points (pressure on 179,237 strokes; 0 strokes use `tilt`, `azimuth`, or `t_ms`), 7 `PdfDocument`s, 464 assets (93.20
  MiB disk; 1,839.84 MiB sum of decoded full-res RGBA). Store on disk: `assets/` 93.20 MiB, `log/` 151.90 MiB (38
  segments), v3 JSON snapshot 165.25 MiB.
  - Page #1 (opened first): 0 blocks.
  - Page #83 (largest ink): 14,981 blocks, 14,960 strokes, 1,669,875 points, 20 images (61.47 MiB raw RGBA, 81.90 MiB
    with mips).
  - Page #29 (heaviest raw images): 2,835 blocks, 200,167 points, 7 large images (69.46 MiB raw RGBA, 36.19 MiB capped
    with mips; +58-120 MiB transient sRGB `Rgba16` decode spike).
  - Page #104 (heaviest PDF printouts): 15 `pdf_page` blocks with 15 preview PNGs (64.41 MiB raw RGBA, 85.86 MiB with
    mips).
- **P1** (1.8 GiB `.one` + `.onetoc2`, 6 sections): 112 pages, 110,234 blocks, 35 `PdfDocument`s, 599 assets (916.76
  MiB disk). Store on disk: `assets/` 916.76 MiB, `log/` 84.42 MiB (22 segments), v3 JSON snapshot 92.59 MiB.

### Per-stage and per-owner measurements

| Stage / Owner | Platform | Wall (s) | Steady / Peak RAM | Root cause |
|---|---|---:|---:|---|
| P2 `oxnote import` | Linux release | 9.92 | 2,626 MiB peak | `onenote_parser::parse_section` alone peaks at 2,622 MiB; `write_snapshot` adds a 165-256 MiB JSON buffer spike |
| P1 `oxnote import` | Linux release | 18.62 | 2,296 MiB peak | All 6 sections parsed simultaneously + 917 MiB `MemoryAssetStore` buffered in RAM |
| P2 `oxnote info` (cold / warm) | Linux release | 1.59 / 1.51 | 1,467 MiB peak | Two full copies (`Store::state` 755 MiB + `store.notebook()` 711 MiB); warm JSON snapshot saves only 80 ms |
| P2 `oxnote render --page 1 / 83` | Linux release | 1.61 / 2.54 | 1,555 / 1,875 MiB | Same 2 full copies + wgpu/fonts (+89 MiB) + page #83 scene/images (+320 MiB) |
| P2 desktop open (page #1) | Windows DX12 | - | 2,406 MB (2,432 peak) | Three full copies (`Store::state` 792 MB + `Loaded::notebook` 745 MB + `Doc::notebook` 731 MB) + GPUI/DX12/fonts (~138 MB); desktop never used snapshot cache |
| P2 desktop `--largest` (page #83) | Windows DX12 | - | 2,798 MB (3,013 peak) | +392 MB steady (+607 MB peak): CPU `Scene::shapes` (~79 MiB) + `PagePreparer.images` CPU (~82 MiB) + `PageGpu` ink & textures (~190 MiB, counted in iGPU Private Bytes) + temp `Editor::page()` clone (+68.5 MiB) |
| P2 desktop 105-page walk | Windows DX12 | - | 2,772 MB after (3,106 peak) | +365 MB permanently retained: `TileCache` 256 MiB GPU budget never trimmed on page switch, unbounded `PdfTiles.files`, last page (#104) decoding 15 PDF preview PNGs (172 MiB CPU + GPU) |
| `Store::state` breakdown on P2 | Linux release | 1.05 warm | 755.4 MiB (920.6 peak) | `Vec<InkPoint>` at 40 B/pt = 662.6 MiB (60 % unused `Option` fields); `State::blocks` HashMap = 47.5 MiB; `ConflictTracker::writes` = 10.7 MiB; 165 MiB JSON read buffer peak |
| `StrokeIndex` on page #83 | Linux release | 0.077 build | 44.2 MiB | Per-stroke `Vec<[f32; 3]>` (19.1 MiB) + cell `HashMap` `Vec` slack (~25 MiB); lazy, 0 B while viewing |

## Goals

- **M14-1 steady memory budget:** P2 open and scrolled through all 105 pages (including page #83, #29, and #104) stays
  under **300 MB** steady Working Set / Private Bytes on Windows release, and P1 stays under **300 MB** steady.
- **Page-lazy loading:** Only the active page and 1-2 prefetched neighbours hold blocks in RAM; every other page keeps
  only lightweight index metadata (`NotebookIndex`, < 100 KiB on P2). Zero redundant full-notebook copies in desktop,
  web, or CLI.
- **Compact ink and index layout:** Canonical in-memory strokes shrink from 40 B/pt to 10 B/pt (4x smaller);
  `StrokeIndex` uses a flat point arena rebuilt on compaction with shrunk cell vectors.
- **Fast crash-safe local cache (`SNAPSHOT_FORMAT = 4`):** Copy-on-write page-partitioned binary local cache outside
  the synced folder opens P2 warm in under 50 ms store time (vs 1.05 s) without changing the sync folder format
  (`FOLDER_FORMAT = 1`).
- **Bounded CPU and GPU caches:** Images decoded on demand at the displayed mip tier with separate CPU (16 MiB) and GPU
  (64 MiB) LRU budgets, CPU pixels dropped right after GPU upload, PDF printout preview PNGs skipped when a PDF renderer
  and PDF asset are available, PDF tile GPU cache capped at 48 MiB (48 to 256 by the size of the view since M19-3; trimmed on page
  switch and at rest), and open `hayro::Pdf` files capped at 32 MiB / 6 files.
- **Visible-region GPU ink buffers:** CPU `Scene::shapes` dropped immediately after GPU upload; huge pages build
  spatial Level 0 ink tiles directly from a pre-pass count (avoiding any full-page CPU `Vec<Shape>` allocation) and
  upload visible tiles on demand under a 24 MiB GPU LRU budget while keeping coarse Levels 1 and 2 resident in global
  stroke order as an instant zero-hole fallback during flings.
- **Smooth non-blocking scrolling and flinging:** Decoding and GPU uploads never block a frame; prefetch follows scroll
  and fling velocity; scrolling or flinging a huge page stays at or under **16.7 ms p99** on the Intel iGPU and Windows
  release build with zero empty holes once thumbnails or coarse detail levels are present; open-to-first-page time is
  not worse than today.
- **Streaming import:** CLI `oxnote import` streams assets directly to disk via an `AssetSink` instead of holding up to
  917 MiB in `MemoryAssetStore`, and writes the v4 local cache without a contiguous JSON buffer spike.
- **Automated CI regression gates:** Synthetic multi-page memory/cache-cap test in CI (desktop automation channel under
  Xvfb and web CDP in `web/test/smoke.js`), release soak + Intel iGPU scroll/fling benchmark (`<= 16.7 ms p99`), and
  Windows P2/P1 release checks.

## Non-goals

- Changing the synced folder format (`FOLDER_FORMAT = 1`, `oxnote.json`, `log/<device>/<segment>.jsonl`, `assets/`):
  stays 100 % wire-compatible with M2 and M6.
- Reducing parser AST memory inside `onenote_parser` itself: `onenote_parser::parse_section` peaks at 2,622 MiB on
  P2's single 540 MiB `.one` file, and `onenote_parser::parse_notebook` still builds a multi-section AST in memory for
  `.onetoc2` notebooks. Those live upstream in `onenote_parser` and are tracked separately; M14 eliminates the
  oxnote-owned import bloat (917 MiB `MemoryAssetStore` duplicate on P1, 165-256 MiB snapshot write spike, and 3x
  desktop copy on direct `.one` open).
- Full-text search index (future milestone; `NotebookIndex` leaves clean room for a small per-page text summary later).
- Log compaction / garbage collection of old segments or unreferenced assets (M12).
- Memory-mapping files (`unsafe_code = "deny"` workspace-wide; standard positional/buffered I/O suffices).

## Anti-goals

- Calling `Store::notebook()` in desktop, web, `oxnote info`, `oxnote render`, or `oxnote insert-pdf`.
- Keeping CPU copies of GPU-uploaded textures or shapes (`Scene::shapes`, `PagePreparer.images`) beyond bounded small
  thumbnail caches.
- Blocking a frame on image decoding, PDF rendering, or large GPU buffer uploads.
- Splitting a stroke across disconnected GPU buffers in a way that breaks `owners.rs` neighbour coverage links, or
  breaking z-order between ink, images, text, and PDFs.
- Adding new crates or npm dependencies.

## Constraints

- **No new dependencies** (zero new crates in `Cargo.toml`, zero new npm packages). Windows process memory counters use
  the existing `windows` crate (`Win32_System_ProcessStatus`, `Win32_System_Threading`); Linux uses `/proc/self/status`.
- **Workspace `unsafe_code = "deny"`:** all core, store, ink, editor, canvas, and CLI code stays 100 % safe Rust.
  Win32 FFI in `oxnote-desktop` keeps explicit narrow `#[allow(unsafe_code, reason = ...)]` like `pen.rs`.
- **`oxnote-store` strict lints:** `#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic,
  clippy::indexing_slicing))]` applies to the new binary cache codec too; all cache decoding is bounds-checked and
  treats any truncation, parse error, or hash mismatch as an unusable cache (rebuild from logs, never panic).
- **M9/M10 invariants intact:**
  - Every existing llvmpipe golden test remains byte-identical.
  - M10-4 / M10-10 budgets remain green (Intel iGPU `bench -- --synthetic-large`: 100 % zoom mean <= 8.97 ms, full page
    mean <= 37.7 ms, wet-only frame mean <= 2.0 ms; automation lasso/drag p95 <= writing p95 x 1.2 + 2 ms).
  - M2/M6 convergence, conflict detection, Yrs per-character text merge, torn tails, unreadable segments, and cloud
    placeholders remain 100 % identical across replicas.
- **Wasm32 compatibility:** `oxnote-core`, `oxnote-store`, `oxnote-ink`, `oxnote-editor`, `oxnote-canvas`, and
  `oxnote-web` continue to build cleanly for `wasm32-unknown-unknown`.

## Design

### 1. Compact ink points, `NotebookIndex`, and compact `StrokeIndex` (`oxnote-core`, `oxnote-ink`)

- **`StrokePoints` (`crates/oxnote-core/src/ink.rs`).** Replaces `Vec<InkPoint>` on `Stroke::points`.
  - Mandatory `xy: Vec<[f32; 2]>` (8 B/pt).
  - Optional quantized pressure `pressure: Option<Vec<u16>>` (2 B/pt): values `0..=16384` represent
    `quant::pressure_value(q)` on the exact 1/16384 grid; `u16::MAX` represents `None` (handles both all-present and
    sparse pressure with zero bitmap overhead).
  - Optional `extras: Option<Box<StrokeExtras>>` holding `exact_pressure: Option<Vec<Option<f32>>>` (only for
    uncanonicalized in-memory construction before `canonicalize()`), `tilt: Option<Vec<Option<f32>>>`,
    `azimuth: Option<Vec<Option<f32>>>`, and `t_ms: Option<Vec<Option<u32>>>`. When none of those channels are present
    (100 % of P2 and P1 canonical strokes), `extras` is `None` (0 heap bytes).
  - Result: canonical strokes with pressure drop from **40 B/pt to 10 B/pt** (4x smaller); strokes without pressure
    drop to **8 B/pt** (5x smaller). Page #83 drops from 68.5 MiB to ~18 MiB.
  - Hand-implemented `PartialEq` compares point-by-point (`self.len() == other.len()` and `self.iter().eq(other.iter())`)
    so packed `Quant` and `Exact` channels holding identical grid values compare equal. Implements
    `Serialize`/`Deserialize` as the existing JSON array of `InkPoint` (unchanged export JSON), `From<Vec<InkPoint>>`,
    `FromIterator<InkPoint>`, plus ergonomic accessors (`len`, `is_empty`, `get`, `first`, `last`, `iter`, `push`,
    `extend`, `truncate`, `clear`, `set`, `xy`, `pressure_at`, `has_pressure`, `canonicalize`, `translate`, `to_vec`,
    `heap_bytes`). `Stroke::canonicalize` converts any `exact_pressure` into packed `pressure` and drops `extras` if
    empty.
- **Shared raw point codec (`crates/oxnote-core/src/ink.rs` module `packed`).** Extracts the binary varint+delta point
  encoding (`encode_raw(&StrokePoints) -> Vec<u8>`, `decode_raw(&[u8]) -> Result<StrokePoints, PackedError>`) into
  `oxnote-core` with zero new dependencies. `decode_raw` writes directly into `StrokePoints` (`xy` + packed `u16`
  `pressure`, never allocating intermediate 40 B `InkPoint`s). `oxnote-store::points` wraps `packed` with base64url:
  `encode_points(&StrokePoints) -> String` and `decode_points(&str) -> Result<StrokePoints, PointsError>` serve
  `compact.rs`, while existing public `points::{encode(&[InkPoint]), decode(&str) -> Result<Vec<InkPoint>, _>}` stay
  intact so `fuzz/fuzz_targets/stroke_points.rs` and tests compile unchanged (wire format 100 % unchanged). Both
  `oxnote-store`'s v4 binary cache and `oxnote-canvas`'s spatial ink tiles reuse `packed` directly (3.74 B/pt on P2).
- **`NotebookIndex` and `PageContext` (`crates/oxnote-core/src/index.rs`).**
  - `NotebookIndex`: `id`, `name`, `color`, `entries: Vec<IndexEntry>` (`Group(IndexGroup)` / `Section(IndexSection)`),
    `assets: BTreeMap<AssetId, Asset>`, `documents: Vec<PdfDocument>`.
  - `PageSummary`: `id`, `title`, `level`, `created_ms`, `modified_ms`, `author`, `background`, `counts: BlockCounts`,
    `ink_points: usize`, plus `display_title(&self) -> &str`.
  - `PageResources`: `{ assets: BTreeMap<AssetId, Asset>, documents: Vec<PdfDocument> }`.
  - `pub trait PageContext`: `asset(&self, id: AssetId) -> Option<&Asset>`,
    `document(&self, id: DocumentId) -> Option<&PdfDocument>`, with default `resolve_pdf_page` and
    `is_pdf_page_removed`. Implemented for `Notebook`, `NotebookIndex`, and `PageResources`. `oxnote-canvas` accepts
    `&impl PageContext` so callers never build a dummy `Notebook` while existing test calls passing `&Notebook` compile
    unchanged.
- **`AssetSource::has_asset` (`crates/oxnote-core/src/asset.rs`).** Default method calling
  `self.asset_bytes(hash).is_some()`, overridden in `MemoryAssetStore`, `Store`, desktop `FolderAssets`, and web
  `PageStorage` to check existence/size without reading asset bytes from disk.
- **Compact `StrokeIndex` (`crates/oxnote-ink/src/index.rs`).** Stores all indexed points in one flat `pts: Vec<[f32;
  3]>` arena with `Entry { key, range: Range<u32>, bounds }` (eliminating 14,960 per-stroke heap allocations on page
  #83). `StrokeIndex::compact()` rebuilds the flat `pts` arena from surviving entries, rewrites each live
  `Entry::range`, and shrinks cell vectors so removed strokes never leak arena memory. `StrokeIndex::from_strokes`
  bulk-builds and shrinks cell vectors (~44.2 MiB -> ~22-26 MiB when editing page #83; stays 0 B while viewing).

### 2. Page-lazy `Store` and crash-safe binary local cache (`oxnote-store`, `oxnote-editor`)

Sync folder layout (`FOLDER_FORMAT = 1`) is completely untouched. Local cache format bumps `SNAPSHOT_FORMAT` from `3`
to `4` (old `<device>.json` files are ignored with a warning and rebuilt automatically).

- **Copy-on-write local cache layout** (in `C: Storage`, e.g. `oxnote/snapshots/<notebook>/`, outside the synced
  folder):
  ```text
  v4/<device>/
    index.bin                       # committed atomically LAST (~60-150 KiB on P2, < 10 ms)
    blocks.<hash16>.bin             # sorted (BlockId, PageId) pairs, content-addressed by hash
    pages/<page_id>.<hash16>.bin    # per-page blocks + Yrs TextDocs + per-page conflicts
    staged/<time>-<id>/<page_id>.bin # one process's spill of dirty evicted pages before write_snapshot
  ```
  - Every binary file opens with a 4-byte magic (`OXNI`, `OXNB`, `OXNP`) and `u32` format (`SNAPSHOT_FORMAT = 4`) and
    ends with a 32-byte `ContentHash` (SHA-256 over the payload).
  - **`index.bin`:** `NotebookId`, `last: Option<OrderKey>`, `clock`, `applied: BTreeMap<Uuid, SeqSet>`,
    `segments: BTreeMap<String, SegmentRead>` (with 256-byte tail hashes, checked identically to M2), `latest`,
    `MetaState` (`name`, `color`, `entries`, `pages` where `PageState` caches `counts: BlockCounts`, `ink_points: usize`,
    `empty: bool`, and derives `has_pdf(&self) -> bool { self.counts.pdf_page > 0 }`; `assets`, `documents`,
    `deleted`), global `ConflictTracker` state (`seen`, `deletes`, global `fields`/`writes`, plus
    `page_last_write: HashMap<PageId, OrderKey>`), `page_hashes: HashMap<PageId, ContentHash>` (exact SHA-256 of each
    committed non-empty page file, whose first 16 hex chars form `<hash16>`), and `blocks_hash: Option<ContentHash>`
    (naming `blocks.<hash16>.bin`).
  - **Every page load verifies `ContentHash::of(bytes) == index.page_hashes[&page_id]`** (which covers the
    trailing checksum, not checked again since M12-6, and besides the strict decode). Any missing file, hash mismatch, or parse failure logs a warning and falls back to
    `replay_all()`, so a corrupt or partial file never silently loses data or panics. `&self` reads cannot rebuild:
    `Store::notebook(&self)` shows such a page without blocks and adds a warning; callers that need the whole notebook
    (CLI, desktop and web load paths) use `Store::materialize(&mut self) -> Result<Notebook, StoreError>`, which
    rebuilds first (review round 1, 2026-12-17). If a page this process spilled does not read back (damaged, not
    missing), the store rebuilds with every page kept in memory for the rest of the session. A rebuild moves no page
    out before the call that needed it has what it asked for: `load_page` and `load_block` never move other pages out
    (pages loaded for one editor operation stay), `materialize` and `write_snapshot` trim only once they are done,
    and the editor trims at the end of undo, redo and PDF commands (`pin_page` of the open page). Editor code that
    changes pages (`removals`, PDF adoption and placements) reads pages that are not in memory from the store and
    fails on a cache read error instead of taking the page as empty. A rebuild also re-reads this device's log, so it
    sets up the own log (next sequence number, segment) like `open` (review round 2, 2026-12-17).
  - **`pages/<page_id>.<hash16>.bin`:** Only written for non-empty pages (`!PageState::empty`). Hand-written
    little-endian encoding: block count, then per block: `BlockId` (16 B), `pos` (len + UTF-8), `position` (8 B),
    optional `size`, optional `anchor`, content tag:
    - `Ink`: stroke count, per stroke: `StrokeId` (16 B), `tool` (1 B), `color` (4 B), `width` (4 B), `fit_to_curve`
      (1 B), `packed::encode_raw(&stroke.points)` (len + raw bytes, no base64).
    - `Text` / `Image` / `File` / `PdfPage`: length-prefixed JSON (total < 0.5 MiB across all 105 pages of P2).
    - Followed by length-prefixed JSON of per-page `SavedTextDocs` and per-page `PageConflicts` (`fields`, `texts`,
      `writes` for blocks of that page).
  - **`blocks.<hash16>.bin`:** Sorted array of `[u8; 32]` (`BlockId` + `PageId`) entries. Not kept in RAM during normal
    browsing; read only when a remote op in `Store::refresh()`, an undo/redo step or a local `CreateBlock` targets a
    `BlockId` not present in currently loaded pages, then kept until the next `write_snapshot()` or rebuild (it does
    not change in between; 32 B per block). **Important M6 invariant:** entries for blocks on deleted pages are
    KEPT in `blocks.<hash16>.bin` (and recorded even when `CreateBlock` lands on an already-deleted page); an entry is
    removed only on `Op::DeleteBlock`.
  - **Dirty eviction and atomic commit order:**
    - When a dirty page is evicted from the in-memory LRU before `write_snapshot()`, it spills to
      `v4/<device>/staged/<time>-<id>/<page_id>.bin` (recorded in `Store::staged_pages: HashMap<PageId, ContentHash>`),
      never modifying committed `pages/<page_id>.<hash16>.bin` files. Reading that page back before `write_snapshot()`
      loads from the staged file and verifies its hash. Every process (desktop, `oxnote` CLI reads as the nil device)
      has its own `<time>-<id>` folder, removed when its store is dropped, so processes sharing a device's cache never
      overwrite each other's pages. Reading a staged page sets its file time (`Storage::touch`).
    - `Store::write_snapshot()` writes every dirty/staged page to its new content-addressed
      `v4/<device>/pages/<page_id>.<new_hash16>.bin`, writes `v4/<device>/blocks.<new_hash16>.bin`, then atomically
      `replace`s `v4/<device>/index.bin` LAST. Only AFTER `index.bin` commits does it remove superseded
      `pages/<page_id>.<old_hash16>.bin`, old `blocks.<old_hash16>.bin` and its own staged folder's files.
    - Desktop idle and page switch saves (M14-6) capture the log position, metadata and dirty pages together.
      The worker shares block payloads and text documents until edited, copies verified staged bytes and keeps the
      previous generation of committed files available to the editor until the next save. A changed revision leaves
      the live store dirty. The editor keeps its staged files until close or a synchronous snapshot. A job that finds
      a staged page replaced by a later edit is no error; an unreadable cache file rebuilds the store from the logs.
    - Opening another notebook shows it at once while the replaced one is saved in the background. The window keeps a
      claim on each folder until its writer lock is gone, so opening that folder again waits (loading) instead of
      opening read-only. Between two notebooks the canvas is empty and takes no input. Quitting waits for all saves.
    - Temporary files of interrupted saves (`<name>.<pid>.tmp`, only names the cache itself generates) are removed
      after a snapshot, and in folders of other formats at open, once they did not change for 10 minutes: a younger
      one may belong to a running save.
    - Stale staged folders of every device (incl. the nil device of CLI reads) are removed at open and after each
      snapshot: those not named `<time>-<id>`, and those whose newest file (an empty folder: the folder itself) was
      not written or read for 7 days (`Storage::modified_secs`; where a storage has no file times, the start time in
      the name). A process idle that long whose staged file is gone rebuilds from the logs once.
    - A crash before `index.bin` commits leaves the previous committed snapshot 100 % intact and self-consistent; a
      crash after `index.bin` commits leaves the new snapshot 100 % intact (orphan blobs cleaned on the next
      `write_snapshot()`).
- **Resident state vs LRU `PageCache` in `Store`:**
  - `Store` keeps `meta: MetaState` always resident (< 5 MiB even on P2) and `pages: PageCache` holding loaded
    `PageData` (`blocks: HashMap<BlockId, Arc<BlockState>>`, `texts: TextDocs`, `conflicts: PageConflicts`,
    `stroke_ids: StrokeIds`, `dirty: bool`, `approx_bytes: usize`).
  - Default budget: `DEFAULT_PAGE_CACHE_BYTES = 32 * 1024 * 1024` (32 MiB), keeping at least the pinned active page
    (never evicted while pinned) plus 1-2 prefetched neighbours while total bytes fit. Hosts may also cap the number of
    pages with `Store::set_page_cache_limit(n)` (Task 4; the desktop uses 3: the open page and its two neighbours), so
    a walk through many small pages does not keep all of them just because they fit the byte budget.
  - When `cache: None` (tests, `--no-cache`, web without cache, `open_with_optional_cache(..., None, ...)`), pages stay
    in memory (still 4x smaller via `StrokePoints`).
  - `Store::read_page(&self, id: PageId) -> Result<Option<PageData>, StoreError>` reads a page immutably (borrowing
    from loaded `pages` or reading/verifying from `staged/` or `pages/<id>.<hash16>.bin` via `&self.cache`) so
    `Store::notebook(&self)` and `oxnote-editor`'s `&self` PDF queries work seamlessly on unloaded pages without
    mutating LRU state.
  - `Store::text_update(&mut self, block: BlockId, new: &TextContent, client: u64) -> Result<Option<Op>, StoreError>`
    replaces `store.state().text_update(...)` by resolving `block`'s page and reading its `PageData::texts`.
  - `Store::needs_snapshot(&self) -> bool` returns `true` when the store was opened cold (or rebuilt) or has dirty/
    staged changes since the last `write_snapshot()`, so callers never trigger unnecessary `fsync`s on clean page
    switches.
- **Partitioned `ConflictTracker` (100 % M6 `DeleteWon` parity)** (what it keeps and how deletes are reported changed
  with M12-2, see `2026-12-22-m12-sync-follow-ups-design.md`; the split stays):
  - Splits into global `ConflictTracker` (always in `Store`: `seen`, `deletes`, notebook/entry/page `fields`/`writes`,
    `page_last_write: HashMap<PageId, OrderKey>`, `conflicts` ring of 200, `count`) and per-page `PageConflicts` (block
    `fields`, `texts`, `writes`, stored in `PageData` and `pages/<page_id>.<hash16>.bin`).
  - `Op::DeletePage { id }` reads `page_last_write.get(&id)` in O(1) without loading the page's blocks, producing the
    exact same `DeleteWon` conflict as today.
  - On `Op::DeleteBlock { id }`, the store loads the block's page, records `DeleteBlock` conflict as today, forgets
    that block's conflict entries, and recomputes `page_last_write[page]` from surviving blocks on that page plus page
    metadata writes (removing the entry if none remain) so a later `DeletePage` never reports a spurious `DeleteWon`
    from an already-deleted block.
  - Because `(BlockId, PageId)` stays in `blocks.<hash16>.bin` across `DeletePage` (and is recorded even if
    `CreateBlock` arrives after `DeletePage`), any later `UpdateBlock`, `AddStrokes`, `RemoveStrokes`, or `TextUpdate`
    on a block of a deleted page resolves its page via `block_page` and reports `DeleteWon` on that page identically
    to a full in-memory replay.
- **Streaming cold open and replay:**
  - Single-device streaming fast path reads one segment at a time, checks that segment clocks are monotonic
    (`seg_min_clock >= prev_max_clock` and non-decreasing within the segment), applies directly, and spills cold pages
    to `cache` when resident bytes exceed `COLD_SPILL_BYTES = 64 MiB`. If any segment ever has an out-of-order clock
    (`< prev_max_clock`), it aborts the fast path and falls back to sorted multi-segment k-way replay.
  - Multi-device segments with overlapping clocks use a per-device k-way segment reader (reading one segment per device
    at a time) so cold replay never buffers all segments of all devices simultaneously.
- **`Editor` integration (`crates/oxnote-editor`):**
  - `Editor::open_page(id)` pins `id` in `Store` (unpinning the previous page so it becomes evictable) and builds
    `PageCache` from `store.page_data(id)` only (eliminating the O(179,806) full-notebook block scan in `Editor::order`).
  - `Editor::run_block` ensures `page` is loaded in `Store` before checking `self.placed(id)` (fixing undo/redo on
    evicted pages); `Editor::run_strokes` resolves `page = block_page(block)` and ensures `page` is loaded before
    checking `self.stroke_of(block, id)`.
  - `editor/pdf.rs` `&self` queries (`placements`, `origin_on`, `rect_on`, `annotation_layer`, `last_stroke`) iterate
    only `meta().pages` where `ps.has_pdf()` and read each PDF page via `read_page(page_id)`. So `PdfPage` blocks on
    deleted pages are no longer placements: replacing or deleting PDF pages changes the document but leaves those
    hidden blocks as they are (before M14 they were moved and updated too).
  - Adds `Editor::index(&self) -> NotebookIndex`, `Editor::meta(&self) -> &MetaState`, `Editor::without_store_owned`
    (moves `Notebook` into `Source::ReadOnly` with zero clone), and async prefetch hooks (`prefetch_page_spec` +
    `insert_prefetched_page`).

### 3. Eliminating redundant notebook copies & host integration (`oxnote-desktop`, `oxnote-cli`, `oxnote-web`)

- **Desktop (`oxnote-desktop`):**
  - Delete `Loaded::notebook` and `Doc::notebook` completely. `Doc` holds `index: NotebookIndex`, `rows: Vec<Row>`,
    `assets: Arc<dyn AssetSource + Send + Sync>`, and `editor: Editor<FsStorage, FsStorage>`.
  - `tree::rows`, `tree::pages`, and `tree::page` operate on `&NotebookIndex` and `PageId` directly; `largest_page`
    picks the max `PageSummary::ink_points` without loading any page.
  - `load.rs` wires up `Store::open_with_optional_cache(FsStorage::new(path), cache, device)` using
    `oxnote_store::local::snapshot_dir(notebook)` (if creating/writing the local cache directory fails, log a warning
    and continue uncached instead of failing open!). On cold open (`store.needs_snapshot()`), `load.rs` calls
    `store.write_snapshot()` on the background load thread so every later open is warm; edits flush incrementally on
    page switch, idle timer (5 s without an edit), opening another notebook and window close ONLY when
    `store.needs_snapshot()` is true (no synchronous `fsync` on clean switches!); before the notebook goes, the open
    text box is written (M14-2). The desktop store keeps at most 3 pages (`Store::set_page_cache_limit(3)`: the open
    page and its two neighbours) besides the 32 MiB byte budget.
  - **One writer per device and notebook (M14-3):** a writing process holds `oxnote_store::local::WriterLock`, an
    exclusive std `File::try_lock` on `<device>.lock` in the notebook's snapshot cache folder. A second desktop window
    opens with `Store::open_read_only` (reads the cache, writes neither cache nor log, edits refused with a notice);
    `oxnote insert-pdf` fails while the lock is held; reading CLI commands open read-only while any writer holds a lock.
    The desktop also opens read-only with a notice when the lock cannot be taken at all (a lock error other than
    "held", or the cache folder cannot be created): an edit without the lock could be lost to a CLI writer.
  - `Viewer::rebuild_tree()` calls `doc.editor.index()` (< 100 KiB, < 0.1 ms) instead of cloning a 711 MiB `Notebook`.
  - **Background neighbour page prefetch:** after the active page `i` finishes uploading, desktop reads and decodes
    `pages/<id>.<hash16>.bin` for `pages[i + 1]` (and `pages[i - 1]` if `i > 0`) on `cx.background_executor()` and
    inserts the decoded `PageData` on the UI thread via `store.insert_prefetched_page(id, data)` (zero disk I/O or
    decoding on the UI thread!).
- **CLI (`oxnote-cli`):**
  - `source.rs` returns an enum `Opened::Store(Box<Store<FsStorage, FsStorage>>)` / `Opened::Imported(Import)` instead
    of deep-cloning `store.notebook()` alongside `Box::new(store)`.
  - `oxnote info` reads `Store::index()` directly (zero page loads on warm cache!).
  - `oxnote render` and `oxnote insert-pdf` (`edit.rs`, now also wired to `open_with_optional_cache` and `--no-cache`)
    resolve the target `PageId` from `Store::index()` and load only that single page.
  - `oxnote probe` iterates sections/pages loading one page at a time via `Store::page(id)`.
  - `oxnote convert` calls `store.notebook()` (keeping `oxnote-export`'s `&Notebook` public API unchanged; already ~8x
    smaller via `StrokePoints` and zero redundant `Store::state` copy).
- **Web (`oxnote-web`, `web/main.js`):**
  - In Task 4: `Viewer::open` builds the sidebar tree from `opened.editor.index()` (eliminating the 711 MiB temp
    clone), and `.one` opens use `Editor::without_store_owned`.
  - In Task 7 (after `async_images` lands in Task 6): **lazy asset loading on the web.** `web/main.js` reads
    `oxnote.json` and `log/**` bytes into `viewer` at open time, registers every `assets/<h0h1>/<hex>` file by
    `(path, byte_len)` only (`viewer.add_asset_meta(path, size)`), and keeps the `File` / `FileSystemFileHandle` map
    in JS (zero asset bytes in wasm linear memory at open!). `Opened` registers every `add_asset_meta` path in
    `Opened::baseline` so lazily fetched read-only assets NEVER appear in `Opened::changed_files()`.
    `PageStorage::len()` and `has_asset()` answer from the metadata map so `sync_status()` checks missing/incomplete
    assets with zero reads. When a visible page needs an image (`take_image_requests`) or a PDF tile
    (`take_pdf_requests` in BOTH worker mode and inline mode) whose asset exists in metadata (`has_asset == true`) but
    bytes are not yet loaded in `PageStorage`: `viewer` emits `take_asset_requests()` to JS and calls
    `image_unavailable` / `pdf_tile_unavailable` (NEVER permanent `tile_failed`!), JS fetches `await file.arrayBuffer()`
    asynchronously and delivers it via `viewer.provide_asset(path, bytes)` (re-preparing if an image block had
    `size: None` and needed its intrinsic header), and `PageStorage` evicts oldest clean read-only asset bytes above
    `DEFAULT_WEB_ASSET_BYTES = 32 MiB` (never evicting newly inserted unsaved assets until `mark_saved`).

### 4. Canvas ink memory: drop CPU shapes & visible-region GPU tiles (`oxnote-canvas`)

- **Drop CPU `Scene::shapes` and `Scene::highlighter` on upload:**
  - `Canvas::set_prepared` uploads GPU buffers and immediately clears and shrinks `scene.shapes` and
    `scene.highlighter` (`Vec::new()`). Saves ~79 MiB CPU on page #83.
  - **Lifted selection across `set_prepared` and eviction:** `Canvas` stores the lifted strokes themselves
    (`lifted_strokes: Vec<(BlockId, Point, Stroke)>`, typically a few KiB, cleared on `unlift` / `clear_page`) instead
    of snapshotting old scene buffer ranges. When `set_prepared` runs mid-drag, it re-hides `lifted_strokes` in the new
    scene (`lift_survives_set_prepared` stays green!). On `unlift(restore = true)`: for contiguous buffers, expand
    `lifted_strokes` into the current `scene.strokes` ranges (with per-stroke `owners::link_strokes`, byte-identical to
    `Scene::build`) and write back; for tiled Level 0, remove keys from `hidden_strokes`, rewrite Level 1/2 ranges, and
    invalidate affected resident Level 0 tiles so they re-expand cleanly from compact `packed` backing.
- **Visible-region Level 0 spatial ink tiles (shared with M10-4):**
  - **Pre-pass threshold decision (zero 79 MiB transient CPU spike):** `Scene::build` counts Level 0 ink segments
    before allocating `shapes[0]`. Pages with count <= `prep.ink_tile_threshold` (default `INK_TILE_THRESHOLD_SHAPES =
    65_536`, ~3 MiB; copied into `PagePreparer::Prep`) keep a single contiguous Level 0 buffer (every small golden test
    takes the exact same path). Since M18-8 a curve counts 5/4 per span: it has fewer points than the lines it replaced,
    and pages of them would lose the level for whole-page views.
  - **Command separation (`Cmd::Shapes` vs `Cmd::InkTiles`):** On tiled pages, non-ink shapes (header rule, table
    borders, highlights, placeholders, PDF frames) stay in small contiguous `Cmd::Shapes([Range<u32>; LEVELS])`
    commands, while each contiguous run of ink blocks between non-ink commands becomes a `Cmd::InkTiles(usize)` layer
    (preserving 100 % exact z-order with images, text, PDFs, and non-ink shapes!).
  - **Spatial tiles with intact strokes:** Each `InkTileLayer` partitions its ink strokes into 2D spatial tiles
    (`INK_TILE_PT = 1024.0` pt, keyed by `(layer_idx, tx, ty)` from each stroke's bounding-box center). Every stroke
    stays 100 % intact inside one tile, preserving `owners.rs` `NEIGHBOURS = 8` coverage links; each tile's culling
    bounds are the union of its strokes' bounds, so strokes crossing a tile edge are never clipped. A layer also keeps
    its strokes in page order as runs of consecutive strokes sharing a tile (built 2026-12-18, Task 5) and draws the
    runs in that order, adjacent runs of one tile as one draw: overlapping strokes of different tiles blend exactly as
    from one buffer. Since M18-8 a run ends at about 256 instances (`RUN_SHAPES`), so that a zoomed-in view skips
    most of a tile instead of drawing all of it.
  - **Compact CPU tile source:** each tile stores its strokes' metadata + `oxnote_core::ink::packed` raw point bytes
    (~6 MiB total on page #83 vs 79 MiB of `Vec<Shape>`!). Hidden/erased stroke ids are tracked in
    `Scene::hidden_strokes: HashSet<(BlockId, StrokeId)>` so evicted tiles re-upload with erased or lifted strokes
    omitted (as empty instances, so every stroke keeps its range). Points are packed only where `packed` round-trips
    them bit for bit (every stroke read from a notebook folder, whose log quantizes them); others keep their
    `StrokePoints`, so tiles always draw exactly what one buffer draws.
  - **Always-resident coarse detail fallback in global stroke order:** Levels 1 and 2 (`DETAIL_TOLERANCE_PT = [2.0,
    8.0]`, ~2-3 MiB total on page #83) stay resident on GPU for the whole page in their original global stroke order
    (preserving `coarse_full_page_close_to_full_detail` exact!). When a visible Level 0 tile has not uploaded yet on
    the current frame (e.g. first frame of a fast fling), `render_page` draws the layer's runs in page order: a run
    whose tile is resident from the tile, a run whose tile is missing from its own Level 1 range (`TileRun::coarse`),
    so no stroke draws twice and order holds with resident and missing tiles in one view (fix round 1; the first
    version scissored all Level 1 to the missing tile, which drew strokes of resident tiles twice). It marks
    `ink_loading = true` (which skips caching the page layer and asks the host for another frame).
  - **On-demand Level 0 GPU tile LRU:** capped at `DEFAULT_INK_GPU_BUDGET = 24 * 1024 * 1024` (24 MiB GPU VRAM;
    configurable via `Canvas::set_ink_budget`). Tiles drawn on the current frame (`last_frame == self.frame`) are
    protected from eviction (identical to `TileCache::evict()`). Visible tiles (priority 0) and velocity-prefetched
    tiles (priority 1) expand from their compact source and upload within `DEFAULT_INK_UPLOAD_BUDGET = 4 MiB/frame`
    (~1-2 ms on iGPU). `render_to_rgba` overrides budgets to `u64::MAX` for headless complete renders; a separate
    `#[doc(hidden)] render_step_to_rgba` renders a single frame without overriding budgets so progressive fallback
    tests verify frame-by-frame behavior cleanly.
    Hosts that paint through `render_to_rgba` (the readback desktop host on Linux and macOS, the CLI) therefore
    upload every visible tile in one frame: no per-frame cap and no Level 1 fallback there. Tiles are also evicted to
    the budget on frames drawn at Level 1 or 2.

### 5. Image and PDF memory, zero-alpha fast path, and scroll prefetch (`oxnote-canvas`, `oxnote-desktop`, `oxnote-web`)

- **Skip `PdfPageContent.preview` when PDF tiles are active:**
  - `CanvasOptions::prefer_pdf_tiles: bool` (default `true`). When `true` and a `PdfPageContent` resolves to a
    `PdfDocument` whose PDF asset exists (`assets.has_asset(&asset.hash)`), `prepare()` skips `p.preview` completely
    (saving 172 MiB on page #104!). When the PDF asset is missing (e.g. syncing, or the `images_files_pdf` golden) or
    `prefer_pdf_tiles` is `false`, `p.preview` is decoded as fallback.
- **Zero-alpha decode fast path & streaming linear mip pyramid (`crates/oxnote-canvas/src/images.rs`):**
  - Before taking the `srgb && alpha` `Rgba16` path, scan `base` for any pixel with `a < 255` (`has_transparency`).
    Opaque RGBA PNGs (nearly all screenshots and OneNote printouts) skip `Rgba16` completely and run the fast 1.33x
    `u8` downscale + mip path (identical to an opaque RGB PNG at every mip level and lossless at unscaled level 0).
  - When a pixel truly has `a < 255` on an sRGB surface: convert `base` to `lin: Rgba16`, immediately `drop(base)`,
    downscale `lin`, and generate each `Rgba8` sRGB mip level one level at a time (`cur -> to_srgb(&cur) -> next =
    half(&cur)`), never holding a full `Rgba16` mip pyramid in RAM.
  - Cap parallel decode concurrency for large images (> 4 MP) to at most 2 threads so multi-photo pages do not stack 8
    simultaneous full-frame decode buffers.
- **Viewport-driven async image decoding with separate CPU & GPU LRU budgets:**
  - `CanvasOptions::async_images: bool` (default `false` so synchronous callers like goldens, `oxnote render`, and
    `bench` stay unchanged and byte-identical; `true` in desktop via `crates/oxnote-desktop/src/host/mod.rs`
    `canvas_options()` and in web `Viewer::create`).
  - When `async_images == true`:
    - `prepare()` does zero eager pixel decoding; it calls `images::image_size(bytes)` (header-only) ONLY for image
      blocks with `size: None` that need intrinsic aspect ratio. If an image has `size: None` and `has_asset(&hash)` is
      true but bytes are not yet loaded locally (lazy web assets), `Scene::build` keeps a pending `ImageQuad` slot
      (instead of turning it into a permanent placeholder) so re-preparing once bytes arrive lays out its true size.
    - On `Canvas::render()`, for every image intersecting `visible` (priority 0/1) or `prefetch_rect` (priority 2/3):
      pick resolution tier `tier_side` in `{256, 512, 1024, 2048, 4096}` matching `max(rect.w, rect.h) * px_per_pt`
      rounded up, clamped to `max_side`. If `(hash, tier_side)` is resident in `ImageGpuCache`, draw it; otherwise draw
      the best available cached tier (e.g. 256 px thumbnail) so there is no empty hole while the sharp tier decodes,
      and emit an `ImageRequest` via `Canvas::take_image_requests()` (thumbnails before sharp tiers, visible before
      prefetch). If `Canvas::image_failed(key)` marked an image permanently unreadable, draw the standard grey
      placeholder box rather than invisible blank.
    - `Canvas::set_image(key, decoded)` stages decoded bitmaps into `pending_image_uploads`, which `render()` uploads
      up to `DEFAULT_UPLOAD_BUDGET = 8 * 1024 * 1024` bytes/frame into `ImageGpuCache` (`DEFAULT_IMAGE_GPU_BUDGET =
      64 MiB` LRU) and drops CPU `Decoded` immediately after `queue.write_texture`.
    - `Canvas::is_loading()` returns `true` ONLY while local GPU uploads (`pending_image_uploads` or pending ink
      tiles) remain queued, NEVER while the host decodes images off-thread (avoiding infinite `rAF` spin). Hosts track
      in-flight decode jobs (`image_jobs > 0`) in `automation::pending()` and request a redraw when decoded results
      arrive. `PageCache` treats `pdf_missing || images_missing || ink_loading` as incomplete (never caching a partial
      frame!).
    - Host image decoder (`oxnote-desktop/src/image_worker.rs`, `oxnote-web`): decodes requests off the UI thread with
      a separate CPU LRU cache capped at `DEFAULT_IMAGE_CPU_BUDGET = 16 MiB` (mainly thumbnails for instant re-upload
      on scroll-back) and delivers results via `Canvas::set_image`, `Canvas::image_unavailable`, or
      `Canvas::image_failed`.
  - Even when `async_images == false`, CPU `Decoded` buffers are dropped right after GPU upload and `PagePreparer`'s
    decode cache is capped at 16 MiB LRU.
  - As built (Task 6): an on-demand image has its placeholder shapes right after its quad, zeroed while any decode of
    it draws, the box without the cross while loading, the missing-image box after `image_failed`, so a failed image
    looks like one that was missing at prepare. A resident decode at least as large as the wanted tier is drawn as is
    (zooming out asks for nothing). `ImageRequest` also carries `srgb` for `decode_image`. Previews of PDF pages hidden
    by a replace or delete are never decoded. Until Task 7 the prefetch area is the view grown by a quarter on each
    side. The desktop runs at most 4 decode jobs at once, most urgent first; `FolderAssets::has_asset` learns the size
    of an asset added after the open on its first (hashing) check.
- **PDF tile & `hayro` file LRU caps + `TextRenderer` trim:**
  - `oxnote_canvas::pdf::DEFAULT_BUDGET` lowered from 256 MiB to **48 MiB** GPU VRAM. (48 to 256 MiB by the size of the view
    since M19-3, `budget_for`.)
  - On page switch (`set_prepared` / `clear_page`), `TileCache::trim_to_thumbnails(16 * 1024 * 1024)` evicts high-res
    tiles of left-behind pages first while retaining up to 16 MiB of thumbnails for instant return. It is a no-op when
    `self.bytes <= target_bytes` and does NOT clamp against `self.budget`, preserving `pdf_tiles_survive_cached_frames`
    (`set_pdf_budget(0)` followed by `clear_page` + `set_page`).
  - `PdfTiles` (`oxnote-desktop/src/pdf_tiles.rs`) and `TileRenderer` (`oxnote-web/src/tiles.rs`) cap open `hayro::Pdf`
    documents with a byte-budgeted LRU: `DEFAULT_PDF_FILE_BUDGET = 32 MiB` of source PDF bytes, at most 6 open PDFs,
    always keeping at least 1.
  - `Renderer::render_page` shrinks `self.text` (`Vec<TextRenderer>`) on page switch to `max(text_batches, 4)`.
- **Velocity-directed scroll prefetch (`crates/oxnote-canvas/src/nav.rs`):**
  - `Fling` tracks `last_now_ms: Option<f64>` (updated on every `step`).
  - `Navigator::velocity_pt_per_s(&self, view: &View) -> Point`: returns the current viewport-origin velocity in page
    points/second (`(-vx, -vy) * exp(-elapsed / FLING_TAU_MS) * 1000.0 / view.px_per_pt()` during an active fling,
    `Point::ZERO` otherwise). Negation is required because `view.pan_px(dx, dy)` subtracts `(dx, dy)` from
    `view.origin` (an upward finger swipe `dy_px < 0` moves `view.origin.y` downward / positive).
  - `pub fn prefetch_rect(visible: Rect, velocity_pt_per_s: Point) -> Rect`: expands `visible` by `0.25 * viewport` on
    all four sides when stationary, and extends the leading edge along `velocity_pt_per_s` by up to `1.5 * viewport`
    (`clamp(v * 0.35 s, 0, 1.5 * viewport)`). `Canvas::render` also derives frame-to-frame origin velocity when
    wheel/drag scrolling so prefetch follows direction and speed for ink tiles, images, and PDF thumbnails.

### 6. Streaming import (`oxnote-import-one`, `oxnote-cli`)

- Add `pub trait AssetSink` in `oxnote-import-one` (`put(&mut self, data: Vec<u8>) -> Result<ContentHash, ImportError>`
  and `get(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>>`), implemented for `MemoryAssetStore` (existing
  `import_path` / `import_files` unchanged) and for `StoreAssetSink` in `oxnote-cli` wrapping `FsStorage::new(out)`
  directly (writing `assets/<h0h1>/<sha256>` via temp + rename before `nb.id` is even known!).
- Add `import_path_with_sink(path, &mut impl AssetSink) -> Result<StreamedImport, ImportError>`: assets are written
  straight to disk during import instead of holding 917 MiB (P1) in `MemoryAssetStore`.
- In `oxnote import`, attach the v4 local cache before applying ops in per-page batches (`into_page_op_batches`) so
  imported pages spill to `pages/<page_id>.<hash16>.bin` and `write_snapshot()` commits `index.bin` without a 165-256
  MiB JSON spike.

### 7. Projected steady-state footprint and budgets

| Component | Baseline P2 Desktop (Windows) | M14 Target P2 Desktop (Windows) | Hard Cache Cap |
|---|---:|---:|---:|
| GPUI + DX12 + fonts baseline | ~138 MB | ~120 - 140 MB | - |
| Store metadata + `NotebookIndex` + global conflicts | 2,268 MB (3 copies) | ~5 - 10 MB | - |
| Active + prefetched pages (`Store` page LRU, 10 B/pt) | (included above) | 0 MB (#1) / ~18 MB (#83) | 32 MiB |
| `StrokeIndex` (lazy, flat arena) | +44 MB (editing) | 0 MB viewing / ~24 MB editing #83 | active page only |
| Ink CPU + GPU (no CPU `Scene::shapes`, L0 tiles + L1/L2) | ~160 MB (#83) | ~15 - 25 MB (#83) | 24 MiB L0 GPU |
| Images CPU + GPU (async tiers, no PDF previews) | ~172 MB (#83 / #104) | ~15 - 40 MB | 16 MiB CPU / 64 MiB GPU |
| PDF tiles GPU + `hayro` files LRU | up to ~270 MB | ~15 - 35 MB | 48 MiB GPU (16 MiB trim) / 32 MiB files |
| **Total P2 Desktop (page #1)** | **2,406 MB** | **~135 - 155 MB** | **< 300 MB** |
| **Total P2 Desktop (page #83 / after 105-page walk)** | **2,798 - 3,106 MB** | **~210 - 265 MB** | **< 300 MB** |

Frame and open-time budgets:
- **Scroll / fling frame time:** <= **16.7 ms p99** on Intel iGPU (`bench -- --memory`) and Windows release build while
  scrolling or flinging a huge page (`LARGE_STROKES`, `memory_and_scroll_full`, and P2 #83 / #104).
- **M10-4 / M10-10 preserved:** Intel iGPU `bench -- --synthetic-large` 100 % zoom mean <= 8.97 ms, full page mean <=
  37.7 ms, wet-only mean <= 2.0 ms; automation lasso/drag p95 <= writing p95 x 1.2 + 2 ms.
- **Open-to-first-page:** warm store open on P2 <= 50 ms (total open-to-first-page not worse than today; expected
  > 5x faster than baseline).

## Decisions taken without the user

Each with its reason; the user may overrule any of them.

1. **`SNAPSHOT_FORMAT` bumped from 3 to 4 with a copy-on-write binary per-page local cache (`v4/<device>/`):** the user
   explicitly allowed breaking local cache changes while keeping `FOLDER_FORMAT = 1` compatible. Content-addressed
   `pages/<page_id>.<hash16>.bin` + `staged/` spills + atomic `index.bin` commit last + SHA-256 verification on every
   read gives crash safety with zero new dependencies and zero `unsafe`.
2. **`StrokePoints` packs canonical pressure as `Option<Vec<u16>>` (sentinel `u16::MAX` = `None`) and boxes rare
   channels (`exact_pressure`, `tilt`, `azimuth`, `t_ms`) in `Option<Box<StrokeExtras>>`:** saves 4x on every imported
   and stored stroke (10 B/pt vs 40 B/pt) while preserving exact uncanonicalized `f32` values for in-memory tests
   before `canonicalize()`.
3. **`BlockContent` variants stay unboxed:** with a page-lazy store, `BlockContent` padding costs only 0.91 MiB on
   page #83, avoiding pattern-match churn across 30+ call sites in export, editor, and tests.
4. **Default cache budgets:** `Store` page cache 32 MiB (active page pinned + 1-2 neighbours), Level 0 ink GPU tile
   cache 24 MiB (4 MiB/frame upload cap, tile threshold 65,536 shapes, 1024 pt tiles), image GPU cache 64 MiB (8
   MiB/frame upload cap), image CPU thumbnail cache 16 MiB, PDF tile GPU cache 48 MiB (trimmed to 16 MiB thumbnails on
   page switch), open `hayro::Pdf` cache 32 MiB / 6 files, web `PageStorage` asset cache 32 MiB. Chosen so worst-case
   concurrent usage stays safely inside the 300 MB Windows budget alongside ~135 MB of GPUI/DX12/fonts.
5. **`CanvasOptions::async_images` defaults to `false` (enabled by desktop and web):** keeps every synchronous golden
   test, `oxnote render`, and `bench` byte-identical and simple, while desktop and web get non-blocking viewport-driven
   image streaming and dedicated tests cover `async_images: true` directly.
6. **`CanvasOptions::prefer_pdf_tiles` defaults to `true` and checks `AssetSource::has_asset`:** skips decoding heavy
   OneNote PDF preview PNGs whenever the real PDF asset is available (saving 172 MiB on page #104) while automatically
   preserving fallback previews when a PDF asset is absent (syncing or the `images_files_pdf` golden).
7. **Separate `Cmd::InkTiles` + scissor-clipped Level 1 fallback in global stroke order:** keeps non-ink z-order 100 %
   exact, keeps `coarse_full_page_close_to_full_detail` exact without reordering Level 1 strokes across tiles, and
   eliminates empty holes during fast flings.
8. **CI desktop automation split (`memory_and_scroll_budget` vs `#[ignore] memory_and_scroll_full`):** mirrors M10's
   `latency_relative` vs `latency_full` split because CI runs debug builds on 2-vCPU software lavapipe where 16.7 ms
   wall-clock limits do not apply; CI enforces deterministic page-count, cache-cap, and leak invariants while release
   Intel iGPU and Windows W3/W5 enforce the 16.7 ms p99 and 300 MB budgets.
9. **Upstream `onenote_parser` AST peaks (P2 2,622 MiB single-section parse, P1 multi-section `parse_notebook` AST) are
   left out of M14:** fixing parser-internal AST memory requires upstream changes in `onenote_parser`; M14 fixes all
   oxnote-owned import memory (`AssetSink` eliminates P1's 917 MiB `MemoryAssetStore`, `into_page_op_batches`
   eliminates the 165-256 MiB snapshot spike, `without_store_owned` cuts desktop `.one` copies).
10. **Process memory reporting in desktop automation `stats`:** Linux reads `/proc/self/status` (`VmRSS`, `VmHWM`),
    Windows calls `K32GetProcessMemoryInfo` with `PROCESS_MEMORY_COUNTERS_EX` (`WorkingSetSize`, `PeakWorkingSetSize`,
    `PrivateUsage`) via existing `windows` crate features; other platforms report `null`.

## Left to the builder

- Exact binary field ordering inside `cache_codec.rs` (as long as magic, format version, SHA-256 tail, copy-on-write
  naming, roundtrip, and corruption tests pass).
- Internal LRU data structure (frame/generation counter map as in `TileCache`, or `VecDeque`/index list).
- Exact tile-upload sorting heuristic beyond visible (priority 0) before prefetch (priority 1), thumbnails before sharp
  tiers, and distance to viewport center.
- Helper function names and private module splits inside each crate.

## Verification

- **Unit & property tests:**
  - `oxnote-core`: `StrokePoints` roundtrip across all channel combinations (empty, single, pressure all/some/none,
    exact vs canonical, tilt/azimuth/t_ms), hand-implemented `PartialEq` (`Quant` == `Exact`), `packed` raw codec
    roundtrip + strict rejection of corrupt/truncated bytes, `heap_bytes` proving 10 B/pt on canonical pressure
    strokes; `NotebookIndex` traversal.
  - `oxnote-ink`: flat `StrokeIndex` matches brute-force hit tests and lasso tests, and `compact()` shrinks the flat
    `pts` arena cleanly.
  - `oxnote-store`: v4 copy-on-write binary cache roundtrip, old v3 `.json` ignored and rebuilt, corrupt/truncated
    `index.bin` and hash-mismatched `pages/<id>.<hash16>.bin` cleanly fall back to `replay_all()`, dirty-evicted
    `staged/` survives crash & reopen, 3-replica convergence + conflicts + Yrs text merge identical with page-lazy
    loading and eviction (`loaded_page_count() <= 2` after walking 20 pages), `DeletePage` and `DeleteBlock` M6
    `DeleteWon` parity after snapshot+reopen, remote op targeting an unloaded block resolves via `blocks.<hash16>.bin`,
    single-device non-monotonic clock fallback, `Editor` undo/redo across evicted pages and `editor/pdf.rs` on unloaded
    PDF pages.
  - `oxnote-canvas`: `nav::prefetch_rect` and `Navigator::velocity_pt_per_s` sign (upward pan `dy_px < 0` -> positive
    `vy` -> extends bottom), decay, and clamp tests; spatial ink tile partition keeps every stroke whole, obeys
    `owners.rs` links, evicts to `ink_gpu_bytes <= budget` while protecting current-frame tiles, falls back to
    scissor-clipped Level 1 while uploading, keeps erased/lifted strokes hidden across eviction + reload;
    `images::decode` zero-alpha fast path lossless at unscaled level 0 and identical to RGB PNG across all mip levels;
    async image tier selection, thumbnail fallback, broken-image placeholder on `image_failed`, separate CPU/GPU LRU
    eviction, `PageCache` incomplete invalidation; PDF tile page-switch thumbnail trim preserving `set_pdf_budget(0)`
    cached frames.
  - `oxnote-desktop` / `oxnote-web`: `PdfTiles` and `TileRenderer` LRU eviction at 32 MiB / 6 files; `PageStorage` lazy
    asset metadata + `Opened::baseline` (never in `changed_files()`) + 32 MiB LRU eviction + `sync_status` without
    reading asset bytes + lazy PDF retry (never permanent `tile_failed`) in worker and inline modes;
    `import_path_with_sink` produces identical stores to `import_path`.
- **Goldens (llvmpipe):** every existing golden byte-identical (incl. `images_files_pdf`, `pdf_tiles_survive_cached_frames`,
  `lift_survives_set_prepared`, `coarse_full_page_close_to_full_detail`); new goldens for paged Level 0 ink matching
  contiguous Level 0, scissor-clipped Level 1 fallback on frame 1 (`render_step_to_rgba`), `async_images: true`
  converging to identical pixels as `async_images: false`, and `unlift(restore=true)` matching pre-lift pixels after
  CPU shapes are dropped.
- **CI benchmarks (automated):**
  - Desktop automation channel under Xvfb (`memory_and_scroll_budget` in `crates/oxnote-desktop/tests/automation.rs`):
    fast 12-page synthetic notebook (ink, 1,500-stroke page, low-entropy PNGs, 4-page PDF with previews), walks all
    pages, scripts wheel + touch fling scrolling, asserts `store_loaded_pages <= 3`, GPU/store cache caps, and bounded
    RSS delta (no wall-clock 16.7 ms check on debug software lavapipe).
  - Web CDP (`web/test/smoke.js`): opens multi-page notebook with lazy assets, asserts only opened pages' assets are
    fetched, `sync_status` reports clean without reading assets, walks pages and flings smoothly without unbounded heap
    growth.
- **Linux Intel iGPU release bench & soak:** `bench -- --synthetic-large` (all M10-4 budgets preserved), `bench --
  --memory` (scroll & fling <= 16.7 ms p99, `ink_gpu_bytes <= 24 MiB`), `memory_and_scroll_full` (`#[ignore]`, release
  24-page / 10k-stroke soak), plus anonymized P1/P2 CLI measurements.
- **Windows release verification (W1-W5 in the plan):** P2 and P1 measured on Windows release build before and after
  (P2 open, #83, #29, #104, and 105-page walk all < 300 MB steady; scroll/fling <= 16.7 ms p99; open-to-first-page not
  worse; M10 latency unchanged; Edge web check).
