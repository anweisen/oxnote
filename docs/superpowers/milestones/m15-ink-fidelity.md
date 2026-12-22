# M15 Ink fidelity

Status: in progress. Goal: imported handwriting has OneNote's pressure, taper, smoothing and width, and the width
curve matches OneNote; page backgrounds come along on import (M15-5). Split off M9 on 2026-12-07 (M9 spec, "Import
fidelity: page look"): these items wait on an upstream `onenote_parser` change and on oracle data. Same rules as M9:
synthetic or publishable fixtures, private samples local only, OneNote as oracle on Windows.

Spec: [2026-12-08-m15-ink-fidelity-design.md](../specs/2026-12-08-m15-ink-fidelity-design.md).
Plan: [2026-12-08-m15-ink-fidelity.md](../plans/2026-12-08-m15-ink-fidelity.md).

### M15-1 Imported ink keeps pressure and OneNote's stroke flags

Status: done, oracle check pending (Task 10) (importer keeps pressure and fit-to-curve, `onenote_parser` pinned to our PR commit on the `anweisen/onenote.rs` fork; probe fields `ink_pressure_strokes`, `ink_curve_strokes`; model and store: `Stroke.fit_to_curve`, snapshot format 3; canvas draws fit-to-curve strokes as a centripetal Catmull-Rom, `oxnote_ink::curve`; the synthetic bench page with every stroke fit-to-curve was over the frame budget, full page 116 ms, 100 % 13.7 ms; within it since M10-4: 4.74 ms and 3.54 ms, numbers in `milestones/m10-canvas-ux.md`). Moved from M9-6 (full text in git history of `milestones/m9-import-fidelity.md`, `c041eff`).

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

Status: done (2026-12-21, rule "none", regression test only). Moved from M9-7.

Measured (oracle W4, OneNote on Windows, vector PDF export): synthetic 4 pt strokes without pressure (horizontal,
vertical, diagonal) inserted at 100 %, 50 %, 200 %, 2:1 and 1:2 are all 4.008 pt wide, ratio 1.0 in every case.
Fetched `scaled_ink.one` (container sx 1.0, sy 7.18): both strokes 3.9 pt = 2.8346 pt nominal x 1.375 (the M15-3
curve at p 0.75), so the container scale has no effect. Rule: none, OneNote never scales the pen width with the
drawing; the importer already keeps the nominal width. Test `scaled_ink_keeps_nominal_width` (`tests/fixtures.rs`,
skips without the fetched file). Not measured: resizing by hand in the OneNote UI.

Problem: resized ink drawings get scaled points but not a scaled width. Recon: the parser does not expose the scale
factor; P2 has non-uniformly scaled containers (x about 0.5, y 1.0). Expected: widths match OneNote; the rule
(uniform, geometric mean, none) measured with the oracle. Verify: oracle on 50 %, 200 % and 2:1 drawings plus
`scaled_ink.one`; an importer test on the measured ratio.

### M15-3 Pressure curve and dot size like OneNote

Status: done (2026-12-21), Windows look pending (Task 10: ramps, dots and thin ink at 30 % and 50 % side by side with
OneNote). Split off M9-3 (pressure curve) and M9-5 (dot size) on 2026-12-07.

Measured (oracle W1-W3, OneNote on Windows; raw captures on the laptop): OneNote draws a point
`nominal width x (0.25 + 1.5 p)` wide, linear in pressure (p 0.5 is the nominal width). 400 % captures of 18 strokes
(5.333 px/pt), 55 k columns aligned to the decoded points (alignment error 0.2 px):

| Pen (nominal) | Fit | rms |
|---|---|---|
| 9.921258 pt | 0.2452 + 1.5003 p | 0.0019 |
| 1.417323 pt | 0.2178 + 1.4998 p | 0.013 |

Both offsets carry the same -0.25 px edge bias of the measurement, so floor 0.25. Median OneNote width / nominal
(wide pen), the `radius_matches_oracle` cases (within 2 %): p 0.130 -> 0.440, 0.227 -> 0.586, 0.317 -> 0.721,
0.424 -> 0.882, 0.544 -> 1.061, 0.656 -> 1.228, 0.750 -> 1.371; measured p 0.11-0.75, above that extrapolated.
Pressure-free ink is nominal width (4.008 pt for a 4 pt pen in the PDF export). The old `0.2 + 0.8 p` drew 58-63 %
of OneNote's width at p 0.3-0.75: the "imported ink too thin" report. Dots (W2, 61 dots, 0.709 and 9.921 pt pens)
follow the same curve at their peak pressure (median error -0.03 to -0.21 pt); oxnote never enlarged dots, the old
curve made wide dots 0.70-0.75 of OneNote's size, and thin dots (0.93-0.96) are under 1 px at 100 %, drawn with the
canvas's 1 px minimum and faded alpha. Live ink (W3) records pressure correctly (p 0.02-0.60); a trial build with the
new curve looked "similar to OneNote", so the live mapping in `host/child.rs` is unchanged. Edge blending: no
difference recorded in the M9 Windows side by side, sRGB vs linear not needed.

Done: `oxnote_ink::radius` uses `PRESSURE_FLOOR` 0.25 and `PRESSURE_PEAK` 1.75 (gamma 1, so no exponent; no separate
dot scale, a dot is `2 * radius`); canvas (desktop, web, wet ink, all detail levels), hit testing, the stroke index and
the SVG/HTML export all go through it, and margins around ink (SVG padding, editor block estimate and selection
frame) use `oxnote_ink::max_radius`, since hard pressure is now wider than the nominal width. Tests
`radius_matches_oracle`, `radius_monotone_and_finite`, `dot_hit_follows_the_pressure_curve`, `dot_matches_oracle`,
`selection_bounds_cover_hard_pressure`, SVG `pressure_dot_follows_the_curve`. Goldens `ink`, `pressure_ramp`,
`anchored_zoomed`, `lifted_selection`, `pdf_tiles`, `coarse_full_page`, `coarse_top` re-blessed (only ink grew);
`coarse_top` vs full detail max channel difference 57 -> 86 (level 1 bound 64 -> 96, wider opaque ink; level 2 stays
64). A point without pressure counts as `NOMINAL_PRESSURE` 0.5 (`drawn_pressure`) wherever pressure is interpolated
(fit-to-curve, motion level), not as 1. Coarse levels 1 and 2 keep the drawn outline within their tolerance (half a
pixel where used): a span is split while centre-line distance plus radius error, checked along every replaced
segment, exceeds it; a stroke collapsed to a dot stays where the collapse was measured with its hardest point's
pressure (`coarse_levels_keep_width_peaks`, `coarse_levels_keep_width_between_samples`,
`coarse_dot_keeps_peak_width_and_place`, `coarse_outline_within_tolerance_on_random_strokes`, all comparing the
drawn capsules;
`motion_keeps_a_nominal_point_between_hard_ones`, `missing_pressure_interpolates_as_nominal`); coarse segments on
the synthetic bench page +0.7 % (level 1) and +0.8 % (level 2). Intel iGPU
`bench -- --synthetic-large`: full page 3.56 / 4.14 ms, zoom 100 % 2.56 / 2.65 ms, fit-to-curve full page 4.86 / 5.52 ms
and zoom 100 % 4.52 / 4.34 ms (mean / p95; the old curve on the same run 4.94 and 4.45 ms), within budget.

Problem: the width curve (`0.2 + 0.8 p`, one function in `oxnote-ink` since M9) is a guess, and a single-point stroke
(a dot) is drawn larger than OneNote's. Expected: one curve (floor, gamma) shared by live and imported ink on every
platform, fitted to pressure ramps written in OneNote and decoded via M15-1 (raw device ranges from the M10-5 log
checked first); dots sized like OneNote's; thin ink at 50 % as dark and crisp as OneNote's (M9 check 2026-12-14: darkness sum 902
vs 1181, darkest pixel 31 vs 0); sRGB vs linear edge blending matched to the oracle if the M9 final check
found a difference. Verify: oracle comparison of ramps and dots; unit tests for the fitted curve.

**Imported handwriting looks much thinner on Windows (2026-12-19).** Reported again by the user on 2026-12-21.
Reproduce on P2 with matched page scale,
display scaling and crop in OneNote and oxnote. Check 100 % and 400 % for geometric width, then 30 % and 50 %
for contrast. Trace the same strokes from source pressure limits, samples, ignore-pressure flag and pen size
through import, drawing transforms (M15-2), cache reload and final width. Compare constant-pressure controls
with pressure ramps, then full detail with reduced detail. Measure width across straight segments and integrated
darkness separately to distinguish pressure or scale errors from edge blending and detail reduction.

Verify: identify the first stage that diverges, reproduce it on a public or synthetic fixture with a failing
regression test, and compare the corrected widths and darkness with matched OneNote captures. Check live ink
and dots too if the shared curve changes.

### M15-4 Images not matched by position against OneNote

Status: done (`5190357`; P1 W5 on the laptop 2026-12-21: 465 of 465 images within 0.05 pt, the 15 user-resized printouts included, so OneNote keeps the 1.44 pt after a resize). Moved from M9-4.

W5 on P2 (2026-12-16, OneNote COM page XML vs `oxnote probe`, 348 page-level images): every position on P2 matches
OneNote (< 0.01 pt). P1 has no W5 run yet, so the 8 earlier M9-1 unmatched images (which were on P1/P2) are checked
for P2 only so far. On P2 sizes, 201 of 348 images are exactly 1.44 pt (0.04 half inches = 0.02 in, i.e. 0.72 pt per
side) larger in OneNote in both width and height, and the other 147 match exactly (111 user-resized, 34 auto-fit to
width 360 or height 468, and 2 unresized images smaller than the auto-fit box). Checking the `.one` properties shows
those 201 are exactly the printout images (`DisplayedPageNumber` `0x14003480` set, exposed by `onenote_parser` as
`Image::displayed_page_number()`). The 2026-12-16 W5 re-check also corrected the earlier 2026-12-14 reading of the
public sample (`testdata/onenote-rs/New Section Group`, Test Page 3, `DisplayedPageNumber = 1`, layout 12.395833 x
17.541666 half inches = 446.25 x 631.5 pt): the harness diff prints `expected <OneNote>, nearest <oxnote>`, so
OneNote's size is 447.69 x 632.94 pt (+1.44 pt, not 444.81 x 630.06 pt), matching the M9-1 printout scan (595.32 x
841.92 pt -> OneNote 596.8 x 843.4 pt). `display_size` in `oxnote-import-one/src/content.rs` now adds 1.44 pt per axis
when `displayed_page_number().is_some()` (enlarging the box; printout images inside outlines, 5 on P2, take the same
path and are unverified because the harness compares page-level `image_rects` only), unit and fixture tests cover it,
probe snapshots are updated, and `real:New Section Group/oxnote@onenote` is removed from
`tools/onenote-harness/known-failures.json`. No synthetic case was added under `tools/onenote-harness/cases/`:
OfficeIMO does not write `DisplayedPageNumber` (and its sections lack an original author for `onenote_parser`), so
`real:New Section Group` under `--onenote` is the substitute covering the printout rule.

Deciding check for Task 10 (P1 W5 and `real "testdata/onenote-rs/New Section Group" --onenote`): P2 has 0 user-resized
printouts, so P2 cannot tell "printout" from "printout not resized by the user". P1 has 15 printouts with
`IsLayoutSizeSetByUser` set (10 at the unbordered 595.32 x 841.92 pt with `picture = None`, 5 resized). Those 15 now
get +1.44 pt unverified because `onenote_parser` parses `IsLayoutSizeSetByUser` (`0x08001CBD`) internally but does not
expose it on `Image`. If OneNote drops the 0.72 pt border once a printout is resized, those 15 would be 1.44 pt off
(past the harness's 1 pt tolerance) and would need `is_layout_size_set_by_user` exposed upstream in `onenote_parser`.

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


### M15-6 Ink stores its drawn width, not a source's pressure semantics

Status: implemented (2026-12-21, Task 11). Legacy log, SVG, width and hit probes in `testdata/legacy-ink`
and the CLI and editor integration tests. Snapshot format 5 rebuilds older caches.

Problem: the model stores each point's raw pressure and every renderer (canvas, hit test, coarse levels, export)
turns it into a width through one global curve (`radius`, M15-3: OneNote's `0.25 + 1.5 p`). The curve belongs to
OneNote, not to the ink:
- A curve change in a new release silently changes every existing note, and two synced devices on different versions
  draw the same note differently.
- Other sources do not fit a single pressure curve. GoodNotes (PencilKit) stores a resolved size per point, and
  Samsung Notes uses a different curve per pen type. Taper and pencil shading depend on speed and tilt, not only on
  pressure.
- Pen presets (M16-2) need their own response, and once chosen it must not change old strokes.

Decision: the drawn width is part of the ink, like PencilKit's per-point `size`.
- `InkPoint` gets an optional width factor `width_factor` relative to `Stroke.width`. The drawn diameter is
  `Stroke.width * width_factor`, and an unresolved point uses the frozen legacy response or 1.0 without pressure.
  Restyling the width of a selection changes only `Stroke.width`.
- Every source resolves its own semantics once, where it can be tested against that source:
  - The OneNote importer sets `width_factor = 0.25 + 1.5 p` (M15-3 oracle), or leaves both channels absent with ignore-pressure.
  - Live input sets `width_factor` from the selected pen's response at capture time; that response is the M16 preset, today
    the M15-3 curve.
  - Future GoodNotes or Samsung importers map their size and pen-type curve the same way.
- `pressure`, `tilt` and `azimuth` stay as optional raw channels for restyling and lossless export, with pressure used as a fallback only for unresolved points.
- The renderer, hit test, coarse levels and export read only `Stroke.width * point_factor(point)`; `radius` takes the factor instead of pressure.
- Store: a new optional point channel in the packed point codec. `SNAPSHOT_FORMAT` is bumped and the op format
  stays readable. A stroke written before this change has no `width_factor`, so it is resolved on read with the M15-3 curve
  from its pressure. The pixels of existing notes do not change.

Verify:
- Codec round trip with and without `width_factor`.
- An old-format log reads with the same widths as before the change, through a golden on a fixture written before
  it.
- An importer test that `width_factor` follows the oracle table.
- A live-stroke test that `width_factor` comes from the pen response.
- A test that changing the default curve does not change stored strokes.
- The `snapshot_format_reviewed_for_every_op_and_field` list is updated.

### M15-7 Wide dots with several samples are smaller than OneNote's

Status: needs check (Windows: W6 dots per sample data). Curve fitting now keeps the widest sample at repeated positions,
as its own disc: the spans beside it do not widen. This need not explain the measured dots: no fitted wide dot in P1 or
P2 lost width before, and those files have no 9.921 pt pen. In P1 and P2, 9 344 of 126 470 fitted strokes start wider
than before (median 0.03-0.05 pt), as wide as their raw samples. A synthetic five-sample 9.921 pt pen
dot grew from 7.131 to 7.596 pt, matching the raw discs at all four detail levels with fitting on or off. Hit testing, the index and SVG use the outer disc when it contains the other endpoint. Windows W6 repeat pending.

Measured (Windows, 2026-12-22, release `7858cfd`): at 400 % ramps match OneNote (98-99 % of 47 000 columns within 1 px)
and dots stored as one point are exact, but dots of the 9.92 pt pen stored as several samples are drawn 0.1-0.8 pt
smaller than in OneNote, more so for larger dots (oxnote = 0.93 x OneNote + 0.24 pt; 45 % within 1 px). At 100 %, 94 %
are within 1 px.

Expected: a dot with several close samples is as wide as OneNote's at 400 %. Find out first whether drawing loses the
peak width (fit-to-curve, resampling, detail levels) or whether OneNote draws more than the widest sample.

Verify: a synthetic multi-sample dot whose drawn extent is checked against its samples; then the W6 dot comparison again
on Windows.
