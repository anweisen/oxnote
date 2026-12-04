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
- **PDF tiles inline with a time budget:** each frame renders requested tiles until about 8 ms are used, the rest wait
  for the next frame (`pdf_tile_unavailable`). A Web Worker pool can replace this later without touching the canvas.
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
}
```

Static files in `web/` (`index.html`, `main.js`); `sh scripts/build-web.sh` builds the crate in release, runs
`wasm-bindgen --target web` into `web/pkg/` (gitignored) and leaves a folder any static server can serve.
`wasm-bindgen-cli` must match the `wasm-bindgen` version in `Cargo.lock`.

## Tests

- CI builds `oxnote-web` for wasm32 and runs `wasm-bindgen` on it.
- Rust unit tests for the platform-independent parts (tree JSON, file classification, view math) run natively.
- CI job `web` (Playwright, user-approved test tooling): builds the viewer, makes a notebook folder with the CLI
  (import + `insert-pdf`) and runs `web/test/smoke.js` in headless Chromium (WebGL2 on SwiftShader): both notebook
  kinds open and draw, a pen stroke shows and lands in this browser's log, no page errors. Pixels are measured on
  screenshots (a WebGL canvas cannot be read back after present).
