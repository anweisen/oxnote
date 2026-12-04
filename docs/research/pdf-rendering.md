# PDF rendering and page text for M5

Question: which library should oxnote use in M5 to rasterize PDF pages onto the wgpu canvas, read page count, sizes and text, and match pages between an old and an updated version of a lecture PDF? Targets: Windows, Linux, macOS desktop, iPad (Rust core under a native shell), web (wasm32-unknown-unknown). oxnote is `MIT OR Apache-2.0` and ships as an app, so nothing GPL/AGPL may end up in the binary.

Sources checked 2026-12-04: crates.io API (versions, licenses, MSRV, release dates), the repositories at HEAD (hayro `2caf278`, pdfium-render `b4be0a6`), their license files, the bblanchon/pdfium-binaries release `chromium/8193` (2026-11-30) and its bundled `licenses/` folder. Measurements: a throwaway bench outside the repo (hayro 0.9.0, pdfium-render 0.9.6 with `libpdfium.so` from `chromium/8193`, lopdf 0.48.0), release build, single thread, Linux x86_64 on an Intel Core Ultra 7 255H. Both renderers rasterize on the CPU, so the GPU does not matter here.

## Verdict

**Use `hayro` (pure Rust, `MIT OR Apache-2.0`) on every platform**, CPU-rasterize visible pages or tiles at the current zoom on worker threads and upload them as wgpu textures. Read page count, sizes and decoded content streams with `hayro-syntax` (part of the same tree). Extract text for page matching (and later search) with a small own `hayro_interpret::Device` that collects glyphs (`Glyph::as_unicode`). Do not add `lopdf`: oxnote never rewrites the PDF (deleting page ranges and replacing a version only change the `PdfDocument` page mapping). Keep the renderer behind a small trait so a `pdfium-render` backend can be added on desktop if real lecture PDFs show hayro gaps.

In the bench hayro was as fast as PDFium (median per page within 0.4 ms at 1x and 2x on all four documents, slower only on the most vector-heavy pages at 2x and 4x), visually equivalent on every compared page, and it builds for wasm32 without any extra module. PDFium is the more proven engine but needs a C++ binary per platform, a separate Emscripten module on the web and serializes all calls behind one mutex.

**Approval needed from the user:** the `hayro` crate (0.9.0; pulls `hayro-syntax`, `hayro-interpret`, `hayro-font`, `hayro-cmap`, the JBIG2/JPEG2000/CCITT decoders, `vello_cpu`, `kurbo`, `pic-scale`, `fearless_simd`, `image` with `png`; about 80 crates, all under licenses `deny.toml` already allows, no `deny.toml` change), and an **MSRV bump from 1.89 to 1.92** (hayro's `rust-version`).

## Options

| Option | License (shipped) | Desktop | iPad | Web (wasm32) | Maturity, activity | Text API | Verdict |
|---|---|---|---|---|---|---|---|
| **hayro** 0.9.0 (2026-11-02) | MIT OR Apache-2.0; parts adapted from pdf.js and PDFBox (Apache-2.0, see its `NOTICE.md`) | yes, pure Rust | yes, pure Rust (not built here) | yes: built here for `wasm32-unknown-unknown`, 4.3 MB `.wasm` incl. embedded standard fonts and cmaps (`opt-level = "s"`, LTO); upstream ships a wasm demo | First release 2025-07, 8 minor releases in 16 months, each with API breaks; one main author (about 1985 of the commits); 100 commits since 2026-09-01; visual regression suite of 1600+ PDFs scraped from pdf.js, PDFBox and PDFium tests. README: renders almost anything Chrome/Firefox render; still open: robustness (timeouts/OOM on hostile input), performance gaps, API churn. MSRV 1.92 | none built in; glyphs with `as_unicode()` through the `Device` trait | **recommended** |
| **pdfium-render** 0.9.6 (2026-11-21) + PDFium binary | crate MIT OR Apache-2.0; PDFium BSD-3-Clause; bundled third-party: FreeType (FTL, BSD-like with credit clause), AGG 2.3, lcms, libjpeg-turbo (IJG + BSD), libpng, zlib, OpenJPEG (BSD-2), HarfBuzz, ICU, abseil, highway, simdutf, fast_float, dragonbox; no GPL. Needs a notices file in the app | binaries for win/mac/linux x64+arm64 from bblanchon/pdfium-binaries (MIT build scripts, 3.6 to 4 MB `.tgz`, `libpdfium.so` 8.3 MB) | `ios-device-arm64` dylib + `.framework` (6.8 MB `.tgz`); static builds need own build or paulocoutinhox/pdfium-lib | separate Emscripten module (`pdfium.wasm` 5.6 MB + 166 KB JS) loaded next to the Rust wasm; pdfium-render README: bblanchon's wasm build has a non-growable heap and OOMs on documents "longer than just a few pages", recommends pdfium-lib's wasm build | PDFium is Chrome's PDF engine; pdfium-render since 2022, active (22 commits since 2026-09-01). PDFium is not thread safe: pdfium-render puts every call behind one mutex | full (`text().all()`, chars with positions) | fallback backend if hayro fails on real PDFs |
| **mupdf** crate 0.8.0 (MuPDF) | **AGPL-3.0** (commercial license from Artifex otherwise) | yes | yes | possible | mature | full | **excluded**: AGPL in a distributed app forces AGPL on oxnote; only with a paid commercial license |
| **pdf.js** v6.5.438 (2026-11-01) | Apache-2.0 | no (JS) | no | yes, via JS interop, render to a canvas and upload as texture | Firefox's viewer, very mature | full | not needed: hayro covers the web with the same code path. Keep in mind as a web fallback |
| **poppler** 26.12.0 (2026-12-03) | **GPL-2.0** (`COPYING`) | Linux mainly | no | no | mature | full | **excluded** (GPL) |
| **Windows.Data.Pdf** | OS API | Windows only (`windows` crate feature `Data_Pdf`, already an approved dependency) | no | no | system | no text API | not worth a per-platform backend: one platform, no text, async WinRT |
| **PDFKit** | OS API | macOS only | iPad | no | system | full | same: would mean three renderers with three bug sets; only interesting for the iPad shell's own UI |
| **lopdf** 0.48.0 (2026-12-04) | MIT, MSRV 1.88 | yes | yes | yes | old (2016), very active | no rendering; basic text helpers | **no renderer**. Useful only if oxnote ever writes a trimmed PDF (export). Measured: load 1048 pages 96 ms, 87 MB peak; delete 524 pages + save 27 ms |
| **pdf** (pdf-rs) 0.10.0 (2026-03-02) | MIT | yes | yes | yes | parser, slower cadence | no | no advantage over hayro-syntax |
| **pdf_oxide** 0.3.78 (2026-09-08) | MIT OR Apache-2.0 | | | | 2025-11 first release, text extraction focus, 268 open issues | yes | not evaluated further; candidate only if own text extraction on hayro turns out insufficient |
| pdfium (pdfium-rs) 0.10.5 | **GPL-3.0** | | | | | | excluded (do not confuse with `pdfium-render`) |

## Measurements

PDFs: arXiv 1706.03762v7 (15 pages, vector figures and heatmaps), arXiv 2005.14165v4 (75 pages, many plots), a 518-page probability textbook (text and formulas, PDF 1.2), a 1048-page discrete-math lecture script (13 MB). All downloaded from their public URLs. Times per page include interpretation and rasterization, not PNG encoding. "Peak" is the process high-water mark (`VmHWM`), including the PDF bytes.

| Document | Scale | hayro p50 / p90 / max | PDFium p50 / p90 / max | hayro peak | PDFium peak |
|---|---|---|---|---|---|
| 15 pages, figures | 1x | 2.7 / 18.4 / 20.5 ms | 3.1 / 14.2 / 14.8 ms | 34 MB | 32 MB |
| | 2x | 3.7 / 47.1 / 54.3 ms | 4.1 / 19.9 / 22.9 ms | 39 MB | 46 MB |
| | 4x | 8.2 / 163 / 192 ms | 10.3 / 44.6 / 57.3 ms | 81 MB | 75 MB |
| 75 pages, plots | 1x | 2.4 / 13.1 / 47.1 ms | 2.1 / 14.9 / 46.8 ms | 159 MB | 104 MB |
| | 2x | 3.9 / 15.3 / 49.0 ms | 3.9 / 22.6 / 59.3 ms | 160 MB | 120 MB |
| | 4x | 8.8 / 26.2 / 58.5 ms | 11.6 / 30.2 / 95.3 ms | 211 MB | 167 MB |
| 518 pages (100 sampled) | 1x | 1.3 / 2.1 / 3.9 ms | 1.1 / 1.7 / 4.6 ms | 23 MB | 19 MB |
| | 2x | 1.9 / 2.7 / 5.4 ms | 2.0 / 2.8 / 5.9 ms | 30 MB | 36 MB |
| 1048 pages, all | 1x | 0.9 / 1.3 / 26.4 ms, 1.17 s total | 0.8 / 1.2 / 27.0 ms, 1.14 s total | 73 MB | 83 MB |
| | 2x (100 sampled) | 1.8 / 2.4 / 13.6 ms | 1.9 / 2.9 / 10.5 ms | 46 MB | 47 MB |

- **Opening** is lazy in both: 5.0 ms (hayro) and 2.8 ms (PDFium) for the 1048-page script. A full pass over all 1048 pages with hayro-syntax reading every page size and hashing every decoded content stream took **35 ms**, 37 MB peak: cheap enough to run on import.
- **Slow pages:** hayro's outliers are the heavy vector pages at high zoom (attention heatmaps: 192 ms at 4x vs 57 ms in PDFium). The canvas must therefore render off the UI thread, show the previous lower-resolution texture while a sharper one renders, and render tiles instead of whole pages at deep zoom. hayro's `Pdf` is `Send + Sync` (checked at compile time); its `RenderCache` is not, so use one cache per worker thread. PDFium cannot render in parallel at all.
- **Texture memory, not the renderer, is the limit for 1000 pages:** an A4/letter page is 1.9 MB RGBA at 1x and 7.8 MB at 2x, so 1000 pages at 1x would be 1.9 GB. Keep an LRU of textures for visible and nearby pages only, plus small thumbnails (0.25x: 0.12 MB each, 1000 pages = 121 MB, or less as compressed/greyscale).
- **Visual correctness:** rendered pages compared side by side and per pixel (hayro vs PDFium, same scale): mean absolute difference 0.5 to 4.9 of 255, 0.1 to 2 % of pixels differ by more than 64, all at glyph and line edges (anti-aliasing, hinting). Text, formulas, the architecture diagram, colored line plots with legends and the textbook pages looked the same on visual inspection; no missing glyphs or wrong fills on any compared page.
- **wasm:** a hayro cdylib that renders a page builds for `wasm32-unknown-unknown` with no changes; 4.3 MB at `opt-level = "s"` with LTO (6.1 MB native). Dropping the `embed-cmaps` feature (about 250 KB, CJK) or loading fonts on demand is possible later.

## Page matching for "replace with an updated version"

Experiment: per page, (a) hash of the decoded content stream, (b) whitespace-normalized text (exact and word-bigram Jaccard similarity), (c) 64-bit difference hash (dHash) of a 0.25x render. Every old page was matched to its best new page.

| Old -> new | Pages | Exact content hash | Exact text | Best text match correct | Best dHash correct |
|---|---|---|---|---|---|
| arXiv 1706.03762 v6 -> v7 (text unchanged except the arXiv stamp) | 15 -> 15 | 0 / 15 | 14 / 15 | 15 / 15 | 15 / 15 |
| same, v5 -> v7 (edited text, figures moved) | 15 -> 15 | 0 / 15 | 3 / 15 | 15 / 15 | 11 / 15 |
| arXiv 2005.14165 v1 -> v4 (3 pages inserted, text reflowed) | 72 -> 75 | 12 / 72 | 12 / 72 | in order, shifted by the inserted pages (similarity 0.3 to 1.0) | wrong on most text-heavy pages |

Findings:

- **Content-stream hashes break on every recompile**, even when the visible text is identical (0 of 15 for v6 -> v7): LaTeX renames font and resource references. Use them only as an exact-match shortcut (an untouched page of a reused PDF), never as the primary key.
- **Text similarity is the robust signal.** The best text match was right on every page of the two attention versions and followed the inserted pages in the GPT-3 versions. Reflowed pages drop to 0.3 to 0.5 similarity, so a global threshold alone is not enough.
- **Rendered-thumbnail hashes** separate pages well only when the layout is distinctive (figures, slides); dense text pages all look alike at 9x8. Use them for pages with little or no text (scanned slides, image-only pages, where text is empty).

Proposed algorithm for M5:

1. On import and on replace, store a per-page signature next to the `PdfDocument` (or in the local cache, it can be recomputed from the asset): page size, text shingle set (or a MinHash of it), dHash of a 0.25x render, content-stream hash.
2. Align old logical pages to new source pages with a **monotone sequence alignment** (dynamic programming like `diff`/Needleman-Wunsch): match score = text Jaccard, dHash similarity when both pages have fewer than about 20 words, bonus for an equal content hash or page size; skip and insert costs make unmatched pages "removed" and "new". Lecture updates mostly append, insert or edit pages in place, which this models well; reordered pages fall back to the best global match above a high threshold.
3. Show the result before committing it: matched (annotations move with the page id), changed (matched with low similarity, flag for the user), new (fresh `PdfPageId`), removed (logical page kept as hidden with its annotations, never silently deleted).
4. Matching runs entirely in Rust on hayro, so it is the same on every platform and testable with golden pairs (old/new PDF + expected mapping) in CI.

## Integration notes for M5

- `oxnote-canvas` keeps its texture path for images; a PDF page becomes a texture (or tiles) produced by a `PdfRasterizer` on a worker pool, keyed by `(asset, source_index, scale bucket, tile)`. The web build runs it in a Web Worker.
- hayro's own README lists timeouts and OOM on hostile input as open. PDFs come from users and the web, so render with a time budget and cancellation, and on native catch panics per page (on wasm a panic aborts the module, as with the importer).
- Fonts: hayro embeds the 14 standard fonts by default (`embed-fonts`); missing CJK fonts fall back through `InterpreterSettings::font_resolver`, where the bundled Noto fonts can be plugged in.
- Page deletion and replacement need no PDF writer; export of a trimmed PDF, if ever wanted, would add `lopdf` (MIT) then.
