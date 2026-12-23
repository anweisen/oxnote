# M3: read-only viewer

Status: decided 2026-12-04. Milestone M3 ("Read-only viewer"). Evidence: `docs/research/gpui-wgpu-embedding.md`.

## Goal

Open a notebook folder (`oxnote-store`) or a OneNote file (imported in memory), browse sections and pages in a GPUI
desktop window, and see every page rendered by oxnote's own wgpu canvas: ink, text, images, files, PDF page previews,
with pan and zoom. Nothing is edited yet (M4).

## Decisions

- **Canvas host on Windows: a child HWND with its own wgpu surface** (DX12, `PresentMode::Mailbox`), placed at the
  canvas element's bounds during GPUI's paint. Measured 20 ms p50 input to present, the same as a window without GPUI.
  GPUI overlays over the canvas are cut out with `SetWindowRgn` (rectangles only); menus and pickers near the canvas
  are GPUI popup windows. Teardown: wgpu surface and device, then the child, then GPUI.
- **Elsewhere (Linux, macOS) and as fallback: offscreen render + readback into a GPUI image** (34 ms p50 on Windows,
  composes with all GPUI UI). Fine for a viewer; M4 revisits macOS (GPUI's `NativeView` exists there) and Linux.
- Vulkan is not used for the canvas on Windows (UI thread blocks, no Mailbox on the tested iGPU).
- Later: a Zed PR porting `NativeView` to Windows on DirectComposition removes the cutout workaround; the host is
  behind a small trait so this does not touch rendering.
- **Dependencies** (approved by the user 2026-12-04; check licenses with `cargo deny`): `wgpu`
  (30), `bytemuck`, `pollster` (tests and hosts), a text stack for the canvas (`glyphon` if it supports wgpu 30, else
  `cosmic-text` with an own glyph atlas), `image` (decode PNG, JPEG, GIF, BMP, TIFF, WebP; no default features),
  GPUI + `gpui_platform` by git (Zed `2b74b9c`, bump on purpose), `windows` (Win32 child window, `WM_POINTER`),
  `raw-window-handle`.

## Crates

### `oxnote-canvas`

Renders one page of the core model with wgpu. No windowing, no GPUI; builds for wasm32 (WebGPU/WebGL2 later, M8).

```rust
pub struct Canvas { .. }

impl Canvas {
  pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self;
  /// Upload a page: geometry and textures stay on the GPU until the next `set_page`.
  pub fn set_page(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, page: &Page, notebook: &Notebook,
    assets: &dyn AssetSource);
  /// Content bounds of the current page in points.
  pub fn page_bounds(&self) -> Option<Rect>;
  pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::TextureView, view: &View);
}

pub struct View {
  pub size_px: (u32, u32),
  /// Physical pixels per point at zoom 1 (display scale * 96/72).
  pub scale: f32,
  pub zoom: f32,
  /// Page point shown at the top-left corner.
  pub origin: Point,
  pub background: Color,
}

/// Offscreen helper for tests and the readback host: RGBA8 rows.
pub fn render_to_rgba(device, queue, canvas: &mut Canvas, view: &View) -> Vec<u8>;
```

Additions in the implementation (2026-12-04, nothing above changed): `Canvas::with_options(.., CanvasOptions {
system_fonts })` (off = bundled font only, identical output everywhere; `new` turns system fonts on except on the web),
`Canvas::clear_page`, `Canvas::format`, `View::new(size_px, display_scale)` (zoom 1, origin 0, white), and view helpers
`px_per_pt`, `to_px`, `to_page`, `visible`, `zoom_at(factor, anchor_px)`, `pan_px`, `fit_width(bounds, margin_pt)`.
`render` records and submits its own command buffer. `render_to_rgba` needs an 8-bit RGBA or BGRA canvas format and
blocks on the readback (not on the web). CLI: `oxnote render <input> --page <n or title> --out page.png [--zoom]`.

Loading a page off the UI thread (2026-12-04, additive): `Canvas::preparer() -> PagePreparer` (`Send`, holds a fork
of the canvas's font database so font IDs stay valid), `PagePreparer::prepare(&mut self, page, notebook, assets) ->
PreparedPage` (`Send`: decodes images on up to 8 threads, shapes text, builds geometry), `PreparedPage::bounds()`, and
`Canvas::set_prepared(device, queue, prepared)`, which only creates buffers and textures. `set_page` is prepare plus
`set_prepared` on the calling thread. A host keeps one preparer on a worker thread and sends the `PreparedPage` back.
A page prepared by another canvas's preparer still uploads but logs an error (its text may use the wrong fonts).

- **Ink:** static geometry uploaded once per page (not per frame). One instance per segment, expanded in the vertex
  shader to a quad with round caps (signed distance in the fragment shader), width from pressure, anti-aliased by
  coverage. Highlighter strokes drawn first into a layer of their own, translucent. Anchored blocks resolved to page
  coordinates.
- **Highlighter ink on pictures and PDF pages** (M18-2, M18-4): images and PDF tiles are multiplied by the layer as they
  are drawn (`fs_tinted` in `image.wgsl`), so black stays black and there is no extra pass; what shows through a
  transparent image has the ink already. Ink of blocks below is taken out of the layer first, in page order: under a
  PDF page or a placeholder box all of it, under an image by the image's alpha (`fs_hide`). Under half see-through
  pixels one layer cannot be exact: it is for grey pictures over white. A placeholder box takes the ink like the image
  that replaces it. Dragged highlighter ink goes over the cached page (`lift.wgsl`, M19-7), below its ink and text: the
  cache's alpha says how much those cover; on a see-through picture its alpha decides between blending with the paper
  and tinting (`lift_through.wgsl`). The HTML export multiplies too (`mix-blend-mode`).
- **Images and PDF previews:** decoded when a page is prepared, one texture each (downscaled above 4096 px by area
  averaging, mips by 2x2 box filter), drawn as quads. Missing assets draw a placeholder box. Textures hold
  premultiplied alpha (drawn with premultiplied blending), so transparent edges get no dark fringe; for sRGB canvas
  formats images with alpha are premultiplied, downscaled and mipmapped in linear light.
- **Text:** paragraphs laid out at the block's wrap width with runs (bold, italic, underline, strikethrough, size,
  colour, highlight, sub- and superscript), list markers, tags as a prefix glyph, tables with borders. Fonts: a
  bundled open font as fallback (license compatible) plus system fonts where available. Sub- and superscripts are
  65 % size with the baseline moved 0.15 em down or 0.35 em up (of the run's size): cosmic-text has no baseline
  shift, so they keep their place in the line as transparent glyphs and are drawn again as separate shifted text.
  Equations: OneNote inline math imports as plain text in Cambria Math with math alphanumerics (U+1D400 block) and
  operators that Noto Sans lacks (tofu). Noto Sans Math (OFL, unhinted, 657 KB, unmodified: no font subsetter in the
  approved tooling) is bundled; a math font name that is not installed maps to it, and math runs get no synthetic
  italic (the letters carry their own style). It covered every math codepoint in the fixtures and two real notebooks;
  still uncovered there: emoji, Tamil and Hangul (no fallback font bundled for those).
- **Files:** an icon box with the file name.
- **Page header** (2026-12-05, M9-1; numbers and date format revised 2026-12-08, M9-5; `oxnote-canvas/src/header.rs`):
  every page with a non-empty title gets OneNote's header, drawn by the canvas from `Page::title` and
  `Page::created_ms`, not stored as a block and not editable. Measured at 100 % on a real OneNote page whose title uses
  the PageTitle QuickStyle: title in 20 pt Calibri Light (bundled Noto Sans when not installed), black, left edge at
  36 pt (0.5 in, the default outline margin), baseline 35.6 pt; a 0.75 pt (1 px) rule `#8A8886` with its top at
  43.5 pt from 9 pt left of the title to 43.5 pt past its end, at least 216 pt wide; the created date in 9 pt Segoe UI
  (Noto Sans when not installed) `#767676` at x 36.75 pt, baseline 10.9 pt below the rule, and the time in the same
  style 25 pt after the end of the date. Text is placed by its baseline, so installed and fallback fonts sit on the same
  line. Imported content starts below this area (about 77 pt on real pages), so nothing moves. Date format: the host's
  `CanvasOptions::header_date` (`fn(created_ms) -> HeaderDate { date, time }`): the Windows desktop asks Windows
  (`GetDateFormatEx` long date and `GetTimeFormatEx` without seconds, user locale, local time with the daylight saving
  of the page's date), the web viewer the browser (`toLocaleDateString` with weekday, day, long month and year,
  `toLocaleTimeString` with 2-digit hour and minute). Default and the Linux and macOS desktop and `oxnote render`:
  English in UTC, "Tuesday, 16 September 2025" and "14:05" (no locale or time zone source without a new dependency),
  so golden tests are deterministic. Pages without a title keep an empty
  `Page::title` (the importer stores no placeholder) and draw no header; lists and exports show
  `Page::display_title()`, "Untitled". The header counts in the page bounds (`oxnote render`, fit to page).
- No tile cache in M3: measured 200k segments in 3.8 ms GPU on an iGPU, re-rendered only on view change. Revisit if a
  real page misses 60 Hz.
- Measured (2026-12-04, an Intel iGPU, Mesa Vulkan, 1920x1080, release, `--example bench`): the largest real page
  seen (609k ink segments, 6k blocks) renders in 3.1 ms p50 per frame (render + GPU wait), 3.9 ms zoomed out to the
  whole page; upload 23 ms. Image-heavy pages (`--example bench -- <input> all`): the worst real page (14 camera
  photos of 24 MP) took 20.9 s in `set_page` with filtered resizes; with area averaging, box-filter mips and parallel
  decoding it takes 2.3 s in `prepare` (worker thread) plus 0.65 s in `set_prepared` (texture upload, about 900 MB
  with mips). Two real notebooks (217 pages) went from 57.9 s to 14.1 s in total, the `Large Desktop.one` fixture
  from 116 to 36 ms. `render_to_rgba` at 1920x1080 costs 37 ms, of which 34 ms is the CPU reading the mapped buffer
  (uncached memory on this driver), so the readback host stays near the spike's 34 ms.
- Tests: golden-image tests through `render_to_rgba` with a tolerance, skipped when no adapter is available; CI
  installs Mesa lavapipe on Linux so they run there. Geometry and layout code is unit-tested without a GPU.

### `oxnote-desktop`

The GPUI app (binary `oxnote-desktop`).

- Left: notebook tree (section groups, sections, pages with sub-page indentation). Right: the canvas.
- Opens a `.oxnote` folder or imports a `.one`/`.onetoc2`/directory in memory (`File > Open`, command line argument).
- Pan (drag with middle mouse or space+drag, scroll wheel, touchpad), zoom (ctrl+wheel, pinch where GPUI reports it),
  fit-width on page open.
- Host trait with two implementations: `ChildWindowHost` (Windows, DX12) and `ReadbackHost` (everywhere, and on
  Windows behind `--readback`).
- Pen input is not used in M3 beyond pan; M4 takes `WM_POINTER` pen data from the child window.

## Out of scope

Editing, pen strokes, search, PDF rendering of the asset itself (previews only), printing, settings, sync UI.

## M3 viewer results

Measured 2026-12-04 on a Windows 11 laptop (Intel Core i7-1260P, Iris Xe integrated GPU, display scale 1.25, window
1280x800 logical), release build, `oxnote-desktop --bench`. Largest page of a real 112-page notebook imported in
memory from OneNote: 6093 blocks, 615k ink points. Each frame re-renders the whole page (no tile cache).

| | child window (DX12, Mailbox) | `--readback` |
|---|---|---|
| page switch to the largest page (click to first frame showing it, GPU idle), p50 / p95 | 105 / 158 ms | 107 / 143 ms |
| of which `PagePreparer::prepare` on the worker, p50 | 50 ms | 55 ms |
| frame while panning and zooming (view change + render + GPU idle), p50 / p95 | 12.4 / 17.9 ms | 18.6 / 20.9 ms |
| frame interval while animating, p50 / p95 | 16.8 / 19.9 ms | 21.5 / 23.8 ms |
| from process start: window painted | 79 ms | 416 ms (GPU setup in the first paint) |
| from process start: first page shown (incl. import) | 19.8 s | 19.7 s |

- The largest page holds 60 Hz with the child window host and misses it slightly with readback (copy and BGRA
  swizzle on the CPU); no tile cache needed for M3.
- Loading and page preparation run off the UI thread (2026-12-04): the window paints in under 0.5 s and stays
  responsive during the 18 to 28 s import of that notebook (`.onetoc2`, 1.8 GB folder with media; a notebook folder
  opens faster). The UI thread still runs `set_prepared` (buffer and texture upload) and the first render, about
  half of a page switch on this page. The previous page stays visible until the new one is uploaded; requests the user
  already clicked away from are skipped on the worker or dropped when they arrive.
- Checked by hand: tree with groups, sections and indented sub-pages; ink and text pages from the repo fixtures and the
  real notebook; wheel pan; the zoom badge drawn by GPUI over the child window (cutout); closing the window tears down
  surface, child and GPUI without hanging.
- Input over the child window: `WM_NCHITTEST` returns `HTTRANSPARENT`, so GPUI handles mouse, wheel and pinch for both
  hosts. M4 switches the child to its own input for `WM_POINTER` pen data.
- Building the whole workspace unifies GPUI's `serde_json/preserve_order` into every crate. Only `serde_json::Value`
  map order changes (structs serialize in field order); the probe snapshots now sort maps.
- Not measured: macOS (readback host, CI builds it) and Linux (`linux-gui` feature, built in the `desktop-linux` CI
  job).
