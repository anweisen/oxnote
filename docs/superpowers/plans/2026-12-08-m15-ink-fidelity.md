# M15 Ink fidelity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** imported OneNote ink keeps pressure and the fit-to-curve flag, is drawn smooth, gets OneNote's width after a
resize, one fitted pressure curve and dot size for all ink; image positions checked against OneNote; page
backgrounds imported (or moved to M13).

**Architecture:** one upstream `onenote_parser` PR (fork `anweisen/onenote.rs`) exposes every ink path dimension, the
four stroke flags and the container scale; oxnote keeps pressure on `InkPoint` (exists) and adds `Stroke.fit_to_curve`;
the shared canvas (desktop + web) expands fit-to-curve strokes with a centripetal Catmull-Rom from `oxnote-ink`; width
stays a render-time function (`oxnote_ink::radius`) whose constants come from OneNote oracle measurements.

**Tech Stack:** Rust 1.100.1 toolchain (MSRV 1.95; upstream parser MSRV 1.85), wgpu 30, `insta`, goldens on llvmpipe,
bench on the Intel iGPU, `tools/onenote-harness` (.NET, Windows for `--onenote`).

**Spec:** `docs/superpowers/specs/2026-12-08-m15-ink-fidelity-design.md` (binding). Builder-check answers:
`.superpowers/sdd/2026-12-08-m15-ink-fidelity/builder-check.md`.

## Global Constraints

Full text: `.superpowers/sdd/2026-12-08-m15-ink-fidelity/constraints.md`. Every task includes these:

- Work on `main` in this repo, no worktree; push every commit right away (`git push origin main`; workflow files over
  SSH: `git push git@github.com:anweisen/oxnote.git main`).
- `export PATH=$HOME/.cargo/bin:$PATH`, then `cargo xtask ci` green before every commit.
- Commit subject: Conventional Commits ending with the item id, e.g. `feat(import-one): keep ink pressure (M15-1)`; a
  blank line, then exactly `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and
  `Claude-Session: https://claude.ai/code/session_0186hW7S36ngacbG2td6QUE2`.
- No new dependencies (crates, npm, NuGet) without the user's OK: stop with NEEDS_CONTEXT.
- Every change ships tests; a bug fix gets a regression test that fails without it.
- Private samples (P1, P2) are local checks only: never in the repo, CI, fixtures, snapshots, docs by name, commit
  messages or upstream PRs.
- `.editorconfig` + rustfmt (2 spaces, 120 cols), no em dashes, minimal comments.
- Store: new fields optional; a field or op that affects replay bumps `SNAPSHOT_FORMAT`.
- Goldens on llvmpipe; performance on the iGPU: `WGPU_BACKEND=vulkan WGPU_ADAPTER_NAME=intel cargo run --release -q -p
  oxnote-canvas --example bench -- --synthetic-large`; budget 100 % zoom mean <= 9.87 ms, full page mean <= 79.5 ms.
- Upstream (`anweisen/onenote.rs`): upstream conventions (Conventional Commits with scope, no oxnote item id, insta
  snapshots, MSRV 1.85, the no-panic clippy denies). **Never open, comment on or push to anything in
  `msiemens/onenote.rs`**; pushing a branch to the fork is fine. Minor decision: fork commits carry only the
  `Co-Authored-By` trailer (no session link).
- Item status changes in `docs/superpowers/milestones/m15-ink-fidelity.md` (and the roadmap row) in the commit that
  does the work.
- Report: full report to the report file you are given; return status (DONE / DONE_WITH_CONCERNS / NEEDS_CONTEXT /
  BLOCKED), commits, one-line test summary, concerns. No subagents.

## Review Focus

1. **Folders written before M15** (strokes without `fit_to_curve`, snapshots of format 2) open unchanged and are not
   trusted as format-3 snapshots: Task 2 `old_stroke_json_loads_without_flag` and the format bump test.
2. **Degenerate fit-to-curve strokes** (1 or 2 points, repeated identical points, a 180-degree reversal, huge
   coordinates near `COORD_MAX`) draw without NaN, without lost dots and without loops: Task 3
   `curve_degenerate_inputs`.
3. **Translucent and thin fit-to-curve strokes** still get one coverage per stroke although subdivision adds segments
   (the coverage shader checks at most 8 neighbours, `owners.wgsl`): Task 3 golden `fit_to_curve_translucent`.
4. **Strokes with `ignore_pressure` or without a pressure dimension** (highlighters) keep today's nominal width; a
   pressure dimension with `upper <= lower` gives no pressure instead of NaN or infinity: Task 1
   `degenerate_pressure_limits` and Task 6 `highlighters_have_no_pressure`.
5. **Import then store reopen stays equal** with pressure and the flag set (canonical pressure grid): Task 6
   `pressure_survives_store_reopen`.

## Windows tester requests

Sent by the supervisor to the laptop session. Pen: the same pen as M10-5. Every screenshot is a PNG at the stated
OneNote zoom with the Windows display scale recorded (100 % display scale preferred). Widths are measured with
`cargo run --release -p oxnote-canvas --example ink_widths -- <png>` (Task 4) on OneNote's screenshot and on
`oxnote render <file> --page <p> --zoom <z> --out <png>` of the same page. `.one` files with the user's name stay on
the laptop; only numbers and the tool outputs travel.

- **W1 pressure ramps (M15-3, needs Task 4; decode needs Task 6 build).** In OneNote desktop, a scratch page, the
  default black pen at two widths (the default and the thickest ballpoint): per width 5 horizontal strokes left to
  right, about 10 cm, light to heavy; 3 strokes at constant light, medium, heavy; 1 line drawn with the mouse.
  Deliver: OneNote zoom 100 % and 400 % screenshots; `ink_widths` CSV per screenshot; `oxnote convert <one> --to json
  --out <dir>` model JSON of the page (per-point pressure); pen name and nominal width as OneNote shows them.
- **W2 dots (M15-3).** Same two pens: 10 taps each at light, medium, heavy. Deliver: 400 % screenshot,
  `ink_widths --blobs` output, model JSON (points per dot stroke and their pressure).
- **W3 live range (M15-3).** The W1 ramps drawn again in oxnote desktop with the same pen. Deliver: per-stroke min and
  max pressure from the notebook log (`oxnote convert <folder> --to json`), next to W1's decoded min and max.
- **W4 resized drawings (M15-2, needs Task 6 build).** One drawing of 4 to 5 strokes with the default pen, copied 4
  times; copies resized to 50 %, 200 %, 2:1 (width doubled only) and 1:2 (height doubled only). Deliver: 100 % and
  400 % screenshots, `ink_widths` per drawing, model JSON; plus OneNote's 100 % and 400 % screenshots of the fetched
  `testdata/fetched/joplin/scaled_ink.one` page.
- **W5 harness positions (M15-4, needs Task 4).** `dotnet run -- real <P1 dir> <P2 dir> --onenote` on a build that
  has Task 4. Deliver: only the `image_rects` and `ink_rects` diff lines (counts, rects in pt, page index), no titles,
  no text.
- **W6 final side by side (Task 10).** Listed in Task 10.

---

### Task 1: Upstream parser branch: dimensions, flags, container scale (M15-1)

Repo: the fork. `git clone git@github.com:anweisen/onenote.rs.git ~/projects/anweisen/onenote.rs` (if missing; needs
git-lfs for large samples), `git remote add upstream https://github.com/msiemens/onenote.rs.git`, fetch upstream and
`pull/55/head`. Branch `feat/ink-dimensions` from `upstream/master` (at writing `ffa522cf69`). Upstream layout and
style (4-space rustfmt, `crates/parser/...`).

**Files:** `crates/parser/src/one/property/ink_dimensions.rs`, `crates/parser/src/one/property_set/stroke_properties_node.rs`,
`crates/parser/src/onenote/ink.rs`, `crates/parser/src/lib.rs` (`contents` re-export of `InkDimension`),
`crates/parser/tests/snapshots/*.snap` (the 9 that print `InkStroke`); evidence note
`.superpowers/sdd/2026-12-08-m15-ink-fidelity/upstream-evidence.md` (oxnote repo, gitignored).

**Interfaces (produces, used by Task 6, 7):**
- `contents::InkDimension::{id() -> uuid::Uuid, units() -> u32, resolution() -> f32, limit_lower() -> i32, limit_upper() -> i32}`
  (32-byte record: GUID, lower, upper, units, resolution; `uuid::Uuid` is already public via `Warning::page`).
- `InkStroke::dimensions() -> &[InkDimension]`, `InkStroke::dimension_values(index: usize) -> Option<&[i64]>`
  (absolute per-point values, unscaled; accumulated at parse time with `checked_add`, overflow =
  `MalformedOneNoteData`).
- `InkStroke::{fit_to_curve() -> bool, ignore_pressure() -> bool, antialiased() -> bool, raster_operation() -> Option<u8>}`.
- `InkPoint::pressure() -> Option<f32>`: `((v - lower) as f32 / (upper - lower) as f32).clamp(0.0, 1.0)` in i64,
  only for the ISF NormalPressure GUID `7307502d-f9f4-4e18-b3f2-2ce1b1a3610c`; `None` without it or when
  `upper <= lower`. Raw regardless of `ignore_pressure` (the consumer decides). `absolute_path()` carries it.
- `Ink::{scaling_x() -> Option<f32>, scaling_y() -> Option<f32>}` on every level (leaf and group); points stay scaled
  by the leaf container as today.

- [ ] **Step 1:** cherry-pick #55's commit `3e91488f7b` (author `eIIIa-works` kept) onto the branch, resolve the
  conflicts with master's hardening (no indexing, checked arithmetic), commit the resolution as part of the pick.
- [ ] **Step 2: failing tests** in `onenote/ink.rs` tests: `parses_three_dimensions` (x, y, pressure with limits
  `100..=1100`, deltas `[600, 100, -200]` give pressure `0.5, 0.6, 0.4`); `ignore_pressure_keeps_values` (flag true,
  `pressure()` still `Some`); `unknown_extra_dimension_is_exposed` (a fourth GUID: `dimension_values(3)` absolute,
  no pressure); `degenerate_pressure_limits` (`upper == lower` and `upper < lower` give `None`);
  `pressure_overflow_is_an_error` (deltas summing past `i64::MAX` give `MalformedOneNoteData`);
  `scaled_container_scales_points_not_pressure` (scale 2.0 x, 0.5 y: x/y scaled, pressure unchanged);
  `dimension_record_units_and_resolution` (32-byte record with units 2, resolution 1000.0). Run
  `cargo test -p onenote_parser`: FAIL.
- [ ] **Step 3: address the #55 review** in its own commit `fix(ink): drop pressure fallback, subtract the lower
  limit, checked i64` (Minor decision: #55's second GUID `73830477-...` goes too, no sample has it).
- [ ] **Step 4: implement** the generic API above in a commit `feat(ink): expose ink path dimensions, stroke flags and
  container scale`; remove `#[allow(dead_code)]` where the fields are now used.
- [ ] **Step 5:** `INSTA_UPDATE=always cargo test`, review that the snapshot diff only adds the new fields, commit
  `test(ink): update snapshots for ink dimensions`. Then `cargo fmt --check`, `cargo clippy --all-targets
  --all-features -- -D warnings`, `cargo build --target wasm32-unknown-unknown --no-default-features -p
  onenote_parser`, `cargo +1.85.0 check -p onenote_parser` if that toolchain is installed (else say so in the report).
- [ ] **Step 6: evidence** (throwaway program under `/tmp`, not committed): for every public sample with ink
  (`handwriting_recognition.one`, the joplin samples incl. `desktop_missing_ink.one`, `onenote_desktop.one`,
  `scaled_ink.one`, recycle-bin section): strokes, strokes with pressure, each dimension's GUID/limits/units/resolution,
  accumulated pressure min/max (must lie inside the limits), raw delta min (negative proves delta encoding), flag
  counts, container scales. Write it to `upstream-evidence.md`. If accumulated values leave the limits, stop:
  NEEDS_CONTEXT.
- [ ] **Step 7:** `git push origin feat/ink-dimensions` (fork only). Report the head SHA. The supervisor (not the
  implementer) comments on #55, adds W1's "ramp decodes monotonic" line to the evidence, announces and opens the PR.

### Task 2: Model and store: `Stroke.fit_to_curve`, snapshot format 3 (M15-1)

**Files:** `crates/oxnote-core/src/ink.rs`, `crates/oxnote-store/src/compact.rs` (`StrokeDef`),
`crates/oxnote-store/src/store.rs` (`SNAPSHOT_FORMAT`), `crates/oxnote-store/src/op.rs` (review test), every `Stroke {`
literal (about 40, `rg -n "Stroke \{" crates`), `docs/superpowers/specs/2026-12-04-m2-store-design.md` (Compact
strokes: the optional field), `CLAUDE.md` gotcha line (the test now covers `Stroke`/`InkPoint`).

**Interfaces (produces):** `pub fit_to_curve: bool` on `oxnote_core::Stroke`, `#[serde(default, skip_serializing_if =
"std::ops::Not::not")]`, doc: "OneNote's fit-to-curve: drawn as a smooth curve through the points". Pressure stays
`InkPoint.pressure` (exists).

- [ ] **Step 1: failing tests:** in `oxnote-store/src/compact.rs` tests `fit_to_curve_round_trips` (true survives
  compact JSON; false is omitted) and `old_stroke_json_loads_without_flag` (a stroke JSON without the key loads as
  false); in `op.rs` extend `snapshot_format_reviewed_for_every_op_and_field` with a second list built from
  `include_str!("../../oxnote-core/src/ink.rs")`: the fields of `pub struct Stroke` and `pub struct InkPoint`, so
  `REVIEWED` becomes `(3, ops, "Stroke: id tool color width fit_to_curve points\nInkPoint: x y pressure tilt azimuth t_ms")`.
  Run `cargo test -p oxnote-store`: FAIL.
- [ ] **Step 2:** add the field, list it in `StrokeDef`, set `SNAPSHOT_FORMAT = 3`, fill `fit_to_curve: false` at
  every literal (importer stays false until Task 6).
- [ ] **Step 3:** a store test `format_2_snapshot_is_rebuilt`: a snapshot file written with `format: 2` is ignored and
  rebuilt from the logs. `cargo xtask ci` green.
- [ ] **Step 4:** commit `feat(core): fit-to-curve flag on strokes, snapshot format 3 (M15-1)`.

### Task 3: Canvas: centripetal Catmull-Rom for fit-to-curve strokes (M15-1)

**Files:** create `crates/oxnote-ink/src/curve.rs` (export from `lib.rs`); modify `crates/oxnote-canvas/src/shape.rs`
(`expand_stroke`), `crates/oxnote-canvas/tests/golden.rs` + new goldens, `crates/oxnote-canvas/examples/bench.rs`;
bench numbers to `.superpowers/sdd/2026-12-08-m15-ink-fidelity/bench-m15.md`.

**Interfaces:**
- Consumes: `Stroke.fit_to_curve` (Task 2).
- Produces: `oxnote_ink::curve::catmull_rom(points: &[InkPoint], tolerance: f32, out: &mut Vec<InkPoint>)`,
  `pub const CURVE_TOLERANCE_PT: f32 = 0.02`, `pub const MAX_SUBDIVISIONS: usize = 16`.

Algorithm (not determined by the tests): drop consecutive points with equal x/y (keep the first); fewer than 3 left:
copy unchanged. Phantom ends `P[-1] = 2 P0 - P1`, `P[n] = 2 P[n-1] - P[n-2]`. Per span `P1..P2`: centripetal knots
(alpha 0.5, `d = |Pi+1 - Pi|^0.5`), Barry-Goldman tangents scaled to the span, Bezier controls `B1 = P1 + m1/3`,
`B2 = P2 - m2/3`; sub-segments `n = clamp(ceil(sqrt(dev / tolerance)), 1, MAX_SUBDIVISIONS)` with `dev` the larger
distance of `B1`, `B2` from the chord; emit `P1` then `n - 1` interior points; finally the last point. Pressure (and
`t_ms`) linear in the span parameter (Minor decision: cannot overshoot 0..1). Tilt/azimuth `None` on interior points.
Page space, not screen space: the scene is built once per page (builder check 1).

- [ ] **Step 1: failing tests** in `curve.rs` (seeded LCG like `oxnote-core` ink tests, 10 000 strokes):
  `curve_passes_through_every_point` (each deduplicated input point appears bit-exact, in order);
  `curve_stays_near_polyline` (every output point of a span within `0.5 * chord` of that span's chord; record the max
  ratio seen in the report); `curve_is_bounded` (`out.len() <= 16 * spans + 1`); `collinear_stays_collinear`;
  `curve_degenerate_inputs` (1 point, 2 points, all-equal points, a reversal `(0,0),(10,0),(0,0)`, coordinates near
  `quant::COORD_MAX`: no NaN, no infinite, the 1-point stroke stays 1 point). Run `cargo test -p oxnote-ink curve`:
  FAIL.
- [ ] **Step 2:** implement; in `expand_stroke` run the curve when `stroke.fit_to_curve` (strokes without the flag are
  unchanged, so every existing golden stays byte-identical).
- [ ] **Step 3: goldens** (llvmpipe): `fit_to_curve.png` at zoom 4: a sparse zigzag (6 points) with the flag next to
  the same without it; `fit_to_curve_translucent.png` at zoom 1: a thin (0.5 pt) alpha-128 fit-to-curve spiral, checked
  with `assert_even` like `translucent_stroke_even`; `pressure_ramp.png` at zoom 4: a pressure 0 to 1 ramp with the
  flag. Unit test in `shape.rs`: `fit_to_curve_adds_segments_only_with_flag`.
- [ ] **Step 4: bench:** `--synthetic-large` prints the existing two lines, then the same page with every stroke
  `fit_to_curve = true` (Minor decision; imported OneNote ink is mostly fit-to-curve). Three iGPU runs; all four means
  within budget. Over budget: raise `CURVE_TOLERANCE_PT` up to 0.05 and rerun; still over: DONE_WITH_CONCERNS with
  numbers.
- [ ] **Step 5:** commit `feat(canvas): draw fit-to-curve strokes as centripetal catmull-rom (M15-1)`.

### Task 4: Oracle positions in the probe, width measuring tool (M15-4; prerequisite of M15-2/M15-3)

No `dotnet` on the dev machine: write the C#, rely on CI's harness fast tier to build it; say so in the report.

**Files:** `tools/onenote-harness/Probe.cs` (`ProbePage.ImageRects`, `InkRects`: `List<double[]>?`, `[x, y, w, h]` pt),
`OneNoteOracle.cs` (`Leaf`: for `one:Image` and `one:InkDrawing` that are direct children of `one:Page`, read
`one:Position` `x`,`y` and `one:Size` `width`,`height`), `Compare.cs`, `README.md` (schema), `OfficeImo.cs` and case
probes give null; `crates/oxnote-cli/src/probe.rs` (`image_rects`, `ink_rects`: page-level `BlockContent::Image` /
`Ink` blocks, `block.position` + size, anchored blocks skipped), `crates/oxnote-cli/tests/snapshots/*.snap`; create
`crates/oxnote-canvas/examples/ink_widths.rs`.

**Interfaces (produces):** probe fields `image_rects`, `ink_rects` (`Option<Vec<[f32; 4]>>`, null = reader cannot
tell); `Compare.Page` matches each reference rect to the nearest unmatched actual rect and reports
`"{at} image rect {i}: expected [x,y,w,h], nearest [..] (dx, dy)"` when any coordinate differs by more than 1 pt, plus
unmatched rects; `ink_widths <png> [--blobs] [--threshold 0.5]`: per pixel column, the length of the longest
vertical run darker than `threshold` between background (most common colour) and the darkest colour, CSV `x,width_px`;
with `--blobs` the connected components instead, CSV `cx,cy,width_px,height_px`.

- [ ] **Step 1: failing tests:** `ink_widths` unit tests run by `cargo test -p oxnote-canvas --example ink_widths`
  (`column_width_of_a_band`: a synthetic 7 px band gives 7 in every column; `half_covered_edge_counts_by_threshold`;
  `blobs_find_each_dot`); probe snapshot update shows `image_rects` for `handwriting_recognition` (1 image) and
  `ink_rects`. FAIL.
- [ ] **Step 2:** implement the Rust side; `INSTA_UPDATE=always cargo test -p oxnote-cli --test probe_snapshots`,
  review the diff (only the new fields).
- [ ] **Step 3:** implement the C# side and README schema (`image_rects`/`ink_rects` null when the reader cannot tell;
  compared only when both sides have them).
- [ ] **Step 4:** commit `feat(harness): image and ink positions in the probe, ink width tool (M15-4)`; check the CI
  harness job builds (`gh run watch`). Mark M15-4 "waiting on W5".

### Task 5: Image positions against OneNote (M15-4) (needs W5)

**Files:** depends on the finding: `crates/oxnote-import-one/src/content.rs` (placement), a harness case in
`tools/onenote-harness/cases/` with a page-level image at the problem position, a unit test next to `ink_position`.

- [ ] **Step 1:** read the W5 diff lines. All images match within 1 pt: record in the M15-4 item ("8 unmatched were a
  matching error in the M9 comparison; W5 run on <date> matches every page-level image"), commit `docs(milestones):
  image positions match onenote (M15-4)`, done.
- [ ] **Step 2 (mismatches):** name the rule from the numbers (e.g. offset kind, anchor, outline-relative), write a
  failing unit test with those numbers in pt (a pure placement function, like `ink_position`), fix, add the harness
  case, `cargo xtask ci`. Commit `fix(import-one): <rule> (M15-4)`. The laptop reruns W5 for the final check (Task 10).

### Task 6: Importer: parser pin, pressure and fit-to-curve (M15-1) (BLOCKED until the user OKs the pin or upstream merges)

If the user declined the pin and upstream has not merged: do this task on branch `m15-parser-pin` of `anweisen/oxnote`
(push it, do not merge) so the laptop can build W1/W4 decodes (Minor decision); merge after upstream merges, with the
crates.io or upstream-commit dependency.

**Files:** `Cargo.toml` (`[workspace.dependencies.onenote_parser]`: `git = "https://github.com/anweisen/onenote.rs"`,
`rev = "<Task 1 head SHA>"`, `default-features = false`, no `version`), `deny.toml` (`allow-git` entry),
`Cargo.lock`, `crates/oxnote-import-one/src/ink.rs`, `crates/oxnote-import-one/tests/fixtures.rs`,
`crates/oxnote-cli/src/probe.rs` + snapshots, `tools/onenote-harness/Probe.cs` + `README.md`, `CLAUDE.md` (importer
decision: pin of our PR commit with the user's OK date; ink gotcha: pressure now imported).

**Interfaces:**
- Consumes: Task 1 API, `Stroke.fit_to_curve` (Task 2).
- Produces: imported points with `pressure = if stroke.ignore_pressure() { None } else { point.pressure() }`;
  `fit_to_curve = stroke.fit_to_curve()`; probe fields `ink_pressure_strokes`, `ink_curve_strokes`
  (`Option<u32>`, null in OneNote/OfficeIMO probes, not compared).

- [ ] **Step 1: failing tests** in `tests/fixtures.rs`: `handwriting_has_pressure` (vendored
  `onenote-rs/handwriting_recognition.one`: every pen stroke has pressure on every point, all in 0..=1, at least one
  stroke whose pressure varies); `highlighters_have_no_pressure` (every `InkTool::Highlighter` stroke has none);
  `fit_to_curve_imported` (count equals the evidence note's count for that sample); `pressure_survives_store_reopen`
  (import, write a store, reopen: equal notebooks). FAIL.
- [ ] **Step 2:** pin, map, update the `ink()` doc comment (no longer "x/y only"); `cargo deny check`.
- [ ] **Step 3:** probe fields; `INSTA_UPDATE=always cargo test -p oxnote-cli --test probe_snapshots` (the
  handwriting snapshot is the "probe snapshot with pressure" of the spec); harness `Probe.cs`/README.
- [ ] **Step 4:** local only: import P1 and P2, check no new warnings or errors and that most strokes carry pressure
  (numbers to the report, not the repo).
- [ ] **Step 5:** commit `feat(import-one): keep ink pressure and fit-to-curve (M15-1)`; M15-1 status "done, oracle
  check pending (Task 10)".

### Task 7: Width of resized drawings (M15-2) (needs Task 6 and W4)

**Files:** `crates/oxnote-import-one/src/ink.rs` (`PageCtx::collect` passes the container scale down),
`crates/oxnote-import-one/tests/fixtures.rs`, milestone M15-2 text (the measured rule with W4 numbers).

**Interfaces:** `fn width_scale(sx: f32, sy: f32) -> f32` in `ink.rs` (`None` scales read as 1.0); `Stroke.width`
multiplied by it at import.

- [ ] **Step 1:** from W4, compute measured width / unscaled width per copy (50 %, 200 %, 2:1, 1:2, `scaled_ink.one`).
  Decide the rule (uniform, geometric mean `sqrt(sx * sy)`, one axis, or none) and whether a group container's scale
  multiplies into its children (Minor decision 2 in the builder check). No rule fits all within 1 px at 400 %: stop,
  NEEDS_CONTEXT with the table.
- [ ] **Step 2: failing tests:** `width_scale_matches_oracle` (one assertion per W4 case, expected width ratio from the
  measurement, within 2 %); `scaled_ink_widths` on fetched `scaled_ink.one` (skips without fetch, like
  `container_offsets_place_ink`): widths equal base width times `width_scale(1.0, 7.18)` (or the measured factors).
- [ ] **Step 3:** implement; local P2 check (`OXNOTE_PRIVATE_P2`) that the 0.5036/1.0 containers get the rule.
- [ ] **Step 4:** commit `fix(import-one): scale ink width with the drawing like onenote (M15-2)`.

### Task 8: Pressure curve and dot size fitted to OneNote (M15-3) (needs W1, W2, W3)

**Files:** `crates/oxnote-ink/src/style.rs` (`radius`, new `dot_radius`), `crates/oxnote-ink/src/hit.rs` (dots hit by
`dot_radius`), `crates/oxnote-canvas/src/shape.rs` (dot), `crates/oxnote-desktop/src/host/child.rs` (only if step 2
says so), goldens re-blessed, milestone M15-3 (measured table), `CLAUDE.md` decision (curve constants are oracle
measurements).

**Interfaces (produces):** `pub const PRESSURE_FLOOR: f32`, `PRESSURE_GAMMA: f32`, `PRESSURE_PEAK: f32` (replace
`MIN_PRESSURE_WIDTH`), `radius(width, Some(p)) = width / 2 * (FLOOR + (PEAK - FLOOR) * p^GAMMA)`, `radius(width, None)
= width / 2` (W1's mouse line confirms nominal width); `pub const DOT_SCALE: f32`, `dot_radius(width, pressure) =
radius(width, pressure) * DOT_SCALE`.

- [ ] **Step 1: fit:** pair W1's per-point pressure (model JSON, aligned by x after matching the stroke start) with
  OneNote's 400 % width / nominal width; least-squares FLOOR, GAMMA, PEAK (PEAK fixed at 1.0 unless the fit moves it
  by more than 5 %). DOT_SCALE from W2 (diameter / `2 * radius`). If W2's dots have more than one point, stop:
  NEEDS_CONTEXT (Minor decision 9). Fit table to the report and the milestone.
- [ ] **Step 2: live range:** compare W3 live max/min with W1 decoded max/min for the same press. Differ by more than
  10 %: change the live mapping in `host/child.rs` (extract `fn pen_pressure(raw: u32, ...) -> f32` with a unit test)
  so live matches OneNote's normalisation (Minor decision 7).
- [ ] **Step 3: failing tests** in `style.rs`: `radius_matches_oracle` (each measured `(p, ratio)` within 2 %),
  `radius_monotone_and_finite` (keep), `dot_radius_matches_oracle`; `hit.rs`: `dot_hit_uses_dot_radius`. FAIL, then
  implement.
- [ ] **Step 4:** sRGB vs linear edge blending: only if the M9-3 item records a blending difference from the M9
  Windows side by side; else note "not needed" in M15-3.
- [ ] **Step 5:** re-bless changed goldens (`ink`, `pressure_ramp`, `thin_stroke`, `fit_to_curve`), checking that
  each changed golden changed only in stroke width; `cargo xtask ci`. Commit `feat(ink): pressure curve and dot size
  fitted to onenote (M15-3)`.

### Task 9: Page backgrounds from `.one` (M15-5) (BLOCKED on the user's neutral-author sample)

Fallback: if the sample has not arrived when Tasks 1-8 are done, move M15-5 to `milestones/m13-import-coverage.md`
(item text, "moved from M15-5 on <date>, waiting on the sample"), mark it moved in M15, commit `docs(milestones): move
background import to m13 (M15-5)`, skip to Task 10.

**Files:** `testdata/onenote-oracle/` (the sample, after `cargo xtask ci` private-names passes and the probe shows no
personal author), fork branch `feat/page-background` from upstream master (`crates/parser/src/one/property/mod.rs`
ids `0x1cd3`-`0x1cd8`, `0x352c`-`0x3533`; `one/property_set/page_node.rs`; `onenote/page.rs`), then
`crates/oxnote-import-one/src/content.rs` (map to `oxnote_core::PageBackground`), pin as in Task 6.

**Interfaces:** upstream `Page::background() -> Option<&PageBackground>` with raw getters (visible flags, spacing in
inches, ARGB colours, the `0x352c` line sets with angle, base unit, repeat count, colour), following Task 1's style.

- [ ] **Step 1:** upstream failing tests on the sample: one assertion per page against
  `testdata/onenote-oracle/page-backgrounds.xml` (spacing, colours, which directions); implement; snapshots; push the
  branch to the fork; evidence note `upstream-evidence-backgrounds.md`. Whether the sample may go into upstream's
  samples is the user's call (builder check, theirs 3): until answered, upstream tests use it only if allowed.
- [ ] **Step 2 (after the pin/merge):** importer test `backgrounds_match_oracle` (one assertion per page), probe
  snapshot of the sample, local P1/P2 check that grid pages get their grid. Commit
  `feat(import-one): import page backgrounds (M15-5)`.

### Task 11: Ink stores its drawn width (M15-6) (runs before Task 10)

**Files:** `crates/oxnote-core/src/ink.rs` (`InkPoint.width_factor`), `crates/oxnote-store/src/points.rs` (packed
channel), `crates/oxnote-store/src/store.rs` (`SNAPSHOT_FORMAT` 4 -> 5, the reviewed-fields list),
`crates/oxnote-ink/src/style.rs` (`radius`, `max_radius`, `pressure_width`, `LEGACY_*`), `crates/oxnote-ink/src/{curve,hit,index}.rs`,
`crates/oxnote-canvas/src/{shape,detail,scene}.rs`, `crates/oxnote-export/src/svg.rs`, `crates/oxnote-editor/src/editor.rs`
(live strokes and bounds), `crates/oxnote-import-one/src/ink.rs`, tests beside each, a fixture log written by the code
before this task, milestone M15-6, `CLAUDE.md` decision, `docs/superpowers/specs/2026-12-04-m2-store-design.md` (point
fields).

**Interfaces (produces):**
- `InkPoint.width_factor: Option<f32>`: the drawn diameter is `Stroke.width * factor`. Serde: optional, skipped when
  `None`. `None` means "not resolved": see `point_factor`.
- `oxnote_ink::pressure_width(p: f32) -> f32 = 0.25 + 1.5 p` (the M15-3 oracle curve). This is the default pen response.
  The importer and live input call it once when a point is created. M16-2 presets add their own responses later.
- `oxnote_ink::point_factor(point: &InkPoint) -> f32`: `width_factor`, else, for data written before this task,
  `LEGACY_FLOOR + (LEGACY_PEAK - LEGACY_FLOOR) * pressure` with frozen constants equal to today's curve (0.25, 1.75),
  else 1.0. This is the only place that turns pressure into width. The `LEGACY_*` constants never change, even when
  `pressure_width` or presets change.
- `radius(width, factor: f32)`, `max_radius(stroke)`: every renderer, hit test, coarse level, curve interpolation,
  editor bound and export reads widths only through `point_factor`. No other code reads `pressure` to get a width.
  Interpolation blends factors. A point without a factor in a span counts as its `point_factor`.

- [ ] **Step 1: fixture first.** Before changing any type, write a small notebook log with the current code: ink
  with pressure, without pressure, ignore-pressure, a dot and a fit-to-curve stroke. Commit it as a test fixture
  together with its rendered golden and its probe or JSON widths. After the change it must render and hit-test
  identically.
- [ ] **Step 2: failing tests.**
  - Codec round trip of `width_factor` (present and absent, mixed per stroke, quantisation within 1/1024).
  - The old fixture renders unchanged and its widths are unchanged.
  - The importer sets `width_factor = pressure_width(p)`, `None` with ignore-pressure, and keeps the raw pressure.
  - A live stroke gets `width_factor` from `pressure_width`.
  - Changing `pressure_width` (a test-only hook or a second response function) leaves stored strokes unchanged.
  - The fixture's widths are equal after a snapshot rebuild at format 5.
  - `snapshot_format_reviewed_for_every_op_and_field` lists the new field.
- [ ] **Step 3: implement.** Store points pack the factor as an optional channel with a flag, the same as the other
  optional channels. Readers of format-4 snapshots rebuild. The op format stays readable both ways: an older reader
  ignores the field and keeps drawing from pressure with its own curve. Note this in the spec.
- [ ] **Step 4:** run `cargo xtask ci`, the fuzz lockfile check, goldens unchanged (no re-bless: any change is a
  bug), and the iGPU bench within budget. Update the M15-6 status, the store spec point fields, and a `CLAUDE.md`
  decision line. Commit `feat(store): keep the drawn width with each ink point (M15-6)` (breaking: snapshot format
  5).

### Task 10: Final Windows verification and close (M15-1..M15-5)

**W6 for the laptop session**, on a release build of `main` after Tasks 1-9: (a) W1 ramps and W2 dots rendered by
oxnote at 100 % and 400 %: `ink_widths` within 1 device px of OneNote per column/dot; (b) W4 drawings and
`scaled_ink.one` within 1 px; (c) W5 rerun: every page-level image and ink rect within 1 pt; (d) P1/P2 side by side at
100 % and 400 %: handwriting width, taper and smoothness look like OneNote (user's eye), grids if M15-5 landed;
(e) `dotnet run -- run --onenote` and `real --onenote` green, known failures unchanged or removed.

- [ ] **Step 1:** supervisor sends W6, collects results.
- [ ] **Step 2:** failures become new M15 items (or fixes if small, each with a test); passes set each item to done
  with the date and evidence line.
- [ ] **Step 3:** close M15 in the milestone file and roadmap row; `CLAUDE.md` decision on the parser pin updated
  (moved back to crates.io once a release has the PR). Commit `docs(milestones): close m15 ink fidelity (M15-1)`.
