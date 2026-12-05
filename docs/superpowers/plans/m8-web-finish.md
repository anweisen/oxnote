# M8 Web Finish Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Finish the web app of milestone M8: Save covered by the browser test, PDF tiles rendered in a Web Worker,
Insert image / Insert PDF and the text tool on the web, then close M8.

**Architecture:** The wasm crate `crates/oxnote-web` stays a thin layer over the editor, store, canvas and PDF crates;
everything without browser APIs goes into natively tested modules (`notebook.rs`, new `tiles.rs`, new `keys.rs`), the
wasm-only `viewer.rs` only forwards. The page (`web/main.js`, `web/index.html`, new `web/pdf-worker.js`) stays plain
JS. A second wasm instance in a module worker renders PDF tiles; the main thread keeps the inline time-budget path as
fallback.

**Tech Stack:** Rust (wasm32-unknown-unknown, wasm-bindgen 0.2.130, web-sys, wgpu 30 WebGPU/WebGL2), plain JS
modules, Playwright 1.65.0 in `web/test` (test tooling only).

**Spec:** `docs/superpowers/specs/m8-web.md` (read it first; it is short). Repo rules: `CLAUDE.md`.

## Global Constraints

- No new dependencies (Rust crates, npm packages, web-sys features are fine: web-sys is approved, its features are
  not new crates). Anything that would need one goes to "Needs user approval" below, not into a task.
- MSRV 1.95; `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace` and
  `cargo build -p oxnote-web --target wasm32-unknown-unknown` pass after every task.
- Every task ships its tests; the CI job `web` (`.github/workflows/ci.yml`) stays green. `node web/test/smoke.js <repo>
  <notebook>` exits 0 and prints no `FAIL` line.
- No `std::time::Instant` on wasm (panics): time comes from `performance.now()` (`now_ms()` in `viewer.rs`).
- wasm32 aborts on panic: nothing reachable from JS may `unwrap` on data from files or the page.
- PDF tiles inline keep the 8 ms per frame budget (`PDF_BUDGET_MS`); the worker path renders no tile on the main
  thread.
- Inserted files: PDFs are detected by `bytes.starts_with(b"%PDF")` (as desktop), everything else must decode as an
  image (`oxnote_canvas::image_size`); placed at the top left of the visible area plus 24 pt, images at most 80 % of
  the visible width (as desktop `insert_file`).
- Save writes exactly `Viewer::changed_files()` into the picked folder; the first path component is the picked folder
  itself and is stripped (existing `save()` in `main.js`).
- Style: 2 spaces, 120 columns, no em dashes anywhere (code, comments, docs, UI copy), minimal comments.
- Commits on `main`, pushed right after each commit (`git pull --rebase` first; other sessions push to `main`).
  Conventional Commits subject line, then a blank line and the trailer
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- No private notebook names or machine paths in repo files.

## Review Focus

1. Typing into a text box, then pressing Save right away: the text must be in the saved log (Save blurs the box
   first). Test in Task 4.
2. Zooming fast over a 1000-page PDF floods the worker with tiles for zoom levels no longer shown; the page must stay
   responsive and still end up sharp. Task 2 caps tiles in flight and re-requests dropped ones as `unavailable`.
3. Opening a second notebook while the worker still renders tiles of the first: results for old tickets must be
   ignored, never uploaded to the new page. Test in Task 2.
4. Backspace or Ctrl+Z while a text box is open must edit the text, not delete the selection or undo a stroke (the
   window key handler must leave the text input alone). Test in Task 4.
5. Dropping an image on the page with an editable notebook open inserts it instead of replacing the notebook; with no
   notebook or a read-only OneNote import it opens as before. Test in Task 3.

## Verification on a Linux dev machine

Rust: `export PATH=$HOME/.cargo/bin:$PATH`, then the cargo commands above. Browser test: on a Linux dev machine
without a local browser, build with `PROFILE=release sh scripts/build-web.sh` (`wasm-bindgen-cli` 0.2.130 is
installed), make the CLI notebook exactly as the CI job does (`target/webtest/smoke.oxnote`, see the `web` job),
install the test package with `PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm ci` in `web/test`, then run the test in the
official image matching the package version, from the repo root:

```bash
DOCKER_HOST=tcp://127.0.0.1:2376 docker run --rm --init --ipc=host --net=host --user 1000:1000 -e HOME=/tmp \
  -v "$PWD:$PWD" -w "$PWD/web/test" mcr.microsoft.com/playwright:v1.65.0-noble node smoke.js "$PWD" target/webtest/smoke.oxnote /tmp
```

(If the docker client needs TLS settings, use the ones from the maintainer's docker notes; the image runs with
the repo path mounted at the same path.) Passing means every line starts with `ok`.

---

### Task 1: Save exercised in the browser test

**Files:**
- Create: `web/test/fs-stub.js`
- Modify: `web/test/smoke.js`
- Modify: `web/main.js` (only if the test exposes a bug in `save()`/`fromDirectory()`)

**Interfaces:**
- Produces: `web/test/fs-stub.js`, injected with `page.addInitScript({ path })`. It defines
  `window.__oxnoteFs = { seed(files: {path: string, bytes: Uint8Array}[]): void, written: Record<string, Uint8Array>,
  files(): {path, bytes}[] }` and replaces `window.showDirectoryPicker` with an async function returning an in-memory
  `FileSystemDirectoryHandle` lookalike over the seeded files: `kind`, `name`, `entries()` (async iterator of
  `[name, handle]`), `getDirectoryHandle(name, {create})`, `getFileHandle(name, {create})`, file handles with
  `getFile()` (a `File`) and `createWritable()` returning `{write(data), close()}`. Writes land in the tree (so a
  second pick sees them) and in `written` under the path relative to the picked folder. `window.showSaveFilePicker`
  is stubbed to throw `AbortError` (the app does not use it; the stub keeps an accidental use from opening a native
  dialog). Later tasks use `pickFolder(page, dir)` from `smoke.js`.
- Produces in `smoke.js`: `async function pickFolder(page, dir)` (seeds the stub with every file under `dir`, clicks
  the Open folder label, waits for the status to show `pages`) and `async function saveAndRead(page)` (clicks
  `#save`, waits for status `saved N files`, returns `window.__oxnoteFs.written` as `{path: text}` and clears it).

- [ ] **Step 1: Write the failing test.** In `smoke.js`, replace the notebook-folder open with `pickFolder`, keep the
  existing stroke, then add:

```js
const written = await saveAndRead(page);
const paths = Object.keys(written);
check(paths.length === 1 && /^log\/[0-9a-f-]{36}\/00000000\.jsonl$/.test(paths[0]), `save writes this browser's log: ${paths}`);
const ops = written[paths[0]].trim().split("\n").map((l) => JSON.parse(l).op.type);
check(ops.includes("add_strokes") || ops.includes("create_block"), `the saved log holds the stroke: ${ops}`);
check(await page.isDisabled("#save"), "save is disabled after saving");
check((await page.evaluate(() => window.oxnote.viewer().changed_files())).length === 0, "nothing left to save");
await pickFolder(page, notebook); // the stub folder now holds the saved log
check((await inked(page)) >= after * 0.9, "the saved stroke is there after reopening the folder");
```

- [ ] **Step 2: Run it** (see Verification on a Linux dev machine). Expected: FAIL before `fs-stub.js` exists
  (`pickFolder` cannot pick).
- [ ] **Step 3: Implement `fs-stub.js`** per the Interfaces block. Keep the existing `open(page, dir)` helper for the
  OneNote folder (read-only, no Save).
- [ ] **Step 4: Run the test.** Expected: all lines `ok`, exit 0. Also `cargo test -p oxnote-web` (unchanged, PASS).
- [ ] **Step 5: Commit and push.** `test(web): exercise save through a stubbed directory picker`

### Task 2: PDF tiles in a Web Worker

**Files:**
- Create: `crates/oxnote-web/src/tiles.rs` (native, tested)
- Modify: `crates/oxnote-web/src/lib.rs`, `crates/oxnote-web/src/viewer.rs`
- Create: `web/pdf-worker.js`
- Modify: `web/main.js`, `web/test/smoke.js`, `docs/superpowers/specs/m8-web.md` (decision "PDF tiles inline" becomes
  "PDF tiles in a worker, inline as fallback")

**Interfaces:**
- Produces in `tiles.rs`:
  - `pub struct TileRenderer` (`Default`): open PDFs by asset id (`HashMap<String, Option<Box<dyn PdfFile>>>`,
    `None` = not a PDF the renderer reads).
  - `pub fn open(&mut self, asset: &str, bytes: Vec<u8>) -> bool` (false: not readable; remembered).
  - `pub fn has(&self, asset: &str) -> bool`
  - `pub fn render(&self, asset: &str, index: u32, scale: f32, region: Rect) -> Result<oxnote_pdf::Bitmap, TileError>`
    with `pub enum TileError { NotOpen, Failed }`; background white `[255, 255, 255, 255]` as today.
  - `pub struct TicketBook` (`Default`): `pub fn issue(&mut self, key: PdfTileKey) -> u32`, `pub fn take(&mut self,
    ticket: u32) -> Option<PdfTileKey>`, `pub fn clear(&mut self)`, `pub fn in_flight(&self) -> usize`. Tickets are
    never reused within one book (wrapping `u32` counter).
- Produces in `viewer.rs` (wasm):
  - `#[wasm_bindgen] pub struct PdfRenderer` wrapping `TileRenderer`: `new()`, `open(asset: &str, bytes: Vec<u8>) ->
    bool`, `has(asset: &str) -> bool`, `render(asset: &str, index: u32, scale: f32, x: f32, y: f32, w: f32, h: f32)
    -> Result<RenderedTile, JsValue>` (error string `not open` or `failed`).
  - `#[wasm_bindgen] pub struct RenderedTile` with getters `width() -> u32`, `height() -> u32`, `rgba() -> Vec<u8>`.
  - On `Viewer`: `set_pdf_worker(on: bool)`; `take_tile_requests() -> String` (JSON array of
    `{ticket, asset, index, scale, x, y, w, h}`, asset as the uuid string, at most `16 - in_flight` entries; requests
    beyond that are handed back with `pdf_tile_unavailable` so the canvas asks again later); `pdf_bytes(asset: &str)
    -> Option<Vec<u8>>`; `set_tile(ticket: u32, width: u32, height: u32, rgba: Vec<u8>)`; `tile_failed(ticket: u32)`;
    `tile_unavailable(ticket: u32)`; `tiles_rendered_inline() -> u32` (counter, for the test). Unknown tickets are
    ignored. `open()` clears the ticket book.
  - `frame()` keeps its contract; with the worker on it renders no tile and returns `canvas.is_loading()`.
- Worker protocol (`web/pdf-worker.js`, module worker, imports `./pkg/oxnote_web.js`): in `{type: "open", asset,
  bytes}` and `{type: "render", ticket, asset, index, scale, x, y, w, h}`; out `{ticket, width, height, rgba}`
  (`rgba` buffer transferred) or `{ticket, error: "not open" | "failed"}`.

- [ ] **Step 1: Write failing native tests** in `tiles.rs`:
  `renders_a_tile_of_an_opened_pdf` (open `testdata/pdf/shapes.pdf`, render page 0 region `0,0,100,100` at scale 1
  gives a 100x100 bitmap with `rgba.len() == 100*100*4`), `garbage_is_not_readable_and_stays_so` (`open` returns
  false, `render` gives `Failed`), `render_before_open_is_not_open`, `tickets_are_unique_and_taken_once`
  (`take` twice returns `Some` then `None`; `clear` makes old tickets unknown; `in_flight` counts).
- [ ] **Step 2:** `cargo test -p oxnote-web tiles` fails (module missing).
- [ ] **Step 3: Implement `tiles.rs`**, then the wasm wrappers and `Viewer` methods above. The inline path of
  `render_pdf_tiles` stays for `set_pdf_worker(false)` and uses `TileRenderer` too (one code path for rendering).
- [ ] **Step 4: Wire `web/main.js`:** create `new Worker(new URL("./pdf-worker.js", import.meta.url), {type:
  "module"})` after `init()`; on failure, or with `?pdf=inline` in the URL, stay inline. After each `frame()`, post
  `open` (once per asset, bytes from `pdf_bytes`; `null` bytes: `tile_unavailable(ticket)`) and `render` messages for
  `take_tile_requests()`; on a reply call `set_tile` / `tile_failed`, then `redraw()`. Track which assets the worker
  has per notebook; a new `open()` resets that set. Expose `window.oxnote.pdfMode()` returning `"worker"` or
  `"inline"`.
- [ ] **Step 5: Extend `smoke.js`:** after the notebook folder (it has a PDF inserted at 700,40 by the CI job) is open
  and drawn, `check(await page.evaluate(() => window.oxnote.pdfMode()) === "worker", ...)`,
  `check(tiles_rendered_inline() === 0, ...)`, and the inked share of a screenshot scrolled to the PDF page is above
  the same share with `?pdf=inline` minus 10 % (both draw the page). Add a check that switching notebooks while tiles
  are pending raises no page error.
- [ ] **Step 6: Verify:** `cargo test -p oxnote-web`, wasm build, the browser test in the Playwright image; all `ok`.
- [ ] **Step 7: Commit and push.** `feat(web): render pdf tiles in a web worker`

### Task 3: Insert image and Insert PDF on the web

**Files:**
- Modify: `crates/oxnote-canvas/src/images.rs`, `crates/oxnote-canvas/src/lib.rs` (export)
- Modify: `crates/oxnote-desktop/src/app.rs` (`insert_file` uses `oxnote_canvas::image_size`; drop its own
  `image::ImageReader` call)
- Modify: `crates/oxnote-web/src/notebook.rs`, `crates/oxnote-web/src/viewer.rs`
- Modify: `web/index.html`, `web/main.js`, `web/test/smoke.js`

**Interfaces:**
- Produces: `pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)>` in `oxnote-canvas` (header only, guessed format,
  no full decode; `None` for non-images and for 0 sizes).
- Produces in `notebook.rs`: `pub enum Inserted { Pdf(oxnote_editor::PdfInserted), Image(BlockId) }` and
  `impl Opened { pub fn insert_file(&mut self, name: &str, bytes: &[u8], at: Point, max_width: f32) ->
  Result<Inserted, String> }`. Error copy: `"{name}: not an image or PDF"`; read-only gives the editor's error text.
- Produces on `Viewer`: `insert_file(name: String, bytes: Vec<u8>) -> Result<String, JsValue>` returning `"pdf"` or
  `"image"`; it computes `at` and `max_width` from the view (`view.to_page` of the canvas corners) and prepares the
  page afterwards.
- Page: header button `Insert...` (a label with hidden `<input id="insert-file" type="file" multiple
  accept="image/*,.pdf">`), disabled unless `viewer.editable()`. A drop of files that all end in `.png .jpg .jpeg
  .gif .bmp .tif .tiff .webp .pdf` (case-insensitive) on an editable notebook inserts them; any other drop opens as
  before.

- [ ] **Step 1: Failing tests.** `image_size` in `images.rs`: a PNG encoded in the test with `image` (3x2) gives
  `Some((3, 2))`, `b"%PDF-1.7"` and empty bytes give `None`. In `notebook.rs`:
  `inserting_an_image_writes_an_asset_and_a_block` (open the test notebook folder used by
  `edits_show_up_as_changed_files_to_save`, insert a 200x100 PNG at `(10, 20)` with `max_width` 50: the page has an
  image block at `(10, 20)` sized `50 x 25` pt (200 x 100 px at 96 dpi are 150 x 75 pt, scaled to `max_width`), and
  `changed_files()` holds `assets/<2 hex>/<64 hex>` and the log), `inserting_a_pdf_stacks_its_pages`
  (`testdata/pdf/lecture-v1.pdf`, result is `Inserted::Pdf` with one block per page),
  `inserting_text_is_refused` (`"notes.txt: not an image or PDF"`), `inserting_into_onenote_import_is_read_only`.
- [ ] **Step 2:** `cargo test -p oxnote-canvas image_size` and `cargo test -p oxnote-web insert` fail.
- [ ] **Step 3: Implement** `image_size`, `Opened::insert_file`, `Viewer::insert_file`, switch desktop's
  `insert_file` to `image_size`.
- [ ] **Step 4: Page wiring** per the Interfaces block; status after insert: `inserted <name>`; errors go to the
  status line.
- [ ] **Step 5: Browser test:** after the save check, insert a PNG made in the page (`OffscreenCanvas` 64x64 filled
  black, `convertToBlob`) through `page.setInputFiles("#insert-file", ...)` with a buffer, and
  `testdata/pdf/shapes.pdf`; check `changed_files()` contains two `assets/` paths plus the log, the canvas is more
  inked than before, and `saveAndRead` writes those three files. Drop test: dispatch a `drop` with the PNG as a
  `DataTransfer` file on `#stage`; the tree still shows the same notebook (page count unchanged) and one more asset
  is pending.
- [ ] **Step 6: Verify** cargo tests, clippy, wasm build, browser test in the Playwright image, and the desktop builds
  (`cargo build -p oxnote-desktop`; without a display the GUI build runs in the `oxnote-gui-dev` image with `--features
  linux-gui`; insert itself needs no GUI check, the call is unchanged apart from `image_size`).
- [ ] **Step 7: Commit and push.** `feat(web): insert images and pdfs`

### Task 4: Text tool on the web

**Files:**
- Create: `crates/oxnote-web/src/keys.rs` (native, tested)
- Modify: `crates/oxnote-web/src/lib.rs`, `crates/oxnote-web/src/viewer.rs`
- Modify: `web/index.html`, `web/main.js`, `web/test/smoke.js`

**Interfaces:**
- Produces in `keys.rs`: `pub enum TextKey { Enter, Backspace, Delete, Move(oxnote_editor::Motion, bool),
  Vertical { down: bool, extend: bool }, Blur, Bold, Italic }` and `pub fn text_key(key: &str, ctrl: bool, shift:
  bool) -> Option<TextKey>` for `KeyboardEvent.key` values: `Enter`, `Backspace`, `Delete`, `ArrowLeft`,
  `ArrowRight`, `Home`, `End` (with shift = extend), `ArrowUp`/`ArrowDown` (Vertical), `Escape` (Blur), ctrl+`b`/`B`
  (Bold), ctrl+`i`/`I` (Italic); everything else `None` (typed characters come through `text_input`).
- Produces on `Viewer`: `set_tool("text")` selects `Tool::Text`; `pointer_down` with the text tool does
  `text_click` then places the caret with `canvas.text_hit` (as desktop `pointer_down`); `editing_text() -> bool`;
  `text_key(key: &str, ctrl: bool, shift: bool) -> bool` (handled); `text_input(s: &str)`; `text_copy() ->
  Option<String>`; `text_cut() -> Option<String>`; `text_paste(s: &str)`; `text_blur()`; `tick() -> bool` (advances
  the editor clock, returns `needs_tick()`). Vertical motion uses `canvas.caret_rect` and `canvas.text_hit` one line
  up or down (as desktop `text_vertical`). The caret is drawn in `overlay` as a 1.2 pt dark stroke from
  `caret_rect` (as desktop `caret_stroke`).
- Page: a `Text` tool button; an off-screen `<textarea id="text-input">` (not `display: none`, so it keeps focus and
  IME) focused while `editing_text()`; its `keydown` goes to `text_key` (preventDefault when handled), `input` events
  outside composition and `compositionend` go to `text_input`, then the textarea is cleared; `copy`/`cut`/`paste`
  use `clipboardData` with `text_copy`/`text_cut`/`text_paste`. While `needs tick` a 100 ms timer calls `tick()`. The
  window key handler ignores events whose target is the textarea. `save()` calls `text_blur()` first.

- [ ] **Step 1: Failing tests** in `keys.rs`: `arrows_move_and_shift_extends`
  (`text_key("ArrowLeft", false, true) == Some(TextKey::Move(Motion::Left, true))`), `up_down_are_vertical`,
  `ctrl_b_and_i_toggle_styles`, `plain_letters_are_not_keys` (`text_key("a", false, false) == None`,
  `text_key("b", false, false) == None`), `escape_blurs`.
- [ ] **Step 2:** `cargo test -p oxnote-web keys` fails.
- [ ] **Step 3: Implement** `keys.rs` and the `Viewer` methods.
- [ ] **Step 4: Page wiring** per the Interfaces block.
- [ ] **Step 5: Browser test:** select Text, click an empty spot, `page.keyboard.type("Hello web")`,
  `page.keyboard.press("Backspace")` (must delete the `b`, not a selection), `page.keyboard.insertText("äö")`
  (IME-like path), then immediately `saveAndRead`: the saved log contains `Hello weäö` and a `create_block` or
  `text_update`; the canvas is more inked than before typing; `Escape` closes the box; Ctrl+Z after closing undoes
  the text (the inked share drops back).
- [ ] **Step 6: Verify** cargo tests, clippy, wasm build, browser test in the Playwright image.
- [ ] **Step 7: Commit and push.** `feat(web): text tool`

### Task 5 (optional): smaller wasm without new tools

Only if cheap: no new tool, no new crate. `wasm-opt` (binaryen) is not installed and is listed under "Needs user
approval".

**Files:**
- Modify: `Cargo.toml` (`[profile.web]`), possibly `scripts/build-web.sh`, `.github/workflows/ci.yml` (CI builds
  with `PROFILE=release`; switch the `web` job to the `web` profile only if the test stays green and the build time
  stays under 1.5x)

- [ ] **Step 1: Measure** the gzipped size (`gzip -9 -c web/pkg/oxnote_web_bg.wasm | wc -c`) for the `web` profile as
  it is (`opt-level = "s"`, `lto = true`, `codegen-units = 1`, `strip = true`) and with `opt-level = "z"`, and
  `panic = "abort"` if not already in effect. Record both numbers and the browser test result for each.
- [ ] **Step 2: Keep a change only if** it saves at least 5 % gzipped and the browser test passes; else change
  nothing and only record the numbers in the spec.
- [ ] **Step 3: Commit and push** (if anything changed): `build(web): smaller wasm profile`; otherwise the numbers go
  into Task 6's spec update.

### Task 6: Docs and closing M8

**Files:**
- Modify: `docs/superpowers/specs/m8-web.md` (status: done; the Goal's "Not in the web app yet" list shrinks to PDF
  replace; Decisions: worker tiles, text input via the off-screen textarea, insert rules, wasm size numbers; Tests:
  save, insert, text, worker checks), `README.md` ("Tests and CI": the `web` job row and what the browser test
  covers), `CLAUDE.md` (files table entry for `m8-web.md` if its trigger changed)

- [ ] **Step 1:** Update the docs above; no em dashes, no machine paths.
- [ ] **Step 2:** Check closing criteria, each with evidence in the final report: CI green on the last commit
  (`gh run list --branch main --limit 5`), the browser test covers open (both kinds), stroke, save, insert, text and
  worker tiles; spec matches the code (`Viewer` API block lists the current methods).
- [ ] **Step 3: Commit and push.** `docs(web): close m8`
- [ ] **Step 4:** Close milestone 8 only after CI is green:
  `gh api -X PATCH repos/anweisen/oxnote/milestones/8 -f state=closed`.

## Needs user approval

- `wasm-opt` (binaryen) in `scripts/build-web.sh` and CI for a further size cut (typically 10 to 20 % on top of LTO).
  It is a new build tool, so it is not part of any task.
