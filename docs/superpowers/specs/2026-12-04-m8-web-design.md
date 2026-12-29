# M8: web viewer

Status: done 2026-12-05 (started 2026-12-04; last plan `plans/2026-12-05-m8-web.md`). Milestone M8 ("Web viewer").
Dependencies approved by the user 2026-12-04: `wasm-bindgen`, `web-sys`, `wasm-bindgen-futures`.

## Goal

Open a notebook in a browser and look at it: an oxnote notebook folder or OneNote files (`.one`, `.onetoc2`, a folder
of them) picked with a folder/file dialog or dropped on the page, a tree of sections and pages, every page drawn by
`oxnote-canvas` (WebGPU, WebGL2 fallback) with pan and zoom, PDF pages from `oxnote-pdf`. Light editing (2026-12-04):
the `oxnote-editor` session runs in the page over the in-memory store; pen, marker, eraser, lasso, text boxes,
undo/redo; pointer events give pressure and tilt (`altitudeAngle`, `azimuthAngle`), coalesced samples included. Images
and PDFs can be inserted (the Insert button or a drop on the page). Saving writes `changed_files()` (this device's log
segments and new assets, compared with the sizes last saved) back through the File System Access API into the
folder the open notebook was picked from; a notebook opened any other way (dropped, file inputs) and browsers without
the API keep edits in the page. Each browser has its own device id (`localStorage`), so its log never collides with
another device's; it also remembers how far its logs go, and a copied profile takes a new id (M12). One tab writes a
notebook, others open it read-only, and a save looks whether the log changed before it replaces it (M12-4,
`2026-12-22-m12-sync-follow-ups-design.md`). Not in the web app yet: PDF replace.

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
  notebook folder (a `Store` over `MemoryStorage`, editable), otherwise the OneNote importer's `import_files`
  (read-only). Nothing is uploaded anywhere.
- **PDF tiles in a worker, inline as fallback:** `web/pdf-worker.js` (a module worker with its own copy of the wasm
  module, `PdfRenderer`) renders 512 x 512 px tiles (~1 MB each; whole pages up to 1024 px) off the page's thread.
  After each frame the page takes the missing tiles (`take_tile_requests`, JSON with a ticket each), sends every PDF
  once per notebook (`pdf_bytes`) and the render jobs, and hands replies back (`set_tile` with a JS `Uint8Array`,
  `tile_failed`, `tile_unavailable`). On WebGL2, `set_tile` uploads strips directly from the transferred `ArrayBuffer`
  via `ImageData` (`copy_external_image_to_texture`) without copying through wasm memory (1 MiB strips while moving or
  editing). The worker gets up to 2 tiles or 16 ms of estimated work (`WITH_WORKER_MS`) so small thumbnails batch in
  one round trip and it never waits for a frame, while total bytes on their way (rendering + waiting + GPU-bound) stay
  under 13 MiB (`may_start`, `ON_THEIR_WAY_BYTES`) so wasm memory stays bounded. The rest waits in the viewer, where
  each frame's list replaces it, so neither zooming nor scrolling fast queues tiles that are no longer shown. `open()`
  clears the tickets, so replies for the previous notebook are ignored. Without a worker (it fails to load, or
  `?pdf=inline`) each frame renders the most urgent tiles inline until about 8 ms are used, each in strips of 256 rows
  (`Strips`). 5 s after the last frame the page calls `rest()`, which frees tiles loaded for scrolling. Both paths
  render through `tiles::TileRenderer`. The worker also reads the text lines the highlighter snaps to (message `lines`,
  `take_line_requests`, M18-2). That is one call per page of up to 17 ms, so there is no inline fallback.
- **A trap in the worker restarts it (2026-12-05):** a panic in the PDF renderer traps the worker's wasm instance,
  which is unusable afterwards (wasm-bindgen's borrow flags stay set). The worker catches any exception of a message
  handler, answers `{fatal: true, asset}` and ignores everything after; the page then terminates it, starts a new one,
  marks that PDF failed (its outstanding and future tiles get `tile_failed`, it is never sent again and never rendered
  inline, where the same panic would abort the page) and returns the other outstanding tiles as unavailable. Opening a
  notebook forgets the failed PDFs.
- **Save target (2026-12-05):** the save folder is set together with a successful open: the folder picked with
  `showDirectoryPicker` when its files open, none for any other open. A picked folder that does not open leaves the
  open notebook and its save folder as they were. Save marks exactly the bytes it wrote (`mark_saved(path, len)`, read
  with `file_bytes` before the write), so edits made while it writes stay listed by `changed_files` for the next Save.
  The folder is taken when Save starts, and a file whose bytes are gone is skipped, never written empty. Another
  notebook opens once what is not saved of the open one is in its folder (M12-18): it waits for a save that runs and
  starts one if needed, also for typed text and a stroke in progress (`Viewer::unsaved`); the status says so. If that
  fails, or the notebook has no save folder, the user decides (`confirm`); `beforeunload` makes the browser ask before
  the tab is closed.
- **Text input through an off-screen textarea:** while a text box is open (`editing_text`), the page focuses a hidden
  `<textarea id="text-input">`. Its keydown goes to `text_key` (Enter, Backspace, Delete, arrows, Home/End, Escape,
  Ctrl+B/I; the mapping is `keys.rs`, as on desktop), its `input` event (and `compositionend` for IME) to `text_input`,
  then it is cleared; copy, cut and paste go through its clipboard events (`text_copy`, `text_cut`, `text_paste`). The
  window's key handler leaves keys in the textarea alone, so Backspace and Ctrl+Z edit the text instead of deleting
  the selection or undoing a stroke (Ctrl+Z with the box open closes it first). Text is written to the log after a
  pause in typing, so the page calls `tick` every 100 ms while `needs_tick`; Save calls `text_blur` first, so text typed
  right before Save is saved.
- **Insert rules (as desktop):** `insert_file` treats bytes starting with `%PDF` as a PDF (stacked pages), anything
  else must decode as an image (`oxnote_canvas::image_size`), else an error. Images over
  `oxnote_canvas::MAX_IMAGE_PIXELS` (64 Mpx, 8192 x 8192; a 50 MP photo fits) are refused with
  `<name>: image too large (W x H pixels, at most 64 megapixels)`, checked from the header before anything is
  decoded. It goes to the top left of the visible area plus 24 pt, images at most 80 % of the visible width. Insert
  is only enabled on an editable notebook. A drop of images and PDFs only (by extension) on an editable notebook
  inserts them; any other drop, or a drop with no notebook or a read-only OneNote import, opens the files as a
  notebook.
- **Image memory on wasm (2026-12-05):** a failed allocation aborts the module with every unsaved edit, so on wasm32
  `oxnote_canvas` decodes no image over 64 Mpx and lets the decoder allocate at most 256 MiB (`image::Limits`): such
  images, already in a notebook, draw as missing instead. Peak memory of an allowed decode is still a few times the
  RGBA size (about 0.8 GiB for 64 Mpx with alpha), so a phone may still fail on images near the cap. Native targets
  are unchanged.
- **Decoded-image cache (2026-12-05):** `oxnote_canvas` keeps the decoded images of the last prepared page (in the
  `Canvas` for `set_page`, in each `PagePreparer`), keyed by content hash and decode size, so preparing the same page
  again (an edit that one block alone cannot show, M19-9) does not decode its images
  again. Images the next page does not use are dropped. Desktop shares the cache through its `PagePreparer`.
- **Download size:** the `web` profile (`opt-level = "z"`) ships, 5.09 MB gzipped; `wasm-opt` is measured and not used.
  Numbers below.
- **No clock from std:** `std::time::Instant` panics on wasm32-unknown-unknown; time comes from
  `performance.now()`.

## Crate `oxnote-web` (cdylib, wasm32 only)

```rust
#[wasm_bindgen]
impl Viewer {
  pub async fn create(canvas: HtmlCanvasElement, webgl: bool) -> Result<Viewer, JsValue>; // WebGPU, or WebGL2
  pub fn backend(&self) -> String;                                           // for the status line
  pub fn add_file(&mut self, path: String, bytes: Vec<u8>);                  // one per picked file
  pub fn set_installation(&mut self, stored: Option<String>);                // device id and own logs (localStorage)
  pub fn open(&mut self) -> Result<String, JsValue>;                         // tree as JSON, first page shown
  pub fn installation(&self) -> String;                                      // to store after open, before/after a save:
  pub fn installation_before_saving(&self, stored: &str) -> Option<String>;
  pub fn installation_after_saving(&mut self, stored: &str) -> Option<String>;
  // one writer (M12-4)
  pub fn lock_candidates(&self, header: Vec<u8>, stored: &str) -> Option<String>; // {notebook, devices}
  pub fn set_locks(&mut self, json: &str, open_now: bool) -> Result<(), JsValue>; // {notebook, devices, spare}
  pub fn writer(&self) -> Option<String>;                                    // {notebook, device, spare, read_only}
  pub fn own_log(&self) -> Option<String>;
  pub fn id_lost(&self, stored: &str) -> bool;
  pub fn drop_files(&mut self, prefix: &str);                                // added files that are read again
  pub fn news_file(&mut self, path: String, bytes: Vec<u8>);                 // and news_unreadable, _asset, _gone
  pub fn is_saved(&self, path: &str, bytes: &[u8]) -> bool;
  pub fn pause(&mut self, reason: &str);                                     // the folder cannot be read
  pub fn follow(&mut self, stored: Option<String>) -> Result<String, JsValue>; // what changed in the folder
  pub fn warnings(&self) -> usize;
  pub fn show_page(&mut self, index: usize);
  // editing (notebook folders only)
  pub fn editable(&self) -> bool;
  pub fn set_tool(&mut self, name: &str); // hand, pen, marker, eraser, lasso, text
  pub fn inking(&self) -> bool;
  pub fn pointer_down(&mut self, kind: &str, x: f32, y: f32, pressure: f32, tilt: f32, azimuth: f32, t_ms: f64);
  pub fn pointer_move(&mut self, x: f32, y: f32, pressure: f32, tilt: f32, azimuth: f32, t_ms: f64);
  pub fn pointer_up(&mut self);
  pub fn undo(&mut self);
  pub fn redo(&mut self);
  pub fn delete_selection(&mut self);
  pub fn insert_file(&mut self, name: String, bytes: Vec<u8>) -> Result<String, JsValue>; // "pdf" or "image"
  pub fn take_error(&mut self) -> Option<String>;
  // the open text box
  pub fn editing_text(&self) -> bool;
  pub fn text_key(&mut self, key: &str, ctrl: bool, shift: bool) -> bool; // whether the key was used
  pub fn text_input(&mut self, s: &str);
  pub fn text_copy(&self) -> Option<String>;
  pub fn text_cut(&mut self) -> Option<String>;
  pub fn text_paste(&mut self, s: &str);
  pub fn text_blur(&mut self);
  pub fn needs_tick(&self) -> bool;
  pub fn tick(&mut self) -> bool;
  // saving
  pub fn changed_files(&self) -> Vec<String>; // paths as picked: this device's log and new assets
  pub fn mark_saved(&mut self, path: &str, len: usize); // the first len bytes of path were written
  pub fn file_bytes(&self, path: &str) -> Option<Vec<u8>>;
  // view
  pub fn resize(&mut self, width_px: u32, height_px: u32, device_pixel_ratio: f32);
  pub fn pan(&mut self, dx_px: f32, dy_px: f32);
  pub fn zoom_at(&mut self, factor: f32, x_px: f32, y_px: f32);
  pub fn fit_width(&mut self);
  pub fn zoom(&self) -> f32;
  pub fn frame(&mut self) -> bool; // draws; true while it wants another frame (PDF tiles, image uploads)
  // PDF tiles in the worker
  pub fn set_pdf_worker(&mut self, on: bool);
  pub fn take_tile_requests(&mut self) -> String; // [{ticket, asset, index, scale, x, y, w, h}]
  pub fn pdf_bytes(&self, asset: &str) -> Option<Vec<u8>>;
  pub fn set_tile(&mut self, ticket: u32, width: u32, height: u32, rgba: &Uint8Array);
  pub fn tile_failed(&mut self, ticket: u32);
  pub fn tile_unavailable(&mut self, ticket: u32);
  pub fn tiles_rendered_inline(&self) -> u32; // tests
  pub fn rest(&mut self); // no frame for some seconds: frees PDF tiles away from the view
}

// in web/pdf-worker.js
#[wasm_bindgen]
impl PdfRenderer {
  pub fn new() -> PdfRenderer; // constructor
  pub fn open(&mut self, asset: &str, bytes: Vec<u8>) -> bool;
  pub fn has(&self, asset: &str) -> bool;
  pub fn render(&self, asset: &str, index: u32, scale: f32, x: f32, y: f32, w: f32, h: f32)
    -> Result<RenderedTile, JsValue>; // width(), height(), rgba()
}
```

Platform-independent parts are plain Rust modules with native tests: `notebook.rs` (opening files, tree JSON,
changed files, inserting), `tiles.rs` (PDF tile rendering, tickets), `keys.rs` (text box keys). `viewer.rs` is
wasm-only and forwards.

Static files in `web/` (`index.html`, `main.js`, `pdf-worker.js`); `sh scripts/build-web.sh` builds the crate with the
`web` profile, runs `wasm-bindgen --target web` into `web/pkg/` (gitignored) and leaves a folder any static server can
serve. `wasm-bindgen-cli` must match the `wasm-bindgen` version in `Cargo.lock`.

## Download size (2026-12-05)

The `web` profile (`opt-level = "z"`, `oxnote-ink` at 3 since M19-10, fat LTO, one codegen unit, stripped) is what
`build-web.sh` builds by default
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
- Rust unit tests for the platform-independent parts run natively: tree JSON, file classification, view math,
  changed files and saving, also edits during a save (`notebook.rs`), inserting images and PDFs and rejecting other
  files and images over the pixel cap (`notebook.rs`), decode limits and the decoded-image cache (`oxnote-canvas`), PDF
  tiles and tickets (`tiles.rs`), text box keys (`keys.rs`).
- CI job `web` (Playwright, user-approved test tooling): builds the viewer, makes a notebook folder with the CLI
  (import + `insert-pdf`) and runs `web/test/smoke.js` in headless Chromium (WebGL2 on SwiftShader). The folder is
  opened through a stubbed directory picker (`web/test/fs-stub.js`), so Save writes into memory and the folder on disk
  is never written. The checks with several tabs (`web/test/tabs.js`) use a real folder in the browser's private file
  system instead; `ONLY=tabs` runs just them. Checks:
  - open: a OneNote fixture folder and the notebook folder both open and draw; Insert is off with no notebook and
    with a OneNote import;
  - worker tiles: PDF tiles come from the worker, none on the main thread, and look as with `?pdf=inline`; tiles in
    flight stay at most 8 under a zoom flood (small tiles batched up to 16 ms) and the page keeps answering; replies
    for a notebook opened before are ignored;
  - stroke and save: a pen stroke shows and lands in this browser's log; Save writes exactly that log, Save is then
    off, and reopening the saved folder brings the stroke back;
  - save target: a copy of the notebook opened after a pick (as dropped) has Save off and Ctrl+S writes nothing; a
    picked folder without a notebook does not open and gets nothing written, the open notebook saves into its own
    folder; a stroke drawn while Save writes (slowed down in the stub) stays to save and the next Save writes it;
    another folder picked while Save writes stops it, that folder stays untouched and nothing is written empty;
  - worker trap: with the worker served so that rendering traps, it restarts once, the PDF is never sent again or
    rendered inline, and the page shows no errors;
  - text: a click with the text tool opens a focused box, typed text is drawn, Backspace edits the text and deletes no
    selected stroke, Save right after typing keeps the text, Escape closes the box, Ctrl+Z undoes the text, and Ctrl+Z
    with the box open closes it and undoes the text, not the stroke before it;
  - insert: a PDF and an image through the Insert button are drawn and saved as two assets plus the log; an image
    dropped on the open notebook is inserted (one more asset) instead of opening as a notebook;
  - no page errors.
  Pixels are measured on screenshots (a WebGL canvas cannot be read back after present).
- Known gap: the `web` job builds with `PROFILE=release`, not the `web` profile that ships (`opt-level = "z"`),
  because the `web` profile would compile cold on every run (see Download size). The shipped profile is checked by
  running the browser test on it by hand.

## Tree, scrolling and menu calls (M20-7, 2026-12-28)

Rows carry `id`, `kind` and `color`. `tree_edit` and `tree_facts` take and return JSON; creating a page does not open
it, the page calls `show_page` for the new row. `view_extent` and `scroll_to` drive the scroll bars, `scroll_to` refuses
during a stroke or while a page opens and keeps nothing for later. `has_selection`, `can_undo`, `can_redo` and
`text_select_all` serve the menus.

`tree_edit` and `tree_facts` finish a page that is being opened only if edits wait for it, `text_target` and `text_cut`
if any input does. If that input cannot be stored, the command is not done: the first two throw the reason, the others
return `undefined` and `take_error` has it. While edits pause, tree commands are refused and the input keeps waiting.
`show_page` stores waiting edits first.

`tree_facts` returns `{pages, strokes, sections, revision}`; a delete with `expect: revision` throws an `Error` with
`code: "changed"` and deletes nothing if that differs. `tree_writable()` is false for OneNote files, while another tab
writes and while edits pause. `text_target()` names the open text box, its text and selection; `text_cut(token)` and
`text_paste(text, token)` return false if that changed. `view_version()` changes when `view_state` or `view_extent`
would.

`follow` and `tree_edit` return `page_away`: the open page is not in the tree now but stays open. The news includes
`oxnote.json`, including its disappearance. While a page is away, keep its input and leave the tree selection empty.
With no page open, `page` is null and the canvas is empty. `entry_deleted(id)` tells a deleted page, section or group
from one whose log is not there now.

The page reads the bytes of `oxnote.json` on every refresh and once more before it commits a file to the folder. Files
count as seen only when `follow` accepted them, and are handed in again otherwise, the header included.
`take_dropped()` is asked after each `follow`, also one that throws. A refresh waits for the end of a stroke; a stroke
whose lift never arrives ends as a lift once another event speaks for the pointer being up. That is a guess: if the
pointer goes on with contact, so does the stroke, as a new one (`route_on`, `pointer_on`) with the tool, colour and
width it began with (`pointer_how`). `web/contacts.js` keeps one state per pointer, and its table says what each event
does to it. It is in JavaScript because every guess comes from what only a browser loses or reports (captures, hidden
pages, buttons in moves). Which pointer has the canvas stays with the shared router.

`unsaved()` is true for everything not in the folder: changed files, operations not written, and waiting or queued
input, unless the tab never had the lock. Input for a page that is still opening is held in order through a pause, also
when the page is opened again, and
`show_page` returns false rather than leave it: the shell then keeps the open page marked and shows `take_error()`.

`text_edits()` counts the user's changes to text and only grows. The page takes it, with its own count of inserted files
and page list commands, before it asks whether edits may be lost, and asks again if either is another one by the answer:
a paste that waited for the clipboard or a file can come while the question is there.

## Battery saver: frames from a worker (2026-12-29)

In battery saver iOS gives a page only every second animation frame (30 a second), but a worker still gets all of them.
While that is so, the page draws into an `OffscreenCanvas` and a worker shows the pictures and gives the beat.

- **Who gets it:** only pages whose frames are halved to 30 a second. 120 to 60 is not worth another canvas. All others
  draw into the canvas on the page as before: no worker, no `OffscreenCanvas`, only `web/beat.js` runs, which
  looks at the time between frames that are drawn anyway, and at eight empty ones at the start and when the page comes
  back to the front. Frames that took long, a page being opened and a hidden tab say nothing. If it looks like a
  halving, `web/beat-worker.js` is loaded and a worker's frames are compared (below 22 ms and the page's at least 1.6
  times as long: else it is a slow display).
- **Drawing:** always WebGL2: with WebGPU taking the picture took 44 ms on an iPhone 12 mini (19 frames a second), with
  WebGL2 2 ms (60). A picture goes to `web/beat-worker.js`, which shows it in a `bitmaprenderer` canvas; at most one is
  on its way. The page asks for each beat. After the last frame it asks for four more, because input comes in step with
  the frames and would miss every second one otherwise; then the worker rests. A beat is left out while the GPU is not
  done with the frame before the last one. Time comes from `performance.now()`: the document's timeline is halved too.
- **Switching**, there and back, never replaces a canvas that is in use: the new one is made beside it by
  `Viewer::step_switch` in steps of about 8 ms, between frames and never while a pointer is down (`contacts.js`; one
  that is only taken for lifted does not count, and its stroke goes on in the new canvas). It has its own queues for
  tiles and images, which are filled as in ordinary frames. If something changed while the worker took the picture, it
  is drawn again. Before each step the page waits for a fence without blocking: the first use of a shader and taking a
  picture block until the GPU has done all it was given, which was most of the longest block before (213 ms at a fourth
  of the CPU speed, now below 50).
- **Nothing goes missing in a switch:** `Viewer::switch_ready` lets the new canvas take over only if it has the size of
  the stage and the view of the last frame, and draws every picture and every place of a PDF page at least as sharp as
  the old one (`Canvas::shows_all_of`, place by place). If that takes longer than 20 s, the old canvas stays.
- **One way back:** whatever goes wrong while a canvas is on the page (its context is lost, the worker fails or does not
  answer for 1.4 s while the page is visible, no picture can be taken, a frame is not done after 4 s), `rescue` in
  `web/beat-switch.js` makes a new canvas on the page's frames, also under a pen that is down, and tries again until
  there is one: after 0.25 to 8 s, at once if the user does something, every other time with WebGL2. This one takes over
  with the page laid out, at the latest after 1 s: what is missing comes with its frames. After that the page stays
  with its own frames, except after the first lost context.
- **A lost canvas (2026-12-29)** is replaced on every side and in every browser, also where nothing was switched before:
  what that takes (`web/beat-switch.js`) is loaded with the page, so it needs no network. The viewer knows whether the device it draws
  with is lost (`Viewer::lost`): told by the browser, after 60 frames in a row without a texture, or after 4 s of frames
  in which a WebGPU gave no answer. It draws nothing until another canvas is there; input, edits and saving go on.
  A new canvas goes over only after it was drawn to and, with WebGPU, the GPU was done with it. One that does not get
  there (5 s for the first, twice as long with each, without a limit) gives way to the other kind; after the first try
  there is a pause, longer each time. Time in which the page is laid out does not count, so a slow device gets there,
  too. A WebGPU that refuses an answer is lost at once (wgpu calls back for that as if it were done, so the viewer asks
  the browser itself).
- **At the start** a WebGPU that fails or does not answer for 10 s gives way to WebGL2. A WebGL2 context lost at any time
  until the viewer is there is replaced by one in a new canvas, after 0.25 to 8 s, as many as it takes. That the browser
  cannot draw is only said if it gives no context three times and never gave one, or if one that is not lost fails.
- **No call may panic** on a lost device: a panic ends the viewer for good. wgpu and glyphon unwrap what mapped buffers
  throw, so `web/gpu.js` gives them memory of the page in that case, and an object made before where a lost WebGL2 context
  makes none; errors of a WebGL2 device are logged. One place
  keeps calls away from a lost device: `Viewer::lose` destroys it, and wgpu refuses them before they reach the browser.
  What lays a page out must not map a buffer at creation, which panics on a destroyed device; text does, but only while
  drawing. If the viewer ends nevertheless, a notice says so and offers to load the page again, after a save that runs, however long that takes.
- **One flag asks for frames:** `pending` in `web/main.js`. After any switch or loss, input leads to a frame.
- **For tests:** `?beat=worker` and `?beat=direct` force a side, `?beattimes` shows what a switch took. Checks:
  `web/test/beat.js`, `web/test/faults.js`, `web/test/losses.js` (also with WebGPU, in software) and
  `web/test/table.js`, which has every fault happen at every step of a switch (`ONLY=beat`, `ONLY=faults`,
  `ONLY=losses`, `ONLY=table`, the last one 5 to 8 minutes); `BEAT=worker` runs all other browser checks on the
  worker's side.
- **Cost without battery saver:** ink on WebGL2 now has the coverage shader of the other platforms, which takes about
  2 ms more to compile at the start (5 to 10 at a fourth of the CPU speed). The wasm module is therefore fetched and
  compiled along with the scripts instead of after them, which makes up for it, and saves about 100 ms at 30 ms latency
  (`index.html`; browsers that cannot compile while loading get it as before). The overlay (stroke in progress,
  selection, caret) is sent once per frame, no longer with each pen event.
- **Limits:** timers and scroll bars of the page stay at 30 a second. A large photo is decoded in one go, as in ordinary
  frames. The cost on an iPad Pro (5.7 megapixels a picture) is not measured.
