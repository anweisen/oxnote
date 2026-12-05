# oxnote

Repo-level guide for agents. Only facts about the code and the project's decisions live here; machine setup, work in progress and session notes live outside the repo.

## Overview

GPU-accelerated handwriting + text note app in Rust, replacing OneNote. OneNote-style notebooks -> sections -> infinite free-form pages; handwriting first; reads existing OneNote notebooks. Desktop first (Windows, Linux, macOS), later iPad (native SwiftUI shell), web (WASM), Android optional. One shared Rust core and canvas, thin per-platform shells, maintained largely by AI agents.

Roadmap, milestones and work items (bugs, requests, follow-ups): `docs/superpowers/roadmap.md`. No external issue tracker.

## Files

| File | Read when |
|---|---|
| `README.md` | building, crate layout, CLI usage |
| `docs/superpowers/roadmap.md` | starting a session, picking or finishing work, a user report or new bug to record, closing a milestone |
| `docs/research/onenote-format.md` | touching the importer, OneNote packaging, onenote_parser, PDF printouts, storage-format decision |
| `docs/research/onenote-wayback.md` | export back to OneNote, Microsoft Graph, storage-format decision |
| `docs/research/onenote-write-experiments.md` | storage-format decision, writing `.one`, OfficeIMO, OneNote compatibility results |
| `tools/onenote-harness/README.md` | testing anything that reads or writes `.one` (importer, export), the probe format, running OneNote as oracle |
| `docs/research/ui-rendering.md` | GPUI, wgpu, winit, pen input, iPad shell, web target |
| `docs/research/gpui-wgpu-embedding.md` | hosting the wgpu canvas in GPUI on Windows (M3), canvas latency, pen input on Windows, `spikes/gpui-wgpu` |
| `docs/research/text-crdt.md` | M6 per-character text merging, Automerge vs Loro vs Yrs measurements |
| `docs/research/tooling-legal-naming.md` | xtool/iOS builds, legal basis, the name, latency figures |
| `docs/research/pdf-rendering.md` | rendering PDF pages (M5), choosing a PDF library (hayro vs PDFium, licenses, wasm/iOS), page text, matching pages when a PDF is replaced |
| `docs/superpowers/specs/m8-web.md` | the web viewer (`crates/oxnote-web`, `web/`, the browser test `web/test`), wasm builds and download size |
| `docs/superpowers/specs/`, `docs/superpowers/plans/` | starting or executing a milestone; `specs/m2-store.md` for anything in `oxnote-store`, the notebook folder format or sync |
| `docs/superpowers/specs/m4-editor.md` | touching `oxnote-ink` or `oxnote-editor` (stroke building, smoothing measurements, hit testing, undo, text boxes), wet ink or editing in the canvas or desktop |
| `docs/superpowers/specs/m6-sync-status.md` | touching sync status (`SyncStatus`, `oxnote status`, the desktop and web sync panels), partially synced folders, unreadable files, cloud placeholders, conflict reporting, edits paused while this device's log is unreadable |
| `docs/superpowers/specs/m5-pdf.md` | touching `oxnote-pdf`, PDF insert/replace/delete in the editor, PDF annotation layers, rendering PDF pages in the canvas (integration plan) |
| `testdata/README.md` | adding or fetching OneNote sample files |

## Workflow

- **superpowers** plugin at project scope (local `.claude/settings.json`, gitignored): brainstorming -> spec in `docs/superpowers/specs/` -> writing-plans -> subagent-driven-development, one plan per milestone; status and items in `docs/superpowers/roadmap.md`, updated in the commit that changes them. Use subagent-driven-development, not executing-plans: the supervisor only coordinates (reads plan, spec and subagent reports, never source, full diffs or test logs) and implementers run on Opus. Keep a milestone to 5-10 tasks so one fresh session can run it.
- Dependencies need the user's OK. Approved: onenote_parser, serde, serde_json, clap, uuid, thiserror, anyhow; for M3 (user 2026-12-04): wgpu, bytemuck, pollster, glyphon or cosmic-text, image, GPUI + gpui_platform (git), windows, raw-window-handle; for M5 (user 2026-12-04): hayro (PDF rendering; raises MSRV to 1.92); for M8 (user 2026-12-04): wasm-bindgen, web-sys, wasm-bindgen-futures (web viewer). For M6 (user 2026-12-04): yrs (per-character text merge in text blocks). Test tooling only (not shipped): OfficeIMO.OneNote in `tools/onenote-harness`, `insta` (dev), `libfuzzer-sys` (`fuzz/`), Playwright (`web/test`, browser smoke test; user 2026-12-04) (user 2026-12-03: "add all best practice tests"). Build tooling only: binaryen `wasm-opt` (user 2026-12-05; measured, not in the build, see `specs/m8-web.md`). uuid's `js` feature on wasm32 only.
- **Keep tests current with every change** (user 2026-12-03): a change ships with its tests, and fixing a known gap removes its `tools/onenote-harness/known-failures.json` entry in the same commit. `.one` interfaces are tested by `tools/onenote-harness`: every change to the importer or a `.one` writer runs `dotnet run -- run` there; new features get a case in `cases/`, and on Windows `--onenote` checks them against real OneNote. CI: `.github/workflows/ci.yml` (hosted: fmt, clippy, tests on 3 OS, MSRV, wasm32, cargo-deny, harness fast tier), `fuzz.yml` (weekly), `onenote.yml` (self-hosted OneNote runner, manual). Test map: README "Tests and CI". New parsing code gets a fuzz target; a new sample gets a probe snapshot.
- **Push every commit right away** (user 2026-12-03).
- Commits: Conventional Commits, subject line, then the `Co-Authored-By:` and `Claude-Session:` trailers from the session's attribution guidance (user 2026-12-03; earlier commits were rewritten to carry them).
- Style: `.editorconfig` + `rustfmt.toml` (2 spaces, 120 columns), no em dashes, minimal comments.

## Decisions

- (2026-12-05) Milestones and work items live in `docs/superpowers/roadmap.md`, not in GitHub milestones or issues: agents read and update them with the code in one commit, and every machine sees the same state with the checkout.
- (2026-12-03) Name `oxnote`. Free on crates.io, npm, PyPI, App Store; GitHub user `oxnote` and oxnote.com are taken (unrelated); trademarks unchecked.
- (2026-12-03) Architecture: Rust core + own wgpu canvas behind a `GpuBackend` trait, GPUI desktop shell, native SwiftUI iPad shell. GPUI renders with Metal (macOS) / D3D11 (Windows) / wgpu (Linux), so embedding the wgpu canvas needs an early prototype (M3); GPUI has no pen tilt, so pen input comes from native hooks or winit 0.31 `TabletTool`; GPUI has a web target (`gpui_web`); crates.io `gpui` is stale, pin Zed by git commit.
- (2026-12-03) PDFs are one document asset with page references, not stacked images (1000-page lecture PDFs, selected pages replaced during the semester, page ranges deleted). Model support in M1 (`replace_asset`, `retain_pages`), UI in M5.
- (2026-12-03) Importer builds on `onenote_parser`, **not an own parser**: it is maintained, takes outside fixes within weeks, and is about 18.7k lines incl. reverse-engineered ink. Pinned to an upstream git commit (`Cargo.toml`, `deny.toml` allow-git) to get fixes before releases; the pin moves on purpose, back to crates.io once a release has them. Our fixes go upstream as PRs; a fork only if upstream stalls on something urgent; an own parser only if upstream stops merging for months or cannot expose something we need (ink pressure). All OneNote code stays in `oxnote-import-one`. It reads both packagings (desktop revision store and OneDrive FSSHTTPB, detected per file by the GUID at offset 48) and `.onepkg` (feature `onepkg`, not enabled yet). It does not load external `<file>` attachments (`<section>_onefiles/*.onebin`): oxnote needs its own resolver. The web target has no file system: `onenote_parser` is used without default features, `native-fs` only on Unix/Windows, and notebooks come from an in-memory `MemoryFiles` set (`import_files`, 2026-12-04). MS-FSSHTTPB is not under the Open Specifications Promise (MS-ONE and MS-ONESTORE are).
- (2026-12-03) MSRV 1.88 (let chains; CI caught the old 1.85 claim); 1.89 since 2026-12-04 (cosmic-text 0.19, needed by glyphon 0.12 for wgpu 30); 1.92 since 2026-12-04 (hayro, M5); 1.95 since 2026-12-05 (yrs 0.28 uses `if let` guards; 1.93 and 1.94 fail, checked). `cargo-deny` enforces dependency licenses (`deny.toml`).
- (2026-12-03) License: `MIT OR Apache-2.0` (Rust convention, permissive, Apache adds a patent grant). New dependencies must be compatible; MPL-2.0 (onenote_parser) is fine as a dependency.
- (2026-12-03) Sync is decentralized and self-hostable, no oxnote server or account: notebooks live in a plain folder that any sync tool can carry (OneDrive, iCloud Drive, Nextcloud, Syncthing, network share). Sync clients do not merge files, so each device writes only its own append-only operation logs and assets are immutable files named by hash; every device merges all logs (CRDT on stable IDs). This constrains the M2 store layout. A self-hosted relay may come later but is never required.
- (2026-12-04) **Storage format: own folder format, `.one` is import-only** (M2). Rule was: native/hybrid only if `.one` writing passes on 3 real notebooks without repair or data loss. It cannot: the only open writer (OfficeIMO) crashes OneNote on tables, loses image + ink, breaks re-saved notebooks and refuses to re-save a real one; an own writer means MS-ONESTORE + FSSHTTPB writing; Graph cannot create ink; OneNote has no PDF-document or anchor concept. Evidence: `docs/research/onenote-write-experiments.md`. Layout, op log and merge rules: `docs/superpowers/specs/m2-store.md` (per-device append-only JSONL logs, hash-named assets, replay in Lamport order = deterministic LWW; per-character text merge deferred to M6).

- (2026-12-04) M3 canvas host: on Windows a child HWND with its own wgpu DX12 Mailbox surface (20 ms p50 input to present, same as no GPUI; GPUI overlays cut out with `SetWindowRgn`), elsewhere offscreen render + readback into a GPUI image. Evidence `docs/research/gpui-wgpu-embedding.md`, plan `docs/superpowers/specs/m3-viewer.md`.
- (2026-12-04) Canvas text: glyphon 0.12 (cosmic-text 0.19) on wgpu 30; bundled fallback fonts Noto Sans and, for equations, Noto Sans Math (OFL 1.1, font files only, so no effect on the crate license; `cargo deny` does not see assets). Golden tests run on Mesa llvmpipe only (deterministic software rasterizer, CI Linux), with `system_fonts: false`.
- (2026-12-04) M5 PDFs: pages stacked on one oxnote page; strokes on a PDF page go to an ink layer anchored to that page; removed or deleted pages move to `PdfDocument.removed` (hidden, never deleted); replace signatures are recomputed from both assets, not stored; `oxnote-pdf` wraps hayro behind `PdfBackend`. Spec `docs/superpowers/specs/m5-pdf.md`.

- (2026-12-05) Page title and created date are drawn by the canvas as a OneNote-style header (title, rule, date), not imported as a text block: no duplicate of `Page::title` in the model and it works for every page. Not editable yet; date `YYYY-MM-DD HH:MM` in the host's time zone (UTC on Linux, macOS and `oxnote render` for now). Untitled pages keep an empty title in the model; lists and exports show "Untitled". Numbers: `specs/m3-viewer.md` (page header).
- (2026-12-05) M6 sync status: unreadable files and iCloud placeholders never fail open (skipped, reported, retried on refresh); edits pause while this device's own log cannot be read (`Store::writable()`). Conflicts are reported, not changed: the log envelope gets an optional `seen` map (highest seq applied per other device, written once per change), format stays 1, older logs fall back to the Lamport rule; kinds `overwritten`, `delete_won`, `text_merged`. Spec `docs/superpowers/specs/m6-sync-status.md`.
- (2026-12-04) M6 text merging: Yrs (`yrs` 0.28, user-approved) per text block, carried as `text_update` ops in the own log; structure, ink, assets and PDFs stay on the own op log. Measurements: `docs/research/text-crdt.md`; rules: `docs/superpowers/specs/m2-store.md` (conflict rules).

## Gotchas

- `onenote_parser` rejects sections whose outline elements lack an original author (OfficeIMO writes none; OneNote accepts them). Release 2.1.0 also failed on 4 of 7 real sections ("Unexpected end of file", unknown node types `0x2a5`, `0x2`); upstream `0f4c841` fixes all 4 (2026-12-03). Its upstream CI: insta debug snapshots, MSRV/stable/beta/nightly, wasm32 lib build, Windows job, cargo-deny, large samples in Git LFS; no fuzzing.
- Ink from `onenote_parser` has only x/y per point (no pressure, tilt, timing). Strokes are page-relative when the ink container offset is 0 (most pages, incl. private samples) and container-relative otherwise (fetched Joplin `desktop_missing_ink.one`, `scaled_ink.one`, a recycle-bin section); the importer places the block at offset + stroke bounds either way.
- Some `.onetoc2` files list no readable sections; the importer then reads the section files next to them and warns.
- wasm32-unknown-unknown aborts on panic, so `guarded` (catch_unwind around `onenote_parser`) only protects native builds; a parser panic on the web takes the module down.
