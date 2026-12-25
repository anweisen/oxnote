# M16 Canvas follow-ups

Status: in progress (M16-2).

Spec: [Canvas follow-ups](../specs/2026-12-21-m16-canvas-follow-ups-design.md).
Plan: [Canvas follow-ups](../plans/2026-12-21-m16-canvas-follow-ups.md).

### M16-1 Ink on a shared PDF: adoption and deleted printouts

Status: done (2026-12-21). Adoption uses the topmost printout that contains the stroke and preserves its
position on moved annotation layers. Removing a printout also removes its annotations in the same undo step.

Problem: when one PDF is placed as two printouts, loose ink is adopted (before a PDF replace or delete) only into the
first placement, never the second; and deleting a printout leaves its block-anchored ink layer pointing at nothing,
so it is drawn at the page origin.

Expected: adoption picks the printout the ink lies on; deleting a printout hides or deletes its annotation layers
with it (undo restores both).

Verify: editor tests for both cases with one PDF on two printouts.

### M16-2 Pen colour, width and pressure settings

Status: in progress (moved from M10-12 on 2026-12-16; colours added 2026-12-22, the toolbar had none). Implemented
2026-12-22, open: the check with the real pen on Windows.
Known limit: two running app windows or browser tabs each write their whole settings, so the last change wins, also over
unrelated settings.

Done (2026-12-22):

- A row under the toolbar (desktop 36 px, web 40 px) sets colour, width and pressure response of pen, pencil and
  marker. The row stays, empty, with the other tools, so the canvas keeps its size and place when the tool changes.
- One settings type (`oxnote_editor::Settings`) for desktop (`settings.json` beside the device id, written on its own
  thread) and web (`localStorage` entry `oxnote-settings`). A bad field falls back alone. Touch mode and "pen seen"
  moved into it; the old `input` file and web keys are not read any more.
- Response factors are rounded to the stored grid when a point is made, so wet, committed and reopened ink have equal
  widths. Normal stores no width channel, Off and Strong do.
- Wet opaque ink from 2 px on has slightly darker edges than committed ink (0.6 to 0.9 % of the golden's pixels): it
  still has the points thinning drops, and every segment blends its edge (M9-3). The widths are the same.
- Also fixed: after opening another notebook the toolbar showed the selected tool but the editor drew with the pen.

Report (user, 2026-12-07): pressure changes the width only a little, since the default stroke is thin; width and
pressure response should become settings like in OneNote and GoodNotes. Measured (M10-5): the S Pen reports at most
about 0.56 pressure even when pressing hard, so the pressure-to-width curve should map the range the pen actually
reaches. Tilt and azimuth are recorded but unused (a possible input for a pencil or marker look).

Verify: width presets and a pressure-response setting per writing tool, persisted; a golden test per preset; checked
with the real pen on Windows.

### M16-3 The pressure response is too prominent in the toolbar

Status: in progress (implemented 2026-12-25; open: review and check on Windows).

Done (2026-12-25):

- Removed Off, Normal and Strong from the second toolbar row on desktop and web; the row keeps only colour and width
  presets at its fixed height (36 px desktop, 40 px web).
- Added a gear button at the end of the toolbar and a right-hand Settings panel matching the Sync panel on both hosts
  (keyboard navigation, Escape with focus return, click outside to close, mouse/pen/touch reachable, fits 1280 px and
  narrow windows). The row reads "Pen pressure" with a short plain description for each choice, Normal as default, and
  stored user choices stay valid.
- Evaluated causal pressure smoothing (one-pole EMA 0.25-0.50, causal 3-sample median, and combined) across 289,223
  real pressure strokes (25.3 M points) and synthetic noise: real strokes are already smooth sample-to-sample (median
  adjacent factor delta 0.0027-0.0031 Normal, isolated spikes >= 0.05 under 0.007 %), while every causal filter added
  lift-tail thickening (p95 tail error 0.16-0.39 Normal, 0.28-0.67 Strong) and clipped 29-51 % of short accents. Built
  no pressure filter; curve constants and per-sample cost are unchanged.

Problem: Off, Normal and Strong take a place in the toolbar that no other app gives them, and Strong makes the width jitter.

Expected: Normal is the default and the choice is in a settings place, on desktop and web. Look at a light smoothing of the
pressure alone, without a change of the curve constants (they are OneNote measurements).
