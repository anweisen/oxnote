# M16 Canvas follow-ups

Status: in progress. M16-1 follows the M10-8 fix. M16-2 waits for M10-6 and M15-3 (the fitted pressure curve).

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

### M16-2 Pen width and pressure settings

Status: open (after M10-6 and M15-3; moved from M10-12 on 2026-12-16).

Report (user, 2026-12-07): pressure changes the width only a little, since the default stroke is thin; width and
pressure response should become settings like in OneNote and GoodNotes. Measured (M10-5): the S Pen reports at most
about 0.56 pressure even when pressing hard, so the pressure-to-width curve should map the range the pen actually
reaches. Tilt and azimuth are recorded but unused (a possible input for a pencil or marker look).

Verify: width presets and a pressure-response setting per writing tool, persisted; a golden test per preset; checked
with the real pen on Windows.
