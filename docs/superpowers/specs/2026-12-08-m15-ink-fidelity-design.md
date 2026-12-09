# M15 Ink fidelity: design

Milestone: [m15-ink-fidelity.md](../milestones/m15-ink-fidelity.md). Split off M9 on 2026-12-07; M9 spec:
[2026-12-07-m9-import-fidelity-design.md](2026-12-07-m9-import-fidelity-design.md).

## Intent

Imported OneNote handwriting must look like it does in OneNote: the same width along each stroke (pressure, taper),
the same smoothing, the same width after a drawing was resized, dots of the same size; imported pages get their rule
lines and grid. Handwriting is the core of the app, so a page that looks thinner, blobbier or more jagged than in
OneNote reads as "broken import", even when every point is in the right place.

## Goals

- M15-1: imported ink keeps per-point pressure and OneNote's per-stroke flags; fit-to-curve strokes are drawn smooth.
- M15-2: resized ink drawings get OneNote's width.
- M15-3: one pressure-to-width curve (live and imported, every platform) fitted to OneNote; dots sized like OneNote's.
- M15-4: the 8 images that did not match OneNote by position are explained, and fixed if misplaced.
- M15-5: page backgrounds imported from `.one` (model, op log and canvas done in M9-2).

## Non-goals

- Tilt (altitude, azimuth) in the oxnote model or renderer: the parser change exposes every dimension, oxnote keeps
  only pressure for now. Tilt-dependent nibs come with a pen-brush feature, if ever.
- A user pressure-sensitivity setting (M10 may add one on top of the fitted curve).
- Writing ink back to `.one`.
- Performance work on full-page ink (M10-4); M15 must not regress the M9 budgets (below).

## Anti-goals

- Baking width into points or smoothing into stored points: width and curve stay render-time functions of raw data,
  so re-tuning needs no re-import and no migration.
- Guessed constants presented as OneNote's: every number that claims to match OneNote comes from an oracle
  measurement recorded in the milestone file.
- A long-lived fork of `onenote_parser`, or a PR that competes with upstream PR #55 instead of building on it.
- Private sample data (P1, P2) in the repo, CI, fixtures, snapshots or upstream PRs.

## Constraints

- `onenote_parser` decision in `CLAUDE.md`: fixes go upstream as PRs; a git pin of an upstream commit is allowed until
  a release has it. Upstream (since 2.1.1) denies `arithmetic_side_effects`, `indexing_slicing`, `unwrap_used`,
  `expect_used`, `panic` outside tests; Conventional Commits; insta snapshots; MSRV 1.85; the maintainer asks how
  undocumented data was verified on real files.
- Upstream PRs are announced to the user before they are opened; the PR body starts with the agent notice
  (`~/memory/topics/upstream-contributing.md` on the supervisor's machine; not in the repo).
- New dependencies need the user's OK. None is planned.
- Store format rules (`specs/2026-12-04-m2-store-design.md`): new fields optional, older folders load unchanged.
  Any new field that affects replay bumps `SNAPSHOT_FORMAT` (`CLAUDE.md` gotcha). The test
  `snapshot_format_reviewed_for_every_op_and_field` lists only `Op` fields; M15 extends it to `Stroke` and `InkPoint`.
- Goldens run on llvmpipe; performance is measured on the rdev Intel iGPU (`WGPU_ADAPTER_NAME`) with
  `bench -- --synthetic-large`. Budget: 100 % zoom frame time at most 10 % above the M9 figure (8.97 ms), full page no
  worse than the M9 figure (72.3 ms) plus 10 %.
- Oracle measurements need the Windows laptop with OneNote, some with the user and a pen.

## Approaches

### Getting pressure, flags and scale out of the parser (M15-1, M15-2)

1. **Generic upstream PR building on #55 (chosen).** One PR to `msiemens/onenote.rs` that exposes everything the
   parser already reads about an ink path but drops: every path dimension (GUID, unit, resolution, lower and upper
   limit, absolute per-point values), the stroke flags `fit_to_curve`, `ignore_pressure`, `antialiased`,
   `raster_operation`, and the ink container scale factors. It takes up the maintainer's review points on #55
   (no GUID fallback, subtract the lower limit when normalising, i64 and checked arithmetic) and answers his
   verification question with evidence from public samples. Before opening it, a comment on #55 offers to build on
   it; #55's commits are reused with their author kept, or the PR says it supersedes #55 with credit. One PR because
   all three are "ink data the parser reads but does not expose" and share the same snapshot rewrite.
2. Pressure-only, on #55 as it stands. Rejected: #55 has been stalled since 2026-11-24 (conflicting, review points
   open), and pressure alone leaves the flags and scale for two more round trips.
3. Own parser or permanent fork. Rejected by the `CLAUDE.md` decision.

**Until upstream merges** the oxnote side needs the parser change. Proposed: a temporary git pin of the PR's head
commit on the `anweisen/onenote.rs` fork (plus a `deny.toml` allow-git entry), moved to upstream master or crates.io
as soon as the PR is merged or released. This extends the `CLAUDE.md` pin rule from "upstream commit" to "our PR
commit", so it needs the user's OK. **If the user declines**, the importer on `main` waits for the upstream merge; the decoding the oracle work needs
(M15-2, M15-3, the upstream evidence) runs from a branch `m15-parser-pin` that never merges to `main`.

### Smoothing fit-to-curve strokes (M15-1)

1. **Centripetal Catmull-Rom at render time (chosen)**, subdivided in page space to a fixed tolerance (scene geometry is
   built once per page, independent of zoom; tolerance and cap in the plan). Passes through every stored point; centripetal parameterisation has
   no cusps or self-intersections on sharp turns. Pressure is interpolated along the same parameter.
2. Cubic Bezier fitting (OneNote's own `FitToCurve` in the Windows Ink API is a Bezier fit). Rejected for now: a fit
   does not pass through the points, so hit testing and the eraser would disagree with what is drawn, and its exact
   tolerances are unknown. Revisit only if the oracle shows a visible difference at 400 %.
3. Smoothing at import into stored points. Rejected by the anti-goals.

### Pressure curve and dots (M15-3)

The curve stays `oxnote_ink::radius` (one function, shared by live and imported ink, desktop and web) with a floor
and a gamma fitted to OneNote: the laptop writes pressure ramps (light to heavy) and single dots in OneNote with a
real pen, the `.one` is decoded with the M15-1 parser (raw pressure per point), and OneNote's rendered width is
measured from screenshots at 400 %. Raw device ranges from the M10-5 log are checked first (a driver can compress
them). A dot (single-point stroke) gets OneNote's diameter for the same pen width and pressure. sRGB vs linear blending
of the anti-aliased edge is only changed if the M9 Task 8 side by side found a difference.

### Width of resized drawings (M15-2)

The rule (uniform scale of width, geometric mean of x and y scale, or none) is measured: the laptop resizes the same
drawing to 50 %, 200 % and 2:1 in OneNote and measures the rendered width; the importer applies the measured rule
using the container scale from the parser. Check also against the fetched `scaled_ink.one` (sx 1.0, sy 7.18).

### Image positions (M15-4)

Extend the harness oracle to emit each image's `Position` and `Size` from OneNote's page XML and compare them to the
importer's layout for every image on P1 and P2 (laptop, local only). If the 8 differ, find the rule, fix it, and add a
synthetic fixture. If they match (a matching error in the original ad-hoc comparison), record that and close M15-4.

### Page backgrounds (M15-5)

Blocked on the user: a publishable `.one` with every pattern, made under a neutral Office author name. Then a second
upstream PR exposes the page properties `0x1cd3`-`0x1cd8` and the nested list `0x352c` as a `PageBackground`, proved
against `testdata/onenote-oracle/page-backgrounds.xml`, and the importer maps it to `oxnote_core::PageBackground`. If
the `.one` has not arrived when everything else is done, M15-5 moves to M13 (import coverage) with a note and M15
closes without it.

## Decided (by whom)

- Generic dims + flags + scale in one upstream PR, coordinated with #55: supervisor's call from the M15-1 text
  ("coordinate rather than compete"; "every dimension generically").
- Only pressure enters the oxnote model; tilt is parser-only: supervisor's call (non-goal above; costs a re-import
  later if tilt is wanted, since the importer would then need to read it).
- Pressure is normalised `(raw - lower) / (upper - lower)` clamped to 0..1, absent when `ignore_pressure` is set or
  the stroke has no pressure dimension: M15-1 text.
- Fit-to-curve: stored as a per-stroke flag; centripetal Catmull-Rom at render time: M15-1 text ("or equivalent").
- Antialiased flag and raster operation: read and exposed upstream; oxnote keeps its existing highlighter mapping
  and ignores `antialiased` (always false in the samples, and oxnote anti-aliases every stroke).
- Temporary pin of our PR commit: **approved by the user 2026-12-08**.

## Left to the builder

- Field names and serde layout of the new optional stroke fields (pressure may already exist on live-ink points; reuse
  it), within the store format rules.
- Subdivision tolerance of the curve, as long as the 100 % budget holds and the property test (curve passes through
  every point, stays within a small band around the polyline) passes.
- The exact upstream API shape (getters, types), following upstream conventions and the maintainer's #55 review.

## Verification

- Upstream: parser unit tests on synthetic paths (3 dimensions, ignore-pressure, unknown extra dimension, scaled
  container); insta snapshots updated; the evidence note in the PR (public samples' pressure ranges and a ramp written
  in OneNote decoding monotonic).
- oxnote: importer unit tests on synthetic strokes; a probe snapshot with pressure on a vendored public sample
  (`handwriting_recognition.one`); the property test for the curve; goldens for a fit-to-curve stroke and a pressure
  stroke; the `SNAPSHOT_FORMAT` test; bench numbers on the iGPU within budget.
- Oracle (Windows): ramps and dots match OneNote's width within 1 device px at 100 % and 400 %; resized drawings
  match; image positions match for every image on P1/P2; P1/P2 pages look like OneNote side by side.
