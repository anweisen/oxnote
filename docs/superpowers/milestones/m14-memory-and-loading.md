# M14 Memory and loading

Status: in progress. Goal: a large notebook uses memory like OneNote (about 300 MB with several notebooks open) without
giving up render and input latency, open speed, or smooth scrolling, also very fast scrolling on huge pages.
The 300 MB is an orientation, not a ceiling (user 2026-12-22): speed comes first, and each cache has a reason, a size that
fits the machine and a time when it is freed.

Spec: [2026-12-17-m14-memory-and-loading-design.md](../specs/2026-12-17-m14-memory-and-loading-design.md).
Plan: [2026-12-17-m14-memory-and-loading.md](../plans/2026-12-17-m14-memory-and-loading.md).

### M14-1 Memory budget: load what is visible, keep what is cheap

Status: done, to be measured again after M19 (Windows W1-W5, 2026-12-21, laptop, main `3737f4a`). P2 first open 7.0 s, warm 0.43 s; after a 105-page walk 424-516 MB private, 320-325 MB after 13 s idle (about 7 % over 300 MB; image cache 61 MB, PDF 15 MB, the rest outside the counters); P1 idle 310 MB. `latency_full` p95 about 17-18 ms. Open: the remaining 7 %. Cache follow-ups are in M14-6.

Report (user, Windows, 2026-12-05): opening the P2 notebook (one section, 105 pages, 464 assets) took the desktop app
above 1 GB of RAM; OneNote stays around 300 MB with several notebooks open.

Baseline (2026-12-17, before M14; Linux x86_64 release `9be38bb` on Intel iGPU Vulkan; Windows DX12 iGPU release
`99a54c5` / `4e14da4`):

| Stage / Measurement | Platform | Wall (s) | Steady / Peak RAM | Notes |
|---|---|---:|---:|---|
| P2 `oxnote import` | Linux release | 9.92 | 2,626 MiB peak | `onenote_parser::parse_section` peaks at 2,622 MiB + 165-256 MiB JSON snapshot spike |
| P1 `oxnote import` | Linux release | 18.62 | 2,296 MiB peak | All 6 sections parsed together + 917 MiB `MemoryAssetStore` buffered in RAM |
| P2 `oxnote info` (cold / warm) | Linux release | 1.59 / 1.51 | 1,467 MiB peak | 2 full copies (`Store::state` 755 MiB + `store.notebook()` 711 MiB) |
| P2 `oxnote render --page 1 / 83` | Linux release | 1.61 / 2.54 | 1,555 / 1,875 MiB | 2 full copies + wgpu/fonts (+89 MiB) + page #83 scene/images (+320 MiB) |
| P2 desktop open (page #1) | Windows DX12 | - | 2,406 MB (2,432 peak) | 3 full copies (`Store::state` 792 MB + `Loaded::notebook` 745 MB + `Doc::notebook` 731 MB) + GPUI/DX12 (~138 MB); local cache unused |
| P2 desktop `--largest` (page #83) | Windows DX12 | - | 2,798 MB (3,013 peak) | +392 MB steady: CPU `Scene::shapes` (~79 MiB) + CPU `PagePreparer.images` (~82 MiB) + GPU ink/textures (~190 MiB) |
| P2 desktop 105-page walk | Windows DX12 | - | 2,772 MB after (3,106 peak) | +365 MB retained: 256 MiB PDF `TileCache`, unbounded `PdfTiles.files`, page #104 decoding 15 PDF preview PNGs (172 MiB CPU + GPU) |
| `Store::state` on P2 (isolated) | Linux release | 1.05 warm | 755.4 MiB (920.6 peak) | 17.37 M `InkPoint`s at 40 B/pt = 662.6 MiB; `blocks` HashMap = 47.5 MiB; `ConflictTracker::writes` = 10.7 MiB |
| `StrokeIndex` on P2 page #83 | Linux release | 0.077 build | 44.2 MiB | Per-stroke `Vec<[f32; 3]>` + cell `HashMap` slack (lazy, 0 B while viewing) |

Synthetic baseline (2026-12-17, base commit `894a069`, pre-M14 harness):

| Benchmark / Test | Backend / Profile | Open / Upload | Steady / Peak Memory | Scroll / Fling Frame Times | Notes |
|---|---|---:|---:|---|---|
| `bench -- --memory` (`LARGE_STROKES`, 20k strokes, 3 runs) | Intel iGPU Vulkan, release | 132-133 ms upload | `ink_gpu` 123.96 MiB | scroll 100 % p50 2.20-2.46 ms, p95 2.74-3.48 ms, p99 2.83-4.41 ms; fling 8 px/ms p50 2.30-2.33 ms, p95 2.46-2.54 ms, p99 2.57-2.61 ms | Unpaged full-page Level 0 GPU ink buffer (`images` 0, `pdf_tiles` 0) |
| `memory_and_scroll_budget` (12 pages) | Mesa llvmpipe (`readback`), release | 826.6 ms | 386.9 / 386.9 MiB RSS | scroll p50 6.60 ms, p95/p99 7.22 ms; fling p50 6.67 ms, p95 8.89 ms, p99 10.50 ms | 12/12 pages loaded; peak `pdf` 4.77 MiB, `img` 9.76 MiB, `ink_gpu` 9.38 MiB |
| `memory_and_scroll_budget` (12 pages) | Mesa llvmpipe (`readback`), debug (CI) | 1,168.7 ms | 441.3 / 441.3 MiB RSS | scroll p50 26.45 ms, p95/p99 55.46 ms; fling p50 26.52 ms, p95 31.17 ms, p99 46.97 ms | 12.4 s total wall time; 12/12 pages loaded |
| `memory_and_scroll_full` (24 pages) | Mesa llvmpipe (`readback`), release | 974.3 ms | 1,243.4 / 1,291.2 MiB RSS | scroll p50 29.63 ms, p95 48.23 ms, p99 79.08 ms; fling p50 31.49 ms, p95 45.07 ms, p99 60.79 ms | 24/24 pages loaded; peak `pdf` 9.54 MiB, `img` 58.59 MiB (39.06 MiB steady), `ink_gpu` 62.05 MiB |
| `web/test/smoke.js` multi-page section (8 pages, 2 runs) | Headless Chromium SwiftShader WebGL2, release wasm | 1,251-1,318 ms | 5.2-5.5 / 6.3-6.5 MB JS heap | scroll + fling rAF p50 16.7 ms, p95 33.3 ms, max 33.3-33.4 ms (n=159) | CDP `JSHeapUsedSize` (excludes wasm linear memory and WebGL textures) |

After Task 4 (2026-12-17; no notebook copies in desktop, CLI and web; desktop opens through the v4 snapshot cache
with at most 3 pages in memory and reads neighbour pages in the background):

| Benchmark / Test | Backend / Profile | Open / Upload | Steady / Peak Memory | Scroll / Fling Frame Times | Notes |
|---|---|---:|---:|---|---|
| `bench -- --memory` (3 runs) | Intel iGPU Vulkan, release | 130-134 ms upload | `ink_gpu` 123.96 MiB | scroll 100 % p50 2.25-2.28 ms, p99 2.91-4.69 ms; fling p50 2.15-2.24 ms, p99 2.34-2.57 ms | canvas only, unchanged by Task 4 |
| `memory_and_scroll_budget` (12 pages) | Mesa llvmpipe (`readback`), release | 902.4 ms (cold, incl. writing the snapshot) | 348.9 / 348.9 MiB RSS | scroll p50 6.56 ms, p99 9.05 ms; fling p50 7.06 ms, p99 10.04 ms | 3/12 pages loaded (store 2.16 MiB peak); was 386.9 MiB, 12/12 pages |
| `memory_and_scroll_budget` (12 pages) | Mesa llvmpipe (`readback`), debug (CI) | - | 417.8 / 417.9 MiB RSS | - | 3/12 pages loaded; same run on `c99039d`: 414.0 MiB, 12/12 pages |
| `memory_and_scroll_full` (24 pages) | Mesa llvmpipe (`readback`), release | 1,072.7 ms (cold, incl. writing the snapshot) | 955.8 / 1,016.5 MiB RSS | scroll p50 28.09 ms, p99 60.69 ms; fling p50 25.17 ms, p99 46.88 ms | 3/24 pages loaded (store 13.41 MiB peak); was 1,243.4 / 1,291.2 MiB, 24/24 pages |
| `web/test/smoke.js` multi-page section (8 pages) | Headless Chromium SwiftShader WebGL2, release wasm | 1,240 ms | 5.2 / 6.5 MB JS heap | rAF p50 16.7 ms, p95 33.3 ms, max 33.4 ms (n=158) | web assets unchanged until Task 7 |

After Task 5 (2026-12-18; CPU `Scene::shapes` dropped after upload, full-detail ink of pages above 65,536 segments in
1024 pt GPU tiles under a 24 MiB budget, level 1 drawn where a tile in view is still uploading). Before = `af59c8b`,
same machine and session:

| Benchmark / Test | Backend / Profile | Before | After | Notes |
|---|---|---|---|---|
| `bench -- --memory` (3 runs) | Intel iGPU Vulkan, release | upload 131-134 ms; `ink_gpu` 123.96 MiB; scroll 100 % p50 2.27-2.36 ms, p99 2.99-4.34 ms; fling p50 2.25-2.29 ms, p99 2.53-2.68 ms | upload 123-125 ms; `ink_gpu` 38.51 MiB (15.93 MiB resident coarse levels, highlighters and other shapes + 8 tiles), CPU shapes 0 B, tile source 31.18 MiB CPU; scroll p50 2.70-3.99 ms, p99 4.42-8.21 ms; fling p50 2.38-2.93 ms, p99 3.39-5.88 ms | synthetic strokes are off the 1/256 pt grid, so tiles keep their `StrokePoints` (packed only for strokes read from a notebook folder) |
| `bench -- --synthetic-large` (3 runs) | Intel iGPU Vulkan, release | full page mean 3.29-3.36 ms; 100 % mean 2.27-2.34 ms; write 100 % mean 0.39-0.47 ms | full page mean 3.36-3.60 ms; 100 % mean 2.53-2.55 ms; write 100 % mean 0.42-0.44 ms; fit-to-curve 100 % mean 4.49-5.48 ms (was 3.57-3.63) | budget: 8.97 / 37.7 / 2.0 ms |
| `memory_and_scroll_full` (24 pages) | Mesa llvmpipe (`readback`), release | 954.8 / 996.3 MiB RSS; `ink_gpu` 62.05 MiB; scroll p50 29.12 ms, p99 60.98 ms; fling p50 24.12 ms, p99 56.75 ms | 715.0 / 715.1 MiB RSS; `ink_gpu` 15.74 MiB; scroll p50 24.28 ms, p99 54.93 ms; fling p50 21.16 ms, p99 32.02 ms | open-to-first-page 1,061 -> 1,018 ms |
| `latency_full` (20 000 strokes) | Mesa llvmpipe, release | write p50/p95 11.64/17.14 ms, lasso 12.06/17.66 ms, drag 18.78/25.10 ms | write 11.54/16.37 ms, lasso 11.21/15.77 ms, drag 17.65/25.24 ms | M10 latency unchanged |
| `web/test/smoke.js` multi-page section (8 pages) | Headless Chromium SwiftShader WebGL2, release wasm | 1,240 ms; 5.2 / 6.5 MB JS heap | 1,265 ms; 5.2 / 6.5 MB JS heap; rAF p50 16.7 ms, max 33.4 ms (n=157) | |

After Task 6 (2026-12-18; desktop decodes images off the UI thread as they come into view, at the displayed tier,
into a 64 MiB GPU LRU with 8 MiB/frame uploads; thumbnails in a 16 MiB CPU LRU; PDF previews skipped while the PDF is
in the notebook; opaque RGBA images on the 8-bit path). Before = `2fd4825`, same machine and session:

| Benchmark / Test | Backend / Profile | Before | After | Notes |
|---|---|---|---|---|
| `bench -- --memory` (3 runs) | Intel iGPU Vulkan, release | upload 123 ms; `ink_gpu` 38.51 MiB; scroll p50 2.50-4.48 ms, p99 4.26-8.55 ms; fling p50 2.39-2.48 ms, p99 3.36-4.46 ms | upload 124-125 ms; `ink_gpu` 38.51 MiB; scroll p50 2.56-3.76 ms, p99 4.35-6.35 ms; fling p50 2.39-2.47 ms, p99 3.75-4.38 ms | no images in this bench: unchanged |
| `memory_and_scroll_full` (24 pages) | Mesa llvmpipe (`readback`), release | open 1,044.8 ms; 683.9 / 693.3 MiB RSS; `img` 58.59 MiB peak, 39.06 MiB steady; scroll p50 25.20 ms, p99 51.45 ms; fling p50 20.80 ms, p99 29.92 ms | open 1,069.4 ms; 684.5 / 696.8 MiB RSS; `img` 58.59 MiB peak, 39.06 MiB steady; scroll p50 18.89 ms, p99 51.06 ms; fling p50 20.08 ms, p99 34.29 ms | the synthetic images are shown at their full size, so the tier is the old decode size; the PDF preview pages now upload no preview |
| `web/test/smoke.js` multi-page section (8 pages) | Headless Chromium SwiftShader WebGL2, release wasm | 1,265 ms | 1,254 ms; 5.2 / 6.5 MB JS heap; rAF p50 16.7 ms, max 33.5 ms (n=158) | web images stay synchronous until Task 7 |

After Task 7 (2026-12-18; web reads asset bytes only when a page needs them and decodes images under an 8 ms/frame
budget, PDF tile cache 48 MiB trimmed to thumbnails on page switch, open hayro files capped at 32 MiB / 6 PDFs on
desktop and web, unused text renderers dropped, prefetch reaches ahead in the scroll direction from the fling or
frame-to-frame velocity). Before = `f792133`, same machine and session:

| Benchmark / Test | Backend / Profile | Before | After | Notes |
|---|---|---|---|---|
| `web/test/smoke.js` multi-page section (8 pages) | Headless Chromium SwiftShader WebGL2, release wasm | open 1,251 ms; 5.4 / 6.3 MB JS heap; wasm memory 16.3 MB after open, 17.1 MB after the walk; rAF p50 16.7 ms, p95 33.3 ms (n=155) | open 1,213-1,335 ms (2 runs); 5.2 / 6.4 MB JS heap; wasm memory 13.0 MB after open and after the walk; rAF p50 16.7 ms, p95 33.2-33.3 ms (n=157-158) | at open 1 of 6 assets read, sync status clean without reading the rest |
| `bench -- --memory` (3 runs) | Intel iGPU Vulkan, release | upload 124-126 ms; `ink_gpu` 38.51 MiB; scroll p50 3.11-4.48 ms, p99 5.18-8.26 ms; fling p50 2.50-2.82 ms, p99 3.72-5.31 ms | upload 124-126 ms; `ink_gpu` 38.51 MiB; scroll p50 3.21-3.78 ms, p99 4.95-5.95 ms; fling p50 2.39-2.86 ms, p99 3.79-3.95 ms | the 24 MiB ink tile budget is full with the visible tiles, so prefetch adds none here |
| `memory_and_scroll_full` (24 pages, 4 / 5 runs) | Mesa llvmpipe (`readback`), release | open 1,016-1,034 ms; RSS peak 474-639 MiB (median 497); `pdf` 9.54, `img` 41.00, `ink_gpu` 15.74 MiB; scroll p50 23.3-25.8 ms, p99 40.3-54.6 ms; fling p50 19.3-24.8 ms, p99 29.3-43.0 ms | open 1,019-1,044 ms; RSS peak 481-634 MiB (median 509); same cache bytes; scroll p50 20.2-23.6 ms, p99 37.0-56.4 ms; fling p50 19.9-25.1 ms, p99 30.2-44.4 ms | RSS is bimodal under llvmpipe (about 480 or 620 MiB) in both builds; no change outside that noise |

After Task 8 (2026-12-19), `oxnote import` writes assets directly to a temporary notebook folder. It applies the
section tree first, then one page at a time, spilling each to the v4 cache when enabled. The importer still holds
the parser's notebook and builds the model in memory. The CLI publishes the folder after the complete log and
snapshot are written.

Approach:
- Measure first, per stage (import, open, first page, scrolling through every page) and per owner (model and op log,
  decoded images, PDF documents and tiles, ink geometry and GPU buffers, glyph caches, parser data kept after import)
  with a heap profiler on Linux and the process counters on Windows. No fix before the numbers say where it goes.
- Only the open page's content is in memory, plus neighbours prefetched in the background; other pages keep only what
  lists and search need. Parser data is dropped after import.
- Images and PDF tiles: compressed bytes stay on disk (read or mapped on demand); decoded pixels at the displayed
  resolution only (mip levels), in a cache with a byte budget and LRU eviction, CPU and GPU separately.
- Ink: compact storage (no per-point heap objects); GPU buffers for visible regions only, via a spatial index, so
  memory and frame time do not grow with page size (shared with M10-4).
- Scrolling: decoding and uploads never block a frame; prefetch follows scroll direction and speed; while content is
  not ready a lower level (smaller mip, cached thumbnail) is drawn, never an empty hole when avoidable and never a
  stall.

Expected: P2 open and scrolled through stays under a budget fixed after the measurement (target: OneNote's order of
magnitude, under 300 MB); no frame over 16.7 ms p99 while scrolling or flinging a huge page; open-to-first-page time
not worse than today.

Verify: a CI benchmark on a large synthetic notebook (many pages, images, PDF pages, ink) that records peak memory and
frame times while scripted scrolling (M11-5 automation channel on desktop, CDP on the web) and fails above the budget;
P2 measured locally on Windows with the release build before and after.

#### Linux verification (2026-12-20)

Release CLI at `6c991e8`, elapsed milliseconds / peak RSS in MiB. Cold runs had an empty snapshot cache.
Warm info gives the median time and maximum RSS of five processes. Other entries are single runs.

| Operation | P1 | P2 |
|---|---:|---:|
| Import | 9871 / 1134 | 9536 / 2628 |
| Cold info | 925 / 120 | 1822 / 137 |
| Warm info | 3.61 / 8.2 | 3.39 / 8.1 |
| Render page 1 | 273 / 78 | 81 / 35 |
| Render page 83 | 683 / 97 | 1207 / 341 |
| Render page 29 | 229 / 56 | 560 / 170 |

Cold and warm output matched on both notebooks. P2 cold info exceeded the historical 1590 ms.
Import still builds the parser tree in memory. Rendering P2 page 83 reached the 16384 px device limit.
These process peaks measure different workloads from steady desktop use.

On Intel Vulkan, three release `--memory` runs measured scroll p99 of 4.32–5.61 ms and fling p99 of
3.47–4.07 ms. Full-detail tiles peaked at 25,095,840 bytes. The separately retained levels used 15.93 MiB.
Across the plain and curve variants of `--synthetic-large`, the highest mean frame times were 5.97 ms
for the full page, 5.24 ms at 100 % and 0.61 ms while writing.

The 24-page release desktop walk under Xvfb with Intel Vulkan initially missed the 16.7 ms target.
Copying mapped pixels to the CPU took 18.88 ms on average. Splitting large copies across up to eight
threads on Linux with integrated Intel Vulkan brought scroll p99 from 35.60 to 8.39 ms and fling p99
from 34.77 to 8.14 ms. This adapter check also includes devices with cached mappings. The second open
took 144 ms. At rest the process retained three pages, 13.02 MiB of store data and 494.3 MiB RSS
(197.4 MiB empty). The native Windows path and the 300 MB target on P1 and P2 still need verification.

### M14-2 Text typed just before closing the window or opening another notebook is lost

Status: done (2026-12-17). Found in the M14-1 Task 4 review; older than M14.

A text box is written to the log after a 500 ms typing pause or when it loses focus. Closing the window or opening
another notebook dropped the editor without that, so the text typed since the last pause (a whole new box when typed
without pause) was lost. Expected: the open text box is written before the notebook goes (window closed, quit, another
notebook opened), then the snapshot. Verify: `crates/oxnote-desktop/tests/automation.rs`
`typed_text_survives_quit_and_opening_another_notebook` (types, quits or opens another notebook at once, finds the
text in the folder).

Follow-up (2026-12-20). A failed log append must leave the draft and the current notebook open for retry.
The desktop automation tests `failed_text_write_blocks_quit`, `failed_text_write_blocks_reopen` and
`failed_text_write_blocks_replacement` exercise a failed write followed by a successful retry. The store
checks the device log after an append error before assigning more sequence numbers, since some or all of
the attempted writes may already be on disk.

### M14-3 The desktop app and an `oxnote` command writing as the same device lose an edit

Status: done (2026-12-17). Found in the M14-1 Task 4 review; older than M14.

The desktop app and the CLI write as this installation's device. With the desktop open, `oxnote insert-pdf` appended
to the same device log; the next desktop edit reused its sequence numbers and one copy was ignored on the next open
("operation N appears twice"). Since M14-1 the CLI also wrote the shared snapshot cache, removing files the desktop
still read (a full replay on its next page switch). Expected: one writer per device and notebook. A writer holds an
exclusive lock (`<device>.lock` in the notebook's snapshot cache folder, `oxnote_store::local::WriterLock`, std
`File::try_lock`); `oxnote insert-pdf` fails with a clear message while another process holds it, a second desktop
window opens the notebook read-only and says so, and reading commands (`info`, `convert`, `render`, `probe`,
`status`) neither write nor tidy the cache while a writer holds it (`Store::open_read_only`). Verify:
`oxnote-desktop` `load::tests::a_second_window_on_the_same_device_loses_no_edit`, `oxnote-cli/tests/store_cli.rs`
`insert_pdf_is_refused_while_another_process_writes_as_this_device` and
`readers_leave_the_cache_alone_while_another_process_writes`, `oxnote-store/tests/cache_safety.rs`
`read_only_store_never_writes`.

Follow-up (2026-12-20). CLI writes including imports require the lock even with `--no-cache`. The app and
CLI share a temporary lock directory when no snapshot location exists. A lock I/O error stops the CLI
before publication. Verify with `writer_lock_error_prevents_edits_and_imports` and
`writer_lock_without_cache_location_matches_desktop`.

### M14-4 Scrolling and panning dense handwriting across zoom levels

Status: scrolling passes (Windows W3, 2026-12-21, laptop, main `3737f4a`: frame p99 <= 6.6 ms, input to present p99 <= 20.6 ms at 30-125 %); the 70/80 % delay did not reproduce with synthetic input or for the user. Open: a real wheel notch on the dense page lags OneNote by 1-2 frames; the wheel glide is M19-5.

On Windows, scrolling and panning a densely handwritten imported page at about 30 % zoom visibly lagged.
OneNote moved smoothly on the same laptop. Reproduce in a release build on P2 and with a shareable synthetic
page of comparable visible stroke and point counts. A second report on a real imported page found considerable
scrolling delay at 70 % and later at 80 %. Replay the same motion at 25 %, 30 %, 35 %, 60 %, 70 %,
80 %, 90 %, 100 % and 125 %. Separate the first pass from warm repeats.
Record frame times (p50, p99 and worst), input delay,
visible ink detail levels, tile uploads and draw counts. Check for stalls even when memory stays under budget.

Verify: cover the failing motion in the automated scroll benchmark before fixing it. Meet the M14-1 16.7 ms
p99 frame budget on Intel iGPU and Windows for both scrolling and panning, confirm responsive movement against
OneNote on the affected page and check for missing strokes or changes in contrast at detail transitions.

Linux release check (Intel Vulkan, 1920 × 1080 offscreen, display scale 1, three trials, 150 frames per pass).
At 30 % absolute zoom on a similar dense P2 page, median first-pass p99 improved from 10.66 to 5.01 ms for
scrolling and 11.27 to 5.11 ms for diagonal pans. Repeat p99 was 1.93 and 1.89 ms respectively. Individual
cold frames still exceeded 16.7 ms. The benchmark includes GPU completion and excludes presentation and input.
Run `cargo run --release -p oxnote-canvas --example bench -- --motion 1` for the synthetic case or replace
`1` with `1.25` for 125 % display scaling. Append `--large` to exercise the memory limit.

At 70 % zoom and 125 % scaling, the original 0.5 pt approximation exceeded the half-pixel error limit.
The first fix added a 0.4 pt option. On the reported page, the same Linux setup at scale 1.25 measured
median first-pass p99 improvements from
11.09 to 1.59 ms for scrolling and 8.26 to 1.39 ms for diagonal pans. Repeat p99 went from 4.79 to
1.33 ms and 5.04 to 1.23 ms respectively. The worst frame across three trials fell from 30.31 to
2.62 ms. Peak per-frame ink tile uploads fell from 7,075,536 bytes to zero on this route.

At 80 % zoom the 0.4 pt option also exceeded the error limit. Page preparation now tries 0.25, 0.4
and 0.5 pt in order, keeping at most one optional buffer within 16 MiB. A low estimate can require
rebuilding the scene at a coarser tolerance. Each view checks the selected tolerance against physical
pixels per point. At 125 % scaling the finest option covers zooms below 120 %. Beyond the limit,
or if no option fits, the renderer uses full-detail tiles. At 80 % on the reported page, first-pass
p99 dropped from 7.87 to 1.38 ms for scrolling and 7.77 to 1.10 ms for panning in a paired Linux run.
The desktop memory test zooms in after measuring motion so it still exercises the tile budget.

### M14-5 A damaged image causes continuous reads and redraws

Status: done (2026-12-20). A file with the expected length but incorrect contents passed the availability
check and failed hash verification. The worker completion triggered a redraw that immediately queued another
read. Keep the failed request pending for the two-second retry delay while other images load. Verify with
`unavailable_image_waits_for_sync_between_attempts`, which restores the file and checks that loading settles.

### M14-6 Saving the snapshot cache stalls a huge page

Status: needs check (Windows: save timing, switching notebooks with the pen). Done 2026-12-22. Linux release, 20 000 strokes, 496.5 ms synchronous before.
With background saves the longest foreground step in 10 runs was 0.058 ms (rounded up). Readers warm the cache
under a nonblocking lock, `status` never does. Writable opens remove obsolete cache files. Review round 1 fixed:
`status` holding the app's lock, temporary files left behind, and switching back to a notebook still being saved
(it opened read-only, pen input was lost meanwhile). Open: the first edit during a save copies the blocks it touches,
0.05 ms for a stroke but 11-14 ms for an edit in all 200 blocks at once (0.3-0.8 ms without a save), over the 8 ms
limit (accepted: one frame, rare). Split from M10-4, M10-18 and M14-1. 2026-12-25: a notebook that is closed or
switched takes the stroke of the pen along; its wet ink was still drawn on the empty canvas.

Problem: 5 s after the last edit the snapshot cache is written, which blocks the synthetic page (20 000 strokes) for
0.5-0.8 s (21 ms on P2's largest page). `oxnote info` never writes the cache, so every cold run replays the logs. The
snapshot of the old format (`<device>.json`) stays on disk beside `v4/`.

Expected: saving never blocks input or a frame for more than 8 ms on the synthetic page, and an edit made while a save
runs is neither lost nor missing from the next snapshot. `info` leaves a warm cache behind when it can take the writer
lock. Caches of other formats are removed.

Verify: a test that edits while a save is running, a measurement of the longest block on the synthetic page before and
after, and tests for `info` and for the removed old cache.
