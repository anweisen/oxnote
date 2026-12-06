# M14 Memory and loading

Status: open. Goal: a large notebook uses memory like OneNote (about 300 MB with several notebooks open) without
giving up render and input latency, open speed, or smooth scrolling, also very fast scrolling on huge pages.

Spec: none.
Plan: none.

### M14-1 Memory budget: load what is visible, keep what is cheap

Status: open.

Report (user, Windows, 2026-12-05): opening the P2 notebook (one section, 105 pages, 464 assets) took the desktop app
above 1 GB of RAM; OneNote stays around 300 MB with several notebooks open.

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
