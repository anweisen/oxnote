# M16 Canvas follow-ups

Status: open. Goal: canvas and pen items split off M10 on 2026-12-16 (M10 was at the 10-task limit): ink on a PDF
placed twice, and pen width and pressure settings. Start after M10; M16-2 also after M15-3 (the fitted pressure
curve).

Spec: none.
Plan: none.

### M16-1 Ink on a shared PDF: adoption and deleted printouts

Status: open (low priority, from the M10-8 review; moved from M10-9 on 2026-12-16).

Problem: when one PDF is placed as two printouts, loose ink is adopted (before a PDF replace or delete) only into the
first placement, never the second; and deleting a printout leaves its block-anchored ink layer pointing at nothing,
so it is drawn at the page origin.

Expected: adoption picks the printout the ink lies on; deleting a printout hides or deletes its annotation layers
with it (undo restores both).

Verify: editor tests for both cases with one PDF on two printouts.

### M16-2 Pen width and pressure settings

Status: open (after M10-6 and M15-3; moved from M10-12 on 2026-12-16).

Report (user, 2026-12-07): pressure changes the width only a little, since the default stroke is thin; width and
pressure response should become settings like in OneNote and GoodNotes. Measured (M10-5): the S Pen reports at most
about 0.56 pressure even when pressing hard, so the pressure-to-width curve should map the range the pen actually
reaches. Tilt and azimuth are recorded but unused (a possible input for a pencil or marker look).

Verify: width presets and a pressure-response setting per writing tool, persisted; a golden test per preset; checked
with the real pen on Windows.
