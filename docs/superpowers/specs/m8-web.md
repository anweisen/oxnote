# M8: web viewer

Status: started 2026-12-04. Milestone M8 ("Web viewer"). Dependencies approved by the user 2026-12-04:
`wasm-bindgen`, `web-sys`, `wasm-bindgen-futures`.

## Goal

Open a notebook in a browser and look at it: an oxnote notebook folder or OneNote files (`.one`, `.onetoc2`, a folder
of them) picked with a folder/file dialog or dropped on the page, a tree of sections and pages, every page drawn by
`oxnote-canvas` (WebGPU, WebGL2 fallback) with pan and zoom, PDF pages from `oxnote-pdf`. Light editing (2026-12-04): the `oxnote-editor` session runs in the page over the in-memory store; pen, marker,
eraser, lasso, undo/redo; pointer events give pressure and tilt (`altitudeAngle`, `azimuthAngle`), coalesced samples
included. Saving writes `changed_files()` (this device's log segments and new assets, compared with the sizes at
open) back through the File System Access API; browsers without it keep edits in the page. Each browser has its own
device id (`localStorage`), so its log never collides with another device's. Not in the web app yet: text boxes,
inserting files, PDF replace.

## Decisions

- **Hand-written HTML/JS shell + a Rust wasm crate, not `gpui_web`.** `gpui_web` needs nightly and a cross-origin
  isolated page for threads, pins all of Zed, and the desktop's GUI code would not carry over anyway (no child window,
  no WM_POINTER). The canvas, store, importer and PDF crates already build for wasm32, so the wasm side is a thin
  `Viewer` object; the page layout and input handling are a few hundred lines of plain JS. Revisit if the web app
  grows its own toolbar and panels.
- **wgpu backends:** WebGPU where the browser has it (Chrome, Edge, Safari 26), else WebGL2 (`webgl` feature, on
  wasm only). Device limits come from the adapter (WebGL2 has a smaller texture size, which the canvas already
  respects).
- **Files in memory:** the browser hands over every file of the picked folder; an `oxnote.json` among them makes it a
  notebook folder (a `Store` over `MemoryStorage`, read-only), otherwise the OneNote importer's `import_files`. Nothing
  is uploaded anywhere.
- **PDF tiles in a worker, inline as fallback:** `web/pdf-worker.js` (a module worker with its own copy of the wasm
  module, `PdfRenderer`) renders tiles off the page's thread. After each frame the page takes the missing tiles
  (`take_tile_requests`, JSON with a ticket each), sends every PDF once per notebook (`pdf_bytes`) and the render
  jobs, and hands replies back (`set_tile`, `tile_failed`, `tile_unavailable`). At most 16 tiles are in flight; the
  rest go back to the canvas as unavailable and are asked for again while still visible, so zooming fast does not
  queue tiles for zoom levels no longer shown. `open()` clears the tickets, so replies for the previous notebook are
  ignored. Without a worker (it fails to load, or `?pdf=inline`) each frame renders tiles inline until about 8 ms are
  used, the rest wait for the next frame (`pdf_tile_unavailable`). Both paths render through `tiles::TileRenderer`.
- **No clock from std:** `std::time::Instant` panics on wasm32-unknown-unknown; time comes from
  `performance.now()`.

## Crate `oxnote-web` (cdylib, wasm32 only)

```rust
#[wasm_bindgen]
impl Viewer {
  pub async fn create(canvas: HtmlCanvasElement) -> Result<Viewer, JsValue>; // adapter + device + surface
  pub fn add_file(&mut self, path: String, bytes: Vec<u8>);                  // one per picked file
  pub fn open(&mut self) -> Result<String, JsValue>;                         // tree as JSON, first page shown
  pub fn show_page(&mut self, index: usize);
  pub fn resize(&mut self, width_px: u32, height_px: u32, device_pixel_ratio: f32);
  pub fn pan(&mut self, dx_px: f32, dy_px: f32);
  pub fn zoom_at(&mut self, factor: f32, x_px: f32, y_px: f32);
  pub fn fit_width(&mut self);
  pub fn frame(&mut self) -> bool; // draws; true while it wants another frame (PDF tiles, image uploads)
  // PDF tiles in the worker
  pub fn set_pdf_worker(&mut self, on: bool);
  pub fn take_tile_requests(&mut self) -> String; // [{ticket, asset, index, scale, x, y, w, h}]
  pub fn pdf_bytes(&self, asset: &str) -> Option<Vec<u8>>;
  pub fn set_tile(&mut self, ticket: u32, width: u32, height: u32, rgba: Vec<u8>);
  pub fn tile_failed(&mut self, ticket: u32);
  pub fn tile_unavailable(&mut self, ticket: u32);
}
```

Static files in `web/` (`index.html`, `main.js`); `sh scripts/build-web.sh` builds the crate with the `web` profile,
runs `wasm-bindgen --target web` into `web/pkg/` (gitignored) and leaves a folder any static server can serve.
`wasm-bindgen-cli` must match the `wasm-bindgen` version in `Cargo.lock`.

## Download size (2026-12-05)

The `web` profile (`opt-level = "z"`, fat LTO, one codegen unit, stripped) is what `build-web.sh` builds by default
and what ships; `panic = "abort"` is already the wasm32 default. Measured on a 16-core dev machine (Rust 1.98.1,
fresh target dir, `gzip -9` of `oxnote_web_bg.wasm` after `wasm-bindgen`; about 4.5 MB of it is data, mostly embedded
fonts):

| Build | raw | gzipped | vs `web` "s" | cargo build |
|---|---|---|---|---|
| `release` (CI) | 19.5 MB | 6.55 MB | +22.2 % | 51 s |
| `web`, `opt-level = "s"` | 14.6 MB | 5.36 MB | | 41 s |
| `web`, `opt-level = "z"` (kept) | 14.0 MB | 5.09 MB | -5.0 % | 37 s |
| `web` "s" + `wasm-opt -Oz` | 13.3 MB | 5.46 MB | +1.9 % | +14 s |
| `web` "s" + `wasm-opt -O1` | 14.0 MB | 5.32 MB | -0.6 % | +1 s |
| `web` "z" + `wasm-opt -Oz` | 12.7 MB | 5.22 MB | -2.5 % | +19 s |
| `web` "z" + `wasm-opt -O1` (best of -O1/-O2/-O3/-Os/-Oz) | 13.5 MB | 5.05 MB | -5.7 % (-0.7 % vs "z") | +1 s |

`wasm-opt` (binaryen version_133, user-approved 2026-12-05) shrinks the raw code section but the gzipped file barely
moves or grows, so it is not in the build (rule: keep a step only for at least 5 % gzipped). It needs
`--enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals
--enable-multivalue --enable-reference-types` to validate rustc's output. The browser test passes with the `web`
profile.

CI's `web` job stays on `PROFILE=release`: there the `web` profile's build step took 2 min 15 s (212 crates compiled,
run 47485778005) against 22 s for `release` (17 crates, run 47484453465), over the 1.5x limit. `rust-cache` restores
the release dependencies under a key that does not change with the profile and saves nothing on an exact hit, so the
`web` profile would compile cold on every run.

## Tests

- CI builds `oxnote-web` for wasm32 and runs `wasm-bindgen` on it.
- Rust unit tests for the platform-independent parts (tree JSON, file classification, view math, PDF tiles and
  tickets in `tiles.rs`) run natively.
- CI job `web` (Playwright, user-approved test tooling): builds the viewer, makes a notebook folder with the CLI
  (import + `insert-pdf`) and runs `web/test/smoke.js` in headless Chromium (WebGL2 on SwiftShader): both notebook
  kinds open and draw, PDF tiles come from the worker and look as with `?pdf=inline`, tiles in flight stay capped
  under a zoom flood, replies for a notebook opened before are ignored, a pen stroke shows and lands in this
  browser's log, no page errors. Pixels are measured on screenshots (a WebGL canvas cannot be read back after present).
