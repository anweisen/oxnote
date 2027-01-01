# oxnote

A handwriting-first note app in Rust, meant to replace OneNote: notebooks with sections and pages, where every page
is an unbounded canvas of positioned text, images, ink, attachments and PDF pages. It reads existing OneNote
notebooks. This repository holds the data model, the OneNote importer, the notebook folder store, exporters, the
wgpu page renderer and a command-line tool; the app shells come next.

## Crates

| Crate | What it does |
|---|---|
| `crates/oxnote-core` | The data model, independent of OneNote. Notebook, section groups, sections, pages, positioned blocks (rich text with lists and tables, images, ink, attachments, PDF pages), content-addressed assets, PDF documents. Every notebook, section, page, block, text node and stroke has a uuid for a later operation-based sync. Everything is serde-serializable. |
| `crates/oxnote-import-one` | Converts [`onenote_parser`](https://crates.io/crates/onenote_parser) output into the core model. All OneNote-specific code lives here. |
| `crates/oxnote-export` | Writes a notebook, section or page as JSON (the core model), Markdown, or HTML. |
| `crates/oxnote-store` | The notebook folder: per-device append-only operation logs, content-addressed assets, a deterministic merge of all devices' logs, compact ink encoding, snapshots in a local cache. Works on any synced folder; builds for the web (in-memory storage). |
| `crates/oxnote-ink` | Ink input without a GPU: builds strokes from pen, mouse or touch samples (coalesced and predicted samples, smoothing for mouse and touch, few points chosen for a smooth curve through them, canonical grid), tool presets, hit testing with pressure width, lasso selection, and a grid index that keeps erasing on a 600k-segment page in microseconds. Builds for the web. |
| `crates/oxnote-i18n` | English and German Fluent catalogs compiled into typed messages, language selection and shared sync, error and pen labels. `cargo xtask i18n` checks the shells and unused keys. |
| `crates/oxnote-editor` | The editing session over a notebook store, without a GPU or windowing: tools (pen, pencil, highlighter, eraser, lasso, text), ink into one ink layer per page, a stroke held still snaps to a clean shape, a highlighter along PDF text marks its lines, erase, lasso select, move and delete, text boxes (typing, paragraphs, selection, copy/paste, bold/italic, written after a pause), image insert, PDF insert, replace with a newer version (reviewable plan, annotations kept, removed pages hidden) and page-range delete, annotation layers anchored to PDF pages, undo/redo that leaves items changed by other devices alone, change notifications for the canvas, and a read-only mode for OneNote files opened directly. Builds for the web. |
| `crates/oxnote-ui` | What the interface is on every platform, for the shells to draw: colours, sizes, icon paths, motion, when and where tooltips show, menu entries. No platform code; the core crates do not use it. Builds for the web. |
| `crates/oxnote-pdf` | PDF pages without a GPU, on [hayro](https://github.com/LaurenzV/hayro) behind a `PdfBackend` trait: open from bytes, page count and sizes (crop box, rotation), CPU rendering of pages or regions (tiles) to RGBA from any thread, page text, text lines with their glyph extents, page signatures and the alignment of two versions of a PDF into a reviewable replace plan. Never rewrites a PDF. Builds for the web. |
| `crates/oxnote-canvas` | Renders one page with wgpu: ink (instanced segments, round caps, pressure width, translucent highlighter layer), rich text (cosmic-text/glyphon: runs, lists, tags, tables), images and PDF previews as textures, attachments, placeholders for missing assets, pan and zoom. No windowing; hosts pass a device, queue and target. Builds for the web. |
| `crates/oxnote-desktop` | The `oxnote-desktop` viewer (GPUI): notebook tree on the left, the canvas on the right, pan and zoom. Read only in M3. See [Desktop app](#desktop-app). |
| `crates/oxnote-web` | The web viewer's wasm side (wasm32 only): a `Viewer` that `web/main.js` drives (open, tree, editing, text boxes, insert, save) and a `PdfRenderer` for the PDF tile worker. See [Web viewer](#web-viewer). |
| `crates/oxnote-cli` | The `oxnote` binary: `import`, `info`, `convert`, `probe` and `render`. |
| `crates/oxnote-buildinfo` | Version, git commit (`-dirty` with uncommitted changes) and build profile of the running binary; `OXNOTE_BUILD_COMMIT` overrides git, no git gives `unknown`. |
| `xtask` | Repository checks behind `cargo xtask` (alias in `.cargo/config.toml`); not shipped. |
| `tools/icons` | Shared mark, palettes and tracked outputs in `generated/`. Run `cargo icons` to regenerate them or `cargo icons --check` to detect drift. |

Planned: a SwiftUI shell on iPad.

## Model notes

- **Units:** points (1/72 inch) as `f32`, origin at the page's top left, y grows downwards. OneNote's half-inch layout
  values are multiplied by 36, its ink units (0.01 mm) by 72/2540.
- **Assets** (images, attachments, PDFs) are stored once per content hash (SHA-256). Blocks refer to an `AssetId`,
  which is derived from the hash, so equal bytes get the same id everywhere. Bytes live in an `AssetStore`.
- **PDFs** are one `PdfDocument` (one asset) with a list of logical pages. A `PdfPage` block places one page by
  `PdfPageRef { document, page }`, where `page` is a stable page id and not an index. Replacing the PDF with a new
  version (`replace_asset`) or deleting page ranges (`retain_pages`) only changes the id-to-index mapping, so blocks
  and annotations keep pointing at the same page. Ink and other blocks can be anchored to a PDF page
  (`Anchor::PdfPage`), which makes their position relative to that page.
- **Ink points** carry x, y and optional pressure, tilt, azimuth and timestamp. Strokes have a tool (pen, pencil,
  highlighter), colour and nominal width.

## Notebook folder

oxnote keeps a notebook in a plain folder (`<name>.oxnote/`) that any sync tool can carry (OneDrive, iCloud Drive,
Nextcloud, Syncthing, a network share). No file is written by two devices: each device appends operations to its own
log under `log/<device>/`, assets are immutable files under `assets/` named by their SHA-256, and every device replays
all logs in one total order (Lamport clock, device, sequence number), so devices that have the same files see the same
notebook. Half-synced files (a torn last line, a missing segment, an asset still uploading) are skipped with a warning
and picked up once they arrive. Format, operations and conflict rules:
[docs/superpowers/specs/2026-12-04-m2-store-design.md](docs/superpowers/specs/2026-12-04-m2-store-design.md).

The device id comes from `oxnote/device-id` in the config directory (`%APPDATA%`, `~/Library/Application Support`,
`$XDG_CONFIG_HOME` or `~/.config`), created on first use, or from `--device <uuid>`. `own-logs/` beside it remembers how
far this installation wrote each notebook: if somebody else continued its log (a copied profile, a restored backup), it
takes a new id before the next edit. Snapshots (a cache for faster
opening, never synced) live in `oxnote/snapshots/<notebook>/v4/<device>/` under the cache directory (`%LOCALAPPDATA%`,
`~/Library/Caches`, `$XDG_CACHE_HOME` or `~/.cache`); `--no-cache` neither reads nor writes them.

## OneNote import

Input: a `.onetoc2` notebook, a single `.one` section, or a directory (its `.onetoc2`, otherwise all `.one` files and
subdirectories). OneNote local backup folders (no `.onetoc2`, dated section copies such as
`Section (On 2025-11-01).one` or `Section (Am 01.11.2025).one`) are grouped per folder and section name, keeping the
newest readable copy by content revision (not by file name) and turning subfolders into section groups without writing
to the backup folder. `--backup-date <YYYY-MM-DD>` selects the newest copy on or before that date instead.
Ambiguous dash dates follow unambiguous dates with the same prefix in the folder. Without clear evidence the importer
warns and uses month first for `On` and day first for other prefixes. Ids are
derived from OneNote's own GUIDs, so importing the same file twice gives the same ids.
Anything that cannot be mapped becomes a warning (`oxnote info --warnings`), never a panic; a panic inside `onenote_parser` on a corrupt file becomes an error, and a directory whose sections all fail reports their parse errors.

Without a file system (the web target) the same rules apply to files held in memory: `import_files` takes a
`MemoryFiles` set (paths like `Notebook/Group/Section.one`, as a browser folder pick names them) and
`import_section_bytes` a single section. The set rejects absolute paths and `..`, so a `.onetoc2` entry cannot name a
file outside it. `onenote_parser`'s native file system (`native-fs`) is enabled on Unix and Windows only.

Known gaps:
- No tilt or timing of ink. Pressure is imported, except for strokes that OneNote marks as ignoring it.
- Highlighter detection relies on OneNote's rectangular pen tip; it matches the yellow marker strokes in onenote.rs's
  `Schnelle Notizen.one` and Joplin's `aaa` fixture, no other highlighter colours were seen.
- Z-order is OneNote's page content order; ink drawn next to an image can end up below it.
- Attachments stored outside the section (`<section>_onefiles/*.onebin`) are not loaded; they show up as missing.
- Inline math is imported as plain text; handwriting recognition text, page title layout, iframes and `.onepkg`
  archives are not imported.
- PDF printouts are recognised by file name only (`doc_1.pdf` image next to an attached `doc.pdf`); a printout without
  the attached PDF stays a plain image.
- Some OneDrive `.onetoc2` files list no readable sections; the importer then falls back to the `.one` files next to
  them and warns.

## Commands

Rust 1.95 or newer (edition 2024).

```sh
cargo build
cargo test                                   # unit tests plus integration tests on testdata/
cargo xtask check                            # before a commit: the text checks, clippy and tests of the crates a change touches
cargo xtask ci                               # everything: fmt, icons, clippy, tests (which may leave nothing in the temp folder), text, i18n, clicks, values, private names, layers, spelling
cargo xtask coverage                         # separate: line coverage (needs cargo-llvm-cov)
cargo xtask text                             # tracked text files: no em dash, BOM, CR or non-localized curly quotes
cargo xtask i18n                             # shell text allowances and unused English keys
cargo xtask clicks                           # what handles a press in the desktop app without telling the tests
cargo xtask values                           # colours and icon paths in the shells instead of in oxnote-ui
cargo xtask private-names                    # patterns from $OXNOTE_PRIVATE_NAMES or the gitignored .private-names

sh scripts/fetch-testdata.sh                 # optional: more samples into testdata/fetched/ (add --large for 270 MB)

cargo run -p oxnote-cli -- info "testdata/onenote-rs/New Section Group/Open Notebook.onetoc2"
cargo run -p oxnote-cli -- convert testdata/onenote-rs/handwriting_recognition.one --to html --out /tmp/oxnote-html

cargo run -p oxnote-cli -- import "testdata/onenote-rs/New Section Group" /tmp/Notes.oxnote
cargo run -p oxnote-cli -- info /tmp/Notes.oxnote         # info, convert, probe and render read notebook folders too
cargo run -p oxnote-cli -- render testdata/joplin-converter/ink.one --page 1 --out /tmp/page.png --zoom 2
```

Which build is running: `oxnote --version` and `oxnote-desktop --version` print
`oxnote 0.1.0 (<commit>[-dirty], <profile>)`; the desktop window's title and the web viewer's settings show it too.

`oxnote import <onenote> <folder> [--backup-date YYYY-MM-DD]` creates a notebook folder from a OneNote notebook,
backup folder or section; the folder must not exist or be empty. With `--backup-date`, a OneNote backup folder selects
for each section the copy on that date or the newest copy on or before it (also accepted by `oxnote info`). It writes
a snapshot into the cache. Reading commands also refresh a missing or stale snapshot when they can take the writer lock
immediately; `status` never writes one.

`oxnote render <input> --page <n or title> --out page.png [--zoom 1] [--margin 18] [--bundled-font]` draws one
page with the canvas, headless, and prints upload and frame times. The page is a 1-based number in `info` order or a
title (exact, else a unique case-insensitive substring). Zoom 1 is 96 dpi; pages larger than the GPU's texture limit
are scaled down. `--bundled-font` ignores installed fonts, so the output is the same on every machine. It needs a GPU
adapter: any Vulkan, Metal, DX12 or GL device, or a software one such as Mesa llvmpipe (`mesa-vulkan-drivers`);
`WGPU_BACKEND=vulkan` picks a backend.
PDF pages are rendered with `oxnote-pdf` while the page is drawn.

`oxnote insert-pdf <folder> <file.pdf> --page <n or title> [--at x,y]` places the pages of a PDF on a page of a
notebook folder, stacked downwards from `x,y` (points, default `36,36`), with their text for search.

`oxnote status <folder>` prints what a notebook folder is missing or still syncing: a summary (`in sync (2 devices)`
or `3 sync problems`), then one line per device (ops read, last seq) and per problem (missing operations, cloud
placeholders, incomplete or unreadable segments and files, missing or incomplete assets). It exits 0 either way.

`oxnote probe <path>` prints a reader-neutral JSON summary used by the OneNote test harness
([tools/onenote-harness](tools/onenote-harness/README.md)), which checks every `.one` reader and writer against
OfficeIMO and real OneNote.

`convert --to` takes `json`, `md` or `html`. The output directory gets `index.<ext>`, one file per page under
`<group>/<section>/`, and `assets/` with the referenced files named `<sha256>.<ext>`. HTML pages position blocks
absolutely and inline ink as SVG; Markdown links ink as SVG files in `assets/`.

## Tests and CI

The desktop automation test `layout_at_every_size` and the browser part `ONLY=layout` read
[`layout.json`](crates/oxnote-editor/contracts/layout.json). They resize a real window or tab, open the list, settings,
sync menu and panel, and show messages. The web also renames, searches, asks a question, points at rows and scrolls the
list until its heading stays on top. The desktop also opens More. The cases include both sides of each
layout change, larger text, touch targets, German, the pseudo-language and difficult titles. The browser uses a pseudo
build and creates the synthetic folders under `target/webtest/hard` if missing. CI includes them in the web build.

The desktop test runs on Linux only, in the CI job `desktop-linux`: it reads the pixels of the X11 window to see what is
covered. On Windows and macOS it is ignored, so their layout is not checked. A size the system does not give the window
is printed as `NOT RUN`, and is a failure with `OXNOTE_REQUIRE_GUI=1`.

The test fails for a control that is missing (`at` says in which widths it is there, `count` how many there are), not
wholly in the window, covered, over another one, too small, wider than what it scrolls in, or with text cut off that no
hint tells. `may_cover` names what a menu or panel may lie over (`by`: what has to lie there). `known` lists the mistakes of today, each with its size
in px, in the cases (`profile/width/height`, or the name of a list in `sets`) they occur in; `width#3` is one of several.
A new mistake fails the test, and so does a case that no longer has its mistake: when a fix lands, take out what it
fixes. With `OXNOTE_LAYOUT_ISSUES=<file>` all that was found is written there. Each id of `controls.json` is in `controls` or, with the
reason, in `not_read` (`cargo test -p oxnote-editor --test contracts`). A trailing colon or hyphen on a desktop
key names a family of controls. A null selector or key needs a reason. Titles in other scripts are not checked for being
cut, as the fonts for them come from the system.

The desktop automation test `every_control_does_what_it_says` and the browser part `ONLY=overlays` press every control
of [`controls.json`](crates/oxnote-editor/contracts/controls.json) in the state `in`, each one of a kind in every way of
`press`. The `effect` has to come: with `values` the one that this member stands for, with `where` at the right row; an
edit is exactly one step, a request exactly one. `strokes` says how many the page has more then, `leaves` what the
clipboard and the text are. A name of the list stands for one control, but with `values` for a kind and with `each` for
one on every row. The focus has to be where `focus` says (after a pointer, after a key),
a command closes its menu, and nothing else may change but what `also` names. `no_key`, `no_touch` and `why` give the
reason where a way or an effect is missing, `left_out` what is not pressed at all and where that is seen (`by`). File
dialogs, the clipboard, links and the window buttons are caught as the last step before the system. Mistakes of today
are in `known`, as for the layout. `OXNOTE_CONTROL=<part of the name>` runs some of them on the desktop, `CASE=<part of
the name>` some groups in the browser; one that nothing has fails. The log names the twelve slowest controls of each
host.

A control nobody listed fails. In the browser that is anything visible that is a button, a field or a link or takes the
focus, or an arrow or "+" of a row; a click handler on any other element is not noticed. On the desktop it is all that
handles a click: `OnPress::on_press` tells the tests of it, and `cargo xtask clicks` refuses other handlers but those it
lists. To press a key the tests put the focus on the control themselves; that Tab goes to each of them, on and back is
a test of its own on each host (window with the page list, and settings). The desktop part runs on Linux only, as the
layout does: on Windows and macOS the system has the window buttons.

| What | Where | Runs |
|---|---|---|
| unit + integration tests | `crates/*/src`, `crates/*/tests` | `cargo test`, CI on Linux/Windows/macOS and MSRV 1.95 |
| snapshots of `oxnote probe` on every sample | `crates/oxnote-cli/tests/probe_snapshots.rs` | `cargo test`; review changes with `cargo insta review` |
| OneNote harness (writers, readers, real OneNote as oracle) | `tools/onenote-harness` | fast tier in CI, OneNote tier on a self-hosted runner |
| store: OneNote samples round trip, conflict rules, torn/missing segments, unreadable files and cloud placeholders (heal on refresh, edits paused while this device's log is unreadable), sync status, conflict report (`seen`, overwritten, delete won, text merged, text replaced, Lamport fallback; random deletes against an oracle: `OXNOTE_LOST_EDITS`), snapshots, 3-replica random convergence with equal conflict lists, random merges of text on two and three devices (`OXNOTE_MERGE_ROUNDS`, `OXNOTE_TEXT_ROUNDS`, several changes per commit: `OXNOTE_RANGE_ROUNDS`), cloned and restored installations (a new device id before the next write, random histories: `OXNOTE_CLONE_SECS`) | `crates/oxnote-store/tests` | `cargo test` |
| `oxnote import` then `info`/`probe`/`convert` on the folder equal the OneNote source; `oxnote status` on a folder with a removed asset and a torn segment | `crates/oxnote-cli/tests/store_cli.rs` | `cargo test` |
| fuzzing the importer, exporters, store log replay, the snapshot cache decoder, the compact stroke decoder, the stroke builder, the text format of the store and PDF opening; known crash inputs (`fuzz/regressions/`) import without a panic | `fuzz/`, `crates/oxnote-import-one/tests/fixtures.rs` (`crash_seeds_return_errors`) | weekly in CI (`fuzz.yml`), locally with nightly on Linux/macOS |
| ink: builder output for synthetic pen, mouse and tap streams (JSON snapshots), lag bound, the stored curve against what the pen drew (distance, width, corners, number of points and pieces), index and lasso against brute force | `crates/oxnote-ink/src`, `crates/oxnote-ink/tests` | `cargo test`; `cargo run --release -p oxnote-ink --example erase_bench` (eraser timing), `--example smoothing` (filter comparison) |
| editor: commands -> store -> reopen, erase/undo order, the log cut at every byte of a step, lasso drag, text timing and editing, images, hold to snap (rest, preview, lift, moving on, a stalled app, undo, palm, two devices), PDF insert/replace/delete with annotations, reflow and undo, undo after remote edits, read-only, seeded random undo/redo returning to the exact earlier page, random touches, edits, undo and remote changes while the strokes are still being made ready for the eraser and the lasso (`OXNOTE_HITS_SEEDS`), ink moved between layers by three devices (`OXNOTE_MOVED_INK`) | `crates/oxnote-editor/src`, `crates/oxnote-editor/tests` | `cargo test`; `cargo run --release -p oxnote-editor --example hits_bench` (first touch of the eraser and the lasso), `--example move_bench` (picking up and dropping ink), `--example delete_bench` (deleting a printout with its ink, undo, redo, opening), `--example step_bench` (pen lift, steps of 5,000 strokes, opening, log size) |
| PDF: page sizes (rotation, crop box), whole-page and tile renders, text extraction, text lines (mixed sizes, columns, scripts, odd fonts), signatures, alignment on a generated v1/v2 lecture pair and on 200 seeded random edit scripts, moved pages, malformed and mutated files | `crates/oxnote-pdf/tests`, fixtures in `testdata/pdf/` | `cargo test`; `OXNOTE_UPDATE_PDF=1` rewrites the fixtures; `cargo run --release -p oxnote-pdf --example pdf_bench -- <file.pdf>` and `--example pdf_replace -- <old.pdf> <new.pdf>` for timings and real version pairs |
| canvas geometry: segment expansion, anchors, view transform, text layout boxes, tables, image downscale | `crates/oxnote-canvas/src` | `cargo test`, no GPU |
| canvas golden images (ink, written letters against the hit tests, pen widths per pressure response, snapped shapes, highlighter on PDF text, rich text, table, images/files/PDF previews, anchors + zoom, page backgrounds, a `testdata/` page) | `crates/oxnote-canvas/tests/golden.rs`, PNGs in `tests/golden/` | `cargo test` with Mesa llvmpipe, else skipped; CI Linux installs lavapipe and sets `OXNOTE_REQUIRE_GPU=1`; `OXNOTE_UPDATE_GOLDEN=1` rewrites them |
| responsiveness work and time budgets: synthetic ink, 600-page PDF, pictures and mixed pages (small and large) across hover (all tip tools), pen and highlighter strokes, erase, lasso, drags (ink, highlighter, picture), text, undo/redo burst, wheel, pan, fling, zoom, jump, page switch and undo held over scattered strokes (counts redraws, patches, instances, draws, upload bytes, jobs, prepares, pages prepared or shown during input, log writes, UI allocations and frames after rest) | `crates/oxnote-canvas/tests/budgets.rs`, `crates/oxnote-canvas/tests/matrix/`, `crates/oxnote-canvas/examples/bench/matrix.rs` | `cargo test -p oxnote-canvas --test budgets` (Mesa llvmpipe, `OXNOTE_REQUIRE_GPU=1` in CI); on request `cargo run --release -p oxnote-canvas --example bench -- --matrix [--quick] [--against <base bench>] [--page <.one or dir> <n>] [filter...]` (longest frame, all frames, time until the input shows, prepare, frame p50/p95; `--against` compares two builds interleaved and reports only slower cells) |
| loading PDF tiles: 600 pages scrolled at 2, 6 and 20 pages per second and zoomed, with simulated workers (shares of placeholder, readable and sharp, nothing passed is rendered, zooming never lowers the sharpness, bounded queue and uploads); the desktop tile threads (several in one PDF, each tile delivered by itself, outdated tiles dropped, a PDF still syncing) | `crates/oxnote-canvas/tests/pdf_scroll.rs`, `crates/oxnote-canvas/src/{pdf,schedule}.rs`, `crates/oxnote-desktop/src/pdf_tiles.rs` | `cargo test`, no GPU |
| build info: describe and title formats, `oxnote --version`, desktop title and `--version` | `crates/oxnote-buildinfo/src`, `crates/oxnote-cli/tests/version_cli.rs`, `crates/oxnote-desktop/src/main.rs` | `cargo test` |
| app icons: shared paths, matching fill and stroke paints, small accents, open `o`, PNG and ICO sizes and transparency, opaque touch icon, live favicon changes, embedded Windows frames | `tools/icons/tests`, `web/test/smoke.js`, `scripts/check-windows-icon.ps1` | `cargo test -p oxnote-icons`, `cargo icons --check`, web and Windows CI, release archive checks |
| `oxnote render` on a fixture | `crates/oxnote-cli/tests/render_cli.rs` | `cargo test`, skipped without an adapter |
| `oxnote insert-pdf`, then `render` of the PDF pages | `crates/oxnote-cli/tests/render_cli.rs` | `cargo test`, render skipped without an adapter |
| the gate: text rules on tracked files (no em dash, curly quotes, BOM, CR outside `.bat`/`.cmd`), private names (case-insensitive substrings, one per line, `#` comments; matches print `path:line: private name (pattern #N)`, never the pattern), crate layers, spelling (`typos`, true words in `_typos.toml`; German messages with Hunspell, true words in `locales/de/words.txt`), Conventional Commits subjects and private names in commit messages (`commit-msg`) | `xtask/src`, `xtask/tests` | `cargo xtask ci` before every commit; `cargo test -p xtask`; CI job `gate`; opt-in hooks (`cargo xtask hooks`) |
| line coverage | | `cargo xtask coverage` (needs `cargo-llvm-cov`); by hand in CI (`coverage.yml`), summary in the run page, `lcov.info` artifact |
| dependency licenses, advisories, sources | `deny.toml` | `cargo deny check`, CI; advisories also daily (`audit.yml`) |
| crates pinned to a git commit: newer crates.io releases, advisories (OSV) | `xtask/src/pins.rs`, `[workspace.metadata.git-pins]` in `Cargo.toml` | `cargo xtask pins` (network), daily (`audit.yml`); `cargo test -p xtask` checks that every pin has an entry |
| web target compiles (`oxnote-buildinfo`, `oxnote-core`, `oxnote-export`, `oxnote-import-one`, `oxnote-store`, `oxnote-ink`, `oxnote-editor`, `oxnote-i18n`, `oxnote-pdf`, `oxnote-canvas`, `oxnote-ui`, `oxnote-web`) | | `cargo build --target wasm32-unknown-unknown`, CI job `web` |
| desktop: notebook tree, pan/zoom/fit-width math | `crates/oxnote-desktop/src` | `cargo test`, no GPU or display; the GUI itself on Windows/macOS CI and the `desktop-linux` job |
| desktop app driven through the automation channel: page cache, GPU and RSS budgets on a synthetic notebook, work budgets of the readback host per action on a small and a large page (`each_action_stays_within_its_work_budget`: hover per tool, write and lift, erase, undo/redo, lasso and drags, text, wheel, pan, fling, zoom, jump, switch; redraws, patches, prepares and bytes sent, with lower bounds so that a text really was laid out; timing stays in ignored `latency_full`), a pen stroke drawn with `pointer` lands in the store as exactly one new stroke after `quit`; a wrong token is refused and closes, the next correct one works, after the third failure even the correct one is refused; input routing with `--readback` (Ctrl+left and middle drag pan and draw nothing, a plain drag draws, the pen writes with the hand selected while a finger pans, text then hand still writes ink, the toolbar shows the eraser while the pen erases, wheel and Shift+wheel scroll); navigation (a wheel notch glides to its full distance and no frame follows, finer deltas scroll at once, nothing moves under a pen that is down, a Ctrl+wheel notch zooms in an animation keeping the point under the wheel and the toolbar shows its end, a precise Ctrl+wheel zooms directly, scrolling stops at the content bounds, a touch fling glides and stops, a cancelled touch pan does not fling, a pen during a fling stops it and draws where it touched); pen settings (colour, width and response chosen in the row, drawn, stored and back after a restart, defaults for a broken settings file, the canvas stays when the tool changes); a stroke held still snaps without further input and is stored as previewed, one drawn during a stall is stored as drawn, and the Windows pen input (`OXNOTE_PEN_INPUT=1` with `--readback`) draws the shape; the tip of a hovering mouse (each tool, gone over the toolbar, page list and zoom badge, with Ctrl, while pressed and while edits are paused; no frame while it rests, a held stroke undisturbed); a highlighter along a line of PDF text marks it; a frame builds only the rows of the page list in view; the frame trace and its shortcut; the shared cases of the pen buttons, the shortcuts and the tool keys (`oxnote-editor/contracts/*.json`, also run in the editor tests); tooltips (name, keys, place, when they come and go, no canvas frame); the channel unit tests (protocol, token check, limits, info file) | `crates/oxnote-desktop/tests/automation.rs`, `crates/oxnote-desktop/src/automation` | the app tests only when built with `OXNOTE_GUI_TEST=1` and a display (else ignored; `OXNOTE_REQUIRE_GUI=1` makes that a failure): CI job `desktop-linux` under `xvfb-run` with Mesa lavapipe; locally `OXNOTE_GUI_TEST=1 xvfb-run -a cargo test -p oxnote-desktop --features linux-gui`; the unit tests in plain `cargo test` |
| every control pressed with mouse, touch and keys: what it does, where the focus is then, that nothing else changed; Tab around the window and the settings | `crates/oxnote-desktop/tests/automation/controls.rs`, `web/test/controls.js`, both read `crates/oxnote-editor/contracts/controls.json` | with the desktop app tests and the part `overlays` of the browser test |
| what an action costs the interface with 3000 pages and with 300 (a stroke, scrolling the page and the list, a new name, a new page of another device, resizing, a menu), as "at most today's count": parts and rows built, canvas drawings; on the web calls into the viewer, rows and bytes it answers, layouts and styles; what grows with the number of pages is marked | `crates/oxnote-desktop/tests/automation/counts.rs`, `web/test/counts.js` | with the desktop app tests and the part `shell` of the browser test |
| what the interface costs in milliseconds and megabytes, for today and to compare any two builds: from the input to the presented picture (start, first stroke, change of page, search, list, resizing, panels, pen), work of the main thread, missed frames, memory, size of the download | `scripts/measure.sh`, `web/test/measure*.js`, `crates/oxnote-desktop/tests/automation/times.rs` (ignored test `interface_times`) | by hand on a quiet Linux machine, `scripts/measure.sh web` and `desktop`; its reporter and trace reader with `node --test measure.test.js` in the CI job `web`; scenarios and how to read the tables in `docs/research/interface-baseline.md` |
| in-memory import equals import from disk | `crates/oxnote-import-one/tests/fixtures.rs` | `cargo test` |
| web viewer without a browser: opening files, tree, changed files, insert rules, PDF tiles and tickets, text box keys, pen flags, the table of shortcuts, measures of tooltips in the CSS | `crates/oxnote-web/src` (`notebook.rs`, `tiles.rs`, `keys.rs`, `pen.rs`, `shortcuts.rs`, `hint.rs`) | `cargo test -p oxnote-web` |
| web viewer JavaScript and worker messages against the generated wasm types | `web/test/types.js` | after `sh scripts/build-web.sh`, run `npm ci --ignore-scripts` and `npm run types` in `web/test`; CI job `web` |
| the page in the real Safari of an iPhone simulator, with pictures of the whole screen: beside the floating address bar the page, the page list, the sync panel, Settings, a menu and a question go on to the end of the screen; without a notebook, whose drawing the hosted simulator does not manage | `web/test/ios.js` | CI job `web-iphone` (pictures: artifact `iphone-screens`); on a Mac with Xcode `node web/test/ios.js . <folder>` after `sh scripts/build-web.sh` |
| web viewer in headless Chromium (WebGL2): lazy asset reads and bounded JS and wasm memory across page changes and a fling, work budgets of the web host per action on a small and a large page (`web/test/budgets.js`, the same actions and counts as the desktop table), a fuzz crash input shows an error and the next import works, both notebook kinds open and draw, strokes on a PDF page drawn where written, PDF tiles from the worker (capped under a zoom flood, stale replies ignored), a stroke saved and reopened, text boxes (typing, Backspace, Ctrl+Z, save right after typing), Insert and drop of images and PDFs, a PDF missing from the folder not asked for again, the Sync button and panel (missing asset, cloud placeholder, unreadable file; edits refused while this browser's own log cannot be read), a page background from another device's log, a wheel notch glides from its first frame on, adds up and stops at a key while touchpad steps are applied at once, touch and pen routing (palm strokes from just before the pen taken back unless a press or key outside the stage came in between, palm-size contacts ignored), a stroke held still snaps to a shape and undo gives the ink back, one drawn during a stall stays ink, the tip of a hovering pen or mouse in place of the cursor (gone while drawing, over the toolbar, without the focus and on a lost context), a highlighter marks a line of PDF text with the worker and stays as drawn without, pen settings (wet and committed ink alike, kept over a reload, defaults for a broken entry), two tabs on one folder (the second reads only, then goes on where the first stopped), a log that a clone continues before or during a save, tabs without Web Locks, a copy of the notebook: every operation is in the folder afterwards, no page errors, the build in the settings, the language (from the browser or the setting, changed at once, shared by tabs, no text outside the catalog), and the page around the canvas: page list with filter and commands, menus, settings, notices, scroll bars, keyboard and focus, pointers whose lift was lost (`contacts.js`, every state and random orders), the shared cases of the pen buttons, the shortcuts and the tool keys (`oxnote-editor/contracts/*.json`) as events of the browser, tooltips (`keys.js`), and the canvas on a worker's frames while the page has half of them (told from slow frames and displays, switched without a blank or incomplete picture, a long block or a cut stroke, given up when the worker fails) | `web/test/smoke.js` (Playwright, stubbed folder picker `fs-stub.js`), `web/test/tabs.js` (a real folder in the browser), `shell.js`, `pages.js`, `overlays.js`, `language.js` (needs `PSEUDO=1`), `beat.js`, `faults.js`, `losses.js`, `table.js` (`BEAT=worker` runs any part on a worker's frames) | CI jobs `web` (build, `release` profile) and `web-test` (one per part); by hand `node smoke.js <repo> <notebook folder>`, `ONLY=<part>` for one, after `PSEUDO=1 sh scripts/build-web.sh` |

CI builds with the toolchain pinned in `rust-toolchain.toml` (rustup installs it on first use, locally too); the MSRV
job overrides it with `cargo +1.95`, fuzzing with `cargo +nightly`. Bump the pin by hand in its own commit and fix new
lints there. Every action is pinned to a commit SHA, every job has a `timeout-minutes`, and every cargo build, test,
clippy, run and install passes `--locked`. A first `changes` job diffs the pushed range: when only `*.md`, `docs/` or
`LICENSE*` changed, the Rust and web jobs are skipped, when only `web/` changed, the Rust jobs; an unknown range (new
branch, force push, manual run) runs them all. On Linux the canvas tests run in a job of their own, and
the part `table` of the browser test in three. Only runs on `main` save build caches (10 GB for all of them).
Dependabot (`.github/dependabot.yml`) proposes action updates and grouped minor/patch cargo updates weekly.
Dependabot alerts and security updates are on in the repository settings; the ignore rules for major versions do not
hold back security updates.

Dependabot never moves a crate pinned to a git commit, and `cargo deny` matches advisories only against crates.io
crates. `cargo xtask pins` covers both: it fails when crates.io has a release newer than the reviewed one, or when OSV
lists an advisory for the name and version of any git crate. On a new release, move the pin back to crates.io if the
release has the changes we need, else raise the reviewed version. `audit.yml` runs it daily together with `cargo deny
check advisories`, because CI looks only when code changes; a failed run is the notification.

The `gate` job always runs, also on prose-only pushes: `cargo icons --check`, `cargo xtask text`, `private-names` (patterns from the
`OXNOTE_PRIVATE_NAMES` secret; skipped while it is unset), `i18n`, `layers`, `spell`, a check that `fuzz/Cargo.lock` is
current (`cargo metadata --locked` on the fuzz workspace) and `commit-msg --range` (subjects, private names) over the
commits new in the push (`before..after`) or PR (`base..head`), only HEAD when the range is unknown. `cargo xtask
spell` and `coverage` skip with an install hint when `typos` (`cargo install typos-cli --locked`) or
`cargo-llvm-cov` is missing locally; on CI (`CI` set) a missing `typos` fails.
German needs `hunspell` with `de_DE` (`apt install hunspell hunspell-de-de`), with the same rule. The CI tools (`typos-cli`,
`cargo-llvm-cov`, `cargo-fuzz`) are pinned to exact versions in the workflows; bump them by hand like the toolchain and
fix new spelling findings there.

Git hooks are opt-in: `cargo xtask hooks` sets `core.hooksPath=.githooks`; `pre-commit` runs `cargo xtask pre-commit`
(fmt check, text, i18n, clicks, values, private names), `commit-msg` runs `cargo xtask commit-msg <file>` (`type(scope)?!?: subject`, types
feat, fix, docs, style, refactor, perf, test, build, ci, chore, revert; no trailing period; at most 100 characters;
`Merge `, `fixup! `, `squash! ` and `Revert "` lines pass) and private names in the whole message (`commit <sha>:
private name (pattern #N)`, `#` lines included; nothing from that message is quoted). CI stays the authority.

A Windows checkout made before `.gitattributes` set `eol=lf` may still hold CRLF files under `core.autocrlf=true`; the
text check then fails locally. Renormalize once: `git rm -rq --cached . && git reset --hard` (discards local changes).

### Release builds

`.github/workflows/release.yml` runs by hand only: `gh workflow run release.yml -f publish=false` builds
`oxnote-<shortsha>-windows-x86_64.zip` (`oxnote.exe`, `oxnote-desktop.exe`), `oxnote-<shortsha>-linux-x86_64.zip`
(`oxnote`, `oxnote-desktop` with `linux-gui`) and `oxnote-<shortsha>-web.zip` (`web/` with `pkg/`), each with
`LICENSE-*` and `README.md`, all `--release --locked` at the dispatched commit (`<shortsha>` = 9 hex digits, the same
commit `--version` and the title bar show). The `sums` job writes `SHA256SUMS` over the zips and attests each zip's
build provenance. With `-f publish=true -f tag=<tag>` a last job downloads exactly those zips (no rebuild), checks them
against `SHA256SUMS` and creates the GitHub release `<tag>` at the run's commit. Every run also runs all of `ci.yml` on
that commit; nothing is published unless all of it passes.

Windows embeds the icon in `oxnote-desktop.exe`. The web viewer ships a light and a dark SVG favicon and
follows the browser color scheme, with a PNG fallback and a touch icon for iPad and iPhone home screens. To install the
Linux launcher from the extracted archive, run these commands with `~/.local/bin` on your desktop session's PATH.

```sh
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
install -Dm755 oxnote-desktop "$HOME/.local/bin/oxnote-desktop"
install -Dm644 oxnote.png "$data/icons/hicolor/512x512/apps/oxnote.png"
install -Dm644 oxnote-48.png "$data/icons/hicolor/48x48/apps/oxnote.png"
install -Dm644 oxnote.desktop "$data/applications/oxnote.desktop"
```

The Linux binaries are built on Ubuntu 24.04 and need glibc 2.39 or newer.

Verify a build: each artifact is the zip itself (uploaded unarchived); take it from the run page or with
`gh api repos/anweisen/oxnote/actions/artifacts/<artifact id>/zip > <name>` (`gh run download` unpacks it). Then
`gh attestation verify <zip> -R anweisen/oxnote`, `sha256sum -c SHA256SUMS` next to the zips, and `oxnote --version`
from the unzipped build shows the commit.

## Test data

`testdata/` holds a few vendored OneNote files from onenote.rs, Microsoft's Interop-TestSuites and Joplin, each under
its own license; see [testdata/README.md](testdata/README.md).

## Canvas

`oxnote-canvas` draws a page in this order: background, highlighter ink (its own layer, so overlapping highlighter
strokes do not darken each other), then every block in page order (later blocks on top). PDF pages are opaque, so the
highlighter layer is multiplied over each one again. Page content is uploaded once
per `set_page`; a frame only re-lays glyphs for the visible text. A host that must not block can split `set_page`:
`canvas.preparer()` gives a `Send` `PagePreparer` whose `prepare(page, notebook, assets)` decodes images and lays out
text on a worker thread, and `set_prepared` uploads the result. Lengths stay in points; `View { size_px, scale, zoom,
origin, background }` maps them to pixels (`scale` = display scale * 96/72). Text uses fonts a page names if they are
installed, otherwise the bundled Noto Sans, and Noto Sans Math for equations (Cambria Math runs, math alphanumerics and
operators); sub- and superscripts are shifted off the baseline; checkbox tags draw as a box, other tags as a dot, a
bullet glyph no font has (Wingdings) as U+2022. Images are decoded with the `image` crate (PNG, JPEG, GIF, BMP, TIFF,
WebP), in parallel on native targets, downscaled to 4096 px, premultiplied and mipmapped, and uploaded progressively: `set_prepared` sends about 32 MB (`set_upload_budget`), every `render` the next 32 MB with visible images first, and `is_loading()` tells the host to keep drawing (`render_to_rgba` always uploads everything); EMF/WMF and missing assets
draw a grey placeholder. PDF pages draw from tiles the host renders with `oxnote-pdf` (`take_pdf_requests`, `set_pdf_tile`; 1024 px tiles at a power-of-two scale, whole pages at 1 px/pt around the view so a page is readable when it scrolls in, the sharpest tiles at hand of any scale until the right ones arrive, an LRU of 48 to 256 MiB by the size of the view); `take_missing` lists what a frame lacks, most urgent first, and replaces the host's queue (`schedule::WorkQueue`). Before the first tile, their preview image or a labelled placeholder. Pages hidden by a PDF replace or delete and everything anchored to them are not drawn. Strokes can be added, removed (`add_strokes`, `remove_strokes`) and drawn while in progress (`set_wet`) without preparing the page again.
`render_to_rgba` does not work on the web (it blocks on the readback).
`cargo run --release -p oxnote-canvas --example bench -- <file> [page|all] [zoom]` prints upload, frame and readback
times of a page in a 1920x1080 view (`all`: the slowest page loads, split into prepare and upload); `bench --
--synthetic-large` instead builds a seeded 20 000-stroke ink page (1500 x 20000 pt) and prints mean and p95 frame times
for the whole page and a 100 % zoom view (`WGPU_ADAPTER_NAME=llvmpipe` picks the adapter); `--example adapters` lists
the GPU adapters wgpu finds. `--example ink_widths -- <png> [--blobs] [--threshold 0.5]` measures ink in a screenshot
(OneNote's or `oxnote render`'s): per pixel column the longest vertical run of ink pixels (`x,width_px`), or with
`--blobs` each connected ink area (`cx,cy,width_px,height_px`); a pixel is ink when it is darker than the threshold
between the background (most common colour) and the darkest colour; unit tests run with
`cargo test -p oxnote-canvas --example ink_widths`.

Run `cargo run --release -p oxnote-canvas --example bench -- --memory` to measure scroll and touch fling on the
same seeded page. It reports frame percentiles and GPU cache usage. The 24 MiB ink budget covers full-detail tiles.
The coarser levels stay resident so the page remains visible while tiles upload.

A frame reuses the picture of the page unless something it shows changed: a hovering tip, a pen stroke in progress and a
drag cost no page, also while images, PDF tiles or ink tiles are still missing; highlighter ink in progress draws its
surroundings. `Canvas::set_shown` says how much of the target is on screen: a moving view draws and loads only that
part. Hosts call `begin_frame` before a frame of their own loop: such a frame uploads and lists what is missing, one
drawn for a pointer event (wet ink, hovering tip) loads nothing. `rest` frees what was loaded for scrolling,
`clear_notebook` everything. `bench -- --matrix [--quick] [--against <base bench>]` times the full page x action matrix (per run of an action the longest frame, all frames, the time until the input shows and preparing the page; per frame p50/p95 with and without the input) and compares two builds interleaved, frames only where both draw as many; `bench -- --overlays <display scale> [<file> <page> [y in pt]]` times overlay frames and scrolling.

The bundled fonts are Noto Sans and Noto Sans Math (`crates/oxnote-canvas/fonts/`, SIL Open Font License 1.1,
`fonts/OFL.txt`; together about 2.4 MB). The OFL allows bundling the fonts with software under any license; the font
files themselves stay under the OFL.

## Desktop app

```sh
cargo run --release -p oxnote-desktop -- path/to/Notes.oxnote
cargo run --release -p oxnote-desktop -- "testdata/onenote-rs/New Section Group/Open Notebook.onetoc2"
cargo run --release -p oxnote-desktop -- --bench path/to/notebook     # page switch and frame times, then quits
```

`oxnote-desktop [--readback] [--largest] [--bench] [--pen] [--automation INFO_FILE] [PATH]` opens a notebook folder or imports a OneNote `.one`,
`.onetoc2` or folder in memory; without `PATH` use "Open file" / "Open folder" (Ctrl+O, Ctrl+Shift+O). The tree lists
section groups, sections and pages (sub-pages indented); a page opens fitted to the canvas width (never above 100 %).
The notebook loads on a background thread (the window shows "Loading..." meanwhile). Pages are prepared on a worker
(`PagePreparer`: image decode, text shaping, geometry) and uploaded with `Canvas::set_prepared` on the UI thread; the
previous page stays visible until the new one is ready, and a page the user already clicked away from is dropped.

- Pan: scroll wheel or touchpad (Shift+wheel sideways), drag with the middle button, Ctrl+left drag, or hold space and
  drag. The right button does nothing on the canvas. Scrolling stops 24 pt above and left of the page origin and half a
  window past the content on the right and bottom. A finger pan keeps gliding after the finger lifts; the next touch,
  pen or click stops it.
- Zoom: Ctrl+wheel or pinch (where GPUI reports it), around the pointer (5 % to 1600 %); a wheel notch zooms by 1.2
  in a short animation, a touchpad or high-resolution wheel zooms directly. With Windows animations off (reduced
  motion) notches jump and pans do not glide. Ctrl+0 or "Fit width" fits the page width again.
- Editing (notebook folders only; a OneNote file opened directly is read-only, import it with `oxnote import`
  first): Hand (left drag and fingers pan; the pen still writes with the last other tool), Pen, Pencil, Highlighter (the row
  below sets colour, width and pressure response per tool, kept in `settings.json` beside the device id; a stroke held
  still for about half a second becomes a clean shape, moving on or Undo gives the ink back), Eraser
  (removes whole strokes; the toolbar also shows it while the pen's eraser is in contact), Lasso (draw around strokes
  and blocks, drag inside the frame to move them, Delete removes them), Text (click to start a box or to place the
  caret in one; typing, Enter, Backspace, Delete, arrows incl. up/down through the canvas layout, Home/End, Shift to
  select, Ctrl+B/I, Ctrl+C/X/V, Escape closes the box; stored half a second after typing stops), a key per tool (P, N,
  H, E, L, T; a tap switches, held it lends the tool; all shortcuts are listed in the settings), Insert... or dropping
  files on the canvas (images, and PDFs as stacked pages; Delete on selected PDF pages hides them with their
  annotations and closes the gap, "Replace PDF..." swaps the selected page's PDF for a newer version, keeping
  annotations on matched pages and inserting new ones), Undo / Redo (Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y). Edits are
  written to the notebook's log at once as this installation's device (`oxnote_store::local::LocalInstallation`,
  shared with the CLI). Strokes reach the canvas incrementally (`add_strokes`, `remove_strokes`, `set_wet`); a new or changed
  block prepares the page again in the background, and strokes drawn meanwhile are replayed onto it.
- PDF pages render from tiles that `oxnote-pdf` draws on the background executor (one open file per PDF).
- `--largest` opens the page with the most ink; `--bench` switches to that page 10 times, animates 300 pan/zoom
  frames and prints percentiles plus the time from start to the first painted window and the first page; `--pen`
  starts with the Pen tool selected (for pen tests).
- `--synthetic-memory-notebook DIR` writes a 24-page test notebook with ink, images and PDFs to a new folder and
  exits. The largest page has 10,000 strokes. `--synthetic-memory-notebook-small DIR` writes the 12-page CI fixture
  with a 1,500-stroke page.
- `--automation INFO_FILE` (off without the flag, `src/automation`) lets tests and agents drive the app: it listens on
  `127.0.0.1:0` only and writes `{"port","token","pid"}` to the new file `INFO_FILE` (mode 0600 on Unix; on Windows put
  it in a per-user directory), deleted on a clean exit. JSON lines over TCP, one client at a time: the first line is
  `{"token":"..."}` (at most 4 KiB, within 5 s; answered `{"ok":true}`); a wrong or late one gets
  `{"ok":false,"error":"unauthorized"}` and the connection closes, and after 3 failures the channel stops accepting
  until restart. Then one request per line (field `cmd`):
  `open {path}` (answers once loaded), `page {index}`, `tool {name}` (pen, pencil, highlighter, eraser, lasso, text,
  hand, none), `pointer {kind: pen|touch|mouse, phase: down|move|up|cancel, samples: [{x, y, pressure, tilt_x,
  tilt_y, t_ms}], eraser, button: left|middle|right, ctrl, px}` in page points (tilt in degrees; `px: true`: canvas
  pixels, mapped with the view when the request runs) through the same input router as real pen and mouse input
  (`eraser`: a pen's eraser end; `button` default left), `wheel {x, y, dx, dy, unit: lines|pixels, ctrl, shift}` (at
  canvas pixel x, y, deltas in GPUI units, as a real wheel), `click {x, y}` (a left click at window point x, y in
  logical pixels, dispatched through the whole window as real input), `hover {x, y}` (the mouse moves there with no
  button held, dispatched the same way), `key {keys}` (a key press such as `ctrl-shift-t`), `state` (`preview` (the tip drawn for a hovering pointer, or null), `zoom`,
  `shown_zoom` (the zoom the toolbar
  shows), `origin`, `tool`, `shown_tool`, `pen_mode`, `animating`, `snapped` (the stroke in progress shows as
  a shape), `pen_wet` (points the Windows pen input draws of it, or null), `content` [x, y, w, h] or null,
  `viewport_pt`,
  `size_px`, `settings`, `canvas`, the `toolbar` buttons and the `pen_row` items by name (`color:red`, `width:1`,
  `response:strong`) as window [x, y, w, h]), `wait_idle` (no load, page prepare, paint, zoom animation, wheel glide or fling, PDF tile, image upload or unsaved
  text left; gives up after 60 s), `screenshot {path}` (PNG of the
  current view rendered offscreen at the window's size and zoom), `stats {reset}` (frame render and input-to-present
  p50/p95/p99/max and counts; `reset: true` clears them after answering), `quit`. Answers are `{"ok":true,...}` or
  `{"ok":false,"error":"..."}`; an unknown command is an error, not a disconnect; a request line over 1 MiB is an
  error and closes the connection.
- After `wait_idle`, request `{"cmd":"stats"}` to sample memory. The `memory` object contains process
  `rss_bytes` and `hwm_bytes` on Linux and Windows, plus `private_bytes` on Windows (null where unavailable).
  `store_cache_warm` indicates that the store opened from a snapshot without replaying logs.
  `store_loaded_pages` counts resident pages and `store_cached_bytes` estimates their size. GPU counters include
  `image_cache_bytes`, `pdf_cache_bytes`, total `ink_gpu_bytes` and the full-detail subset `ink_tile_gpu_bytes`.
  The top-level `software_adapter` flag identifies CPU rendering, `page_renders` counts the frames that drew the page
  instead of reusing it and `tree_rows_built` the rows of the page list built. The release `memory_and_scroll_full` test
  checks the 16.7 ms p99 scroll and fling target on hardware GPUs.

Frame trace (`src/trace.rs`), for finding out why frames are late on a user's machine: Ctrl+Shift+T starts one in
`traces/` beside the settings file and ends it, with its path shown under the toolbar; `OXNOTE_TRACE=FILE` traces from
the start. Two head lines (version, OS; adapter, driver), then one JSON line per frame, without titles, paths or content:

| Field | Meaning (times in ms) |
|---|---|
| `t_ms`, `by` | end of the frame since the start of the trace; drawn in a `gpui` paint or directly by the `window` procedure |
| `input`, `inputs`, `input_to_present_ms` | newest kind and number of inputs since the last frame, time from the oldest of them to the present |
| `gpui_ms` | GPUI building and laying out the window before it paints the canvas |
| `messages`, `handler`, `handler_ms` | Windows: messages handled since the last frame, and the one that took longest (`canvas`, `gpui` or GPUI's task window `app`), with what ran inside it; a paint counts for the frame after it |
| `vsync_ms`, `refresh_ms` | Windows: since the display's last refresh, and the time between two |
| `active` | whether the window is the active one, null until that changes |
| `refused`, `owed_ms` | how often the swap chain took no frame yet, and for how long |
| `acquire_ms`, `render_ms`, `submit_ms`, `present_ms` | the canvas frame on the CPU; `submit_ms` is part of `render_ms` |
| `gpu_ms` | GPU time of a recent frame, null without timestamp queries |
| `redraw`, `patch` | why the page was drawn again (`view`, `edit`, `picture`, `ink tile`, `rest`, ...), null when it was reused; `patch`: only around highlighter ink |
| `level`, `draws`, `instances`, `coarse_instances` | ink detail level and what was drawn |
| `ink_bytes`, `image_bytes`, `pdf_bytes` | uploaded for this frame |
| `ink_missing`, `images_pending`, `images_requested`, `pdf_pending`, `image_queue`, `image_jobs`, `pdf_jobs` | work still waiting |
| `tip`, `zoom`, `scale`, `size`, `shown` | hovering tip drawn, the view, surface size and the part of it on screen |

A line with `hover_tip` instead (Windows) says that the system shows the pen's tip as its `cursor`, or that it is `drawn`
from then on because the system does not (`cursor_flags`: 0 hidden, 1 shown, 2 suppressed for a pen or finger).

How the canvas gets into the GPUI window (`src/host`): on Windows a child window with its own DX12 surface
(Mailbox) sits at the canvas bounds; GPUI elements over the canvas (the zoom badge) are cut out of its window region,
and mouse and wheel input is forwarded to GPUI. Pen input comes from `WM_POINTER` in the child window (coalesced
history, pressure, tilt, eraser end and barrel button as eraser); the window procedure queues it for the editor
(`src/pen.rs`) and draws the stroke in progress itself, so ink does not wait for a GPUI frame (14.7 ms p50, 23 ms p95
from injected pen input to DWM present on an Iris Xe laptop). The line of the lasso and the page under one finger are shown
the same way; `OXNOTE_DIRECT=0` leaves both to the GPUI frame. The pen writes with every tool but Text (with the Hand it
uses the last other tool); with the Text tool it is promoted to mouse input. Pen, touch and the mouse share one input
router per window, which starts in pen mode (fingers pan) when Windows reports a pen digitizer. Teardown order
matters: wgpu surface and device, then the child window, then GPUI (otherwise the process hangs in the driver).
The tip of a hovering pen or mouse is the system cursor, made from the tip's picture (`src/tip_cursor.rs`), so it follows
the pointer without a frame. Tips over 128 pixels wide are drawn on the canvas, and so are those of a pen where Windows
shows no cursor for it; `OXNOTE_HOVER_TIP=drawn` draws all of them, `cursor` never asks Windows.
Everywhere else, and on Windows with `--readback`, the canvas renders offscreen and is copied into a GPUI image.
Background: `docs/research/gpui-wgpu-embedding.md`.

Builds: Windows and macOS always build the app. On Linux GPUI needs the Wayland/X11 development libraries
(`libfontconfig-dev libfreetype-dev libwayland-dev libx11-xcb-dev libxkbcommon-x11-dev libxcb1-dev`), so the app is
behind the `linux-gui` feature (`cargo run -p oxnote-desktop --features linux-gui`); without it the crate builds a
stub binary, which keeps `cargo test --workspace` working on machines without them. GPUI is pinned to a Zed commit and
built with Zed's toolchain (Rust 1.100 at that commit); the rest of the workspace keeps MSRV 1.95.

Without a display (CI, a container), the Linux build runs under Xvfb with Mesa's software Vulkan driver; `xdotool`
drives it and `import -window root` takes screenshots. That is how the editing above was checked.

## Web viewer

```sh
sh scripts/build-web.sh                      # crates/oxnote-web into web/pkg (profile `web`: size, LTO; wasm-bindgen-cli needed)
cd web && <any static file server>           # then open index.html; add ?webgl to force WebGL2
```

The viewer speaks German or English: the browser's language, or the one chosen in its settings. The script writes the
texts into `web/pkg/texts.js` (`cargo xtask web-texts`); `PSEUDO=1 sh scripts/build-web.sh` adds the pseudo-language
for layout tests (the setting `"language": "pseudo"` in `localStorage["oxnote-settings"]`). Colours, sizes, motion and
icons come from `crates/oxnote-ui`: the script writes them into `web/pkg/values.css` and `web/pkg/values.js`.

Run the script again after every update of the checkout: `cargo build` does not build `web/pkg`, and the page refuses
to start with one that does not match.

The page opens an oxnote notebook folder or OneNote files (`.one`, `.onetoc2`, a folder of them) picked with "Open
folder" / "Open files" or dropped on the canvas; everything stays in the browser. It shows the tree and draws pages
with `oxnote-canvas` on WebGPU (WebGL2 where the browser has none), PDF pages included (rendered with `oxnote-pdf` in
a Web Worker, inline at about 8 ms of tiles per frame where the worker cannot load). Drag or scroll to pan,
Ctrl+wheel to zoom. Notebook folders can be edited with Pen, Highlighter, Eraser, Lasso and Text (pen pressure and tilt
from the browser's pointer events; the side button and the eraser end erase), the same tool keys as the desktop, Undo/Redo (Ctrl+Z, Ctrl+Y), Delete, and "Insert..." for images and PDFs (or drop
them on the page); Save (Ctrl+S) writes this browser's log and new assets back into the folder where the browser can
write to folders ("Open folder" through the File System Access API: Chrome, Edge), elsewhere edits stay in the page.
Each browser is its own device (id and own logs in `localStorage`). OneNote files are read-only. The wasm side is
`crates/oxnote-web` (a `Viewer` that `web/main.js` drives); decisions in `docs/superpowers/specs/2026-12-04-m8-web-design.md`.
`wasm-bindgen-cli` must match the `wasm-bindgen` version in `Cargo.lock` (`cargo install wasm-bindgen-cli --version
<version> --locked`).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in oxnote, as defined in
the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
