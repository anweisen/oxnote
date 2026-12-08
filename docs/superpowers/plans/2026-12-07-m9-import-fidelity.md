# M9 Import fidelity (page look) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** imported pages look like OneNote's at the same zoom: parser panic gone, ink beading fixed, pages open at
100 %, OneNote-style date header, rule/grid page backgrounds.

**Architecture:** parser on the crates.io release; stroke coverage counted once per stroke in the shared wgpu canvas;
`Page.background` in the model and op log, drawn first by the shared canvas (desktop + web); background import via an
upstream `onenote_parser` PR.

**Tech Stack:** Rust 1.100.1 toolchain (MSRV 1.95), wgpu 30, glyphon, GPUI desktop, wasm-bindgen web, `insta`, goldens on
llvmpipe, Playwright browser test, `tools/onenote-harness` (Windows).

**Spec:** `docs/superpowers/specs/2026-12-07-m9-import-fidelity-design.md` (read it first; recon facts with file:line in
the SDD workspace `recon.md`).

## Global Constraints

- Work directly on `main`; commit and push every commit right away (`git push`; workflow-file changes over SSH:
  `git push git@github.com:anweisen/oxnote.git main`). No worktree, no branch.
- `export PATH=$HOME/.cargo/bin:$PATH` before any cargo or `git commit` (the pre-commit hook runs `cargo xtask`).
- `cargo xtask ci` green before every commit. CI green on main after each task (check with `gh run list`/`gh run view`).
- Conventional Commits subject ending with the item id, e.g. `fix(import-one): ... (M9-8)`; trailers
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Claude-Session: <your session link if known>`.
- No new dependencies (crates, npm packages, fonts) without the user's OK: stop and report instead. Bumping
  `onenote_parser` to 2.1.1 is approved (existing dependency).
- Private samples (`~/private/oxnote-samples/`, P1/P2) only for local checks; never in the repo, CI, snapshots,
  artifacts, commit messages or docs by name.
- Folder format: new fields optional (`#[serde(default, skip_serializing_if = ...)]`), older folders and logs load
  unchanged (`specs/2026-12-04-m2-store-design.md` rules).
- Every change ships its tests; milestone item status updated in `docs/superpowers/milestones/m9-import-fidelity.md`
  in the commit that changes it. No em dashes. Minimal comments.
- Report back briefly (changed, files, commits, pass/fail, open questions); long output to a file in the SDD workspace.

## Review Focus

1. A folder written before M9 (no `background`, old ops) opens and renders unchanged: covered by Task 5's load test.
2. Backgrounds at extreme zoom (5 % and 800 %) neither fill the page solid nor vanish wrongly, and cost no frame time
   beyond the visible lines: Task 6 fade test and a line-count bound test.
3. A stroke with one point, two identical points, or zero width still renders (no NaN, no lost dot) under the new
   coverage scheme: Task 3 unit/golden tests.
4. Highlighter and eraser behaviour unchanged by the coverage change: Task 3 keeps the highlighter goldens green.
5. Dates at locale/time-zone edges (created date missing, year 1970, far future) format without panic on every
   platform path: Task 4 unit tests.

---

### Task 1: Parser release 2.1.1 and crash seeds (M9-8)

**Files:** `Cargo.toml` (workspace dep), `deny.toml`, `Cargo.lock`, `fuzz/regressions/import_section/` (add the run
47833156829 seed `crash-b29550ed...`; recon left a copy in `/tmp/onp/art/`, else `gh run download 47833156829`),
`crates/oxnote-import-one/tests/` (regression test), `.github/workflows/fuzz.yml`, `web/test/` (browser case),
insta snapshots, `fuzz/README.md`, `CLAUDE.md` (importer decision/gotcha lines about the pin).

**Interfaces:** none new.

- [ ] Write `crash_seeds_return_errors`: for every file in `fuzz/regressions/import_section/`, the importer returns
  an error or a partial import and the `guarded` wrapper reports no caught panic. Run on the current pin: expect FAIL
  (panic caught) for both seeds.
- [ ] Move `onenote_parser` to crates.io `2.1.1`, remove its `allow-git` entry. Test passes.
- [ ] Rerun all workspace tests and probe snapshots; any snapshot change from the 2.1.1 hardening is explained in the
  report (not blindly accepted). Run the local private checks (`OXNOTE_PRIVATE_P2`, and P1 import) and report counts
  before/after.
- [ ] Fuzz workflow seeds its corpus from `fuzz/regressions/` in addition to `testdata`.
- [ ] Browser test: import one seed (expect an error shown), then import a valid sample in the same page: succeeds.
- [ ] Mark M9-8 `done (<commit>)` with "weekly fuzz on main to confirm" note; commit, push, CI green. Trigger the fuzz
  workflow once (`gh workflow run fuzz.yml`) and report its result.

### Task 2: One pressure function and a large synthetic bench page (M9-3)

**Files:** `crates/oxnote-ink/src/style.rs`, `crates/oxnote-canvas/src/shape.rs`, `crates/oxnote-canvas/examples/bench.rs`.

**Interfaces:** Produces the single pressure-to-width function in `oxnote-ink` (keep its current name/signature);
`oxnote-canvas` calls it instead of its copy. Produces `bench --synthetic-large` (about 20 000 strokes of 50-200 points
over a 1500 x 20000 pt page, deterministic seed, built in code; prints mean/p95 frame time for a full-page and a
zoomed view).

- [ ] Unit test: width monotonic in pressure and finite at p = 0, 0.1, 0.25, 0.5, 0.75, 1 (and `None`).
- [ ] Remove the duplicate in `shape.rs`; all goldens unchanged.
- [ ] Add the synthetic page to the bench; record today's numbers in the SDD workspace `bench-baseline.md`.
- [ ] Commit, push, CI green.

### Task 3: Ink coverage counted once per stroke (M9-3)

**Files:** `crates/oxnote-canvas/src/` (stroke pipeline, shader, render pass), goldens under the canvas golden dir.

**Interfaces:** Consumes Task 2's bench. No public API change.

- [ ] Goldens first: (1) a long thin curved stroke at 25 % zoom, (2) a 50 %-alpha stroke; each samples alpha along
  the centre line and asserts max-min <= 0.03. Run on today's renderer: both FAIL (beading).
- [ ] Implement spec approach (a) per-stroke depth/stencil and (b) per-stroke max coverage; measure both with the
  bench against `bench-baseline.md`; ship the one passing the goldens within 10 % of baseline frame time, (c) ribbon
  only if both fail. Write the numbers and the choice to the SDD workspace `coverage-choice.md`.
- [ ] Edge cases: 1-point stroke, 2 identical points, zero width render without NaN (tests). Highlighter goldens and
  all other goldens unchanged, or each changed golden explained.
- [ ] Web build still works (wasm32 build + browser test). Mark M9-3 `in progress (coverage done, oracle check at
  milestone end)`. Commit, push, CI green.

### Task 4: Open at 100 % and the localized date header (M9-5)

**Files:** `crates/oxnote-desktop/src/app.rs` (page open), `crates/oxnote-web/src/viewer.rs` (page load),
`crates/oxnote-canvas/src/header.rs`, a new date-format module in the canvas (or the crate that owns host services;
follow the existing `Date` binding pattern on web), `web/test/`, `CLAUDE.md` (revise the 2026-12-05 header decision).

**Interfaces:** Produces `HeaderDate { date: String, time: String }` and a host-provided formatter
`fn format_header_date(created_ms: i64) -> HeaderDate`: Windows `GetDateFormatEx(LOCALE_NAME_USER_DEFAULT,
DATE_LONGDATE)` + `GetTimeFormatEx` (short time); web `toLocaleDateString(undefined, {weekday:'long', year:'numeric',
month:'long', day:'numeric'})` + `toLocaleTimeString(undefined, {hour:'2-digit', minute:'2-digit'})`; Linux, macOS,
`oxnote render`, goldens: English "Tuesday, 16 September 2025" / "14:05".

- [ ] Unit tests for the English formatter (a known date, 1970-01-01, year 9999, missing created date -> no date line).
- [ ] Header draws the long date and the time set apart (time to the right of the date with a gap, same grey 10 pt;
  today's title font, size and offsets stay until the laptop's numbers arrive). Golden of a titled page with a fixed
  created date.
- [ ] Desktop and web open a page at zoom 1.0 (Fit width stays a button). Browser test updated for the start zoom.
- [ ] Update the CLAUDE.md decision line. Mark M9-5 `in progress (oracle sizes pending)`. Commit, push, CI green.

### Task 5: Page background in the model and op log (M9-2)

Starts only when the Windows tester's page-background evidence (page XML for every pattern, spacing and origin
numbers) is in the repo (`testdata/page-backgrounds.*`) or the SDD workspace; the supervisor puts it in the brief.

**Files:** `crates/oxnote-model/` (page types), `crates/oxnote-store/` (ops, replay), store spec section on ops.

**Interfaces:** Produces (names may follow the oracle XML, record the mapping in the brief's report):
`pub struct PageBackground { pub color: Option<Rgba>, pub lines: Option<RuleLines> }`,
`pub struct RuleLines { pub kind: RuleKind, pub spacing: (f32, f32) /* pt, x and y */, pub color: Rgba, pub margin: Option<MarginLine> }`,
`pub enum RuleKind { Ruled, Grid }`, `pub struct MarginLine { pub x: f32 /* pt */, pub color: Rgba }`;
`Page.background: Option<PageBackground>`; `CreatePage.background` optional; op `SetPageBackground { page, background: Option<PageBackground> }` (LWW like other page properties).

- [ ] Tests: round-trip serde; a log written before M9 (fixture JSONL without the field/op) loads unchanged; an
  unknown-op older reader skips `SetPageBackground` with a warning (existing rule, test it); LWW of two concurrent
  `SetPageBackground` ops.
- [ ] Implement; update the store spec's op list. Commit, push, CI green.

### Task 6: Draw page backgrounds (M9-2)

**Files:** `crates/oxnote-canvas/src/render.rs` (background pass after the clear) and a new `background.rs`; goldens.

**Interfaces:** Consumes Task 5 types. Produces `fn background_lines(bg: &RuleLines, visible: Rect, scale: f32) -> impl Iterator<Item = Line>` (page-space lines within the visible rect, empty when on-screen spacing is below the fade threshold).

- [ ] Tests: line count bounded by the visible rect at 5 %, 100 %, 800 %; lines fade (alpha ramp) below the threshold
  instead of filling; origin and phase per the evidence; hairline width per the evidence (default 1 device px).
- [ ] Goldens: every pattern of the fixture built in code (ruled sizes, grid sizes, colour, margin line, page colour,
  ruled page with a stroke on a line) at 100 % and 25 %.
- [ ] Web renders it too (shared code; browser test opens a synthetic page with a grid). Commit, push, CI green.

### Task 7: Background import via upstream (M9-2), moved to M15-5

Moved 2026-12-08 to [M15-5](../milestones/m15-ink-fidelity.md#m15-5-page-backgrounds-imported-from-one): blocked until
the user provides a publishable `.one` under a neutral author name. M9-2 closes on model, canvas and evidence.

**Files:** fork `anweisen/onenote.rs` branch `page-background`; later `crates/oxnote-import-one/` and its tests.

The supervisor announces the PR to the user before it is opened. Follow upstream conventions (Conventional Commits, no
panicking code, insta snapshots, proof on real files: the public `testdata/page-backgrounds.one` fixture), agent
notice at the top of the PR body (memory `topics/upstream-contributing.md`), prwatch config entry for the repo.

- [ ] Upstream PR: typed page background from `0x1cd3`-`0x1cd8` and `0x352c`, semantics proved by the fixture's page
  XML; tests and snapshots there.
- [ ] Once merged: pin that upstream commit (git pin rule in `CLAUDE.md`), importer maps it to `PageBackground`;
  importer test on `testdata/page-backgrounds.one` for every page; probe snapshot; local P1/P2 check (grids found).
- [x] If not merged when Task 8 starts: leave this unchecked, move the wiring to M15 as an item, note it on M9-2.

### Task 8: Oracle check and fix-ups (M9-2, M9-3, M9-5)

The supervisor hands the laptop a release build of current main: P2 page 1.1 and every fixture page side by side with
OneNote at 100 % and 25 % (scale, header sizes, date, backgrounds, thin ink, edge blending), `dotnet run -- run
--onenote`, and the bench on its GPU. The implementer applies the measured numbers (header sizes/offsets, line width,
origin) with updated goldens; any blending-space difference becomes an M15-3 note. Items set to `needs check` or
`done` per the result. Commit, push, CI green.

### Task 9: Non-finite PDF page size (M9-9)

Runs right after Task 1 (found by Task 1's fuzz run).

**Files:** `crates/oxnote-pdf/` (page size), `fuzz/regressions/pdf_open/` (seed, minimized with `cargo fuzz tmin` if
cargo-fuzz installs without a new dependency in the repo, else the raw input), the M5 spec (rule line).

- [ ] Test first: open the seed; assert every page size is finite and > 0 or the open/page call returns an error.
  RED on today's code.
- [ ] Fix at the source of the size (reject or clamp, your call, recorded in the report and the M5 spec).
- [ ] Fuzz workflow seeds `pdf_open` from `fuzz/regressions/pdf_open/` too. Trigger `fuzz.yml` once; report the result.
- [ ] Mark M9-9 done; also fill in M9-8's done commit (`e29b1fc`). Commit, push, CI green.
