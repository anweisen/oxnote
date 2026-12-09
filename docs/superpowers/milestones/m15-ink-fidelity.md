# M15 Ink fidelity

Status: in progress. Goal: imported handwriting has OneNote's pressure, taper, smoothing and width, and the width
curve matches OneNote; page backgrounds come along on import (M15-5). Split off M9 on 2026-12-07 (M9 spec, "Import
fidelity: page look"): these items wait on an upstream `onenote_parser` change and on oracle data. Same rules as M9:
synthetic or publishable fixtures, private samples local only, OneNote as oracle on Windows.

Spec: [2026-12-08-m15-ink-fidelity-design.md](../specs/2026-12-08-m15-ink-fidelity-design.md).
Plan: [2026-12-08-m15-ink-fidelity.md](../plans/2026-12-08-m15-ink-fidelity.md).

### M15-1 Imported ink keeps pressure and OneNote's stroke flags

Status: done, oracle check pending (Task 10) (importer keeps pressure and fit-to-curve, `onenote_parser` pinned to our PR commit on the `anweisen/onenote.rs` fork; probe fields `ink_pressure_strokes`, `ink_curve_strokes`; model and store: `Stroke.fit_to_curve`, snapshot format 3; canvas draws fit-to-curve strokes as a centripetal Catmull-Rom, `oxnote_ink::curve`; the synthetic bench page with every stroke fit-to-curve is over the frame budget, full page 116 ms, 100 % 13.7 ms, open). Moved from M9-6 (full text in git history of `milestones/m9-import-fidelity.md`, `c041eff`).

Problem: OneNote stores per-point pressure (and tilt) as extra path dimensions plus per-stroke flags (fit to curve,
anti-aliased, ignore pressure, raster operation); `onenote_parser` exposes only x/y. Recon 2026-12-07: the private
samples have about 290k strokes with pressure, altitude and azimuth; vendored `handwriting_recognition.one` and
`joplin ink.one` have pressure; upstream PR #55 (pressure only, by someone else) has had changes requested since
2026-11-24. Coordinate with it rather than open a competing PR.

Expected: upstream PR exposing every dimension generically (id, unit, resolution, limits, values) and the four flags,
then move the pin; imported strokes use the live ink model (pressure normalised by the dimension limits, absent when
ignored), width computed at render time; fit-to-curve strokes drawn as a centripetal Catmull-Rom (or equivalent)
through the raw points; folder format fields optional.

Verify: parser and importer unit tests on synthetic paths; a property test that the fitted curve passes through every
point and stays near the polyline; a probe snapshot with pressure on a public sample; oracle at 100 % and 400 %.

### M15-2 Stroke width of resized ink drawings

Status: open. Moved from M9-7.

Problem: resized ink drawings get scaled points but not a scaled width. Recon: the parser does not expose the scale
factor; P2 has non-uniformly scaled containers (x about 0.5, y 1.0). Expected: widths match OneNote; the rule
(uniform, geometric mean, none) measured with the oracle. Verify: oracle on 50 %, 200 % and 2:1 drawings plus
`scaled_ink.one`; an importer test on the measured ratio.

### M15-3 Pressure curve and dot size like OneNote

Status: open. Split off M9-3 (pressure curve) and M9-5 (dot size) on 2026-12-07.

Problem: the width curve (`0.2 + 0.8 p`, one function in `oxnote-ink` since M9) is a guess, and a single-point stroke
(a dot) is drawn larger than OneNote's. Expected: one curve (floor, gamma) shared by live and imported ink on every
platform, fitted to pressure ramps written in OneNote and decoded via M15-1 (raw device ranges from the M10-5 log
checked first); dots sized like OneNote's; sRGB vs linear edge blending matched to the oracle if the M9 final check
found a difference. Verify: oracle comparison of ramps and dots; unit tests for the fitted curve.

### M15-4 Images not matched by position against OneNote

Status: waiting on W5 (low priority). Moved from M9-4. The probe now carries page-level `image_rects` and `ink_rects`
(OneNote `Position`/`Size` vs the importer's layout, compared within 1 pt by the harness); W5 runs it on P1/P2.

While checking M9-1, 8 images on P1/P2 could not be matched to OneNote by position (their size rule is fine; the 8 are
not recorded anywhere). Find out whether they are misplaced and fix if so, with a synthetic fixture.

### M15-5 Page backgrounds imported from .one

Status: done, upstream PR pending (fork branch `feat/page-background`, pinned through the `oxnote-pin` merge;
`Page::background()` with page colour `0x1d2a`, rule lines `0x1cd3`-`0x1cd8`; the importer maps it to `PageBackground`,
tested page by page against the oracle XML on `testdata/onenote-oracle/page-backgrounds.one`, probe snapshot). Found:
the spacing is in half inches like the page size (private grids are 1 cm, not 2 cm); vertical kind 1 is a grid, 3 the
margin line; `0x352c` is the same on every sample page whatever its settings, so it is not exposed. Moved from M9-2 /
M9 plan Task 7 on 2026-12-08; model, op log and canvas are done in M9-2.

Problem: imported pages show no rule lines or grid (203 of 217 private pages have one), because `onenote_parser` does
not expose the page background.

Expected:
- Upstream PR to `onenote_parser` (announce to the user first) exposing the raw page properties `0x1cd3`-`0x1cd8`
  (visible flag, spacing, colour) and the page colour, with their meaning proved against
  `testdata/onenote-oracle/page-backgrounds.xml` (OneNote's page XML for every pattern). The nested list `0x352c`
  (angle, base unit, repeat count, colour) was dropped from scope on 2026-12-09: the sample cannot verify it (Status).
- Pin it (git pin rule in `CLAUDE.md`; while the PR is open, the fork's `oxnote-pin` merge), map it to
  `PageBackground` in `oxnote-import-one` (fields in `specs/2026-12-04-m2-store-design.md`, Operations).

Verify: an importer test on the publishable `.one`, one assertion per page against the oracle XML; a probe snapshot;
a local P1/P2 check that the gridded pages get their grid.

