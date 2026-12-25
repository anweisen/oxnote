# M10 Canvas UX

Status: in progress. Goal: pen, touch, zoom, scroll and rendering feel like OneNote on real devices (Windows tablet
with a pen, browsers). Every item covers desktop and web. Real-device checks happen on the Windows machine with the user;
automated tests use injected input (desktop) and CDP touch/pen in `web/test/smoke.js` (web).

Spec: [2026-12-16-m10-canvas-ux-design.md](../specs/2026-12-16-m10-canvas-ux-design.md).
Plan: [2026-12-16-m10-canvas-ux.md](../plans/2026-12-16-m10-canvas-ux.md). M10-9 and M10-12 moved to
[M16](m16-canvas-follow-ups.md) on 2026-12-16 (M10 is at the 10-task limit).

### M10-1 Continuous zoom

Status: done (Windows W3 passed 2026-12-21, laptop, main `3737f4a`: Ctrl+wheel animates and adds up, touchscreen and touchpad pinch confirmed after `4f11b10`).

Problem: zoom moves in hard steps. Expected: continuous zoom like OneNote: pinch on touch screens and trackpads,
Ctrl+wheel with smooth deltas (high-resolution wheel, precision touchpad), anchored at the cursor or pinch centre.
Overlaps with the pinch from M10-3 (reuse it).

Report (user, 2026-12-07): zooming with the mouse (Ctrl + scroll wheel) still jumps in steps; it must be a smooth zoom
motion. Expected: a notched wheel step starts an animated zoom towards the new target (eased over roughly
100-150 ms, frame-rate independent, anchored at the cursor); further notches during the animation retarget it instead
of queueing jumps; high-resolution wheels and touchpads apply their deltas directly. Verify: a unit test of the
animation (same end zoom and anchor for any frame rate, retargeting mid-animation), and the user zooms with a notched
mouse wheel on Windows and sees no steps.

### M10-2 Scrolling bounded to the page content

Status: needs check (Windows: scroll extent with the user). Bounds pass Windows W4 (2026-12-21, laptop, main `3737f4a`), but the user wants about one page of scroll past the content like OneNote: right and down now reach one full viewport past the content (`nav.rs` `SCROLL_EXTRA` 0.5 -> 1.0, `16ecf3f`).

Problem: pan and scroll are unbounded; the page can be moved far away from any content. Expected like OneNote: no
scrolling above or left of the page origin beyond a small margin; right and down limited to the content extent plus a
margin; the page still grows when writing near the edge.

### M10-3 Touch pans while the pen draws; mouse and touch draw without a pen

Status: needs check (Windows: palm with Touch: draw). "Touch: pan" passes Windows W2 (2026-12-21, laptop, main `3737f4a`); with "Touch: draw" a palm edge landing before the pen left short strokes (0.04-2.2 s). Fixed in `35a4999`, review fixes `3cebf04`, `3b3ef31` and `27e9e56` (router `route.rs`, editor `retract_touch` and `palm_cancel`, desktop and web): a touch stroke in progress when the pen hovers or touches is cancelled; touch strokes that lifted at most `PALM_RETRACT_MS` (1 s) before the pen arrives are removed without an undo step (the redo history they cleared comes back), unless the user did something in between (an edit, undo, redo, a tool or page change, a pen gesture, choosing the hand or the tool already set, any mouse press or key in the window including a standalone modifier press, or click-only activation outside the web stage); a touch contact larger than `PALM_CONTACT_MM` (20 mm, from the Windows contact rectangle and the digitizer size, or `PointerEvent.width`/`height`) neither draws nor pans.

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

Real-pen check 2026-12-07 (release `2e51a72`, pen tool selected, S Pen on the laptop's touch screen): hover shows a
pointer and draws nothing; writing follows the pen (latency good on this small page only: M10-4); a palm while
writing gives no stroke and does not break the pen line; with "Touch: pan" one finger pans and two zoom; clicking the
toggle to "Touch: draw" lets the finger draw. Having to set "Touch: pan" by hand is the M10-6 problem. The palm result
does not count yet: Windows' "ignore touch input when I'm using my pen" was on, so oxnote never saw the palm.
User requirement (2026-12-07): a palm must never draw and never move the page, also with that Windows setting off.

Left: the palm test with the Windows setting off, with "Touch: pan" and "Touch: draw".

### M10-6 Pen always writes; tools need no switching between pen and finger

Status: done (Windows W1 passed 2026-12-21, laptop, main `3737f4a`: start mode from `SM_DIGITIZER`, pen writes with the hand tool).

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

Keyboard and mouse only (user, 2026-12-07): the default actions must also work on setups with only a keyboard and a
mouse (no pen, no touch). Expected: with a drawing tool selected, Ctrl + left-click drag pans the page instead of
drawing (user's request); the wheel scrolls, Shift + wheel scrolls sideways, Ctrl + wheel zooms (M10-1). Proposed in
the same spirit (to confirm in the M10 spec): middle-button drag also pans. Verify: router unit tests for Ctrl + left
drag (pans, draws nothing) and plain left drag (draws), plus an automation-channel test (M11-5) with mouse input.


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

Status: moved to M16 (M16-1) on 2026-12-16; full text there.

### M10-4 Pen latency and frame time on huge pages

Status: open for the synthetic page only. P2's largest page is smooth at 70-80 % and writing is direct (Windows W8, 2026-12-21, laptop, main `3737f4a`). The synthetic page at about 35 % scrolls at a low frame rate, and a 0.5-0.8 s snapshot stall comes 5 s after an edit.

Problem: latency feels good on a small page; it must stay good on huge pages (thousands of ink containers, images,
PDF pages). Measure input-to-present latency (injected pen end-to-end, p50/p95) and frame times while writing and
while panning on a large real page (P1/P2 locally, plus a large synthetic fixture for CI/bench), and fix whatever
grows with page size (full redraws, per-frame tessellation, hit testing). Baseline: p50 14.7 ms, p95 23.1 ms on a small
page.
- Full-page level of detail for the per-stroke coverage path (M9-3): on the synthetic large page (2.49 M segments)
  the whole page in view takes 72.3 ms against 34.3 ms without it (Intel iGPU), as every sub-pixel segment checks its
  neighbours; 100 % zoom is within 6 %.

Baseline 2026-12-16 (base commit `264f796`, `oxnote_core::synthetic::ink_page`, 20 000 strokes / 200 blocks /
2 487 406 ink segments; fit-to-curve 3 753 774 drawn segments):

`oxnote-canvas` `bench -- --synthetic-large` (release, Intel iGPU Vulkan, Mesa 25.2.8, median of 3 runs):

| Variant | Upload (ms) | Full page mean / p95 (ms) | Zoom 100 % mean / p95 (ms) | Write 100 % mean / p95 (ms) | Lasso 100 % mean / p95 (ms) |
|---|---|---|---|---|---|
| Plain (2 487 406 segs) | 106 | 72.47 / 72.79 | 9.23 / 9.36 | 9.10 / 9.31 | 9.25 / 9.48 |
| Fit-to-curve (3 753 774 segs) | 328 | 116.41 / 116.81 | 13.89 / 14.09 | 13.88 / 14.00 | 13.94 / 14.15 |

End-to-end automation channel (`oxnote-desktop`, release, Mesa llvmpipe software rasterizer, readback host,
input-to-present over painted move samples only, median over the gestures of each gesture's p50 and p95):

| Test | Small write p50 / p95 (ms) | Large write p50 / p95 (ms) | Large lasso p50 / p95 (ms) | Large drag p50 / p95 (ms) |
|---|---|---|---|---|
| `latency_relative` (4 000 strokes) | 11.49 / 16.85 | 65.42 / 104.83 | 66.04 / 102.09 | 66.43 / 104.53 |
| `latency_full` (20 000 strokes) | 11.55 / 16.07 | 298.16 / 314.62 | 298.32 / 316.64 | 305.31 / 372.67 |

Confirms that `write 100 %` and `lasso 100 %` match `zoom 100 %` frame time (every wet sample redraws the full page).

After the page layer cache and run culling (2026-12-17, M10 Task 7; same machine, fixture and method): the page is
rendered once into a texture keyed by view and content generation and copied to the target while only wet ink
changes; `Cmd::Shapes` ranges are cut into runs of 1 024 shapes and runs outside the view are not drawn.

| Variant | Upload (ms) | Full page mean / p95 (ms) | Zoom 100 % mean / p95 (ms) | Write 100 % mean / p95 (ms) | Lasso 100 % mean / p95 (ms) |
|---|---|---|---|---|---|
| Plain (2 487 406 segs) | 119 | 72.62 / 72.86 | 2.35 / 2.49 | 0.37 / 0.45 | 0.40 / 0.54 |
| Fit-to-curve (3 753 774 segs) | 302 | 116.49 / 116.88 | 3.60 / 3.70 | 0.41 / 0.54 | 0.40 / 0.54 |

| Test | Small write p50 / p95 (ms) | Large write p50 / p95 (ms) | Large lasso p50 / p95 (ms) | Large drag p50 / p95 (ms) |
|---|---|---|---|---|
| `latency_relative` (4 000 strokes) | 11.24 / 17.50 | 12.10 / 17.76 | 11.98 / 15.94 | 13.51 / 23.60 |
| `latency_full` (20 000 strokes) | 11.47 / 17.20 | 11.51 / 16.19 | 11.33 / 17.19 | 13.19 / 22.69 |

Budgets met: `write 100 %` mean <= 2.0 ms and `zoom 100 %` mean <= 8.97 ms for both variants; upload within 25 % of
the baseline (plain +12 %); large-page write p95 <= small-page p95 x 1.2 + 2 ms, now asserted by `latency_relative`
(debug llvmpipe in CI: small p95 56.21 ms, large 58.82 ms; the unchanged canvas fails it with 123.19 ms against a
79.28 ms budget). Still open: the whole-page view (72.62 ms, level of detail, M10 Task 8) and lasso/drag (M10 Task 9).

After level of detail (2026-12-17, M10 Task 8; same machine, fixture and method): the page preparer builds two
coarse copies of the page's shapes with each non-highlighter stroke simplified (Douglas-Peucker on the drawn polyline,
fit-to-curve curve included, at 2 and 8 pt; a stroke whose points all lie within the tolerance of its first point
becomes one dot; `oxnote-canvas/src/detail.rs`); every other shape is copied in order. A frame draws the coarsest level
whose tolerance is at most 0.5 px, so views at 25 % zoom or more draw full detail (all committed goldens
byte-identical) and the synthetic whole page (zoom 0.040) draws the 8 pt level. Coverage windows of a level are built
the first time it is drawn. Ink is linked for coverage while the page is prepared, and highlighters have their own
buffer, so upload copies no shapes.

| Variant | Upload (ms) | Full page mean / p95 (ms) | Zoom 100 % mean / p95 (ms) | Write 100 % mean / p95 (ms) | Lasso 100 % mean / p95 (ms) |
|---|---|---|---|---|---|
| Plain (2 487 406 segs) | 133 | 3.63 / 4.37 | 2.33 / 2.50 | 0.42 / 0.56 | 0.41 / 0.55 |
| Fit-to-curve (3 753 774 segs) | 294 | 4.74 / 4.86 | 3.54 / 3.67 | 0.38 / 0.46 | 0.41 / 0.56 |

Budgets: full page mean <= 37.7 ms met for both variants (72.62 -> 3.63 ms, 116.49 -> 4.74 ms); zoom 100 % within
5 % of Task 7 (-1 %, -2 %); upload plain 133 ms against 132.5 ms (1.25 x 106 ms), at the limit (Task 7's canvas
measured 119-120 ms in the same session, +11 %); fit-to-curve 294 ms is below the baseline. Goldens
`coarse_full_page` (8 pt level) and `coarse_top` (2 pt level, a 2 000-stroke page) stay within a mean channel
difference of 0.08 and 0.35 of full detail (largest 32 and 57 of 255).
This answers the open bench note of M15-1 (fit-to-curve full page 116 ms, 100 % 13.7 ms in M9): 4.74 ms and 3.54 ms.

### M10-5 Pen data check on Windows

Status: done (checked with the user on Windows 2026-12-07, release `2e51a72`).

Open questions from the real-pen session: does the pen's eraser end erase (the log of that session had
`remove_strokes`, so probably yes), and does tilt change anything visible? Decode the pressure/tilt values recorded in
that session's log and compare them with what the pen reports.

Result: holding the S Pen's side button erases (27 `remove_strokes` in the session). Pressing harder draws a thicker
line, but only slightly. All 42 pen strokes carry pressure, tilt and azimuth on every point; finger strokes carry
none. Decoded ranges: pressure 0.00-0.56 (hard pressing stays near 0.5, so the pressure-to-width curve has little
range), tilt 3-45 degrees, azimuth -90 to 94 degrees, all varying within strokes. Tilt makes no visible difference
because the canvas does not use tilt or azimuth for width yet (recorded only); see M10-12.

### M10-7 Kinetic scrolling after a pan

Status: done (Windows W5 passed 2026-12-21, laptop, main `3737f4a`).

Report (user, 2026-12-07): scrolling with the finger is not smooth physical scrolling like every iPad app, where the
page keeps going for a bit after you let go.

Problem: a one-finger pan or touchpad swipe stops dead when the finger lifts. Expected: the page keeps moving and
slows down like other touch apps (iPad feel), also on huge pages (frame time per M10-4).

Expected detail: velocity from the last ~100 ms of samples, exponential decay that is independent of frame rate,
stopped by the next touch or pen contact, clamped by the M10-2 bounds. Where the platform already delivers momentum
(precision touchpads, macOS trackpads in browsers) it is not applied twice. Off when the web page reports
`prefers-reduced-motion`.

Verify: unit test of the decay (distance and stop time independent of frame rate); CDP touch fling in
`web/test/smoke.js`; injected touch on Windows (M11-5 automation channel); the user flings on the Windows tablet and
it feels like an iPad app.

### M10-10 Lasso selection lags behind the pen on huge pages

Status: open for the synthetic page only: lasso on P2 keeps up (Windows W8, 2026-12-21, laptop, main `3737f4a`), on the synthetic page at about 35 % it runs at a low frame rate.

Report (user, 2026-12-07): on a huge or very full page the lasso select tool drags with a lot of delay behind the pen;
OneNote is faster there.

Problem: the lasso path and moving a selection should follow the pen as closely as writing does, independent of how
much is on the page. Likely costs that grow with page size (to be measured first, not assumed): hit testing every
stroke on each lasso sample instead of a spatial index query, re-tessellating or re-uploading the selected strokes on
every move instead of drawing them with a transform, and full redraws of the page per move.

Expected: lasso drawing and selection moves stay within the M10-4 budget (input-to-present p95 no worse than writing
on the same page) on P1/P2 and on the large synthetic fixture; selection hit testing runs once on pen-up (or
incrementally against a spatial index), moves are a GPU transform until the drop; the result is identical to today's
selection.

Verify: a benchmark on the large synthetic fixture that drives lasso and drag through the M11-5 automation channel and
records p50/p95 latency and frame times, failing above budget; the same on P1/P2 locally on Windows (release build)
compared with OneNote side by side by the user.

Baseline 2026-12-16 (base commit `264f796`, 20 000-stroke synthetic page):

`oxnote-editor` `lasso_bench` (release, CPU, 2 124 strokes selected, 10 rounds, median of 3 runs; cold first
`pointer_up` 208.11 ms incl. spatial index build; remeasured 2026-12-17 with the first `selection_bounds` after each
lasso timed apart):

| Operation | Mean (us) | p95 (us) |
|---|---|---|
| `lasso pointer_move` (per sample) | 0.03 | 0.02 |
| `lasso pointer_up` (2 124 strokes) | 66476.92 | 67457.11 |
| `drag pointer_move` (per sample) | 0.02 | 0.02 |
| `selection_bounds 1st` (first call after a lasso) | 1039.26 | 1088.05 |
| `selection_bounds` (repeated calls) | 493.11 | 643.49 |

GPU and end-to-end (same baseline as M10-4): Intel iGPU `lasso 100 %` mean 9.25 ms / p95 9.48 ms (fit-to-curve
13.94 / 14.15 ms); Mesa llvmpipe release `latency_full` (20 000 strokes) lasso p50 298.32 ms / p95 316.64 ms, drag
p50 305.31 ms / p95 372.67 ms (`latency_relative` 4 000 strokes: lasso 66.04 / 102.09 ms, drag 66.43 / 104.53 ms).
Confirms that per-move lag comes from full-page redraws plus uncached `selection_bounds` (~0.5-1.1 ms per call), while
editor `pointer_move` itself is under 0.1 us.

After the page layer cache (2026-12-17, M10 Task 7; numbers in M10-4): lasso frames draw from the cached page, Intel
iGPU `lasso 100 %` mean 0.40 ms (fit-to-curve 0.40 ms); `latency_full` lasso p50 11.33 ms / p95 17.19 ms, drag
p50 13.19 ms / p95 22.69 ms.

After lifted selection drag and cached selection bounds (2026-12-17, M10 Task 9; same machine, fixture and method):
`Editor::selection_bounds` is cached until the selection or its content changes; starting a drag hides the selected
strokes at every level of detail (and in `added`) and uploads them once into a lifted overlay whose offset is updated
with one uniform write per move (lifted highlighters composite in the overlay pass so selections with highlighters keep
the page cache); dropping with a move delta replaces them, while a zero-offset drop, cancel or read-only error restores
the hidden ranges.

`oxnote-editor` `lasso_bench` (release, CPU, 2 124 strokes selected, 10 rounds, median of 3 runs):

| Operation | Mean (us) | p95 (us) |
|---|---|---|
| `lasso pointer_move` (per sample) | 0.03 | 0.02 |
| `lasso pointer_up` (2 124 strokes) | 66328.25 | 67254.07 |
| `drag pointer_move` (per sample) | 0.02 | 0.02 |
| `selection_bounds 1st` (first call after a lasso) | 1037.32 | 1094.03 |
| `selection_bounds` (repeated calls) | 0.01 | 0.01 |
| `selected_strokes` (once at drag start) | 3653.96 | 3904.04 |

Intel iGPU `bench -- --synthetic-large` (median of 3 runs): plain upload 133 ms, full page 3.52 / 4.21 ms, zoom 100 %
2.34 / 2.64 ms, write 100 % 0.45 / 0.62 ms, lasso 100 % 0.42 / 0.54 ms; fit-to-curve upload 313 ms, full page
4.73 / 4.84 ms, zoom 100 % 3.63 / 3.72 ms, write 100 % 0.44 / 0.56 ms, lasso 100 % 0.41 / 0.54 ms.

End-to-end automation channel (release, Mesa llvmpipe, readback host; lifted strokes drawn live on every drag move):

| Test | Small write p50 / p95 (ms) | Large write p50 / p95 (ms) | Large lasso p50 / p95 (ms) | Large drag p50 / p95 (ms) |
|---|---|---|---|---|
| `latency_relative` (4 000 strokes) | 11.09 / 17.90 | 11.60 / 17.34 | 12.06 / 17.27 | 12.16 / 15.90 |
| `latency_full` (20 000 strokes) | 11.65 / 15.69 | 11.73 / 16.25 | 11.45 / 15.74 | 16.46 / 24.60 |

Budgets met: `selection_bounds` cached 0.01 us (under 5 us); `latency_relative` asserts lasso p95 and drag p95 <=
large-page write p95 x 1.2 + 2 ms (release llvmpipe: write 17.34 ms, budget 22.81 ms, lasso 17.27 ms, drag 15.90 ms).

### M10-11 The toolbar shows the eraser while the pen erases

Status: done on desktop (user, 2026-12-21).

Report (user, S Pen on Windows, 2026-12-07): holding the pen's side button erases, but the toolbar keeps showing the
pen tool. Expected: while the pen's eraser (side button or eraser end) is active, the toolbar shows the eraser as the
current tool, and goes back to the writing tool when it ends. The toolbar will be redesigned later; whatever replaces
it keeps this rule.

Verify: an automation-channel test (M11-5) that sends pen samples with the eraser flag and checks the shown tool
during and after; a check with the real pen on Windows.

Side button pressed in range (user, 2026-12-21): it erased only when held before the pen came near. Windows fixes the
eraser flags of a pointer at range entry; the pen's own HID reports do switch. The Windows host now reads those
(`host/pen_switch.rs`): the toolbar follows while hovering, and a press or release while drawing ends the stroke and
goes on with the other tool. Confirmed by the user with an S Pen. Browsers get only the fixed flags.

### M10-12 Pen width and pressure settings

Status: moved to M16 (M16-2) on 2026-12-16; full text there.

### M10-13 A dropped selection freezes the window on huge pages

Status: done (test `a_dropped_selection_uploads_once`; confirmed by the user on Windows, 2026-12-21).

Report (user, Windows, 2026-12-21): after moving large selections the window stopped responding, on P2 and on the
synthetic page. Every stroke of a dropped selection was removed and added on its own, and each uploaded all added
strokes again: quadratic work, 3.6 GB of memory on the synthetic page, then `wgpu error: Out of Memory`. The logs were
complete after the freeze (`--no-cache` replay in sync, no broken line). Now all changes of a drop go through
`Canvas::update_strokes` with one upload, on desktop and web.

Six lassos and drags each on the Windows laptop at 33 % zoom (release): synthetic page drop 426 ms the first time, then
92-157 ms, peak 614 MB (before: crash on the first drop); P2 #69 drop 30-47 ms, peak 393 MB.

Open: on the synthetic page the snapshot write 5 s after an edit still blocks the window for 484-847 ms (P2: 21 ms).

### M10-14 Zoom steps differ between touchpad, wheel and web

Status: done (confirmed by the user on Windows and in Edge, 2026-12-21).

Report (user, 2026-12-21): touchpad pinch on Windows jumps between eased steps, and zooms far less in Edge than in the
desktop app. Causes: a fast pinch event of a line or more was animated as a wheel notch between direct ones (now only
whole notches of 3 lines animate, `whole_notches`); browsers send a pinch as Ctrl + wheel with 100 px per factor e, the
viewer used the wheel's 658 px (now `PINCH_PX` when no Ctrl key is held).

Second round (user, 2026-12-21): the desktop pinch still moved in steps next to OneNote. Logged: Windows turns a pinch
into whole wheel notches of 20 %, up to 300 ms apart when slow, unless the window takes touchpad contacts itself. The
canvas window now has its own Direct Manipulation viewport (`host/touchpad.rs`); GPUI's sits on the parent window, and
Windows refuses contacts of a child for it. A simulated pinch zooms by at most 1.4 % a frame. Pans come the same way,
with Windows' own inertia. Browsers use the same source, so both zoom by the distance of the fingers.

Edge showed only vertical grid lines after a pinch: an older `main.js` from the browser's cache called the newer wasm
module with one argument less, and the vertical position became NaN. `index.html` now revalidates the scripts and the
wasm module on every load, and the navigator ignores input without a position
(`input_without_a_position_leaves_the_page_in_view`).

### M10-15 Writing falls behind the pen on huge pages

Status: done (confirmed by the user on Windows, 2026-12-21).

Report (user, 2026-12-21): on the synthetic page the line trails far behind the pen and the window does not answer until
it has caught up. The window procedure drew a frame per pen message, about 360 a second. Injected pen strokes of 2.5 s
at 40 % zoom: caught up 7.9 s after the lift. Now samples that wait already share one frame (at least one every 33 ms,
`draws_now`): 32 ms after the lift, P2 #69 19 ms.

### M10-16 Slow strokes are jagged in Edge

Status: done (confirmed by the user in Edge, 2026-12-21).

Report (user, 2026-12-21). Edge reports pen positions in whole pixels (8,722 of 8,725 recorded samples), so slow strokes
are staircases. Pens in the browser are now smoothed by `Smoothing::Pixels`, never more than 1.5 pixels behind the pen;
the median turn per 3 px on simulated slow curves drops from 15.3 to 6.9 degrees (exact curve 5.9).

### M10-17 Shorter delay between pen and line

Status: open (the rest needs a new Windows API or a faster screen).

Request (user, 2026-12-21): can the line get closer to the pen, without prediction? Measured on the laptop (60 Hz) with
injected pen input. Pen event to the picture Windows composes: p50 17 ms, range 7 to 26 ms, so mostly the wait for the
next refresh; then up to a refresh more on the panel. Our share: 2 to 3 ms until the window procedure runs, 0.6 ms CPU,
1.3 ms GPU. `latency_full` (about 10 ms) sends strokes through the app's frame loop, not the pen's path.

- Done: the lasso fix (M10-13) dropped the page cache with every pen sample, so each one drew the whole page: 4 ms GPU
  at 100 % and 10 ms at 40 % on a dense page, now 1.3 ms (`cache_invalidated_by_content_changes`). The delay on pages
  that were drawn in time anyway did not change.
- No effect: one frame of latency instead of two, `Immediate` instead of `Mailbox`.
- Open: the delegated ink trail of DirectComposition, where the compositor draws the newest points itself (saves at
  most our share); predicted samples (the user prefers none).

### M10-18 First erase on a huge page stalls

Status: done.

Request (user, 2026-12-21): erasing on a huge filled page must be fast. Every later erase kept up with a 240 Hz pen, but
the first one built the index of strokes: longest pause 158 ms on a dense real page (1.4 million segments), 292 ms on
the synthetic one. `StrokeIndex` files whole strokes instead of segments (built 3 times and queried 3.5 times as fast in
`erase_bench`, same hits), and `Editor::prepare_hits` builds it when the eraser or lasso is picked or the pen hovers with
its side button: 37 and 46 ms. An erase redraws the page: at most 13 ms GPU on the real page, 16 ms on the synthetic one.
Still open: writing the snapshot cache 5 s after the last edit blocks the synthetic page for 0.5 to 0.8 s (21 ms on the
real one).

### M10-19 Resizing the window flickers (web) and wobbles (Windows)

Status: done (needs a look by the user).

Report (user, 2026-12-22): resizing the browser window makes the canvas flicker; on Windows the page is stretched and
jumps around while the window is resized. Checked by dragging the window border with injected mouse input for 4 s and
comparing every composed frame with the page at rest.

- Web: a new canvas size clears the canvas and the page was drawn a frame later, so Edge showed a blank canvas in most
  frames. The resize observer now draws at once, before the browser paints: no blank canvas. In a corner drag Edge drops
  its whole page, sidebar included, in 1 or 2 of about 140 frames; the page has no influence on that.
- Windows: the swapchain was made for the child HWND, which stretches it to the window until the next present: 73 to 76 %
  of the frames showed a distorted page. A DirectComposition visual alone is worse, blank after every resize of its
  buffers. Now the surface has the size of the monitor and is drawn in full, and the child window reaches past the right
  and bottom edge of the window: resizing uncovers pixels that are there and renders no frame. The page stands still in
  every frame, window steps come every 16.7 ms (p50, before 19 to 20). Input to visible pixel is unchanged (34 to 36 ms
  p50 including the capture). Cost: a small window draws as much as a maximized one.

Tests: `resizing_the_window_renders_no_frame` (GUI), `child_rect` and `surface_size` units, "stays drawn while the
window is resized" in `web/test/smoke.js`; both end-to-end tests fail on the old code.

### M10-20 The app sometimes never ends after it was closed (Linux)

Status: done (2026-12-24).

Problem: about one in 900 quits of the desktop tests hung, on GitHub and locally: the window was gone and everything saved,
but the process stayed. GPUI frees its OpenGL context on a thread of its own (`wgpu-atlas-reclaim`), which can still run
when `main` returns; Mesa's exit handler ends the same driver threads, and both wait for each other.

Expected: the process ends once the app has quit. On Linux it now ends without exit handlers (`end_process` in
`crates/oxnote-desktop/src/main.rs`).

Verify: `a_quit_does_not_wait_for_exit_handlers`, with an exit handler that never returns.

### M10-21 A stroke brought back by undo lies above the others

Status: done (2026-12-24). Limit: a pen that stays in range on Windows counts as input, so the order is right only once it
is lifted away (after more than 8 strokes at once).

Problem: undoing an erase on a page that was prepared again meanwhile (and a move, recolour or redo of a stroke) drew the
stroke on top of all ink, pictures and text until the page was prepared again, which nothing asked for. New strokes on a
lower layer, too. Only a stroke erased and undone on the same prepared page came back at its place.

Cause: strokes added since the page was prepared were drawn as one overlay above it.

Fix: the editor tells what a stroke lies on (`Editor::stroke_below`), and the canvas draws added strokes at that place
between the ink of the page (`oxnote-canvas/src/places.rs`); what belongs on top stays in the overlay, so writing costs
the same. Each place splits a draw: up to 8 cost at most 0.01 ms of CPU per frame, 16 up to 0.07 ms. So with more than 8
the strokes are on top as before until a page is prepared in the background. Showing that one takes a long frame (12 ms
instead of 4 at 20,000 strokes), so it waits for a pause (`Canvas::calm_request`): the hosts prepare it and show it only
after 100 ms without a frame and with no pointer down, with the timer that makes the strokes ready for the eraser
(M19-10). An input while it is on its way puts showing it off to the next pause, without preparing it again; a page asked
for by anything else, or another page, takes its place. Highlighter ink has no order
among itself, only what hides it counts. Strokes of other devices were right already: they come with a new page.

2026-12-25: a stroke that comes back unchanged, but above ink that the page draws above it, asks for a new page (it was
drawn at its old place for good); one that belongs lower than before is still not noticed. Looking costs 2.2 ms for
10,000 strokes at once; writing them back without copies saves more (67.6 to 62.6 ms in all, 250 strokes 1.66 to
1.53 ms, llvmpipe). Test: `a_stroke_brought_back_above_another_asks_for_a_new_page`. The desktop's page for a pause has
one state instead of two flags, so dropping it leaves nothing behind that holds up the next one.

Verify: `a_stroke_brought_back_lies_where_it_was` (42 cases differ on the old code),
`strokes_brought_back_at_many_places_ask_for_a_new_page`, `a_page_prepared_after_random_edits_looks_new` (now also right
after strokes change), `tells_what_a_stroke_lies_on`, `a_stroke_between_tiles_costs_two_draws`, and
`tests/editor_and_canvas.rs` (random edits in the editor, neighbours that come back together, pages held back). For the pause:
the budget row "undo held over scattered strokes" (no page prepared or shown during input), `places_work.rs` (what finding
the places costs), `a_page_for_strokes_brought_back_waits_for_a_pause` (desktop), `placesInPauses` in `web/test/budgets.js`.
`bench --matrix` against the old code: no cell slower.

### M10-22 Two fingers neither pan nor zoom while finger drawing is on

Status: implemented 2026-12-25, the check on the Windows touch screen is open (user, 2026-12-25, Windows with
"Touch: draw"). The second finger makes the two pan and zoom if it lands within 300 ms of the first one
(`TWO_FINGERS_MS`), or later while the first one has stayed within 16 canvas pixels of where it landed
(`TWO_FINGERS_PX`: a dot at most); what the first one drew or erased goes without an undo step. A stroke that went on
longer and further stays and the second finger is ignored, as are palms (over 20 mm), a third finger and fingers beside a
pen. Not covered: the text tool on Windows (M10-24).

Problem: the first finger gets the stroke and the second is ignored.

Expected: two fingers move and zoom the page in both modes; what the first finger began to draw goes away without a trace.

Verify: router tests for the second finger early and late in a stroke, for a third one, for a pen that is down; desktop
and web.

### M10-23 Selection outline of a moved PDF page jumps back to the old place after drop

Status: done (2026-12-25; user report from Windows, look at it there once more).

Problem: clicking a whole PDF page to select it and dragging it moves the page itself, but after the drop the selection
outline goes back to the old position.

Cause: a PDF page moves on the canvas only with the whole page prepared again. Until that arrived, the canvas gave the
editor the rectangle from before the move. Now it notes the new place at once (desktop and web).

Verify: `the_selection_outline_stays_with_a_moved_block` in `oxnote-canvas/tests/editor_and_canvas.rs` (pictures, text, PDF
pages; moves and undo, before and after the page arrives).

### M10-24 Two fingers do not zoom with the text tool on Windows

Status: implemented 2026-12-25, the check on the Windows touch screen is open. Touch with the text tool now stays in
`InputRouter` (`PenInput::route_touch` with `touch_routed`) instead of promoting to Windows mouse messages, and
`TextTouch` holds a single-finger text gesture until it commits past the 300 ms / 16 px window or lifts, so a second
finger cancels it with no stray caret, text box or selection change while single-finger tap sets the caret and
single-finger drag selects text.

Problem: with "Touch: draw" and the text tool the first finger is handed to Windows, which makes mouse messages from it
(`PenInput::promote` in `oxnote-desktop/src/pen.rs`), and leaves the router. The second finger finds no first one there:
it is handed over, too, or ignored. The web is not affected: there the router sees both.

Expected: two fingers move and zoom the page with every tool; a tap with one finger still sets the caret, a drag still
selects text.

Why not in the router: once a finger is handed over, Windows goes on making a press, moves and a lift from it, which set
the caret. Touch now stays in the router with the text tool (only Space drag still promotes to mouse) and feeds
`PenEvent` -> `TextTouch` directly.

Verify: `text_tool_two_fingers_pan_and_zoom_with_touch_draw` in `oxnote-desktop/src/pen.rs` (early and late second
finger, drag past 16 px / 300 ms, single-finger tap and fast drag, palm, third finger, pen down, Space promote),
`two_fingers_pan_and_zoom_with_the_text_tool` in `oxnote-desktop/tests/automation.rs`, and the Windows touch screen.
