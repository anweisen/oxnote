# M18 Pen UX

Items and their requests: [M18](../milestones/m18-pen-ux.md). This file holds what was decided beyond them. M18-1 is
described in its item. No new dependencies and no new op; M18-10 adds the optional `flat_ends` field on `Stroke`
(omitted when false, folder format 9, snapshot format 21).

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
- **Storage:** highlighter strokes in the ink layer of the PDF page with `flat_ends: true` (M18-10), running from the
  left glyph edge to the right glyph edge at the full height of the mark (no round-cap inset and no upright special
  case for narrow marks). Marks drawn freely and wet strokes keep round ends (`flat_ends: false`). Several lines are
  one undo step.
- **Whole words vs letters by speed (M18-2, M18-10):** shared in `oxnote-editor/src/textline.rs` for PDF and typed text
  alike, measured from sample times over the middle 80 % of path length (trimming touchdown/lift dwells and hold pauses;
  missing or flat timestamps keep letter precision as before). Below `WORD_SPEED_LOW` (200 pt/s) a mark keeps exact
  glyph edges; above `WORD_SPEED_HIGH` (260 pt/s) it snaps to whole words; in the overlap band (200-260 pt/s) it snaps
  to whole words when a cut end lies nearer to its word's edge than `WORD_EDGE_SHARE` (20 %) of the word's width, else
  keeps letters. A word is a contiguous run of letters and digits with the single signs inside it
  (apostrophe, hyphen, dot, comma, colon: "don't", "E-Mail", "3.14"); punctuation at its edge is included only when the pen covered it.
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

## Highlighter on typed text (M18-11)

- **When a stroke snaps:** the rules of M18-2, from the same code for PDF and typed text (`textline.rs`): within 12
  degrees, 60 % of it on the line, no way back, at least a glyph long, not over text beside the line. Up to 1.5 line
  heights it marks one line, above that all lines it covers in the column.
- **What it marks:** by the shared speed rule of M18-2 (`textline.rs`), slow marks keep exact glyphs (and the spaces
  between them, in as many ranges as text of both directions takes), fast marks expand to whole words, and the overlap
  band prefers whole words when a cut end is near a word edge.
- **What stays ink:** a stroke thinner than a third of the line (a text highlight is always as high as its line), one
  over a second text box or a PDF page beside the text, one that reaches text under a picture or PDF page, and one over a
  box that does not merge per character (tables, pictures, files, drawings). Such a box is replaced as a whole with every
  change: a mark would take back what another device typed in it (M18-12).
- **Real lines:** the canvas gives the lines as laid out, in block points, of a long text only those near the stroke.
  With them comes a number for all that places glyphs (`text_layout`: text, paragraph fields, styles, width; not colours
  or highlights) and where the block was. The editor compares both with the block as it is, once after each change, and
  checks that the lines only name characters that are there. Other lines are dropped and the stroke stays ink.
- **Colour:** highlighter ink is drawn at 45 % opacity, so the text gets the pen colour with 45 % of its alpha
  (`highlighter_text_color`): both look the same on white, coloured and ruled paper. HTML export writes `rgba()`.
- **Second pass:** the same colour again changes nothing and leaves no undo step; taking marks away is the eraser's job.
  Another colour replaces the highlight on what the stroke covers. No other style changes.
- **How a mark is stored:** only as the highlight of the text, a `text_update` that merges with typing and styles of
  other devices. In memory it is a list of characters and their colours before and after (`Marks`). **A character is named
  by who wrote it and its number, as Yrs does** (`TextNames`), not by its place. The new text is worked out when the change
  is staged, after the logs were read, from the text that is there then. That holds for the lift, the eraser, what waited
  for a pause, undo and redo. Characters that are gone are left out, and new ones between them are not touched. Undo of
  a deletion writes the characters again, as others, and so does a text replaced as a whole: they are found by their
  place if the paragraph has exactly the text and highlights that the step left, else the marks stay as they are.
- **Undo:** the first step gives back the ink as drawn, the second takes it away. Mark and ink are swapped both or not at
  all, so they are never there together. Each character gets the colour back that it had, if it still has the one the
  step gave it. What was typed since goes with it only if it stands in the mark: its colour is that of a marked character
  before it, or behind it at the start of the mark if the text before has another colour.
- **Limits of undo.** Both come from what the log holds, not from how undo looks at it:
  - What another device types right behind a mark and then gives the same colour on purpose looks as if it had been typed
    into the mark. The text is the same, so undo takes that colour too.
  - The store compares texts and does not know where somebody edited (M12-3). If a word stands there twice with the same
    colour and one of them goes, the log can name the wrong one. So each word of a mark counts on its own: if the same
    word stood within 1,000 characters of the mark, not changed by it, with the colour the marked one has now, and is
    gone, the marked one stays as it is and the rest is undone. A word is a run of letters and digits. What slips
    through: a sign or symbol that is there twice, a word further away, and one of two marked words that had different
    colours before the mark.
- **Eraser:** takes the highlight from the words it touches and the spaces around them, as far as they can be seen: what
  a picture or PDF page hides of a word stays marked. Of a long text only the lines near the eraser are known: if
  something lies on the box, a word that goes on beyond them keeps its mark there. All of a pointer move is one edit,
  ink and marks together, and the gesture is one undo step.
- **Cost:** a lift or an eraser event may not cost more than typing one character into the same box. The text boxes of
  the page are listed once after a change, by rows of 256 points, and only those near the stroke are looked at. What
  hides a box is looked up when it is touched for the first time, and again once something moved.
