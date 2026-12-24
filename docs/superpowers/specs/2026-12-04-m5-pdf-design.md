# M5: PDF documents

Status: planned 2026-12-04; `oxnote-pdf` and the editor commands implemented 2026-12-04, canvas rendering implemented
2026-12-04 (see [Canvas integration](#canvas-integration)); the desktop worker pool is open. Milestone M5 ("PDF documents"). Builds on the M1 model
(`PdfDocument`, stable `PdfPageId`s, `Anchor::PdfPage`), M2 (`put_document`) and M4 (`oxnote-editor`). Library choice
and measurements: `docs/research/pdf-rendering.md`.

## Goal

Insert a lecture PDF (up to about 1000 pages) into a page, write on its pages, replace it with an updated version
during the semester without losing annotations, delete page ranges, and search its text. The PDF file is stored once
as an immutable asset and never rewritten (user 2026-12-04: no `lopdf`); everything else is the `PdfDocument` page
mapping.

## Decisions

### Placement: one oxnote page, pages stacked

`insert_pdf` places the PDF's pages on the **current oxnote page, stacked vertically** from the insertion point with a
gap of 12 pt, at their own size in points (A4 = 595 x 842 pt), one `PdfPage` block per PDF page, like a OneNote
printout. One page per N PDF pages was rejected: a lecture is one document the user scrolls through, annotations and
search are per document anyway, and splitting would multiply oxnote pages without solving the real limit, which is
rendering, not block count. A 1000-page PDF is a column of about 854,000 pt; `f32` resolves 1/16 pt there, and ink on
a page is stored relative to the page (anchored layers, below), so precision does not degrade with the page number. A
host that wants a subset passes `pages: Some(range)`.

What makes 1000 pages work is the canvas: only pages that intersect the viewport (plus a margin) are rendered, as
textures in an LRU cache with a byte budget, as tiles at deep zoom, and never on the UI thread (see
[Canvas integration](#canvas-integration)). 1000 pages at 1x would be 1.9 GB of RGBA; the cache holds tens.

### Annotations are anchored to their PDF page

A stroke whose first point lies on a (visible) PDF page block goes into that page's **annotation layer**: one ink
block per PDF page with `anchor: PdfPage { page }` and position (0, 0), created on first use, stroke points relative
to the page's top left. So annotations move with the page when pages are reflowed, survive a replace (the page id is
kept) and are hidden with the page. Ink elsewhere still goes to the page-wide ink layer (M4). A `PdfPage` anchor
resolves to the first block showing that page; when another block shows the same page before the one written on
(two OneNote printouts of one PDF file share its pages), the layer gets `anchor: Block { block }` of the block written
on instead (M10-8).

A page has more than one layer when a picture (or another PDF page) lies over its layer: a stroke that this would hide
starts another layer above it, with the same anchor, and later strokes go to the topmost one (M18-4). Adoption moves
loose ink into the next layer above it, else into the topmost one, or into a new one on top. Nothing that hides ink may
lie on the stroke between where it was and where it goes, the PDF page itself included: hidden ink gets a new layer
right above the block it was in and stays hidden (M18-5).

Unanchored content that lies completely inside a PDF page block (OneNote printouts import their ink this way, and
content from before M5) is **adopted** before a replace or delete reflows pages: strokes of unanchored ink blocks move
into the page's annotation layer, unanchored image, text and file blocks get `Anchor::PdfPage` with a relative
position. Adoption is part of the same undo step.

### Hidden, not deleted: `PdfDocument.removed`

A page dropped by a replace (not in the new version) or deleted by the user is moved from `PdfDocument.pages` to
`PdfDocument.removed: Vec<RemovedPdfPage { page, asset, reason }>`, recording the asset version it came from (assets
are immutable, so it can still be rendered from there). Its `PdfPage` block and everything anchored to it stay in
the store unchanged; renderers and hit testing skip them (`Notebook::is_pdf_page_removed`, `PdfDocument::is_removed`).
Nothing is lost: undo puts the page back, a later UI can list removed pages with their annotations. The field is
additive (`serde(default)`, omitted when empty), so older logs read unchanged, and the core `retain_pages` /
`replace_asset` (which drop entries) stay for callers that want that. `removed` pages keep their id, so a later
replace never reuses them.

After hiding, the blocks of the same document below the hidden page on the same oxnote page move up by its height
plus the gap (reflow), so the column has no hole; new pages from a replace are inserted after their predecessor and
push the rest down. Reflow moves only `PdfPage` blocks of that document (their anchored annotations follow).

### Page signatures are computed, not stored

The replace alignment needs per-page signatures of the old and the new version. They are **recomputed from both
assets** when a replace is planned, not stored in `PdfPage` or a sidecar asset:

- the old asset is still in the store (immutable, content-addressed), so nothing is lost by not storing them;
- shingle sets are hundreds of hashes per page: in `PdfPage` that would put megabytes into every `put_document` line
  of a 1000-page document (the op replaces the whole document), and a sidecar asset would be one more synced file
  per version for a value that is cheap to derive;
- the cost is a one-time pass when the user replaces a PDF (measured below: text + dHash for both versions of a
  1000-page PDF in about 1 to 2 s on a worker, shown with progress).

If replaces become frequent, a local cache (outside the synced folder, like snapshots) keyed by asset hash can be
added without a format change.

A `PageSignature` is: page size (pt), word count, sorted 64-bit FNV-1a hashes of word bigrams (single words when a
page has one word), a hash of the decoded content stream, and a 64-bit dHash of a 9x8 greyscale render.

### Text for search

`insert_pdf` extracts each page's text (`oxnote-pdf`: a `hayro_interpret::Device` that collects glyphs with
`as_unicode()`, inserting spaces at gaps wider than 0.15 em and line breaks when the baseline moves) and stores it in
`PdfPageContent.text` (`None` when empty). A replace updates the text of kept and changed pages. Search over it is
M7; the text is already in the log, so every device has it.

### Replace flow

1. `Editor::replace_pdf_plan(document, new_bytes)` opens the old asset and the new bytes, computes signatures of all
   old source pages and all new pages, aligns them and returns a `PdfReplacePlan` (no store change). The old side is
   the whole old asset, not only the visible pages, so pages the user deleted are matched too and stay deleted
   instead of coming back as "new".
2. Alignment (`oxnote_pdf::align`): monotone sequence alignment (Needleman-Wunsch) maximizing the sum of
   `similarity - 0.35` over matched pairs, gaps free, computed in a band around the diagonal of width
   `|n - m| + 64` (1000 x 1000 pages = 130k similarities instead of 1M). Between two matched pages, leftover removed
   and inserted pages are aligned again with a threshold of 0.12, so a page whose text only reflowed (similarity 0.17
   to 0.34 on a real pair) is "changed" instead of "removed + inserted". Similarity: 1 for equal content hashes and
   sizes; otherwise the Jaccard index of the bigram sets, and for pages with fewer than 20 words the mean of that and
   the dHash similarity (`1 - hamming / 64`; dHash alone when one side has no text); times 0.8 when the page sizes
   differ by more than 2 pt. Afterwards unmatched old and new pages with a similarity of at least 0.9 are paired
   globally (moved pages).
3. Plan entries in new order, removed ones at their old position: `Unchanged { old, new }` (similarity >= 0.9),
   `Changed { old, new, similarity }` (matched below 0.9; flag for the user), `Inserted { new }`, `Removed { old }`.
4. `Editor::apply_replace(plan, insert_new)` writes the new asset, then one undo step: adopt loose content, one
   `put_document` (new asset, matched pages keep their ids with remapped `source_index`, size and text updated, removed
   ones to `removed`, inserted ones get fresh ids when `insert_new`), the text and size changes of existing page
   blocks, new blocks for inserted pages, and the reflow moves. With `insert_new = false` new pages are not added
   (they stay unreferenced pages of the asset, as the model already allows).

### Delete page ranges

`Editor::delete_pdf_pages(document, range)` takes source indices of the current asset (what the UI labels as page
numbers): matching logical pages move to `removed` with reason `Deleted`, blocks below move up; one undo step.

## Crate `oxnote-pdf` (new, wasm32)

Depends on `oxnote-core` and `hayro` (which brings `hayro-syntax` and `hayro-interpret`; nothing else).

```rust
pub trait PdfBackend: Send + Sync {
  fn open(&self, bytes: Vec<u8>) -> Result<Box<dyn PdfFile>, PdfError>;
}
pub trait PdfFile: Send + Sync {
  fn page_count(&self) -> u32;
  fn page_size(&self, index: u32) -> Result<Size, PdfError>;          // points, after rotation and crop box
  fn render(&self, index: u32, request: &RenderRequest) -> Result<Bitmap, PdfError>;
  fn text(&self, index: u32) -> Result<String, PdfError>;
  fn lines(&self, index: u32) -> Result<PageLines, PdfError>; // M18-2
  fn content_hash(&self, index: u32) -> Result<u64, PdfError>;
  fn render_batch(&self, jobs: &[(u32, RenderRequest)]) -> Vec<Result<Bitmap, PdfError>>; // shared caches
  fn text_batch(&self, pages: Range<u32>) -> Vec<Result<String, PdfError>>;
}
pub struct Hayro;                                                       // the default backend
pub fn open(bytes: Vec<u8>) -> Result<Box<dyn PdfFile>, PdfError>;      // Hayro
pub struct RenderRequest { pub scale: f32, pub region: Option<Rect>, pub background: [u8; 4] }
pub struct Bitmap { pub width: u32, pub height: u32, pub rgba: Vec<u8> }  // premultiplied RGBA8, tightly packed
// background: straight RGBA
```

- `region` is a rectangle of the page in points (y down, origin top left); the bitmap covers it at `scale` pixels per
  point (`ceil`), which is how tiles are rendered. Bitmaps larger than 16384 px on a side or 64 Mpx are refused
  (`PdfError::TooLarge`) instead of allocating.
- Errors are values: `Invalid`, `Encrypted`, `NoSuchPage`, `BadPageSize`, `TooLarge`, `BadRequest`, `Panicked`.
  hayro forbids unsafe code but can panic on malformed input (indexing, arithmetic), so every call into it runs under
  `catch_unwind` on native targets.
  On wasm32 a panic aborts the module (as with the importer); the web host should run `oxnote-pdf` in a worker.
- A page size is always finite and positive: a page whose boxes give anything else (e.g. a `MediaBox` number too
  large for `f32`, fuzz 2026-12-08) is refused with `PdfError::BadPageSize` by `page_size` and `render`, not clamped,
  so no made-up size reaches layout; callers place such a page at their default page size.
- A `PdfFile` is `Send + Sync`: the host opens it once and renders from worker threads. hayro's `RenderCache` is not
  `Send` and borrows the document, so each call builds its own; `render_batch` and `text_batch` share one across their jobs (measured below).
- `signature::{PageSignature, signature, signatures, similarity}`, `align::{align, ReplacePlan, PlanEntry}`, and
  `ReplacePlan::apply(&PdfDocument, new_asset, new_sizes, insert_new) -> Applied { document, inserted }`.
- A pdfium backend can implement `PdfBackend` later on desktop if real PDFs show hayro gaps; nothing above it changes.
- No cancellation inside hayro: a host drops results of renders it no longer needs; time budgets are an open issue.

## Editor (additive)

Implemented in `crates/oxnote-editor/src/editor/pdf.rs` (2026-12-04); `editor.rs` only got the hooks (a `Document`
undo change, the annotation-layer branch in `add_stroke`, hidden blocks left out of `page()` and hit testing, new
error variants `Pdf`, `NoSuchDocument`, `MissingAsset`, `StalePlan`).

- `insert_pdf(bytes, at, PdfInsert { file_name, title, pages }) -> PdfInserted { document, blocks }`: asset (media
  type `application/pdf`, file name kept), `put_document` with page sizes, one `PdfPage` block per page with
  `size: Some(page size)` and its text, stacked from `at` with `PDF_PAGE_GAP` (12 pt). Title defaults to the file
  name's stem. One undo step (undo deletes the blocks; the document record stays, unreferenced, as the store has no
  delete for documents).
- `replace_pdf_plan(document, new_bytes) -> PdfReplacePlan { document, plan, base, new_sizes, new_texts }` reads the
  old asset from the store (`MissingAsset` if it has not synced yet), computes both signature sets and the
  alignment; nothing is written. `apply_replace(&plan, insert_new)` fails with `StalePlan` if the document changed
  since; otherwise it writes the new asset and one undo step: adoption, `put_document`, text and size of every kept
  page block, blocks for inserted pages (with text) after their predecessor, reflow.
- `delete_pdf_pages(document, source_range)`: hides the pages (reason `Deleted`), closes the gap; one undo step; a
  range with no visible page is a no-op.
- `add_stroke` sends a stroke whose first point lies on a visible PDF page block into that page's annotation layer.
- `page()`, the eraser, lasso and taps skip hidden blocks, so a host that draws `editor.page()` already hides
  removed pages; a host that draws the materialized notebook must skip them itself (`is_pdf_page_removed`).
- Undo: `Change::Document` puts the previous version back, checked like blocks (if another device changed the
  document since, undo leaves it alone).
- Reflow moves `PdfPage` blocks of the document on the same oxnote page by the events above them: minus height + gap
  per newly hidden page, plus height + gap per inserted page. Blocks hidden earlier stay where they are.

## Canvas integration

Done 2026-12-04 in `oxnote-canvas` (desktop worker pool still open, see the end of this section). The canvas does not
depend on hayro: it asks the host for tiles and the host renders them with `oxnote-pdf`.

- Scene: every `PdfPage` block whose document resolves becomes a `PdfSlot` (page rect on the oxnote page, asset,
  source index, the PDF page's own size) and a `Cmd::Pdf` entry right after its preview or placeholder, so tiles keep
  the block's z-order and annotations anchored to the page draw above them. Blocks of hidden pages
  (`Notebook::is_pdf_page_removed`) and every block anchored to them, directly or through other blocks, are skipped.
- Per frame (`Canvas::render`): scale bucket = next power of two of the view's pixels per point, clamped to 1/4x..8x;
  tiles of 1024 x 1024 px on desktop and 512 x 512 px on web (`TILE_PX`; 512 everywhere until M19-3, but every tile
  interprets the whole page, so on desktop a page at 4 px/pt took 1.4 to 2 times as long, whereas on web the main
  thread copies tiles and smaller tiles have less outside the view) that intersect the view. Key: `PdfTileKey (asset,
  source index, pixels per PDF point, tile x, tile y)`, so the same PDF page shown at two sizes gets separate tiles.
- While tiles are missing (M19-4): the sharpest tiles at hand are drawn in their place, from the nearest sharper bucket,
  then from coarser ones. They count as drawn, so they are not evicted, and what is on screen never gets less sharp than
  before unless the new zoom needs no more.
- What to load (M19-3, `schedule.rs`): pages within about 4 s of the view, by its speed and direction, are kept whole
  at 1 px/pt (readable; rendering takes as long as the 1/4x thumbnail it replaces). Order: nothing drawn yet, pages
  about to come into view, the view not sharp, then sharp tiles ahead (0.75 s, at most 2 views), nearest first. At rest,
  when the sharp tiles in view cost at most 35 ms (`SOON_MS`), they go before the whole-page stand-in.
- Host loop: `canvas.take_missing()` after a frame lists everything still missing, and the list replaces the host's
  `WorkQueue`: what is no longer near is dropped before it starts, and the queue never holds more than one frame
  needs. Render each request with `PdfFile::render_each` (one cache per worker) off the UI thread and return it with
  `canvas.set_staged_pdf_tile(key, tile)` (desktop workers via `TileStager`), `canvas.set_pdf_tile(key, (w, h), rgba)`,
  `canvas.set_pdf_tile_rows(key, (w, h), writer)` (WebGL), or `canvas.pdf_tile_failed(key)`, then redraw. Unstaged
  uploads share `set_upload_budget` (8 MiB at rest, 1 MiB row strips while the view moves or a stroke, lasso or drag is
  active; staged tiles copy on the GPU up to 4 MiB per frame, or 8 MiB when 16 MiB wait). An image that does not fit
  beside a frame's tiles goes up alone in the next one. Failed tiles are never asked for again.
- Input frames: a frame drawn without `begin_frame` in which only the wet ink or the hovering tip changed (Windows
  draws them from the pointer message) uploads nothing, scans no list and draws the tiles of the frame before.
- Desktop: one tile thread per two hardware threads, 1 to 6, below the UI thread's priority (Windows, Linux; a new
  thread on macOS has it already), several in one PDF, each tile delivered by itself. Workers stage tiles into GPU
  memory through `TileStager` and a `Spare` pool of evicted textures and staging buffers, 16 MiB each (GPU memory comes
  in blocks of 16 MiB, and workers submit the copy for newly allocated textures). They pause while 16 MiB of finished
  tiles wait for their upload, and end with their font and glyph caches after 2 s without work. Web: one worker
  capped by tiles/time (2 tiles or 16 ms) and 13 MiB on their way, uploading rows directly from JS via `ImageData` on
  WebGL, or inline in strips of 256 rows.
- Textures: an LRU with a byte budget (`pdf_cache_bytes` reports usage); after each frame the least recently drawn tiles
  beyond the budget are dropped, tiles drawn in that frame never are. The budget is 12 times the view's pixels, at least
  48 MiB (`budget_for`): tiles have up to four times the view's pixels, so that is the view, as much again ahead, and a
  third for whole pages. Beside that the budget has 48 MiB (`VISITED_BUDGET`, at most half) for tiles last seen in view,
  which loading ahead does not push out; the two are 96 to 256 MiB together, and nothing is kept above it but the view
  itself and, beside a view that fills it, the whole pages next to it. A page switch keeps 24 MiB, whole pages last to
  go. After 5 s without scrolling `rest` keeps the view, what is near it, tiles last seen up to 48 MiB with those
  (`REST_BUDGET`, what was always held before M19-3) and 16 MiB of whole pages, and frees the staging pool. Another
  notebook frees everything (`clear_notebook`), and what workers of the old one still finish is not kept.
- Tests: GPU-free tile math and cache tests (`src/pdf.rs`); golden `pdf_tiles` on llvmpipe renders a generated
  PDF in a scaled block, checks that the first frame shows the placeholder and asks for exactly the tile and
  the page, that an anchored annotation draws above the tile, that a hidden page and its annotation draw nothing
  (a mutation that skips hiding fails the golden), that zooming in shows the page until sharp tiles arrive, and
  eviction. `tests/pdf_scroll.rs` simulates workers over 600 pages: shares of placeholder, readable and sharp while
  scrolling, and zooming.
- CLI: `oxnote insert-pdf <notebook.oxnote> <file.pdf> --page <n|title> [--at x,y]` places a PDF through the editor;
  `oxnote render` fulfils tile requests inline, so it renders PDF pages (a 12-page PDF at 0.5x: 60 tiles in 1.1 s,
  debug build).
- There are no mipmaps for tiles (a tile is drawn at most 2x smaller than rendered, except as a stand-in).

## Measurements

Release build on a Linux dev machine (Intel Core Ultra 7 255H, 10 threads available to the container), 2026-12-04.
`cargo run --release -p oxnote-pdf --example pdf_bench -- <file.pdf> [pages]` and `--example pdf_replace -- <old>
<new>`. Documents: a 1048-page discrete-math lecture script (13 MB, CC BY-SA, the research's 1000-page case) and two
arXiv version pairs (downloaded for the run, not committed).

| What (1048 pages) | Time |
|---|---|
| open | 4.7 ms |
| all page sizes | < 0.1 ms |
| text of every page, one call per page | 1195 ms (1.7 MB of text) |
| text of every page, `text_batch` (shared font cache) | 268 ms |
| signatures of every page (batched text + content hash + 0.08x thumbnail for the dHash) | 1209 ms |
| alignment of 1048 against 1048 pages (banded) | 218 ms |
| render 1x, one call per page | p50 2.6 / p90 3.0 / max 27 ms, 376 pages/s |
| render 1x, `render_batch` of 16 | 698 pages/s |
| render 1x, one call per page on 10 threads | 2526 pages/s |

A single `render` builds hayro's caches per call (fonts, glyph outlines), which costs about 1.5 ms per page against a
shared cache (research: 0.9 ms p50 with one cache); hosts render the tiles of a page, or runs of thumbnails, with
`render_batch`. So a replace of a 1000-page lecture costs about 2.5 s of signatures (both versions) plus 0.2 s of
alignment on a worker: acceptable for a user action with a progress indicator, no stored signatures needed.

Replace on real version pairs:

| Pair | Plan (unchanged / changed / inserted / removed) | Notes |
|---|---|---|
| arXiv 2005.14165 v1 -> v4, 72 -> 75 pages | 34 / 37 / 4 / 1 | text reflowed after inserted pages; without the reflow pass 10 reflowed pages (similarity 0.17 to 0.34) came out as removed + inserted, with it they pair as changed |
| arXiv 1706.03762 v5 -> v7, 15 pages | 3 / 12 / 0 / 0 | every page matched in order; edited pages 0.51 to 0.88 |
| fixture `lecture-v1.pdf` -> `lecture-v2.pdf` | 10 / 1 / 2 / 1 | exactly the generated edits, although every content stream changed |

Text quality: lines, word spaces from `TJ` offsets and kerning, hyphenation and Unicode quotes come out as in the
PDF; ligatures stay as ligature code points (U+FB01), which search should normalize (NFKC) later.

## Tests

- Fixtures are generated by a small PDF writer in the tests (`oxnote_pdf::testpdf`, hidden from docs) and committed
  under `testdata/pdf/` (own work, CC0, see `testdata/README.md`); a test checks the committed files equal the
  generator output. A v1/v2 lecture pair has inserted, changed, removed and recompiled (renamed font resources)
  pages, so content hashes differ on every page as with LaTeX.
- `oxnote-pdf`: page count and sizes (rotation, crop box), render non-blank at the expected size, region render
  equals the matching crop of a full render, text extraction (spaces from gaps and from `TJ` offsets, line breaks),
  signatures, alignment on the fixture pair and on seeded random edit sequences of synthetic signatures (expected
  alignment known), malformed and truncated input return errors.
- Editor: insert -> store -> reopen equality, annotation layer per page, replace (plan contents, kept annotations,
  hidden removed pages, inserted blocks, reflow), delete ranges, undo/redo of each, reopen equality.
- Fuzz target `pdf_open`: arbitrary bytes through open, page sizes and text never panic.
- CI: the wasm32 job builds `oxnote-pdf`; MSRV job on 1.92.
