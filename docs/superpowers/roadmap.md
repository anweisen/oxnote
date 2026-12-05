# oxnote roadmap

The single source for milestones and work items (bugs, feature requests, follow-ups). There is no external issue
tracker: read this file instead, and change it in the same commit as the work.

## How to use this file

- **Milestone** = a goal of 5-10 plan tasks that one fresh supervisor session can finish. Flow per milestone:
  brainstorming -> `specs/mN-<topic>.md` -> writing-plans -> `plans/mN-<topic>.md` ->
  subagent-driven-development (see `CLAUDE.md`, Workflow). A milestone whose open items do not fit 10 tasks is split.
- **Item** = one problem or request, id `MN-K` (milestone N, running number K, never reused). Each item states the
  problem, the expected behaviour and how it is verified. Items are added when found (user feedback, review findings
  worth tracking, gaps noticed while working), under the milestone they belong to.
- **Item status:** `open`, `in progress`, `needs check` (code on `main`, waits for a check only a person or a
  particular machine can do, named in the item), `done (<commit>)`, `dropped (<reason>)`.
- **Commits** that work on an item name it at the end of the subject: `fix(import-one): ... (M9-1)`.
- **Closing a milestone:** every item `done` or `dropped` (or moved to a later milestone, with a note), final
  whole-branch review clean, CI green on the closing commit. Then set its status line to `closed YYYY-MM-DD` and
  write the result in 1-3 lines. Detail stays in the spec.
- Keep closed milestones short; the specs and git history hold the rest. Never put machine names, account names or
  the user's notebook names here (private samples are P1, P2 as in `docs/research/onenote-write-experiments.md`).

## Overview

| Milestone | Status | Spec / plan |
|---|---|---|
| M1 OneNote importer + CLI | closed 2026-12-03 | (before the spec workflow) |
| M2 Storage format + store | closed 2026-12-04 | `specs/m2-store.md` |
| M3 Read-only viewer | closed 2026-12-04 | `specs/m3-viewer.md` |
| M4 Ink + editor | closed 2026-12-05 | `specs/m4-editor.md` |
| M5 PDF documents | closed 2026-12-04 | `specs/m5-pdf.md` |
| M6 Sync | final review pending | `specs/m6-sync-status.md`, `plans/m6-sync-status.md` |
| M7 iPad app | not started, needs a Mac | none yet |
| M8 Web viewer | closed 2026-12-05 | `specs/m8-web.md`, `plans/m8-web-finish.md` |
| M9 Import fidelity | open | none yet (items below) |
| M10 Canvas UX | open | none yet (items below) |

Suggested order: finish M6, then M9 and M10 (both driven by user feedback on real devices), M7 when a Mac is
available.

## Closed milestones

- **M1 OneNote importer + CLI:** core model (stable ids, PDF document refs), `oxnote-import-one` on `onenote_parser`,
  JSON/Markdown/HTML export, `oxnote` CLI (`info`, `convert`), tested on real fixtures.
- **M2 Storage format + store:** `.one` writing failed the 3-notebook rule, so own folder format, `.one` import-only
  (`docs/research/onenote-write-experiments.md`). `oxnote-store`: per-device append-only JSONL logs, hash-named
  assets, deterministic replay; safe inside any synced folder (no shared mutable file, no locks).
- **M3 Read-only viewer:** wgpu canvas (tiles, instanced ink), GPUI desktop shell; Windows hosts the canvas in a child
  HWND, elsewhere offscreen + readback (`docs/research/gpui-wgpu-embedding.md`).
- **M4 Ink + editor:** `oxnote-ink`, `oxnote-editor` (pen, marker, eraser, lasso, text boxes, images, undo/redo),
  WM_POINTER pen on Windows (injected pen-to-present p50 14.7 ms, p95 23.1 ms).
- **M5 PDF documents:** one PDF asset with page refs, replace keeps annotations on their pages, page ranges removed
  (hidden, never deleted), `oxnote-pdf` on hayro.
- **M8 Web viewer:** canvas on wasm (WebGPU, WebGL2 fallback), plain JS page, light editing, Save through the File
  System Access API, PDF tiles in a Web Worker, text tool, insert image/PDF; `gpui_web` evaluated and not used.
  Deferred minors (accepted by the final review, fix only if they show up):
  - browser test check `ticketsDropped > 0` is timing dependent (possible CI flake);
  - a missing `pdf_bytes` makes the worker path retry forever while the inline path gives up;
  - `RenderedTile::rgba` copies each tile once more than needed;
  - a worker crash inside `renderer.open` makes the page re-send the PDF in a loop.

## M6 Sync

Status: implementation done and pushed (CI green on `5fdadc7`), final review pending.

Goal: decentralized, self-hostable sync through any folder the user already syncs (OneDrive, iCloud Drive, Nextcloud,
Syncthing, a network share); no oxnote server, no account. A self-hosted relay may come later and is never required.

Done: per-character text merge with Yrs (`3b3dfdb`, `docs/research/text-crdt.md` answers Automerge vs Loro);
partially synced folders and cloud placeholders, edits paused while this device's log is unreadable; `SyncStatus`,
`oxnote status`, sync panels in desktop and web; conflict reporting via the optional `seen` field (spec
`specs/m6-sync-status.md`).

To close:
1. Task review of `8185e84..5fdadc7`, then the final whole-branch review of the M6 commits (list and deferred minors
   in the plan's SDD ledger if it still exists on this machine, else `git log --grep` over `de9972a` and earlier).
2. One fix wave, scoped re-review, CI green, status line `closed`.

Not in M6 (later, unscheduled): iOS file coordination (with M7), the optional relay.

## M7 iPad app

Status: not started; needs a Mac for builds and releases.

Goal: SwiftUI shell + Metal layer hosting the Rust canvas; Apple Pencil samples (force, altitude, azimuth, roll,
coalesced, predicted) passed to Rust in batches via UniFFI; xtool for the Linux dev loop, a Mac for releases.
Starts with brainstorming + spec. iOS file coordination for synced folders belongs here.

## M9 Import fidelity

Status: open. Goal: imported OneNote pages look like they do in OneNote: titles, images, ink, text and page backgrounds
at their real positions and sizes. Every fix ships a regression test on a publishable or synthetic fixture; private
samples (P1, P2) are local checks only (`OXNOTE_PRIVATE_P2`, see `crates/oxnote-import-one/tests/fixtures.rs`).
OneNote itself is the oracle: `tools/onenote-harness` with `--onenote` on a Windows machine with OneNote.

### M9-1 Page without title and images, ink bunched in the top left corner

Status: done (`944cc69`; the user confirmed the page on a release build of `2095964`, 2026-12-05; the remaining
differences are M9-5).

Report: one page of P2 rendered without its title/date line and without its two images, with all ink drawn in the top
left corner and outline text missing.

Findings: the symptom came from a stale debug build from before the M3 canvas; current `main` renders the page
correctly (desktop release, `oxnote render`, web) and `private_sample_p2` passes. Fixed on the way:
- title and created date drawn by the canvas as a OneNote-style header (`e2fb393`, `5f7c278`; decision in
  `CLAUDE.md`, numbers in `specs/m3-viewer.md`);
- ink container offsets covered by tests (`a98f359`);
- a cached snapshot of another import of the same notebook could be loaded: snapshots are validated by the segment
  tail hash (`9436fc3`);
- printout PDF pages get their size from the PDF instead of being drawn at full size into a smaller box (`85f374a`);
- images are drawn at their layout box like OneNote (`944cc69`; matches OneNote for 343 of 343 images on P1/P2).
Folders imported before these commits keep the old sizes until re-imported.

Done when: the user confirms the page on a current build.

### M9-2 Page backgrounds (rule lines, grid) pixel-perfect like OneNote

Status: open.

Problem: OneNote pages can have a background: rule lines or a grid in several sizes and colours, an optional margin
line, a page colour. oxnote ignores it. Handwriting is aligned to these lines, so any offset or spacing difference
makes every handwritten page look wrong.

Scope:
- Importer: read type, spacing, colour, margin line and page colour from `.one` in `oxnote-import-one`, store them on
  the page in the oxnote format (format change: follow `specs/m2-store.md` rules, stay backward compatible).
- Canvas (desktop + web): draw them under the ink with OneNote's exact spacing, origin and line width at every zoom.
- Verify against OneNote on Windows (harness oracle, side-by-side screenshots of the same page) for every pattern
  OneNote offers, including pages with ink written on the lines.
- Tests: one importer test per pattern (public or synthetic fixture), a golden render test.

### M9-3 Zoomed-out ink is jagged, pressure width differs from OneNote

Status: open.

Problem (seen on Windows with a real pen): at low zoom handwriting has jagged edges, and stroke width as a function of
pressure looks different from OneNote. Imported ink must look like OneNote: same width curve, same smoothing,
anti-aliased at every zoom.

Scope:
- Compare oxnote and OneNote on the same imported page at several zoom levels (harness oracle on Windows).
- Anti-aliasing in the stroke shader (MSAA or analytic AA); pressure-to-width mapping for imported and new ink.
- Tests: golden for thin anti-aliased strokes at low zoom; a test for the imported pressure-to-width mapping.
- Note: `onenote_parser` gives x/y only for imported ink (no pressure; see `CLAUDE.md` Gotchas), so imported width
  comes from the stroke's drawing attributes.

### M9-4 Images not matched by position against OneNote

Status: open (low priority).

While checking M9-1, 8 images on P1/P2 could not be matched to OneNote by position (their size rule is fine). Find
out whether they are misplaced and fix if so, with a synthetic fixture.

### M9-5 Page header and overall look still differ from OneNote

Status: open.

Report (user, side-by-side of P2 page 1.1, OneNote vs desktop release on Windows at 125 % display scale, 2026-12-05):
content positions match (ink, images and text keep the same proportions to each other), but the page as a whole
does not look like OneNote:
- page header: OneNote draws the title in a lighter, relatively smaller font (title width is ~0.82 of the image
  width in OneNote, ~0.94 in oxnote), a long localized date ("Tuesday, 16 September 2025" in the system language)
  with the time set apart, and a rule under the title only; oxnote uses `YYYY-MM-DD HH:MM` (decision of 2026-12-05,
  revisit) and a different font;
- the whole page looked about 0.65 times as large as OneNote's: unclear whether the two windows had different zoom
  levels or oxnote's zoom 100 % is not OneNote's 100 % at this display scale (to measure);
- the rule/grid background is missing (M9-2), stroke width differs (M9-3), a single-point stroke (a dot) is drawn
  larger than OneNote's.

Done when: the same page at the same zoom matches OneNote's header (font, size, date format, rule) and scale, checked
side by side on Windows; a golden test for the header.

## M10 Canvas UX

Status: open. Goal: pen, touch, zoom, scroll and rendering feel like OneNote on real devices (Windows tablet with a
pen, browsers). Every item covers desktop and web. Real-device checks happen on the Windows machine with the user;
automated tests use injected input (desktop) and CDP touch/pen in `web/test/smoke.js` (web).

### M10-1 Continuous zoom

Status: open.

Problem: zoom moves in hard steps. Expected: continuous zoom like OneNote: pinch on touch screens and trackpads,
Ctrl+wheel with smooth deltas (high-resolution wheel, precision touchpad), anchored at the cursor or pinch centre.
Overlaps with the pinch from M10-3 (reuse it).

### M10-2 Scrolling bounded to the page content

Status: open.

Problem: pan and scroll are unbounded; the page can be moved far away from any content. Expected like OneNote: no
scrolling above or left of the page origin beyond a small margin; right and down limited to the content extent plus a
margin; the page still grows when writing near the edge.

### M10-3 Touch pans while the pen draws; mouse and touch draw without a pen

Status: needs check (real pen on Windows with the user).

Expected (like OneNote): once a pen has been used, one finger pans and two fingers zoom while the pen draws; without a
pen, mouse and finger draw with the selected tool; an explicit "draw with touch" toggle; a palm on the screen while
writing creates no stroke and does not interrupt the pen stroke.

Done: `550e1cf` desktop (router `oxnote-editor/src/route.rs`, WM_POINTER touch in `host/child.rs`, toolbar toggle
"Touch: draw/pan", setting persisted per user), `a3fbda3` web (`viewer.route_*`, setting in localStorage, CDP touch
and pen tests that fail on the old code). Injected end-to-end on Windows: finger draws before a pen is seen, then
pans; pinch 80 -> 160 %; palm gives exactly one stroke.

Left: real pen hover/palm rejection with the user, clicking the desktop toggle, a release build check.

Real-device check 2026-12-05 (release `2095964`): the hand tool was selected, so the first finger panned and the
S Pen panned too. Works as designed, but the design is wrong for pen users: M10-6. Pen hover and palm rejection are
still to check once M10-6 lets the pen draw.

### M10-6 Pen always writes; tools need no switching between pen and finger

Status: open (needs a design decision with the user before a spec).

Report (user, real S Pen on Windows, 2026-12-05): with the hand tool selected (the default) the pen pans like the
finger; having to pick hand or a pen tool explicitly when using an S Pen or Apple Pencil is bad UX. Expected: as
intuitive as GoodNotes (OneNote's way is close, but the user does not fully like it): the pen always writes with the
current writing tool, fingers navigate, without switching tools.

To decide: what the hand tool means then (finger/mouse only?), what the mouse does, the default tool, how the
"Touch: draw/pan" toggle and M10-3's "fingers draw until a pen is seen" rule fit in, and what about OneNote's model the
user dislikes. Covers desktop and web; reuses the router in `oxnote-editor/src/route.rs`.


### M10-4 Pen latency and frame time on huge pages

Status: open.

Problem: latency feels good on a small page; it must stay good on huge pages (thousands of ink containers, images,
PDF pages). Measure input-to-present latency (injected pen end-to-end, p50/p95) and frame times while writing and
while panning on a large real page (P1/P2 locally, plus a large synthetic fixture for CI/bench), and fix whatever
grows with page size (full redraws, per-frame tessellation, hit testing). Baseline: p50 14.7 ms, p95 23.1 ms on a small
page.

### M10-5 Pen data check on Windows

Status: needs check (with the user at the Windows machine).

Open questions from the real-pen session: does the pen's eraser end erase (the log of that session had
`remove_strokes`, so probably yes), and does tilt change anything visible? Decode the pressure/tilt values recorded in
that session's log and compare them with what the pen reports.
