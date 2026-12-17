# M14 Memory and loading

Status: in progress. Goal: a large notebook uses memory like OneNote (about 300 MB with several notebooks open) without
giving up render and input latency, open speed, or smooth scrolling, also very fast scrolling on huge pages.

Spec: [2026-12-17-m14-memory-and-loading-design.md](../specs/2026-12-17-m14-memory-and-loading-design.md).
Plan: [2026-12-17-m14-memory-and-loading.md](../plans/2026-12-17-m14-memory-and-loading.md).

### M14-1 Memory budget: load what is visible, keep what is cheap

Status: in progress.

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
