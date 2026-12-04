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

- **Ink:** static geometry uploaded once per page (not per frame). One instance per segment, expanded in the vertex
  shader to a quad with round caps (signed distance in the fragment shader), width from pressure, anti-aliased by
  coverage. Highlighter strokes drawn first, translucent. Anchored blocks resolved to page coordinates.
- **Images and PDF previews:** decoded on `set_page`, one texture each (downscaled above 4096 px), drawn as quads.
  Missing assets draw a placeholder box.
- **Text:** paragraphs laid out at the block's wrap width with runs (bold, italic, underline, strikethrough, size,
  colour, highlight), list markers, tags as a prefix glyph, tables with borders. Fonts: a bundled open font as
  fallback (license compatible) plus system fonts where available.
- **Files:** an icon box with the file name.
- No tile cache in M3: measured 200k segments in 3.8 ms GPU on an iGPU, re-rendered only on view change. Revisit if a
  real page misses 60 Hz.
- Measured (2026-12-04, an Intel iGPU, Mesa Vulkan, 1920x1080, release, `--example bench`): the largest real page
  seen (609k ink segments, 6k blocks) renders in 3.1 ms p50 per frame (render + GPU wait), 3.9 ms zoomed out to the
  whole page; upload 23 ms (decoding large images can add 0.5 s). `render_to_rgba` at 1920x1080 costs 37 ms, of which
  34 ms is the CPU reading the mapped buffer (uncached memory on this driver), so the readback host stays near the
  spike's 34 ms.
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
