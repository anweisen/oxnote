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
| M6 Sync | closed 2026-12-05 | `specs/m6-sync-status.md`, `plans/m6-sync-status.md` |
| M7 iPad app | not started, needs a Mac | none yet |
| M8 Web viewer | closed 2026-12-05 | `specs/m8-web.md`, `plans/m8-web-finish.md` |
| M9 Import fidelity | open | none yet (items below) |
| M10 Canvas UX | open | none yet (items below) |
| M11 Tooling | open | none yet (items below) |
| M12 Sync follow-ups | open | none yet (items below) |
| M13 Import coverage | open, after M9 | none yet (items below) |
| M14 Memory and loading | open | none yet (items below) |

Suggested order: M11 (small; makes every later tester build traceable), M9 and M10 (both driven by
user feedback on real devices), M14 (with M10-4), M12, M13; M7 when a Mac is available; bug M10-8 first.
M9 has more items than one milestone holds:
its plan splits it (look first: M9-2, M9-3, M9-5, M9-6).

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
- **M6 Sync:** per-character text merge with Yrs; partially synced folders and cloud placeholders are skipped and
  reported, edits pause while this device's own log is unreadable; `SyncStatus`, `oxnote status`, sync panels in
  desktop and web; conflicts (overwritten, delete won, text merged) reported via the optional `seen` field
  (`specs/m6-sync-status.md`). Follow-ups in M12; iOS file coordination belongs to M7, an optional relay is
  unscheduled. Deferred minor: the desktop sync panel redraws on every poll while a problem persists.
- **M8 Web viewer:** canvas on wasm (WebGPU, WebGL2 fallback), plain JS page, light editing, Save through the File
  System Access API, PDF tiles in a Web Worker, text tool, insert image/PDF; `gpui_web` evaluated and not used.
  Deferred minors (accepted by the final review, fix only if they show up):
  - browser test check `ticketsDropped > 0` is timing dependent (possible CI flake);
  - `RenderedTile::rgba` copies each tile once more than needed;
  - a worker crash inside `renderer.open` makes the page re-send the PDF in a loop.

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
  comes from the stroke's drawing attributes until M9-6.
- Joint darkening (found 2026-12-05): each stroke is drawn as overlapping capsules with normal alpha blending, so
  wherever coverage or alpha is below 1 (thin ink at low zoom, translucent pens) every joint is blended twice and the
  line looks beaded. Expected: each pixel gets the coverage of a stroke once (max within a stroke, normal blending
  between strokes), e.g. a per-stroke stencil or depth test, or one tessellated ribbon per stroke with an analytic AA
  fringe. Pick by measurement on the M10-4 large page; keep instancing.
- Blending space: compare sRGB and linear blending of the AA edge against OneNote (it changes the perceived weight of
  thin strokes); match the oracle.
- Pressure curve: one function (floor, gamma) shared by live and imported ink, desktop and web, fitted to pressure
  ramps written in OneNote and decoded via M9-6; raw device ranges from the M10-5 log checked first, since a driver
  can compress them. A user sensitivity setting can follow in M10.
- Tests: goldens of a long thin curved stroke at 25 % zoom and a 50 %-alpha stroke that measure alpha along the centre
  line (near constant) instead of relying on the per-channel tolerance; a unit test that width is monotonic and finite
  at pressures 0, 0.1, 0.25, 0.5, 0.75, 1.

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

### M9-6 Imported ink keeps pressure and OneNote's stroke flags

Status: open.

Problem: OneNote stores per-point pressure (and on some pens tilt) as extra dimensions of the ink path, plus per-stroke
flags: fit to curve, anti-aliased, ignore pressure, raster operation. `onenote_parser` parses the flags and the
dimension list but exposes only x/y, so imported handwriting has a constant width, no taper and no smoothing hint.

Expected:
- Upstream first (importer decision in `CLAUDE.md`): a PR to `onenote_parser` that exposes every path dimension
  generically (id, unit, resolution, lower and upper limit, values), not only pressure, plus the four flags; then
  move the pin. A narrow fork only if upstream stalls.
- Imported strokes use the same ink model as live ink: raw pressure normalised by the dimension's limits, absent when
  the stroke ignores pressure; units from the dimension record. Width is computed at render time from the style and
  pressure (never baked into the points), so tuning the curve (M9-3) needs no re-import.
- Fit-to-curve strokes are drawn as a smooth curve through the stored points at render time (centripetal
  Catmull-Rom or an equivalent: no cusps, no overshoot loops on sharp turns); the stored points stay raw.
- Folder format: new fields optional, older folders load unchanged (`specs/m2-store.md` rules).

Verify: parser and importer unit tests on synthetic paths (3 dimensions, ignore-pressure, unknown extra dimension);
a property test that the fitted curve passes through every stored point and stays inside a small band around the
polyline; a probe snapshot with pressure on a public sample with ink; the harness oracle on Windows at 100 % and
400 % on a page written with a pressure pen.

### M9-7 Stroke width of resized ink drawings

Status: open.

Problem: when an ink drawing was resized in OneNote, its points are scaled on import but its pen width is not, so
resized handwriting looks too thin or too thick.

Expected: widths match OneNote. The rule (uniform factor, geometric mean of x and y scale, or no width scaling at all)
is measured with the oracle, not assumed; non-uniform scaling is covered.

Verify: oracle on drawings resized to 50 %, 200 % and non-uniformly (2:1), plus the fetched scaled-ink sample; an
importer test asserting the measured width ratio.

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

Status: open (design decided by the user 2026-12-05, ready for the M10 spec).

Report (user, real S Pen on Windows, 2026-12-05): with the hand tool selected (the default) the pen pans like the
finger; having to pick hand or a pen tool explicitly when using an S Pen or Apple Pencil is bad UX. Expected: as
intuitive as GoodNotes (OneNote's way is close, but the user does not fully like it): the pen always writes with the
current writing tool, fingers navigate, without switching tools.

User decisions (2026-12-05):
- GoodNotes is the model: the pen always writes with the current writing tool, one finger scrolls, two fingers zoom;
  fingers draw only when the user switches that on.
- The hand tool stays: without a pen the finger must be able to draw and pan, without touch the mouse must.

Start mode (confirmed by the user 2026-12-05): pen mode (GoodNotes rules) when the platform says a pen is
expected or this device has seen a pen before (the persisted flag from M10-3); otherwise finger and mouse draw with
the selected tool and the hand pans. Platform signals: Windows `GetSystemMetrics(SM_DIGITIZER)` has
`NID_INTEGRATED_PEN`/`NID_EXTERNAL_PEN` (the test laptop reports `0xC5`: integrated pen + touch, 10 touch points;
hardware support only, a device sold without its pen also reports it); iPadOS `UIPencilInteraction.prefersPencilOnlyDrawing`
(the system's "Only Draw with Apple Pencil" setting, M7); the web has no pen signal before the first pen event. The
first pen event (hover or contact) always switches to pen mode; an explicit choice in the toggle beats every signal.
The hand tool then applies to finger and mouse only, never to the pen.
Covers desktop and web; reuses the router in `oxnote-editor/src/route.rs`.


### M10-8 Ink on the right of two side-by-side PDF printouts is drawn on the left one

Status: done (`27e4b76`; the user confirmed on the Windows desktop release build of `4e14da4`, 2026-12-06: two
different PDFs and the same PDF twice side by side, ink stays on the right printout after pen up and reload, the
eraser hits it there; web not re-checked by hand, covered by the automated tests)

Report (user, Windows, before 2026-12-05): two PDF printouts side by side on one page; ink written on the right one
is drawn on the left one once the pen lifts (wet ink was in the right place). The eraser still hits the stroke at its
original position, so stored geometry and rendering disagree.

Cause: shells drew new strokes at the layer's stored, not anchored, origin; one PDF on 2 printouts anchored to the 1st.

Expected: ink stays exactly where it was written, on every PDF page and printout, after pen up, after reload, on
desktop and web; erasing, lasso and rendering use the same position.

Verify: a regression test that fails on the old code (two side-by-side printouts, also of the same PDF asset, ink on
the right one, checked through the anchoring code and a golden or hit-test round trip); root cause recorded in the
commit.

Fixed in `27e4b76` (review clean). Known limit: in folders written before the fix, a layer created by writing on the
second printout of a shared PDF still shows on the first; the data does not say which printout was meant, so it is
not repaired. Follow-ups: M10-9.

### M10-9 Ink on a shared PDF: adoption and deleted printouts

Status: open (low priority, from the M10-8 review).

Problem: when one PDF is placed as two printouts, loose ink is adopted (before a PDF replace or delete) only into the
first placement, never the second; and deleting a printout leaves its block-anchored ink layer pointing at nothing,
so it is drawn at the page origin.

Expected: adoption picks the printout the ink lies on; deleting a printout hides or deletes its annotation layers
with it (undo restores both).

Verify: editor tests for both cases with one PDF on two printouts.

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

### M10-7 Kinetic scrolling after a pan

Status: open (low priority).

Problem: a one-finger pan or touchpad swipe stops dead when the finger lifts. Expected: the page keeps moving and
slows down like other touch apps.

Expected detail: velocity from the last ~100 ms of samples, exponential decay that is independent of frame rate,
stopped by the next touch or pen contact, clamped by the M10-2 bounds. Where the platform already delivers momentum
(precision touchpads, macOS trackpads in browsers) it is not applied twice. Off when the web page reports
`prefers-reduced-motion`.

Verify: unit test of the decay (distance and stop time independent of frame rate); CDP touch fling in
`web/test/smoke.js`; injected touch on Windows.

## M11 Tooling

Status: open. Goal: every build a tester runs is traceable to a commit, CI is reproducible and hardened, and repo
rules (style, private names, crate layers) are checked by machines instead of remembered. No new dependencies without
the user's OK (Dependabot and GitHub attestations are GitHub features, not crates).

### M11-1 Release builds from main that say which commit they are

Status: in progress (build info done 2026-12-06; release workflow next).

Problem: testers run whatever build is lying around; a stale debug build already produced a false bug report (M9-1).

Expected: every binary and the web bundle show version, short commit, `-dirty` flag and profile (About/title bar,
`oxnote --version`, web footer), so a stale build is visible on screen. A manual workflow (optionally nightly) builds
release `oxnote-desktop` and `oxnote` for Windows and Linux plus the web bundle with `--locked`, names artifacts with
the commit, attaches SHA-256 sums and a build provenance attestation, and a release step publishes exactly those
artifacts without rebuilding. Windows code signing later (needs a certificate).

Verify: run the workflow once; the Windows build started on the test machine shows the same commit as the workflow
run; `gh attestation verify` passes on a downloaded artifact.

### M11-2 Reproducible toolchain and hardened CI

Status: done (2026-12-06).

Problem: CI follows floating stable, so a new lint can fail a commit that changed nothing; actions run by mutable tags;
jobs have no time limit; superseded pushes keep running.

Expected: `rust-toolchain.toml` pins the toolchain (plus clippy, rustfmt, wasm32 target), the MSRV job stays as the
floor; actions pinned by commit SHA with the tag in a comment; Dependabot bumps actions and grouped cargo updates
weekly (toolchain bumps in their own commit); `timeout-minutes` on every job; `concurrency` cancels superseded runs of a
pull request (push runs on main always finish, so no pushed range goes untested); workflow `permissions` least privilege (`contents: read` by default); `--locked` on every cargo call;
Rust jobs skipped when only prose changed.

Verify: CI green; a deliberately new-lint toolchain bump on a branch fails only that commit.

### M11-3 One gate for CI, hooks and agents

Status: open.

Problem: style and privacy rules live in `CLAUDE.md` and are checked by memory (one em dash already slipped into
`docs/research/`), crate layering is a convention, and parsing crates may `unwrap` on untrusted bytes.

Expected: one entry point (`cargo xtask ci`, plain Rust, no new dependency) that CI, the git hooks and agents run:
- fmt, clippy, tests (as today);
- text check on tracked text files: no em dash, BOM, curly quotes or CRLF;
- private-names check whose patterns come from a gitignored local file or a CI secret, never from the repo;
- layering check via `cargo metadata`: core crates (model, store, ink, editor, canvas, import-one, pdf) never depend
  on gpui, windows, web-sys or winit; the canvas is the only core crate with wgpu;
- workspace `[lints]`: `unsafe_code` denied except where a crate needs it (allowed per crate with a reason);
  `clippy::unwrap_used`, `expect_used`, `panic`, `indexing_slicing` denied in code that reads untrusted bytes
  (importer, store log reader, PDF wrapper), with tests exempt.
- Opt-in hooks in `.githooks/` (`core.hooksPath`): pre-commit runs only the fast checks (fmt, text, private names),
  commit-msg checks the Conventional Commits subject; CI stays the authority.

Verify: each check fails on a planted violation in a test and passes on `main`.

### M11-4 Golden tests that cannot pass by accident

Status: open.

Problem: goldens compare with a per-channel tolerance of 24, which can hide anti-aliasing regressions (M9-3).

Expected: every golden family also renders a deliberately wrong variant (aliased, shifted by 1 px, wrong width) that
must fail the comparison; AA-sensitive goldens use a tighter tolerance or measure a line profile.

Verify: negative controls fail and real goldens pass on llvmpipe in CI.

### M11-5 Automation channel for the desktop app

Status: open.

Problem: real-app checks on Windows (latency, input routing, UX) need a person or ad-hoc injection code.

Expected: an opt-in control channel in `oxnote-desktop`, off by default: loopback only, a random token in a file only
the user can read, JSON lines; commands reuse the CLI/editor command layer (open notebook, inject pen/touch samples
with pressure and tilt, switch tool, screenshot, read frame and latency stats). Used by the M10 tests on Windows and by
the M10-4 benchmark.

Verify: a CI test (Linux, Xvfb) that starts the app with the channel, draws a stroke and checks the store; a test that
a wrong token is refused.

Approved by the user (2026-12-05, test tooling only): line coverage with `cargo-llvm-cov` (reported, not gated) and a
spelling check on docs and identifiers.

## M12 Sync follow-ups

Status: open. Goal: no edit is ever lost silently, also when sync clients or copied installations misbehave.

### M12-1 Conflict copies of log segments and cloned device ids

Status: open.

Problem: a sync client that keeps both versions of a file creates names like `00000003 (1).jsonl`,
`00000003-<host>.jsonl`, `.sync-conflict-...` or `... conflicted copy ...`. The store ignores unknown file names, so
the ops in such a copy are lost without a word. Two installations sharing a device id (copied profile, restored
backup, cloned VM) produce exactly this.

Expected:
- Copies are read, not only reported: every op carries its own device and seq, so an identical op is deduplicated;
  different content for the same (device, seq) is a device id clash: both ops are kept in a deterministic order (so
  every device converges), and it is reported in `SyncStatus` and `oxnote status` with the device named.
- Prevention: each installation keeps an install id outside the synced folder and writes it into its segments
  (optional envelope field, format stays 1); an installation that finds its device id used by another install id
  takes a new device id before writing.
- Patterns covered: OneDrive host suffix, ` (N)`, Syncthing `sync-conflict`, Nextcloud/Dropbox `conflicted copy`.

Verify: a store test per pattern with ops only in the copy (they appear exactly once); a two-device convergence test
reading the copy in both orders; a cloned-installation test where the clone switches device id before its first
write.

### M12-2 Concurrent deletes: report every lost edit

Status: open (from the M6 final review).

Problem: a delete reports `delete_won` only against the newest write to the deleted item, so a write of the deleting
device itself can hide another device's concurrent edit (edit-first order only; the delete-first order reports it).
Edits under a concurrently deleted section or section group are not reported at all.

Expected: a delete is reported against every concurrent write of another device (newest per device), in both orders,
for blocks, pages, sections and section groups. Reporting only; the merge result does not change.

Verify: store tests for both orders per level, including the case where the deleting device wrote last.

## M13 Import coverage

Status: open (after M9). Goal: everything a OneNote user has can be imported or is clearly reported.

### M13-1 OneNote feature parity table

Status: open.

Expected: `docs/onenote-parity.md`, one row per OneNote content and page feature (ink kinds, highlighter, page
backgrounds, tags, tables, equations, audio, attachments, printouts, links, protected sections, ...) with status
(imported / reported / missing) and the test that covers it. Used to pick M9 and M13 items. Real-file deviations from
the spec that we meet get one section in `docs/research/onenote-format.md`.

### M13-2 Highlighter recognised like OneNote

Status: open.

Problem: highlighter strokes are recognised by pen tip only. Expected: the rule OneNote uses (pen tip, raster
operation, transparency), confirmed with the oracle before it is adopted. Verify: a page with every OneNote highlighter
colour and width.

### M13-3 Import from OneNote's local backup folder

Status: open.

Problem: for notebooks that live only in the cloud, OneNote's local backup folder is often the only local copy; it
holds dated section copies without a `.onetoc2`, which the importer does not understand.

Expected: dated copies are grouped per section and the newest by content (latest revision, not the file name) is
taken, or the user picks a date; folders become section groups; the backup folder is only read. Verify: a synthetic
folder of renamed public samples.

### M13-4 Password-protected sections reported

Status: open.

Problem: a password-protected section is not recognised. Expected: it is reported by name in the CLI, desktop and web
and the rest of the notebook imports; no attempt to decrypt. Verify: a self-made protected sample (publishable).

## M14 Memory and loading

Status: open. Goal: a large notebook uses memory like OneNote (about 300 MB with several notebooks open) without
giving up render and input latency, open speed, or smooth scrolling, also very fast scrolling on huge pages.

### M14-1 Memory budget: load what is visible, keep what is cheap

Status: open.

Report (user, Windows, 2026-12-05): opening the P2 notebook (one section, 105 pages, 464 assets) took the desktop app
above 1 GB of RAM; OneNote stays around 300 MB with several notebooks open.

Approach:
- Measure first, per stage (import, open, first page, scrolling through every page) and per owner (model and op log,
  decoded images, PDF documents and tiles, ink geometry and GPU buffers, glyph caches, parser data kept after import)
  with a heap profiler on Linux and the process counters on Windows. No fix before the numbers say where it goes.
- Only the open page's content is in memory, plus neighbours prefetched in the background; other pages keep only what
  lists and search need. Parser data is dropped after import.
- Images and PDF tiles: compressed bytes stay on disk (read or mapped on demand); decoded pixels at the displayed
  resolution only (mip levels), in a cache with a byte budget and LRU eviction, CPU and GPU separately.
- Ink: compact storage (no per-point heap objects); GPU buffers for visible regions only, via a spatial index, so
  memory and frame time do not grow with page size (shared with M10-4).
- Scrolling: decoding and uploads never block a frame; prefetch follows scroll direction and speed; while content is
  not ready a lower level (smaller mip, cached thumbnail) is drawn, never an empty hole when avoidable and never a
  stall.

Expected: P2 open and scrolled through stays under a budget fixed after the measurement (target: OneNote's order of
magnitude, under 300 MB); no frame over 16.7 ms p99 while scrolling or flinging a huge page; open-to-first-page time
not worse than today.

Verify: a CI benchmark on a large synthetic notebook (many pages, images, PDF pages, ink) that records peak memory and
frame times while scripted scrolling (M11-5 automation channel on desktop, CDP on the web) and fails above the budget;
P2 measured locally on Windows with the release build before and after.
