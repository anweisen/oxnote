# M9 Import fidelity

Status: closed 2026-12-16. Goal: imported OneNote pages look like they do in OneNote: titles, images, ink, text and page backgrounds
at their real positions and sizes. Every fix ships a regression test on a publishable or synthetic fixture; private
samples (P1, P2) are local checks only (`OXNOTE_PRIVATE_P2`, see `crates/oxnote-import-one/tests/fixtures.rs`).
OneNote itself is the oracle: `tools/onenote-harness` with `--onenote` on a Windows machine with OneNote.

Split 2026-12-07: M9 is the page look (M9-2, M9-3 rendering, M9-5, M9-8); the ink-data items moved to
[M15 Ink fidelity](m15-ink-fidelity.md) (M9-4, M9-6, M9-7, pressure curve and dot size).

Result: imported pages open at OneNote's 100 % with its header (title font, long localized date), page backgrounds
drawn like OneNote at every zoom, and thin or translucent ink covered once per stroke. The pressure curve, dot size and
the remaining thin-ink weight difference at 50 % continue in M15-3.

Spec: [2026-12-07-m9-import-fidelity-design.md](../specs/2026-12-07-m9-import-fidelity-design.md).
Plan: [2026-12-07-m9-import-fidelity.md](../plans/2026-12-07-m9-import-fidelity.md).

### M9-1 Page without title and images, ink bunched in the top left corner

Status: done (`944cc69`; the user confirmed the page on a release build of `2095964`, 2026-12-05; the remaining
differences are M9-5).

Report: one page of P2 rendered without its title/date line and without its two images, with all ink drawn in the top
left corner and outline text missing.

Findings: the symptom came from a stale debug build from before the M3 canvas; current `main` renders the page
correctly (desktop release, `oxnote render`, web) and `private_sample_p2` passes. Fixed on the way:
- title and created date drawn by the canvas as a OneNote-style header (`e2fb393`, `5f7c278`; decision in
  `AGENTS.md`, numbers in `specs/2026-12-04-m3-viewer-design.md`);
- ink container offsets covered by tests (`a98f359`);
- a cached snapshot of another import of the same notebook could be loaded: snapshots are validated by the segment
  tail hash (`9436fc3`);
- printout PDF pages get their size from the PDF instead of being drawn at full size into a smaller box (`85f374a`);
- images are drawn at their layout box like OneNote (`944cc69`; matches OneNote for 343 of 343 images on P1/P2).
Folders imported before these commits keep the old sizes until re-imported.

Done when: the user confirms the page on a current build.

### M9-2 Page backgrounds (rule lines, grid) pixel-perfect like OneNote

Status: done (`46c9ad5`; checked against OneNote on Windows 2026-12-14: OneNote keeps every line 1 px in full colour
down to its 10 % minimum, where the 12 pt grid is at a 2 px pitch; oxnote matches, also on web with WebGPU at 25 %).
Model and op log done 2026-12-08 (`Page.background`,
`create_page.background`, `set_page_background`; fields and mapping in `specs/2026-12-04-m2-store-design.md`,
Operations), canvas done 2026-12-08 (below), OneNote evidence in. The importer moved to
[M15-5](m15-ink-fidelity.md#m15-5-page-backgrounds-imported-from-one) on 2026-12-08: it needs a publishable `.one`.

Problem: OneNote pages can have a background: rule lines or a grid in several sizes and colours, an optional margin
line, a page colour. oxnote ignores it. Handwriting is aligned to these lines, so any offset or spacing difference
makes every handwritten page look wrong.

Scope:
- Importer: moved to [M15-5](m15-ink-fidelity.md#m15-5-page-backgrounds-imported-from-one) (2026-12-08). The
  format change (model, op log) is done here.
- Canvas (desktop + web): draw them under the ink with OneNote's exact spacing, origin and line width at every zoom.
- Verify against OneNote on Windows (harness oracle, side-by-side screenshots of the same page) for every pattern
  OneNote offers, including pages with ink written on the lines.
- Tests: one importer test per pattern (public or synthetic fixture), a golden render test.

OneNote oracle (Windows, OneNote 16.0.20625, 2026-12-08; XML in `testdata/onenote-oracle/page-backgrounds.xml`):
- Menu presets (`RuleLines` spacing in pt): rule lines 13.43, 23.76, 33.12, 46.80, each with a margin line
  `#FF5050`; grid 12.0, 28.346 (1 cm), 42.520 (1.5 cm), 56.693 (2 cm). Default line colour `#CAEBFD`; the line
  colour menu offers 17 colours and none. OneNote keeps any spacing, line colour, margin colour, missing margin, page
  colour and paper size set through `UpdatePageContent`.
- At 100 % zoom on a 100 % display (external WQHD monitor), 1 pt is 1.333 physical px (spacing 23.76 pt =
  31.69 px, 28.35 pt = 37.80 px), i.e. 96/72. The same monitor at 125 %: 28.35 pt = 47.25 px, 1.667 px/pt. So
  OneNote's 100 % zoom follows the display scale (px per pt = display scale x 96/72, as oxnote maps it). Lines are
  1 px at every preset.
- Origin: every rule line, grid line and the margin line pass through (36.0 pt, 17.25 pt) from the canvas top-left
  (the margin line at x = 36 pt, where the title text starts too); lines repeat from there in both directions, also
  above that point under the header.
- The section itself is `testdata/onenote-oracle/page-backgrounds.one` (2026-12-08): the author name and initials,
  stored as length-prefixed UTF-16 strings, were replaced in place by same-length placeholders (`oxnote tester`,
  `OT`). OneNote opens the scrubbed file with all 16 pages and identical `PageSettings`, and `oxnote import` reads it
  the same as the original. Input for the background importer (M15-5).

Canvas (done 2026-12-08, `oxnote-canvas/src/background.rs`, desktop and web): the page colour replaces the clear
colour; rule, grid and margin lines are drawn in their own pipeline before everything else, through (36, 17.25) pt in
both directions, 1 device px wide at every zoom, on the pixel that holds the position. A line set keeps its full colour
while its on-screen spacing is at least 2 px and fades linearly to nothing at 1 px (lines closer than a pixel would
fill the page). Oracle (Task 8, OneNote 16 at 25 % on all 16 fixture pages): every line stays 1 device px in full
colour, even the 12 pt grid at a 4 px pitch, and at 10 % the 12 pt grid at a 2 px pitch. A spacing that is not finite
and positive is ignored. Goldens `page_backgrounds_100` and `page_backgrounds_25` (every fixture pattern built in code;
page 15, A4, draws like page 7 as oxnote has no paper size), `background_lines_are_one_device_pixel`,
`background_lines_stay_under_ink_when_panned` (a panned, zoomed view keeps ink written on a line on that line); the
browser test opens a page whose grid comes from another device's log. The page colour is drawn opaque (its alpha is
ignored).

### M9-3 Zoomed-out ink is jagged, pressure width differs from OneNote

Status: done (checked against OneNote on Windows 2026-12-14, P2 page 1.1, ink darkness sum with imported pressure:
25 % zoom 186 vs OneNote 195; 50 % zoom 902 vs 1181, oxnote lighter and less crisp: moved to M15-3). In M9: joint darkening, anti-aliasing at low zoom,
one shared pressure function (done 2026-12-08: `oxnote_ink::radius`, used by the canvas; `bench -- --synthetic-large`
measures a large ink page); the pressure curve fit moved to M15-3.

Coverage (done 2026-12-08): ink narrower than 2 px on screen or translucent is drawn with one coverage per stroke: a
pixel takes only the stroke's nearest segment (the fragment shader checks up to 8 neighbouring segments, read from the
instance buffer bound as storage in windows under the device limit). Wider opaque ink and highlighters (max blending in
their layer) keep the old path. Goldens
`thin_stroke`, `translucent_stroke` (centre-line alpha spread 0.006 and 0.000, was 0.542 and 0.204). Intel iGPU,
synthetic large page: 100 % zoom 8.97 ms (baseline 8.50, +5.5 %); full page 72.3 ms (baseline 34.3): level of detail
there is M10-4. Rejected by measurement: a per-stroke depth test (first fragment wins, so strokes get holes; +51 %
full page) and a coverage layer per batch of strokes (exact, but 8x full page, 2x at 100 %). Golden
`ink_in_many_storage_windows_matches_one_window` draws the same ink with windows of 64 shapes, so the multi-window
path of large pages is covered.

WebGL2 (done 2026-12-29) has no storage buffers in fragment shaders: there the instances are in an `Rgba32Uint` texture
instead of a vertex buffer, 48 bytes each as before, and both shaders read it (`shaders/owners_tex.wgsl`; the algorithm
in `shaders/owners.wgsl` is the same). Ink is sent once, so uploads cost what they did. A copy of the geometry beside the
vertex buffer was rejected: 80 bytes a segment, uploads 17 % (opaque) and 20 % (pencil) slower. Golden
`webgl_data_texture_coverage_matches_storage_path`: every pixel as with storage buffers.

Known limits (for the oracle check): a pixel is checked against at most 8 neighbouring segments each way; the gate
is per segment, so a pressure stroke whose width crosses 2 px on screen still blends twice at the joint where it
crosses.

Problem (seen on Windows with a real pen): at low zoom handwriting has jagged edges, and stroke width as a function of
pressure looks different from OneNote. Imported ink must look like OneNote: same width curve, same smoothing,
anti-aliased at every zoom.

Scope:
- Compare oxnote and OneNote on the same imported page at several zoom levels (harness oracle on Windows).
- Anti-aliasing in the stroke shader (MSAA or analytic AA); pressure-to-width mapping for imported and new ink.
- Tests: golden for thin anti-aliased strokes at low zoom; a test for the imported pressure-to-width mapping.
- Note: `onenote_parser` gives x/y only for imported ink (no pressure; see `AGENTS.md` Gotchas), so imported width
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

Status: moved to M15 as M15-4 (2026-12-07).

While checking M9-1, 8 images on P1/P2 could not be matched to OneNote by position (their size rule is fine). Find
out whether they are misplaced and fix if so, with a synthetic fixture.

### M9-5 Page header and overall look still differ from OneNote

Status: done (`a8c781c`; checked against OneNote on Windows 2026-12-14: title 511 x 28 px vs OneNote about 516 x 29 at
125 %; rule, date and time matched on 2026-12-09). Dot size continues in M15-3.

Done so far (2026-12-08): pages open at 100 % on desktop and web (Fit width stays a button); the header uses the
measured OneNote numbers (P2 page 1.1, PageTitle QuickStyle) and draws the long localized date with the time set
apart (Windows and web from the system or browser locale, English in UTC elsewhere); golden `page_header`.
Fix (2026-12-09): the title font "Calibri Light" was never found on Windows (fontdb files it as family "Calibri",
weight 300), so the title fell back to Noto Sans, about 17 % wider; legacy names like "Calibri Light" now resolve to
the family with that weight, for the header and imported text.

Report (user, side-by-side of P2 page 1.1, OneNote vs desktop release on Windows at 125 % display scale, 2026-12-05):
content positions match (ink, images and text keep the same proportions to each other), but the page as a whole
does not look like OneNote:
- page header: OneNote draws the title in a lighter, relatively smaller font (title width is ~0.82 of the image
  width in OneNote, ~0.94 in oxnote), a long localized date ("Tuesday, 16 September 2025" in the system language)
  with the time set apart, and a rule under the title only; oxnote uses `YYYY-MM-DD HH:MM` and a different font.
  User decision 2026-12-07: show the date like OneNote (long date in the system language, time set apart);
- the whole page looked about 0.65 times as large as OneNote's: unclear whether the two windows had different zoom
  levels or oxnote's zoom 100 % is not OneNote's 100 % at this display scale (to measure);
- the rule/grid background is missing (M9-2), stroke width differs (M9-3), a single-point stroke (a dot) is drawn
  larger than OneNote's.

Done when: the same page at the same zoom matches OneNote's header (font, size, date format, rule) and scale, checked
side by side on Windows; a golden test for the header.

### M9-6 Imported ink keeps pressure and OneNote's stroke flags

Status: moved to M15 as M15-1 (2026-12-07).

Problem: OneNote stores per-point pressure (and on some pens tilt) as extra dimensions of the ink path, plus per-stroke
flags: fit to curve, anti-aliased, ignore pressure, raster operation. `onenote_parser` parses the flags and the
dimension list but exposes only x/y, so imported handwriting has a constant width, no taper and no smoothing hint.

Expected:
- Upstream first (importer decision in `AGENTS.md`): a PR to `onenote_parser` that exposes every path dimension
  generically (id, unit, resolution, lower and upper limit, values), not only pressure, plus the four flags; then
  move the pin. A narrow fork only if upstream stalls.
- Imported strokes use the same ink model as live ink: raw pressure normalised by the dimension's limits, absent when
  the stroke ignores pressure; units from the dimension record. Width is computed at render time from the style and
  pressure (never baked into the points), so tuning the curve (M9-3) needs no re-import.
- Fit-to-curve strokes are drawn as a smooth curve through the stored points at render time (centripetal
  Catmull-Rom or an equivalent: no cusps, no overshoot loops on sharp turns); the stored points stay raw.
- Folder format: new fields optional, older folders load unchanged (`specs/2026-12-04-m2-store-design.md` rules).

Verify: parser and importer unit tests on synthetic paths (3 dimensions, ignore-pressure, unknown extra dimension);
a property test that the fitted curve passes through every stored point and stays inside a small band around the
polyline; a probe snapshot with pressure on a public sample with ink; the harness oracle on Windows at 100 % and
400 % on a page written with a pressure pen.

### M9-7 Stroke width of resized ink drawings

Status: moved to M15 as M15-2 (2026-12-07).

Problem: when an ink drawing was resized in OneNote, its points are scaled on import but its pen width is not, so
resized handwriting looks too thin or too thick.

Expected: widths match OneNote. The rule (uniform factor, geometric mean of x and y scale, or no width scaling at all)
is measured with the oracle, not assumed; non-uniform scaling is covered.

Verify: oracle on drawings resized to 50 %, 200 % and non-uniformly (2:1), plus the fetched scaled-ink sample; an
importer test asserting the measured width ratio.

### M9-8 Fuzz-found panic in onenote_parser

Status: done (`e29b1fc`, `onenote_parser` 2.1.1, 2026-12-08; weekly fuzz on main to confirm). Fixed upstream in
release 2.1.1 (checked add in `resolve_to_reader`), so no upstream PR: oxnote moved from the git pin to crates.io
2.1.1, both crash seeds are in `fuzz/regressions/import_section/` and the fuzz corpus, the test
`crash_seeds_return_errors` checks they import without a panic, and the browser test opens one and then a valid
sample in the same page.

Problem: the weekly fuzz run on main (run 47833156829, 2026-12-07) found a panic in the pinned `onenote_parser` at
`crates/parser/src/onestore/desktop/common/file_chunk_reference.rs:22`, reached by the importer on mutated `.one`
input. Natively `guarded` turns it into an error, but on wasm a parser panic aborts the whole module (`AGENTS.md`
gotcha), so a broken file can take the web viewer down.

Expected:
- Minimize the crashing input (`cargo fuzz tmin`) into a regression seed in the fuzz corpus or `testdata/`, built
  from public samples only (no private data).
- Report and fix it upstream as a PR (announce to the user first, per the upstream rule), then move the pin.
- Until then the importer never panics natively: the call stays behind `guarded`, covered by a test on the seed.

Verify: the seed imports without a panic (error or partial import) on native and wasm; the weekly fuzz run on main is
green.

### M9-9 Fuzz-found non-finite PDF page size

Status: done (2026-12-08; weekly fuzz on main to confirm). A page whose box gives no finite, positive size
is an error (`PdfError::BadPageSize`) from `page_size` and `render`, not a clamped size: callers already fall back
to their default page size on an error. The minimized seed is `fuzz/regressions/pdf_open/crash-42021938c3a373dc-min`
(test `crash_seeds_give_usable_page_sizes_or_errors`); the fuzz workflow copies it into the `pdf_open` corpus.

Problem: the fuzz run 47942149025 (2026-12-08) failed in `pdf_open`: a mutated PDF gives an `oxnote-pdf` page size that
is not finite (`fuzz/fuzz_targets/pdf_open.rs:13` asserts finite sizes). A non-finite size would reach layout and
rendering (NaN positions, huge allocations).

Expected: `oxnote-pdf` never returns a non-finite or negative page size: such a page gets an error or a clamped default
size (pick one, document it in the M5 spec). The minimized input becomes a regression seed in `fuzz/regressions/`.

Verify: a unit test on the seed; the weekly fuzz run on main is green.
