# M16 Canvas follow-ups

## Shared PDF printouts (M16-1)

A PDF page identifies the content. The block that displays it identifies the placement. Two blocks can display
the same page at different positions. A stroke on the second copy must stay there when the document changes.

Before a replacement or range deletion, test each loose stroke against the actual placement rectangles. Keep
the containment rule from [M5](2026-12-04-m5-pdf-design.md). Adopt a stroke at most once and express its
coordinates relative to the resolved annotation layer, including any offset. If several copies contain a
stroke, choose the topmost one. Leave strokes outside the printouts alone. Existing annotations on the
other copy must keep their owner and position.

Removing a placement must also remove its annotations from view. Undo restores both in one step and redo
removes them again. Document page removal still follows M5's rules for hidden pages. Verify both operations
with two placements of one page, including ink on each copy.

## Pen settings (M16-2)

Use the pressure response measured in M15-3 as the default. Keep width and pressure preferences per writing
tool on the device. Changing a setting affects future strokes only. The same input and settings must give
the same shape while drawing and after reopening a page. Pick presets and response ranges after the Windows
pressure measurements, then check each preset against a golden image and test on a real pen.
