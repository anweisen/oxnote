# oxnote

Repo-level guide for agents. Only facts about the code and the project's decisions live here; machine setup, work in progress and session notes live outside the repo.

## Overview

GPU-accelerated handwriting + text note app in Rust, replacing OneNote. OneNote-style notebooks -> sections -> infinite free-form pages; handwriting first; reads existing OneNote notebooks. Desktop first (Windows, Linux, macOS), later iPad (native SwiftUI shell), web (WASM), Android optional. One shared Rust core and canvas, thin per-platform shells, maintained largely by AI agents.

Roadmap: `docs/superpowers/roadmap.md` (index of milestones); each milestone and its work items (bugs, requests, follow-ups) in `docs/superpowers/milestones/mN-<slug>.md`. No external issue tracker.

## Files

Edit this file (`AGENTS.md`); `CLAUDE.md` only imports it for Claude Code (2026-12-23).

| File | Read when |
|---|---|
| `README.md` | building, crate layout, CLI usage |
| `docs/superpowers/roadmap.md` | starting a session, picking work, adding or closing a milestone, naming rules for milestone, spec and plan files |
| `docs/superpowers/milestones/mN-<slug>.md` | working on, finishing or closing a milestone or one of its items, a user report or new bug to record (in the milestone it belongs to) |
| `docs/research/onenote-format.md` | touching the importer, OneNote packaging, onenote_parser, PDF printouts, storage-format decision |
| `docs/research/onenote-wayback.md` | export back to OneNote, Microsoft Graph, storage-format decision |
| `docs/research/onenote-write-experiments.md` | storage-format decision, writing `.one`, OfficeIMO, OneNote compatibility results |
| `tools/onenote-harness/README.md` | testing anything that reads or writes `.one` (importer, export), the probe format, running OneNote as oracle |
| `docs/research/ui-rendering.md` | GPUI, wgpu, winit, pen input, iPad shell, web target |
| `docs/research/gpui-wgpu-embedding.md` | hosting the wgpu canvas in GPUI on Windows (M3), canvas latency, pen input on Windows, `spikes/gpui-wgpu` |
| `docs/research/interface-baseline.md` | **after each step of M25**, comparing the speed of the interface of two builds (`scripts/measure.sh`), today's numbers, `web/test/measure*.js`, `tests/automation/times.rs` |
| `docs/research/text-crdt.md` | M6 per-character text merging, Automerge vs Loro vs Yrs measurements |
| `docs/research/tooling-legal-naming.md` | xtool/iOS builds, legal basis, the name, latency figures |
| `docs/research/pdf-rendering.md` | rendering PDF pages (M5), choosing a PDF library (hayro vs PDFium, licenses, wasm/iOS), page text, matching pages when a PDF is replaced |
| `docs/superpowers/specs/2026-12-04-m8-web-design.md` | the web viewer (`crates/oxnote-web`, `web/`, the browser test `web/test`), wasm builds and download size |
| `docs/superpowers/specs/`, `docs/superpowers/plans/` | starting or executing a milestone (`YYYY-MM-DD-mN-<slug>-design.md`, `YYYY-MM-DD-mN-<slug>.md`, linked from the milestone file); `specs/2026-12-04-m2-store-design.md` for anything in `oxnote-store`, the notebook folder format or sync |
| `docs/superpowers/specs/2026-12-04-m4-editor-design.md` | touching `oxnote-ink` or `oxnote-editor` (stroke building, smoothing measurements, hit testing, undo, text boxes), wet ink or editing in the canvas or desktop |
| `docs/superpowers/milestones/m18-pen-ux.md` (M18-13, M18-14) | a shortcut, a tooltip, the pen's buttons: `shortcuts.rs`, `tool_keys.rs`, `pen.rs` in `oxnote-editor` (cases in its `contracts/`), `hint.rs` in `oxnote-ui` |
| `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md` | touching sync status (`SyncStatus`, `oxnote status`, the desktop and web sync panels), partially synced folders, unreadable files, cloud placeholders, conflict reporting, edits paused while this device's log is unreadable |
| `docs/superpowers/specs/2026-12-22-m12-sync-follow-ups-design.md` | touching the device id, `Installation`, own-log records or the writer lock, conflict copies of segments, device id clashes, files that come late, what a refresh reads of the folder |
| `docs/superpowers/specs/2026-12-23-m12-text-format-design.md` | touching `oxnote-store/src/text`, how text merges, a new text style or paragraph field, inline objects or comments in text |
| `docs/superpowers/specs/2026-12-30-m20-motion-and-hints-design.md` | **any change to the interface**: an animation, icon, tooltip, context menu, toggle, on every platform |
| `docs/superpowers/specs/2026-12-30-m25-one-interface-design.md` (and the decision list beside it) | **any change to the interface**: what the shared code decides and what a platform draws, layout at every size, language of the web layer, speed limits, before adding a decision to a shell |
| `docs/superpowers/specs/2026-12-29-m21-languages-design.md` | adding or changing any text of the interface, a language, plurals, `oxnote-i18n` |
| `docs/superpowers/specs/2026-12-04-m5-pdf-design.md` | touching `oxnote-pdf`, PDF insert/replace/delete in the editor, PDF annotation layers, rendering PDF pages in the canvas (integration plan) |
| `testdata/README.md` | adding or fetching OneNote sample files |

## Workflow

- **superpowers** plugin at project scope (local `.claude/settings.json`, gitignored): brainstorming -> spec `docs/superpowers/specs/YYYY-MM-DD-mN-<slug>-design.md` -> writing-plans -> plan `docs/superpowers/plans/YYYY-MM-DD-mN-<slug>.md` -> subagent-driven-development, one plan per milestone; status and items in `docs/superpowers/milestones/mN-<slug>.md` (and the milestone's row in `docs/superpowers/roadmap.md`), updated in the commit that changes them. Use subagent-driven-development, not executing-plans: the supervisor only coordinates (reads plan, spec and subagent reports, never source, full diffs or test logs) and reviews follow the rule below. Keep a milestone to 5-10 tasks so one fresh session can run it.
- **Pace** (user 2026-12-31, on trial, how to judge it: decision of that date below):
  - Every step of a milestone ships something a user sees or can use, in less than half a day of work. Groundwork (tests,
    tools, moves) comes with the first step that needs it, not as a step of its own.
  - One independent review for each step of a milestone, at its end. A task gets one of its own only if it touches
    storage, sync, ink or a file format. Only what is wrong for a user or loses data holds a step up; the rest goes into
    the milestone as an item. The author's repairs are not reviewed again, but for those four.
  - Only the regression test of a bug fix has to be seen failing without the fix. Other tests need no such proof.
  - A review or a check that finds nothing new is not repeated. An open check on a device does not hold up the next step.
- Dependencies: since 2026-12-29 (user) agents may add what they need once they have reasoned that it is the best fit
  (compared with doing without and with the alternatives, licence, upkeep, size measured); the reason goes into the spec
  and the user is told. Approved before that: onenote_parser, serde, serde_json, clap, uuid, thiserror, anyhow; for M3 (user 2026-12-04): wgpu, bytemuck, pollster, glyphon or cosmic-text, image, GPUI + gpui_platform (git), windows, raw-window-handle; for M5 (user 2026-12-04): hayro (PDF rendering; raises MSRV to 1.92); for M8 (user 2026-12-04): wasm-bindgen, web-sys, wasm-bindgen-futures (web viewer). For M6 (user 2026-12-04): yrs (per-character text merge in text blocks). Test tooling only (not shipped): OfficeIMO.OneNote in `tools/onenote-harness`, `insta` (dev), `libfuzzer-sys` (`fuzz/`), Playwright (`web/test`, browser smoke test; user 2026-12-04) (user 2026-12-03: "add all best practice tests"). Build tooling only: binaryen `wasm-opt` (user 2026-12-05; measured, not in the build, see `specs/2026-12-04-m8-web-design.md`). uuid's `js` feature on wasm32 only. For M21 (user 2026-12-29): fluent-syntax (build only), sys-locale (desktop).
- **No change may worsen performance** of the pen, the canvas, scrolling or loading (user 2026-12-22, narrowed by the user
  2026-12-31): frame rate and input delay never get worse there, in no case, also not as the price of a feature or a fix.
  A change to one of them ships with before and after numbers for what it touches (small and large page); one that makes
  a case slower is not merged until that is fixed. The rest of the interface (panels, menus, lists, settings) is measured
  once for each milestone with `scripts/measure.sh`, and what got slower is repaired before the milestone closes. Compare two builds interleaved with
  `cargo run --release -p oxnote-canvas --example bench -- --matrix [--quick] --against <base bench>`, on a quiet
  machine: with `--quick` about 9 minutes, large pages only; the small pages need the run without `--quick` (give `small`
  as filter: about 6 minutes). `-- --matrix --quick` alone times one build in 40 s. Memory is a guideline, not a
  ceiling: the 300 MB of M14 is an orientation. Decide for each cache what is loaded and kept, when, why and until when,
  and do not hog memory, above all on weak machines; never save it at the cost of speed. Rules for input and painting:
  `docs/superpowers/milestones/m19-responsiveness.md`.
- **Keep tests current with every change** (user 2026-12-03): a change ships with its tests, and fixing a known gap removes its `tools/onenote-harness/known-failures.json` entry in the same commit. `.one` interfaces are tested by `tools/onenote-harness`: every change to the importer or a `.one` writer runs `dotnet run -- run` there; new features get a case in `cases/`, and on Windows `--onenote` checks them against real OneNote. CI: `.github/workflows/ci.yml` (hosted: fmt, clippy, tests on 3 OS, MSRV, wasm32, cargo-deny, harness fast tier, the `gate` job), `coverage.yml` (manual, for information), `audit.yml` (daily: advisories, `cargo xtask pins` for git-pinned crates; a new git pin needs a `[workspace.metadata.git-pins.reviewed]` entry), `fuzz.yml` (weekly), `onenote.yml` (self-hosted OneNote runner, manual), `release.yml` (manual release zips, SHA256SUMS, provenance; README "Release builds"). Test map: README "Tests and CI". New parsing code gets a fuzz target; a new sample gets a probe snapshot.
- **Run `cargo xtask check` before every commit** (user 2026-12-31): the text checks, tests of the crates the change
  touches and clippy of all that use them. It is never left out: code that did not even compile once reached CI without
  it. Beside it run the browser parts or desktop tests of what you changed, by name. **CI runs everything**: code goes to
  `main` over a branch whose run is green (`gh workflow run ci.yml --ref <branch>`), prose directly. Do not repeat the
  whole suite locally (`cargo xtask ci`); use it when CI is not reachable or to look into a failure. Opt-in git hooks: `cargo xtask hooks` (`pre-commit` runs fmt, text, private names; `commit-msg` checks the Conventional Commits subject and private names in the message). Private-name patterns come from the gitignored `.private-names` or env `OXNOTE_PRIVATE_NAMES`, never from the repo.
- **Push every commit right away** (user 2026-12-03).
- Commits: Conventional Commits subject and a model-specific `Co-Authored-By:` trailer. Omit session IDs for every provider.
- Style: `.editorconfig` + `rustfmt.toml` (2 spaces, 120 columns), no em dashes, minimal comments.

## Decisions

- (2026-12-21) The canvas uses wgpu 31. glyphon 0.12.0 on crates.io requires wgpu 30 and shares `Device` and `RenderPass` types with the canvas, so it is pinned to its merged upstream wgpu 31 port until a release ships; then back to crates.io and drop its `deny.toml` git allowance. GPUI keeps its own git wgpu 30 until a Zed repin.
- (2026-12-06) Milestones and work items live in the repo, not in GitHub milestones or issues (since 2026-12-05): agents read and update them with the code in one commit, and every machine sees the same state with the checkout. One file per milestone (`docs/superpowers/milestones/mN-<slug>.md`) plus a short index (`docs/superpowers/roadmap.md`): the single roadmap file grew to 545 lines with milestones out of order, and per-milestone files keep each session's read small. Specs and plans use the superpowers skills' names (`specs/YYYY-MM-DD-mN-<slug>-design.md`, `plans/YYYY-MM-DD-mN-<slug>.md`, dated by first commit), so spec, plan and milestone file pair up by slug.
- (2026-12-03) Name `oxnote`. Free on crates.io, npm, PyPI, App Store; GitHub user `oxnote` and oxnote.com are taken (unrelated); trademarks unchecked.
- (2026-12-03) Architecture: Rust core + own wgpu canvas behind a `GpuBackend` trait, GPUI desktop shell, native SwiftUI iPad shell. GPUI renders with Metal (macOS) / D3D11 (Windows) / wgpu (Linux), so embedding the wgpu canvas needs an early prototype (M3); GPUI has no pen tilt, so pen input comes from native hooks or winit 0.31 `TabletTool`; GPUI has a web target (`gpui_web`); crates.io `gpui` was stale, so Zed is pinned by git commit; 0.3.0 with `gpui_platform` came out 2026-12-09, moving to it is M11-7.
- (2026-12-03) PDFs are one document asset with page references, not stacked images (1000-page lecture PDFs, selected pages replaced during the semester, page ranges deleted). Model support in M1 (`replace_asset`, `retain_pages`), UI in M5.
- (2026-12-03) Importer builds on `onenote_parser`, **not an own parser**: it is maintained, takes outside fixes within weeks, and is about 18.7k lines incl. reverse-engineered ink. On crates.io release 2.1.1 since 2026-12-08 (it has the fixes of the earlier upstream git pin plus the fuzz-found overflow fix). An upstream git commit may be pinned again (`Cargo.toml`, plus a `deny.toml` allow-git entry) to get a fix before a release; the pin moves on purpose, back to crates.io once a release has it. While our own upstream PR is open, the pin may also be that PR's commit on the `anweisen/onenote.rs` fork (user 2026-12-08; since M15-1 the ink pressure and stroke flags PR); with several of our PRs open, a merge of their heads with no code changes (at most regenerated test snapshots) on the fork branch `oxnote-pin` (2026-12-09, M15-5: ink dimensions plus page backgrounds); back to upstream or crates.io once they are merged or released. Our fixes go upstream as PRs; a fork only if upstream stalls on something urgent; an own parser only if upstream stops merging for months or cannot expose something we need (ink pressure). All OneNote code stays in `oxnote-import-one`. It reads both packagings (desktop revision store and OneDrive FSSHTTPB, detected per file by the GUID at offset 48) and `.onepkg` (feature `onepkg`, not enabled yet). It does not load external `<file>` attachments (`<section>_onefiles/*.onebin`): oxnote needs its own resolver. The web target has no file system: `onenote_parser` is used without default features, `native-fs` only on Unix/Windows, and notebooks come from an in-memory `MemoryFiles` set (`import_files`, 2026-12-04). MS-FSSHTTPB is not under the Open Specifications Promise (MS-ONE and MS-ONESTORE are).
- (2026-12-03) MSRV 1.88 (let chains; CI caught the old 1.85 claim); 1.89 since 2026-12-04 (cosmic-text 0.19, needed by glyphon 0.12 for wgpu 30); 1.92 since 2026-12-04 (hayro, M5); 1.95 since 2026-12-05 (yrs 0.28 uses `if let` guards; 1.93 and 1.94 fail, checked). `cargo-deny` enforces dependency licenses (`deny.toml`).
- (2026-12-03) License: `MIT OR Apache-2.0` (Rust convention, permissive, Apache adds a patent grant). New dependencies must be compatible; MPL-2.0 (onenote_parser) is fine as a dependency.
- (2026-12-03) Sync is decentralized and self-hostable, no oxnote server or account: notebooks live in a plain folder that any sync tool can carry (OneDrive, iCloud Drive, Nextcloud, Syncthing, network share). Sync clients do not merge files, so each device writes only its own append-only operation logs and assets are immutable files named by hash; every device merges all logs (CRDT on stable IDs). This constrains the M2 store layout. A self-hosted relay may come later but is never required.
- (2026-12-04) **Storage format: own folder format, `.one` is import-only** (M2). Rule was: native/hybrid only if `.one` writing passes on 3 real notebooks without repair or data loss. It cannot: the only open writer (OfficeIMO) crashes OneNote on tables, loses image + ink, breaks re-saved notebooks and refuses to re-save a real one; an own writer means MS-ONESTORE + FSSHTTPB writing; Graph cannot create ink; OneNote has no PDF-document or anchor concept. Evidence: `docs/research/onenote-write-experiments.md`. Layout, op log and merge rules: `docs/superpowers/specs/2026-12-04-m2-store-design.md` (per-device append-only JSONL logs, hash-named assets, replay in Lamport order = deterministic LWW; per-character text merge deferred to M6).

- (2026-12-04) M3 canvas host: on Windows a child HWND with its own wgpu DX12 Mailbox surface (20 ms p50 input to present, same as no GPUI; GPUI overlays cut out with `SetWindowRgn`; since 2026-12-22 the surface is monitor-sized on a DirectComposition visual and never resized with the window, M10-19), elsewhere offscreen render + readback into a GPUI image. Evidence `docs/research/gpui-wgpu-embedding.md`, plan `docs/superpowers/specs/2026-12-04-m3-viewer-design.md`.
- (2026-12-04) Canvas text: glyphon (cosmic-text 0.19) on wgpu 31 since 2026-12-21 (wgpu 30 before); bundled fallback fonts Noto Sans and, for equations, Noto Sans Math (OFL 1.1, font files only, so no effect on the crate license; `cargo deny` does not see assets). Golden tests run on Mesa llvmpipe only (deterministic software rasterizer, CI Linux), with `system_fonts: false`.
- (2026-12-04) M5 PDFs: pages stacked on one oxnote page; strokes on a PDF page go to an ink layer anchored to that page; removed or deleted pages move to `PdfDocument.removed` (hidden, never deleted); replace signatures are recomputed from both assets, not stored; `oxnote-pdf` wraps hayro behind `PdfBackend`. Spec `docs/superpowers/specs/2026-12-04-m5-pdf-design.md`.

- (2026-12-05) Page title and created date are drawn by the canvas as a OneNote-style header (title, rule, date), not imported as a text block: no duplicate of `Page::title` in the model and it works for every page. Not editable yet. Date like OneNote (user 2026-12-07, M9-5, revised 2026-12-08): the long date in the system language with the time set apart, formatted by the host (Windows `GetDateFormatEx`/`GetTimeFormatEx`, web `toLocaleDateString`/`toLocaleTimeString`); Linux, macOS, `oxnote render` and goldens: English in UTC ("Tuesday, 16 September 2025", "14:05"), no new dependency. Pages open at 100 % (OneNote's 100 %), Fit width is a button. Untitled pages keep an empty title in the model; lists and exports show "Untitled". Numbers: `specs/2026-12-04-m3-viewer-design.md` (page header).
- (2026-12-05) M6 sync status: unreadable files and iCloud placeholders never fail open (skipped, reported, retried on refresh); edits pause while this device's own log cannot be read (`Store::writable()`). Conflicts are reported, not changed: the log envelope gets an optional `seen` map (highest seq applied per other device, written once per change), format stays 1, older logs fall back to the Lamport rule; kinds `overwritten`, `delete_won`, `text_merged`, `text_replaced` (M12-2). Spec `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md`.
- (2026-12-04) M6 text merging: Yrs (`yrs` 0.28, user-approved) per text block, carried as `text_update` ops in the own log; structure, ink, assets and PDFs stay on the own op log. Since M12-7 (2026-12-23, folder format 4 since M12-9: each text has an id that its updates name) the document is one plain string with styles and paragraph fields as marks in it, without Yrs formatting: `docs/superpowers/specs/2026-12-23-m12-text-format-design.md`. Measurements: `docs/research/text-crdt.md`; rules: `docs/superpowers/specs/2026-12-04-m2-store-design.md` (conflict rules).
- (2026-12-08) Page background lines (M9-2) all pass through (36, 17.25) pt from the page top-left, and the margin line is at x = 36 pt: measured in OneNote, not stored in `.one`, so they are canvas constants (`oxnote-canvas/src/background.rs`), not model fields. Model: `oxnote_core::PageBackground`, JSON in `docs/superpowers/specs/2026-12-04-m2-store-design.md`; import is M15-5.
- (2026-12-08) Ink coverage (M9-3) is a hybrid: ink under 2 px on screen or translucent is covered once per stroke (fragment shader checks up to 8 neighbouring segments in the instance buffer bound as storage, on WebGL2 in a texture that holds the instances instead, since 2026-12-29); wider opaque ink blends every segment. Budget <= 10 % at 100 % zoom; full-page cost is M10-4. Detail: `docs/superpowers/milestones/m9-import-fidelity.md` (M9-3).
- (2026-12-21) Pressure curve constants are OneNote oracle measurements, not tuning knobs (M15-3): a point is `width * (0.25 + 1.5 p)` wide (`PRESSURE_FLOOR`, `PRESSURE_PEAK` in `oxnote-ink/src/style.rs`, linear), no pressure is the nominal width, a dot is `2 * radius` like a segment end, and OneNote never scales the pen width with a resized drawing (M15-2). Change them only with a new oracle measurement; numbers in `docs/superpowers/milestones/m15-ink-fidelity.md`.
- (2026-12-21) M15-6 stores the diameter of each point relative to stroke width. Sources resolve `width_factor` once. Rendering, export, bounds and hits use `point_factor`. Keep the legacy response frozen for unresolved points, even when changing pen presets. Snapshot format 5 rebuilds older caches.

- (2026-12-25) Strokes written here are curves (M18-8): `fit` stores the points for the spline through them, not for lines
  between them, and `oxnote_core::curve` is the only definition of a stroke's shape (canvas, bounds, hits, eraser,
  SVG); wet ink is that curve through all samples.
  A bent piece is one instance, evaluated in the shader; do not cut curves into lines on the CPU (2.5 times the
  instances for the same look at 400 %). Changing the shape or its constants there moves all stored ink.
- (2026-12-22) Breaking changes are allowed, the storage format included, until real oxnote notebooks exist (user): prefer the simple current format over readers for old ones. Test notebooks are imported again. A break still bumps the format number, so old files are refused with a clear message instead of being misread.
- (2026-12-22) Pen settings (M16-2) are device settings, not notebook data: one `oxnote_editor::Settings` for desktop (`settings.json` beside the device id) and web (`localStorage`), colours stored by preset name. The pressure response is applied once, when a point is made (`Response::factor`, rounded to the stored grid), never at render time. Presets and responses: `docs/superpowers/specs/2026-12-21-m16-canvas-follow-ups-design.md`.

- (2026-12-22) A device id belongs to one installation as long as its log is what that installation wrote (M12-1): stores
  for writing are opened with an `Installation` (`Store::open_as`), which holds the id, the records of the own logs and the
  writer lock; call `Store::end_session` after the last edit, or it counts as a crash. `Store::open(device)` is for tests
  and `--device`. Rules and limits: `docs/superpowers/specs/2026-12-22-m12-sync-follow-ups-design.md`.
- (2026-12-24) A deleted block is hidden, not gone (M12-14): it keeps its id and content and every op still applies to
  it, undo writes `restore_block`, and the highest `turn` in the logs decides whether it is there. Never copy a block
  under a new id to bring it back: two devices would make two. Pages, sections and groups still end with their delete.
- (2026-12-29) One implementation (user): logic exists once, in the shared Rust crates. A second one is allowed only if
  the shared one is measurably too slow there, or a platform needs another way that does not fit; the reason and the
  number stand beside it and in the list of M11-8. A shell is an adapter: it turns what the system reports into the
  shared events, and draws what the shared code says. It does not decide what an event means (which button erases, what a
  key does, which menu entries exist, when a gesture ends). Agents move such code on their own when they meet it, as
  long as every platform behaves the same and none gets slower.
- (2026-12-30) M25: the interface is decided once in Rust (`oxnote-ui`), HTML draws it on the web, GPUI on the desktop; the
  web layer is strict TypeScript without a framework, file by file as each is rewritten. **No architecture here is fixed**
  (user): what turns out better, with numbers, replaces it. Looked at again every three months and with each GPUI update.
- (2026-12-31) Faster steps, on trial (user): `cargo xtask check` before a commit and everything on CI, one review for each
  step, speed of panels and menus once for each milestone, red proofs for bug fixes only, no steps of groundwork alone, CI
  split further. Looked at again when M25-2 closes: hours from the start of a step to `main`, minutes of a CI run, runs on
  `main` that are not green, and bugs found after the merge that the old checks would have found. Worse in quality
  without being clearly faster: revert the commits of `git log --grep 'on trial'`, each stands alone.
- (2026-12-29) A fix or feature on one platform names every other one in the milestone (user): done, not affected (why), or
  an open item of its own. What a system does not report is measured there, with the raw events, before it is written
  down as a limit.

## Gotchas

- `onenote_parser` rejects sections whose outline elements lack an original author (OfficeIMO writes none; OneNote accepts them). Release 2.1.0 also failed on 4 of 7 real sections ("Unexpected end of file", unknown node types `0x2a5`, `0x2`); upstream `0f4c841` fixes all 4 (2026-12-03, in 2.1.1). Its upstream CI: insta debug snapshots, MSRV/stable/beta/nightly, wasm32 lib build, Windows job, cargo-deny, large samples in Git LFS; since 2.1.1 no-panic clippy lints and recursion limits, and its own cargo-fuzz targets on master. 2.1.1 adds a warning when a text node is referenced more than once (no content change on the private samples).
- Ink from `onenote_parser` (pinned fork commit, M15-1) has x/y and normalised pressure per point plus the stroke flags (fit-to-curve, ignore-pressure, anti-aliased, raster operation); tilt is parser-only and there is no timing. The parser reports pressure even when ignore-pressure is set: the importer drops it then. Strokes are page-relative when the ink container offset is 0 (most pages, incl. private samples) and container-relative otherwise (fetched Joplin `desktop_missing_ink.one`, `scaled_ink.one`, a recycle-bin section); the importer places the block at offset + stroke bounds either way.
- `onenote_parser` parses `IsLayoutSizeSetByUser` (`0x08001CBD`) in `image_node.rs` but does not expose it on `Image`, so user-resized printouts cannot be told apart from unresized ones yet (M15-4).
- Some `.onetoc2` files list no readable sections; the importer then reads the section files next to them and warns.
- wasm32-unknown-unknown aborts on panic, so `guarded` (catch_unwind around `onenote_parser`) only protects native builds; a parser panic on the web takes the module down. Known crash inputs live in `fuzz/regressions/` and must import without a panic (test `crash_seeds_return_errors`, browser test).
- (2026-12-08) Adding an op or a field that affects replay needs a `SNAPSHOT_FORMAT` bump (`oxnote-store/src/store.rs`): an older reader skips what it does not know while building its snapshot, and without the bump a newer reader trusts that snapshot and loses the data. The test `snapshot_format_reviewed_for_every_op_and_field` fails when `Op`, `Stroke` or `InkPoint` changes until its list is updated.
