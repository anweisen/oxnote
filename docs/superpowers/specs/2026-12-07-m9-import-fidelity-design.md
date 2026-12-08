# M9 Import fidelity: page look (design)

Milestone: [m9](../milestones/m9-import-fidelity.md). Split on 2026-12-07: the open M9 items need more than 10 tasks, so
M9 keeps what makes a page *look* like OneNote (M9-2 backgrounds, M9-3 stroke rendering, M9-5 header and scale, M9-8
parser panic). The ink-data items move to [M15 Ink fidelity](../milestones/m15-ink-fidelity.md): pressure and stroke
flags (was M9-6), resized ink width (was M9-7), the pressure curve and dot size (split off M9-3/M9-5), unmatched images
(was M9-4). Reason for the cut: the M15 items all wait on an upstream `onenote_parser` change and on oracle data from
the M9 fixture; the M9 items can be built and tested now.

## Intent

The user compares oxnote and OneNote side by side on Windows with real notebooks. Content positions already match
(M9-1); what still differs is the page as a whole: a missing grid under handwriting (203 of 217 private pages have one),
beaded thin ink, a different header and the page appearing at about 0.65 of OneNote's size. Success: the same page at
the same zoom is hard to tell apart from OneNote's at a glance, checked side by side on Windows.

Non-goals: pressure/tilt import, width curve fitting (M15); editing page backgrounds or the title in the UI (later, M10
or beyond); fonts beyond what is bundled or installed. Anti-goals: baking backgrounds into images or ink; breaking
existing folders or goldens without an intended change; any private sample content or name in the repo.

## Facts this design rests on (recon 2026-12-07)

- `onenote_parser` 2.1.1 (crates.io, 2026-12-05) contains our pin `0f4c841` plus a checked add in `resolve_to_reader`;
  both known crash seeds (`fuzz/regressions/import_section/crash-21a1cac5...` and the run 47833156829 artifact
  `crash-b29550ed...`) panic on the pin and return a clean error on 2.1.1. Upstream master `ffa522c` has two more PRs.
- Page backgrounds are not exposed by the parser and not documented in MS-ONE. Raw page properties `0x1cd3`-`0x1cd8`
  (visible flag, spacing in inches, colour) and a nested list `0x352c` (angle 0/90, base unit, repeat count, colour)
  carry them; meanings are guesses from two grid sizes. Private samples: 2 cm / 1/3 in light-blue grids only.
- Desktop opens every page at fit-width with zoom capped at 1 (`oxnote-desktop/src/view.rs`); P2 ink is ~1300 pt wide,
  so fit-width is ~0.64: almost certainly the reported "0.65".
- Ink: capsule instances, AA in the fragment shader, no MSAA, normal alpha blending in sRGB space (all render targets are
  non-sRGB). Highlighters already use max blending. Pressure curve `0.2 + 0.8 p` is duplicated in
  `oxnote-canvas/src/shape.rs` and `oxnote-ink/src/style.rs`.
- Header: drawn by the canvas (decision 2026-12-05), `YYYY-MM-DD HH:MM`, bundled Noto Sans has no Light weight. Localized
  dates without new dependencies: Windows `GetDateFormatEx` (`windows` crate, approved), web `toLocaleDateString` via
  the existing `Date` binding pattern; Linux/macOS have none.

## Decisions

### M9-8 parser panic: move to the release

Approaches: (a) move the dependency to crates.io `onenote_parser = "2.1.1"` and drop the git allow in `deny.toml`;
(b) pin upstream master `ffa522c`; (c) upstream PR. (c) is moot, the fix is released. **Pick (a)**: the importer
decision says go back to crates.io once a release has our fixes; master's extras are not needed by anything in M9.
- Both crash seeds become regression tests: native, the import returns an error and `guarded` reports no caught panic;
  web, the browser test loads one seed and the module keeps working (next import succeeds).
- The weekly fuzz job seeds its corpus from `fuzz/regressions/` too, so known crashes are re-checked every run.
- The 2.1.1 hardening (recursion limits) can change results: workspace tests, probe snapshots and the local private
  checks (`OXNOTE_PRIVATE_P2`, P1) are rerun; the harness fast tier in CI covers the rest, the `--onenote` tier goes to
  the laptop with the final check.

### M9-3 stroke rendering: one coverage per stroke

Problem: overlapping capsules of one stroke blend twice wherever alpha or coverage is below 1 (beading at low zoom and
for translucent pens). Approaches, all keep instancing:
- (a) **per-stroke depth/stencil**: each stroke gets an id; a fragment is kept only if no earlier fragment of the same
  stroke wrote that pixel. Cheap, one pass. Risk: first fragment wins instead of max coverage, so a lower-coverage AA
  fringe can win at a joint.
- (b) **per-stroke max coverage via a coverage target**: draw the stroke's capsules with max blending into an R8
  coverage target, composite once per stroke. Exact, but one extra pass per stroke (or per batch of non-overlapping
  strokes); cost on the M10-4 large page unknown.
- (c) **one tessellated ribbon per stroke** with an analytic AA fringe: exact, but CPU tessellation per stroke and per
  zoom for AA width.

**Pick: measure (a) and (b), ship the one that passes the goldens below within 10 % of today's frame time; (c) only if
both fail.** M10-4's large-page fixture does not exist yet, so the task adds a synthetic large page to
`crates/oxnote-canvas/examples/bench.rs` (about 20 000 strokes of 50-200 points over a 1500 x 20000 pt page, built in
code). It compares against today's renderer on the same machine (llvmpipe on rdev; relative numbers only). The laptop
repeats the comparison on its GPU in the final check. Highlighters keep max blending. Blending stays in sRGB space (today's look);
linear vs sRGB is compared against OneNote on the laptop at the end and becomes an M15 item if OneNote differs.

- The pressure-to-width function lives once, in `oxnote-ink` (the canvas calls it); the curve itself stays `0.2 + 0.8 p`
  until M15 fits it. Unit test: monotonic and finite at p = 0, 0.1, 0.25, 0.5, 0.75, 1.
- Goldens (llvmpipe): a long thin curved stroke at 25 % zoom and a 50 %-alpha stroke; both assert alpha sampled along
  the centre line varies by at most 0.03 (not only the per-channel tolerance). The tests must fail on today's renderer.

As built (2026-12-08): neither (a) nor (b) met the pick rule ((a) failed the goldens, +51 % full page; (b) 8.4x full
page), so the supervisor ruled a hybrid **(d)**: per-stroke coverage in the fragment shader (a pixel is drawn only by
the stroke's nearest segment, checked against up to 8 neighbouring segments read from the instance buffer bound as
storage), only for ink under 2 px on screen or with alpha < 1; wider opaque ink and WebGL keep the old path. The budget
became <= 10 % at 100 % zoom on the Intel iGPU (measured +5.5 %); the full-page cost (72 ms vs 34 ms) goes to M10-4
(level of detail). Known limit: a pressure stroke crossing 2 px blends twice at that joint. Numbers in the
[milestone](../milestones/m9-import-fidelity.md) (M9-3).

### M9-5 scale and header

- **Zoom 100 % already means OneNote's 100 %**: `View.scale = display_scale * 96/72` (`oxnote-canvas/src/view.rs`).
  The desktop shows the zoom and has a Fit width button.
- **Pages open at 100 % like OneNote, on desktop and web** (my call). This replaces fit-width capped at 1 on page open
  (desktop `app.rs`, web `viewer.rs`). Fit width stays a button. The user's 0.65 came from fit-width. `oxnote render`
  keeps its `--zoom` flag. Browser tests are updated to the new start zoom.
- **Header like OneNote**: the canvas already draws 20 pt Calibri Light (Noto Sans fallback) at (36, 12), a rule and a
  10 pt grey date (`oxnote-canvas/src/header.rs`). What changes: a long localized date with the time set apart, and
  the sizes/offsets the laptop measures (keep today's values where they match).
  Date format: Windows `GetDateFormatEx`/`GetTimeFormatEx` with the user locale (long date), web
  `toLocaleDateString`/`toLocaleTimeString` with the browser locale, Linux/macOS/`oxnote render`: English long form
  "Tuesday, 16 September 2025" and "14:05" (no new dependency; goldens use this). Time zone stays as today. This
  revises the 2026-12-05 decision in `CLAUDE.md` (update it).
- Golden: header of a titled page with a fixed created date.

As built (2026-12-08): pages open at 100 % on desktop and web. Header numbers (pt, measured in OneNote, P2 page 1.1):
title 20 pt Calibri Light at x 36, baseline 35.6; rule top 43.5, 0.75 thick, from 9 left of the title to 43.5 right
of it, at least 216 wide; date 9 pt Segoe UI at x 36.75, baseline rule + 10.9, the time 25 after the date
(`oxnote-canvas/src/header.rs`, m3 viewer spec, page header).

### M9-2 page backgrounds

Model and format (`oxnote-model`, store): `Page` gets `background: Option<PageBackground>`; `CreatePage` (and a
`SetPageBackground` op, so the importer and later UI can change it) carry it as an optional field, so older folders and
logs load unchanged (M2 store rules). Shape, final field names to match the oracle XML:

```
PageBackground { color: Option<Rgba>, lines: Option<RuleLines> }
RuleLines { kind: Ruled | Grid, spacing: Size(pt, pt), color: Rgba, margin: Option<MarginLine{ x_pt, color }> }
```

- Canvas (desktop + web, shared render code): drawn first, after the clear, in page space over the whole visible area
  of the infinite page (origin and phase from the oracle measurement; default origin = page origin), hairlines of
  OneNote's measured device width at every zoom (default 1 device px), never thicker than a fixed px when zoomed in;
  lines fade out below a minimum on-screen spacing (e.g. < 4 px) instead of turning into a solid fill.
- Importer: needs the parser. Approaches: (a) upstream PR that exposes the background (typed fields from
  `0x1cd3`-`0x1cd8`/`0x352c`, semantics proved with the M9 fixture and OneNote's page XML), pin upstream once merged;
  (b) temporary pin to our fork branch while the PR is open; (c) read raw properties ourselves (against the importer
  decision). **Pick (a)**, announced to the user before opening. If upstream has not merged by the time every other M9
  task is done, the importer wiring moves to M15 as an item and M9-2 is closed for model + canvas + evidence only (with
  that note); no fork.
- Order: evidence first. The model field names, which become a persisted format, are fixed only after the laptop's
  page XML for every pattern is in. Until then the plan runs the other tasks. The upstream PR follows the evidence
  directly, so it has the most time to merge.
- Evidence and fixture: the Windows tester session (an agent with OneNote on the laptop, started 2026-12-07) builds `testdata/page-backgrounds.one` (synthetic, publishable; one page per
  rule size, grid size, colour, margin line, page colour, one ruled page with ink) plus the page XML from OneNote COM
  and measures spacing and origin at 100 %. The importer test runs on it once wiring lands; the canvas goldens use the
  same patterns built in code.

As built (2026-12-08): the types follow OneNote's `PageSettings` XML, not the shape above:
`PageBackground { color: Option<Color>, lines: Option<RuleLines> }`,
`RuleLines { horizontal: Option<LineSet>, vertical: Option<LineSet>, margin: Option<MarginLine> }`,
`LineSet { spacing (pt), color }`, `MarginLine { color }` (horizontal alone is ruled paper, both a grid; JSON in
`specs/2026-12-04-m2-store-design.md`, Operations). The line origin (36, 17.25) pt and the margin line's x = 36 pt are
measured canvas constants, not stored. `SNAPSHOT_FORMAT` is 2, so pre-M9 snapshots are rebuilt from the logs. Lines
are 1 device px at every zoom and fade out between 8 and 4 px on-screen spacing. The importer (plan Task 7) moved to
[M15-5](../milestones/m15-ink-fidelity.md#m15-5-page-backgrounds-imported-from-one): no publishable `.one` under a
neutral author name yet.

## Verification

Each task ships its tests (CLAUDE.md rule), `cargo xtask ci` green, CI green on main. Final check on the laptop (release
build of the closing commit): P2 page 1.1 and the fixture pages side by side with OneNote at 100 % and 25 %: scale,
header, backgrounds, thin-ink look, blending space; harness `run --onenote`.

## Left to the builder

Exact file splits; the coverage technique details within (a)/(b); how the zoom label is shown; the fade threshold;
golden names. Each is recorded in the ledger as the implementer's call.
