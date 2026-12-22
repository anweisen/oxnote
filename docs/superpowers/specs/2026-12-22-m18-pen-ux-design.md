# M18 Pen UX

Items and their requests: [M18](../milestones/m18-pen-ux.md). This file holds what was decided beyond them. M18-1 is
described in its item. No new dependencies, no new op and no change to the folder format.

## Highlighter on PDF text (M18-2)

- **When:** at the lift, without holding. A held highlighter that M18-1 made a line is judged by its drawn ink, and the
  text rule wins when it applies. Undo works as in M18-1: the first undo gives the drawn stroke back under the same id,
  the second removes it.
- **Text lines:** `oxnote-pdf` returns the lines of a page as boxes (baseline, ascent, descent, x extents per glyph) in
  page coordinates as displayed, page rotation included. Runs on one baseline with a gap wider than about two line
  heights are separate lines, so two columns never join. Text that is not horizontal on the displayed page never snaps.
- **Never wait:** the boxes of a page are made outside the lift, once per page, and kept in memory only. When they are
  not there yet at the lift, the stroke stays as drawn. A lift costs under 2 ms on a page with 10,000 glyphs.
- **Thickness:** relative to the line height (ascent to descent) at the stroke. Under one third: an underline of the
  selected thickness at the baseline. Up to one and a half: one line, ascent to descent plus padding of 5 % of the
  height on each side. Above: every line that the stroke's band covers by more than half, as one highlight per line,
  wherever the middle of the stroke is. A band narrower than the distance between two lines can cover neither by more
  than half: then it stays as drawn.
- **Other text beside the line:** a stroke whose ink also covers text left or right of the marked line (another table
  cell or column) stays as drawn, so no ink over text is lost. Running over one glyph of it is allowed, unless that is
  all the text there. Parts of the lines above and below that a thick tip touched do lose their ink.
- **Several lines by one long stroke** (drawn along a line, back, and along the next) stay as drawn. The split named in
  the item is left out: it needs a guess where one line ends, and a wrong guess changes what the user marked.
- **Storage:** ordinary highlighter strokes in the ink layer of the PDF page. Several lines are one undo step.
- **Undo after another device changed the marks:** the drawn stroke and its marks are never there together. Undo takes
  back the marks that are still there and returns the drawn stroke once, also if some marks were deleted. If one was
  moved or changed, it stays, the others go and the drawn stroke does not return. If all were deleted, nothing comes
  back. Redo likewise: no marks if the drawn stroke was changed or deleted.
- **Drawing:** highlighter ink is multiplied over the PDF page, as ink on paper, while it is drawn, stored and dragged.
  So it cannot show on black or very dark parts of a PDF (dark slides), only on the light text there. Ink of blocks
  below a PDF page is hidden by it.
- **Uncertain means unchanged:** no text layer, less than 60 % of the length in the band, more than 12 degrees, a
  stroke shorter than one glyph, or a stroke that doubles back by more than one glyph.

## Pen preview while hovering (M18-3)

- The preview shows what a stroke starting here would look like at the zoom in use: pen at the width of the selected
  pressure response at pressure 0.5, highlighter with its real tip shape and translucency, eraser as an outline of its
  radius, lasso as a crosshair. At least 2 px on screen, with a thin outline that is visible on light and dark pages.
- It is drawn by the canvas above the ink, so that all hosts agree, and never becomes part of an export or a golden of
  a page.
- It appears for a hovering pen, and for the mouse where the mouse draws. Touch has no hover. It goes away on touch
  down, when the pointer leaves the canvas or its range, over toolbars and menus, and when the window loses focus.
- While it shows, the system cursor is hidden over the canvas; the cursor is back in every other case, also after an
  error or a lost device.
- A pointer that rests costs no frames. A hover move redraws the overlay, not the page: tiles and ink are reused.
- The side button and the pen's eraser end show the eraser while hovering, where the system reports them.
