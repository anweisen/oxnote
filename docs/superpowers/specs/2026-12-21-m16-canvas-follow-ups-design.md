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
the same shape while drawing and after reopening a page. Check each preset against a golden image and test on a real pen.

Decided 2026-12-22, from the M15-3 measurements:

- **Colour** belongs to the same settings: the toolbar had no way to choose one. Pen and pencil: black, dark grey, blue,
  light blue, green, red, orange, purple. Highlighter: yellow, green, blue, pink, orange. No free colour picker yet.
- **Widths** are OneNote's, in points: pen and pencil 0.25, 0.35, 0.5, 0.7, 1.0 mm (0.71, 0.99, 1.42, 1.98, 2.83 pt),
  default 0.5 mm; highlighter 3, 4, 6, 8 mm (8.5, 11.3, 17, 22.7 pt), default 4 mm.
- **Pressure response**, for pen and pencil: *Off* draws the nominal width; *Normal* is OneNote's `0.25 + 1.5 p`
  (default); *Strong* is `0.15 + 2.6 p`, at most 1.75. The S Pen reaches only about p 0.56 and writes mostly at 0.1 to
  0.35, so Strong gives 0.41 to 1.06 there and the full width at p 0.62. The highlighter ignores pressure.
- The response is applied when a stroke is made and stored as the point widths (M15-6), so changing it never changes
  existing ink. The raw pressure is kept.
- **Controls:** a second row under the toolbar while a writing tool is selected, with colour swatches, width dots drawn at
  their relative size and the response. Choosing the pen again after another tool brings back its last settings. The
  pencil gets its button.
- **Storage:** one JSON document per installation, `settings.json` beside the device id on the desktop and one
  `localStorage` entry on the web, same shape, parsed by shared code. A missing or invalid field falls back to its own
  default and leaves the others alone; an unreadable file never stops the app. Touch mode moves into it.
