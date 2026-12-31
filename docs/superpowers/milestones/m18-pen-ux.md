# M18 Pen UX

Status: in progress (formalized 2026-12-21; M18-1 started 2026-12-22). Runs after M10-6 (pen always writes) and M16-2 (width presets),
since all three items read the selected tool's width and colour.

Spec: [2026-12-22-m18-pen-ux-design.md](../specs/2026-12-22-m18-pen-ux-design.md).
Plan: [2026-12-22-m18-pen-ux.md](../plans/2026-12-22-m18-pen-ux.md).

Goal: writing feels better than in OneNote and GoodNotes. A held stroke becomes a clean shape, a highlighter
stroke over PDF text locks onto the text line, and the pen shows its tip before it touches. Requested by the user
on 2026-12-21. Thin imported ink from the same report is tracked in M15-3.

Shared rules for M18-1 and M18-2:

- A correction replaces the drawn stroke in one undo step, and one undo restores the raw stroke. Drawn points are
  never lost.
- No false positives. When a correction is uncertain, the stroke stays as drawn. Each detector has a negative test
  corpus of handwriting, scribbles, and diagonal or curved highlights that must stay untouched.
- No new dependency is expected. Fitting happens in `oxnote-ink`, text-line geometry in `oxnote-pdf`, and the
  decision in `oxnote-editor`, so desktop, web, and later iPad behave the same.

### M18-1 Hold to straighten: shape snapping beyond lines, rectangles and circles

Status: implemented, the check with the real pen on Windows is open (2026-12-22). `oxnote_ink::shape::fit` turns a held
stroke into lines, arcs and cubics by the rules below, `Shape::points` into stroke points for `fit_to_curve: false`. At
most 0.13 ms for 2,000 points in release. All tolerances are guesses from synthetic strokes, listed at the top of
`crates/oxnote-ink/src/shape.rs`, to tune on the real pen (`recognition_table` in `shape/tests.rs` prints the rates for
two synthetic hands).

- Trigger, preview and undo: `crates/oxnote-editor/src/hold.rs`, with the radius (3 px), time (450 ms) and move-on
  distance (8 px) at its top. A pixel is 1/96 inch on screen, zoom included, so display scaling changes nothing. The
  time runs on the samples' own clock; hosts add the time since the last sample from one timer that looks again when
  due (`hold_due`, `pointer_rested`), as a resting pen or mouse may send nothing.
- An app that stalled sees the same silence, so a rest from silence is provisional: if the time of the next sample or
  lift is within it, the drawn ink is back and the hold goes on. Older times count the same, a clock that jumped back by
  450 ms or more says nothing. The mouse on the desktop has no event times: there the timer looks twice, 10 ms apart,
  with the event loop in between, and on Windows waits while input is queued (`oxnote-desktop/src/rest.rs`).
- The shape has the id of the drawn stroke and is all the log gets. The drawn ink lives in the undo history of the
  session: undo writes it under that id, so another device sees one or the other, never both.
- A rest is tried once. A stroke lifted before the hold timer ran stays ink, however long it rested. A highlighter
  snaps to a single line only.
- Cost in release: about 60 ns per sample while drawing, one fit 0.14 ms at 2,000 points, 1.1 ms at 20,000, 2 ms at
  65,000.
- Samples are averaged over a step that grows with size and noise. With the second hand, shapes of 150 px and more
  with up to 3 px of noise per sample are recognised in 89 to 100 % of cases, those of 60 px with 1 px in 98 to 100 %.
  At 60 px with 2 px and more, up to a quarter come out as another shape, mostly with one side too many. A slow sway
  of 3 % of the size (first hand) is still too much for lines (52 %), ellipses (49 %) and arcs (23 %, mostly cubics).
- A single line turns about the point where the pen came down, so that its start stays put. No snap moves an end or
  corner by more than 48 px on screen (controller, 2026-12-22).
- Letters that are plain shapes (c, l, L, o, v, z, an open 4, 7) fit too, so they stay ink only as long as the pen is
  not held. Strokes with curves and corners stay ink below 56 px (box diagonal), which covers 3, 5, e, D and U up to
  40 px high; a J of 30 px passes for two lines in 9 % of cases. From 60 px high these fit: D 100 %, J 34 to 56 %,
  5 40 %, 3 22 to 32 %, e up to 10 %, U up to 1 %.
- Parts are cut at corners only: a line that runs smoothly into an arc (a U) is not split there.
- **Real-pen check (user, 2026-12-25, Windows):** works only in a primitive way; real drawn and wanted shape examples
  have been collected on the laptop for tuning once evaluated.

Request (user, 2026-12-21): drawing a line or shape and briefly holding the pen still snaps it to clean geometry,
as in OneNote and GoodNotes. oxnote should do more than those apps by also correcting freehand shapes, not just
predefined lines, rectangles, and circles. Straight parts become straight. Angles that are nearly parallel,
perpendicular, or diagonal to the page grid are corrected to that angle. Curves are straightened where that is
reasonable.

Expected:

- **Trigger:** the pen stays within a small radius for a short time without lifting. The proposed values are 3 px
  and 450 ms, then tuned on the real pen. The preview shows the corrected shape at once. Lifting confirms it, and
  moving on cancels it and keeps the raw ink. There is no mode or button.
- **Segmentation:** corners are found by turning angle and speed. Each segment is fitted as a line, a circular
  arc, or a smooth curve, a cubic Bézier with fewer control points. The simplest fit within tolerance wins. A
  closed stroke closes exactly. Whole circles, ellipses, rectangles, triangles, and polygons are special cases of
  this rule, not separate recognisers.
- **Angle snapping:** a line within about 6° of 0°, 45°, or 90° to the page snaps to that angle. Two segments of
  the same shape that are within that tolerance of parallel or perpendicular are made exactly parallel or
  perpendicular. The page grid is the page axes, so ruled and grid backgrounds line up too.
- **Curves:** wobble is removed and the curve's overall shape kept. An arc near a full circle becomes a circle; a
  curve whose fitted Bézier is close to an arc becomes the arc.
- **Width:** the snapped shape uses a constant width from the median pressure of the raw stroke. The raw stroke
  stays in the undo step only.
- Works for the pen and the highlighter. A highlighter's straight snap is the plain-line case, while M18-2 handles
  highlighting over text.

Verify: unit tests in `oxnote-ink` per primitive, including noisy synthetic input, angle and parallel or
perpendicular snapping, closed shapes, and a mixed line-arc-curve shape. Negative-corpus tests check that
handwriting and scribbles never snap. Editor tests cover hold, preview, lift, move-on cancel, undo to raw, and
redo. A golden test covers a snapped shape. The hold timing is checked with the real pen on Windows.

### M18-2 Highlighter snaps to the PDF text line

Status: implemented, the check with the real pen on Windows is open (2026-12-22). `PdfFile::lines` gives the text lines
of a page (`oxnote-pdf/src/lines.rs`), `oxnote-editor/src/textline.rs` decides at the lift, with every threshold at its
top (guesses from synthetic strokes, to tune with the real pen), `editor/highlight.rs` keeps the lines and writes the
strokes.

- hayro gives no font ascent or descent: a line reaches 0.75 em above and 0.22 em below its baseline, from the font
  size alone. Text whose size and advances do not fit together is left out. A page with over 30,000 glyphs never snaps.
- Which glyphs count follows the path of the pen, not the edge of its tip. The drawn samples are judged before thinning,
  as thinning loses a stroke that goes back along a straight line.
- Round caps: superseded by M18-10 (2026-12-29). Snapped PDF highlights now use `flat_ends: true`, running from left to
  right glyph edge over the full mark height with no inset and no upright special case for narrow marks. Marks drawn
  freely, marks made before, and wet strokes keep round ends.
- **Whole words vs letters by speed (2026-12-29, shared in `textline.rs` for PDF and typed text):** fast marks snap to
  whole words (never starting or ending inside a word), slow marks keep letter precision. Measured speed comes from
  sample times over the middle 80 % of path length (trimming touchdown/lift dwells and hold pauses; missing or flat
  timestamps keep letter precision). Below `WORD_SPEED_LOW` (200 pt/s) keeps letters, above `WORD_SPEED_HIGH` (260 pt/s)
  snaps to whole words, and in the 200-260 pt/s overlap band snaps to whole words when a cut end lies nearer to its
  word's edge than `WORD_EDGE_SHARE` (20 %) of the word's width, else keeps letters. A word is a contiguous run of
  letters and digits (`is_alphanumeric`) with the single signs inside it (apostrophe, hyphen, dot, comma, colon:
  "don't", "E-Mail", "3.14"; `join_words` in `oxnote-pdf`); punctuation at its edge is included only when the pen
  covered it. Real-pen tuning on Windows remains open.
- A stroke over two table cells or columns stays as drawn. The rules for this, for thick strokes between lines and for
  undo after changes on another device are in the spec.
- Lines are read only while the highlighter is chosen, for at most 16 pages in view, and kept up to 4 MiB (least
  recently used out first, pages in view stay even above it). A replaced PDF is another asset, so its lines are read
  anew. Desktop: background executor. Web: the PDF worker. A page cannot be read in slices, so without a worker
  (`?pdf=inline`) strokes stay as drawn.
- Release build: lift on a page of 10,000 glyphs p50 0.03 ms for one line, 0.06 ms for 12 lines, at most 0.44 ms; its
  lines take 17 ms to read and 81 KiB. 1000 lecture pages: p50 1.1 ms a page, 24 MB if all were kept; asking which pages
  are wanted takes 0.11 ms a frame.
- Highlighter ink on a PDF page was hidden: the highlighter layer was drawn first and the opaque PDF tiles over it. The
  layer is now multiplied over each PDF page, which keeps black text black. Images: M18-4.
- Pan frames at 1920x1080 on an Intel iGPU, 40 strokes on each PDF page (`--example bench -- --pdf-highlighter`, median
  of 12 runs, with and without the multiply pass): 100 % zoom p50 1.18 and 1.19 ms, p95 1.35 and 1.41 ms; 50 % zoom p50
  1.08 and 1.10 ms, p95 1.37 and 1.25 ms: no difference above the noise. Dragging highlighter ink with a PDF page in
  view now draws the page for every move, so that it looks as before: p50 1.09 instead of 0.57 ms.
- **Real-pen check (user, 2026-12-25, Windows):** does not fit how the user marks yet. Fast, imprecise marks should snap
  to whole words (never starting or ending inside a word), while slow, deliberate marks keep glyph precision and may mark
  part of a word; diagonals stay as drawn. Today `textline.rs` knows no stroke speed and snaps to glyph edges only. Real
  fast and slow examples have been collected on the laptop (slow 82-215 pt/s, fast 206-2442 pt/s, overlapping around
  210-250 pt/s) for tuning once evaluated.

Request (user, 2026-12-21): a highlighter drawn over PDF text snaps to the text line and takes the text's height.
It still counts when the pen drifts off the line, but it must not produce false positives. The user asked how
the snapped height should relate to the selected highlighter thickness.

Expected:

- **Text geometry:** `oxnote-pdf` exposes line boxes per page: baseline, ascent, and descent from the font size,
  and x extents per glyph. They are built from the glyph runs `text.rs` already reads. Pages without a text layer
  never snap.
- **Snap rule:** the stroke snaps when it is roughly horizontal along the baseline, within 12°, and at least 60%
  of its length lies within the vertical band of one line, measured by the median offset so drift at the ends
  does not count. Diagonal, curved, or multi-row strokes stay as drawn.
- **Height and highlighter thickness (proposal):** the text decides the height, and the highlighter thickness
  decides how many lines are covered. A highlighter up to about one and a half line heights thick covers one line,
  from ascent to descent plus a small padding. A thicker highlighter covers every whole line its band overlaps by
  more than half, as one rectangle. A highlighter much thinner than the text, under a third of the line height,
  acts as an underline at the baseline. The selected thickness is never silently ignored.
- **Length:** both ends snap to the nearest glyph edge within half a glyph, so a highlight covers whole
  characters. A stroke that continues into the next line splits into one highlight per line only when every part
  meets the snap rule.
- The snapped highlight is anchored to the PDF page (M5 anchor rules), so it moves with the page on replace and
  reflow.

Verify: `oxnote-pdf` tests for line boxes on the test PDFs, including mixed font sizes and two columns. Editor
tests cover drift, the underline, one-line, and multi-line thickness cases, glyph-edge ends, and the negative
corpus for diagonal, curved, and margin strokes. A golden test shows a snapped highlight on a PDF page, and the
behaviour is checked with the real pen on Windows.

### M18-3 Pen preview while hovering

Status: implemented 2026-12-22, open until checked with a real pen on Windows.

- `Editor::hover_tip` says what a pointer would do (pen at pressure 0.5 of its response, the mouse at the nominal
  width, as it draws), `Canvas::set_preview` draws it last in the overlay pass: the cached page is reused.
- Windows draws and presents it from the window procedure like wet ink: samples that wait are skipped, for at most
  33 ms, and positions are whole pixels, so a resting pen costs no frame. The web draws at most once per displayed
  frame; the readback host (Linux, macOS) through a normal paint.
- GPU time of a hover move against a pan frame (20,000 strokes, Intel iGPU, p50): 0.7 against 3.0 ms at 1920x1080, 1.1
  against 4.4 ms at 3840x2160. With readback the copy dominates both: 11 against 14 ms, 43 against 51 ms.
- The mouse on Windows draws at most one hover frame per displayed frame (refresh rate of the monitor); a timer draws
  the last position. A finger touching down removes the tip of a resting mouse, and no host shows one while edits are
  paused. If a pen's leave is missed, the mouse takes over once the pen was silent for 200 ms and the mouse moved more
  than 3 px from it.
- Windows and web hide the cursor exactly while the frame on screen has the tip. A crashed web viewer or a lost WebGPU
  device gives it back. GPUI has no hidden cursor, so the
  readback host shows a crosshair on the tip instead.
- (2026-12-25) Tips and wet ink ask one question (`hover::taken`): what does the editor take from each pointer now? In
  an imported notebook the window procedure drew the stroke of a pen, which then vanished; now it draws nothing there,
  and the status line says why, as with the mouse. To be looked at with a real pen on Windows.
- (2026-12-25) On the web a tip at rest takes a colour, width or pressure chosen with the keyboard at once.

Request (user, 2026-12-21): a hovering stylus shows a preview of the selected pen, including its thickness and
colour, instead of a plain cursor dot.

Expected: while a drawing tool is selected, the system cursor over the canvas is hidden and replaced by an overlay
drawn in the canvas.

- **Pen and pencil:** a filled circle in the tool colour with the stroke diameter at the current zoom and the
  pressure curve's typical pressure, plus a thin contrasting outline so it is visible on any background.
- **Highlighter:** its translucent tip shape.
- **Eraser:** an outline of its radius.
- **Lasso:** a crosshair.

The overlay follows hover with no visible lag. It disappears when the pen leaves range, touches down, or moves over
the toolbar or menus. The same preview appears for the mouse when it can draw (M10-3). Desktop draws it in the
canvas overlay pass of the child HWND, and the web viewer draws it on its canvas.

Verify: canvas tests for overlay geometry at several zoom levels and display scales. Desktop and web tests check
that hover shows it and leave hides it. A visual check with the real pen on Windows looks for lag and the system
cursor.

### M18-4 Highlighter ink shows on pictures

Status: implemented 2026-12-22 (found by M18-2), review open.

- Images and PDF tiles are multiplied by the highlighter layer in their own shader, without a second pass; ink below an
  image is faded out of the layer by the image's alpha. Rules: `specs/2026-12-04-m3-viewer-design.md`.
- Missing and loading pictures: the placeholder box shows the ink too, and the picture that arrives looks as if it had
  been there from the start.
- Desktop, web and `oxnote render` share the canvas. The HTML export drew highlighters opaque and unblended; they are
  now a layer with 45 % opacity and `mix-blend-mode: multiply`. A standalone SVG (Markdown export) has the opacity
  only: it holds nothing but the ink of its block.
- Ink (any tool) over a picture or PDF page inserted after the first stroke went into the ink block below it and
  vanished with the next rebuild of the page. It now starts a block above it. What the stroke paints counts, its width
  included. On a PDF page the new block is a second annotation layer of that page, and later strokes go to the topmost
  one. A text box with a picture counts as a whole. A highlighter stroke that starts on a picture over a PDF page does
  not snap to the text under it.
- In the HTML export the pen ink of a block stays above its highlighter ink, at the same place, also inside text.
- 100 printouts with 40 strokes each, 1920x1080, Intel iGPU (`--example bench -- --picture-highlighter`, medians of 4
  alternating runs, before and after): pan p50 2.08 and 2.16 ms at 100 %, 2.04 and 2.08 ms at 50 %, 2.25 and 2.32 ms at
  10 %; p95 2.21 and 2.27, 2.31 and 2.15, 2.31 and 2.44 ms. Image and ink memory unchanged. Dragging highlighter ink
  with a picture in view drew the page for every move (p50 2.06 instead of 0.45 ms at 50 %); fixed by M19-7.
- Highlighter ink is still hidden under attachment boxes.

Problem: pictures are opaque and drawn over the page's highlighter layer, so highlighter ink on them is invisible.
OneNote printouts are imported as pictures, which hides every highlight on an imported lecture page. M18-2 fixed the
same for PDF pages.

Expected: highlighter ink above a picture is multiplied over it, as on PDF pages; ink below it stays hidden, and shows
through its transparent parts. Desktop, web, `oxnote render` and the exports agree.

Verify: golden tests for ink above and below a picture, with transparency and beside a PDF page, a pixel check in the
browser test, and the frame cost of a page with 100 printouts.

### M18-5 Ink moved onto a picture

Status: done (2026-12-24; found in the review of M18-4, 2026-12-22).

- Dragged ink that a picture, PDF page or text box with a picture above its layer would hide goes on top when it is
  dropped, in one undo step, and looks as it did while dragged, after a rebuild and after a restart. If that is so for
  one selected stroke, all of them go, in the order they are drawn in; otherwise all stay in their layers, also when
  they leave a picture. Ink that a picture hid before the drop stays below. Ink selected together with pictures or text
  is M18-6. Ink keeps its anchor. Rules: `specs/2026-12-04-m4-editor-design.md`. There is no pasting of ink
  yet: it would add strokes where drawn ones go.
- Strokes keep their ids in the new operation `move_strokes`, so two devices that move, erase or bring back the same
  ink end up with each stroke once (40,000 random histories of three devices, `tests/moved_ink.rs`). Rules and limits:
  `specs/2026-12-04-m2-store-design.md`. Snapshot format 15, folder format 5: folders of format 4 are refused, test
  notebooks have to be imported again.
- (2026-12-25) If the drop cannot be written, the page keeps the layer that is drawn in: the next stroke went into a new
  block, as the one meant for the moved ink was never made.
- Undo leaves a new layer there, empty, also that of a drawing: another device may have moved other ink into it. Empty
  layers are used again, so none pile up.
- Drop, undo and redo next to a9c82a4 (`--example move_bench`, 8,000 and 20,000 strokes, in 200 blocks or a block each;
  medians, ms): 2,000 strokes onto a picture 12.5 and 11.8, of 2,000 blocks 17.3 and 16.6; undo 9.1 and 9.4, 12.9 and
  13.4. Beside a picture level or faster, picking up ink of many blocks up to 10 times faster. Onto a picture, 20
  strokes take 0.14 and 0.17 ms, 200 strokes 0.95 and 0.98 ms: once per drop, 0.02 ms to note the strokes in two
  blocks and 0.015 ms to make the layer. Up to 256 strokes the page is not prepared again after the drop, which it was
  before.
- Ink selected together with the PDF page it is on moved twice as far as the page; fixed.
- A highlighter stroke that starts on a text box with a picture does not mark PDF text below the box any more. The
  whole box counts, as for the layer the ink goes to. Without a picture in it the text is marked as before.
- Ink adopted when a PDF is replaced or loses pages stays above and below the pictures and PDF pages that touch it: what
  was hidden goes into a new layer of the page right above the block it was in. Ink drawn before the PDF was put on it
  counts too. 20,000 loose strokes on 12 pages, a page deleted, before and after: 116 and 117 ms, undo 98 and 80 ms.
- The HTML export draws the highlighter ink of all blocks in shared layers, one on the paper and one on each picture or
  PDF page with ink above it, cut to it (`oxnote-export/src/highlight.rs`). Chromium shows two overlapping blocks as
  dark as one: 255 244 141 on paper and 255 244 140 on a picture, before 255 233 77. Limits: ink above a text box with
  a picture, a background or text highlight, above an attachment, and above a picture of unknown size is counted for
  itself; ink inside a text too.
- Export of 20,000 strokes (`--example highlight_pages`, before and after): 147 and 146 ms on paper, 139 and 142 ms on
  100 pictures, 121 and 134 ms on 1,000 pictures. A stroke across the edge of a picture is written once and used twice.

- Undoing the deletion of a PDF page whose ink had been moved before made each ink block look through the whole page;
  now it is done once (2,000 ink blocks and 20,000 other strokes: 262 and 5 ms, test
  `making_blocks_again_scans_the_page_once`). Deleting that page takes 0.4 to 2.5 ms longer than before in that case
  (4.5 and 4.9 ms with 1,000 ink blocks, 13.3 and 15.9 ms with 2,000); the larger part is older, see M19-11.

Problem:
- Ink dragged or pasted onto a picture that lies above its layer shows on the picture while it is dragged and is hidden
  after the next rebuild of the page: it stays in the layer below. New strokes go above the picture since M18-4.
- In the HTML export, highlighter blocks that overlap are multiplied twice and get darker. The canvas counts them once.
  Since M18-4 a page has a second ink block more often.
- Replacing a PDF or deleting its pages adopts loose ink. Ink hidden under a picture can then move to the layer above it
  and show up. Undo restores it.
- A highlighter stroke that starts on a picture inside a text box still snaps to PDF text hidden below it (read in the
  code, not run).

Expected: what is dropped is on top, in one undo step, and two devices converge. Overlapping highlighter ink in the HTML
export is as dark as on the canvas.

Verify: editor tests for ink dragged and pasted onto a later picture (also over a PDF page), undo and redo, and two
devices moving the same ink; an export of two overlapping highlighter blocks measured in Chromium.

### M18-6 A selection with pictures or text dropped on a picture

Status: done (2026-12-25; from the review of M18-5).

- A selection with pictures, text boxes, PDF pages or files goes above everything on the page, in its order, if it runs
  into a picture, PDF page or text box with a picture above it that would hide a visible part of it: one that did not
  lie on that part before, or that hides all of it now. Else nothing changes its order, and neither does it if on top it
  would hide notes, text or pictures that lay on a visible part of it in sight and are not selected: a sheet moved by a
  few points keeps its notes, also if it begins to overlap the next one. Notes on another sheet between do not count.
  One undo step. Annotations go with their PDF page. What a selected picture hides stays hidden below it, what another
  one hides completely stays in its place, and pictures set as background never go up.
  Rules: `specs/2026-12-04-m4-editor-design.md`.
- No new operation and no new format: blocks get a new `pos`, ink of a shared layer moves with `move_strokes`. The new
  keys are made from the old ones, so two devices that raise some of the same things agree on their order. A move
  writes position and order together (`specs/2026-12-04-m2-store-design.md`). 20,000 random histories of three devices
  and 40,000 random pages checked against the rule (`tests/moved_ink.rs`).
- Drop before M18-6 (b3b0097) and with it (`--example move_bench`, fastest of 5 to 8 runs, ms, 20,000 strokes in 200
  blocks). Beside a picture, no new order: 200 strokes and 5 pictures 0.98 and 0.99, 2,000 strokes 8.83 and 8.73. Onto a
  later picture, where all of it was hidden before: 1.27 and 1.34, 10.41 and 10.61, a PDF page with 2,000 strokes 4.42
  and 5.55. Picking up is level. The look at the order alone (2026-12-25, both page sizes) takes 0.006 to 0.02 ms beside
  a picture and 0.02 to 0.03 ms for a sheet nudged into the next picture that stays below for its notes, with 20 as with
  2,000 selected strokes: of a drop of 0.3 and 10 ms.
- The canvas shows the new order at once. If ink drawn as one has to be split for it, the page is prepared in the next
  pause, not on the drop. Limit: after the undo of such a raise a picture that goes back between ink drawn as one is
  below all of it until that pause, also below strokes it hides (5,745 wrong pixels in a probe), longer while somebody
  keeps writing. To draw it right at once the ink command would have to be cut there, in all levels of detail, tiles and
  highlighter layers.
- A block that two devices move at once is one lost edit in the sync status: its order is reported only if it was not
  lost with the position of the same move.

Problem: ink that is moved together with a picture, text box, PDF page or file stays in its layer, and so do they. If
the group is dropped on a picture that lies above it, all of it is hidden below that picture, though it shows on top
while it is dragged. Only a selection of ink alone goes on top (M18-5).

Expected: the selection goes on top as a whole, in one undo step, and keeps its order among itself, so ink that lay on a
selected picture is on it afterwards and ink below it stays below. Two devices that move parts of it at once converge.

Verify: editor tests for a picture with ink on it and below it, for a text box with ink, and for a PDF page with its
annotations, each dropped on a later picture; undo, redo and two devices; drop and undo as fast as before.

### M18-7 Undo while a stroke is being drawn loses the stroke

Status: implemented 2026-12-25, the check with the real pen on Windows is open (user, 2026-12-25, real pen on Windows).
Undo and redo leave ink and a lasso path in progress alone. An eraser in progress stops: what it removed becomes a step,
which that undo takes back. A dragged selection goes back to where it was, then the step before is undone. A page switch,
another notebook on the desktop, quitting and a lost lift store the stroke on its page; tool changes, Delete and changes
of other devices do not touch it. On the web, opening another notebook stores the stroke and saves it into the folder of
its own notebook first; if that cannot be written, the user is asked (M12-18). Keys and lifts keep their
order: undo pressed before the lift runs before the stroke is recorded. A key (or a button on the web, with Enter) held
since before a lift stops at it, so it never takes back the stroke just written; a new press does. Pen sample, lift and
undo cost what they did (50 and 20 000 strokes).

Problem: after Ctrl+Z the stroke under the pen flickers and is gone at the lift. `Editor::step_many` cancels the gesture,
while the wet ink of the window procedure goes on.

Expected: ink under a pen that is down is never lost. The stroke goes on, the undo takes back the steps before it, and at the
lift the stroke is there as the newest step. The same for touch, mouse and the web.

Verify: editor tests (undo and redo during a stroke, held undo, a snapped shape, eraser, lasso drag), a host test that wet
ink and editor agree after each command, the browser test.

### M18-8 Ink gets angular when the pen lifts

Status: built (2026-12-29), to be tried with the real pen on Windows and with a finger on the iPhone (user, 2026-12-25,
real pen on Windows). Also seen on an iPhone 12 mini (screenshot 2026-12-29): fast finger strokes in the web app have
visible corners in their curves. There the samples are far apart, so check raw samples and thinning apart.

Problem: wet ink has every sample and looks smooth. At the lift the stroke is thinned to 0.1 pt and drawn as straight pieces
between fewer points, which is visible.

Expected: no visible change at the lift, at any zoom that is usual for writing, with no more stored points than now. No frame
gets slower.

Verify: the largest distance and the largest angle between the raw samples and what is drawn, for real handwriting sizes;
golden tests; instances and frame time before and after on a page full of ink.

Built (2026-12-29, revised 2026-12-30): the stored points are chosen for a curve through them (`oxnote-ink/src/fit.rs`),
and `oxnote_core::curve` is the one definition of that curve for canvas, bounds, hits, eraser and SVG. A bent piece is
one instance. No format number changed: `fit_to_curve` and the points are what they were, only our own strokes use the
flag now, and strokes stored before stay lines. Flat ends win over the flag: such a stroke is never bent. Design:
`specs/2026-12-04-m4-editor-design.md` (stored points, shape of a stroke).

| M18-8 measurements before the final corner and lift fixes | before | now |
|---|---:|---:|
| 3,897 real strokes: points / instances | 69,096 / 65,199 | 56,527 / 58,259 |
| 3,200 synthetic letters: instances | 48,362 | 47,921 |
| 400 synthetic letters: points / curved | 6,314 / 0 | 5,395 / 355 |
| real strokes: farthest sample from the ink | 0.100 pt | 0.100 pt |
| fit alone, 400 synthetic letters (p50 / p95 / mean) | 2.91 / 4.37 / 2.92 us | 2.51 / 4.06 / 2.65 us |
| whole lift, 400 synthetic letters (p50 / p95 / p99, 45 rds) | 7.17 / 8.88 / 9.36 us (ctrl 7.09 / 8.88 / 9.27) | 6.52 / 8.36 / 9.32 us (paired 0.936, ctrl 0.994) |
| software renderer, letters 100 to 800 %, wide ink 1600 % | 1 | 0.96 to 1.00, 0.60 to 0.75 |
| Intel GPU, wide ink 1600 % | 1 | 0.89 to 0.95 |
| Intel GPU, 3,200 letters at 100 / 200 / 800 %, Vulkan (one / 80 blocks) | 1 | 0.88 / 0.94 / 0.96 (0.88 / 0.93 / 0.95) |
| the same, OpenGL (one / 80 blocks) | 1 | 0.84 / 0.97 / 0.98 (0.86 / 1.00 / 1.00) |
| four pages of real strokes at 100 / 200 / 800 %, Vulkan | 1 | 0.81 to 0.87 / 0.86 to 0.97 / 0.65 to 0.99 |
| the same, OpenGL | 1 | 0.80 to 0.88 / 0.93 to 1.00 / 0.62 to 1.00 |
| two pages of imported ink, 48,000 and 58,000 points (VK / GL) | 1 | 0.47 to 0.97 / 0.46 to 0.98 |
| canvas start (`Canvas::new`), Vulkan cold / warm | 91.3 / 8.4 ms (ctrl 90.5 / 8.4) | 67.8 / 5.9 ms |
| canvas start (`Canvas::new`), OpenGL cold / warm | 155.8 / 19.0 ms (ctrl 156.1 / 18.9) | 123.1 / 16.4 ms |
| browser start (WebGL2 SwiftShader, `ready`, 9 rds) | 168.4 ms (ctrl 169.7, -1.8) | 157.6 ms (-7.2 ms median, -9.2 +- 5.8 mean) |

The GPU draw rows compare builds that take turns every few milliseconds; the old build against itself gives 0.98 to 1.01.

- Two-pass fit (`fit.rs`): spans are looked at first (`ReverseSpans::look`) and spans needing more than two pieces split
  near their middle before any sample is measured, bailing out early once `pieces + unknown > max_pieces`; then failing
  spans insert their worst sample with hoisted piece geometry. Both fit alone and whole lift are faster than main across
  p50, p90, p95 and p99. On 400 synthetic letters, 355 are stored as curves (the 8 borderline letters stored as lines
  since the two-pass rewrite are all synthetic zigzags with sharp corners, max error 0.132 px at 100 % and 0.528 px at
  400 %, vs 0.078 / 0.313 px on main).
- Synthetic letters had 6 % more instances at first, real strokes 5 % fewer. They are written like real ones (55 to 59
  samples, 0.33 to 0.25 pt apart, 18 to 16 pt long), but their pressure moves twice as much (0.95 to 0.51 in all per
  stroke) and they turn sharply more often (1.3 to 0.9 turns over 60 degrees). Pressure, not shape, asked for the extra
  points. Widths may now be 0.02 pt off at the edge (0.01 before), and the first guess of the points is finer: fewer
  instances, and fewer corners that stand out (over 0.035 pt: 0.77 per letter, 0.93 before; real strokes 1.98, 2.34).
  The largest 1 % of the corners grew by 2 to 6 %.
- What a curve costs the GPU is won back in three places. Ink whose bends stay within `STRAIGHT_PX` (0.3 px on screen),
  most pages at 100 % on a plain display and most strokes in progress, is drawn by a straight pipeline without bend code;
  curved ink fades bends in from 0.3 to 0.4 px (`BEND_LO_PX`), and `owners.wgsl` weights bends the same way (one loop
  for `BENDS = true` to shrink shader compilation, two loops for `BENDS = false` for 100 % zoom speed, shared by all
  backends with a rising-pressure pause guard). `delta` and `lifted` overlays choose the pipeline the same way; goldens
  `curves_without_visible_bends_look_the_same` (every 0.01 px across 0.15 to 0.45 px, max 2/255) and
  `a_pause_is_drawn_as_wide_as_the_pen_got` cover both. Culling runs have 256 instances instead of 1,024 and end inside
  a tile too, so a view at 800 % draws less beside itself. A curved stroke counts for a quarter more in the threshold
  for tiles, or a page just over it lost its quick level.
- Startup is faster than main on Vulkan, OpenGL and WebGL2: on multi-threaded GPU backends (Vulkan, Metal, DX12),
  `shapes` and `highlighter` compile on a scoped worker thread beside the rest of `Canvas::new`, while `straight` and
  the lifted-highlighter pipelines (`lift`, `through_*`, used only while dragging selected highlighter ink) build on a
  background thread. On OpenGL and the web, `highlighter` stays eager (opening a highlighted page or drawing the first
  highlighter stroke before idle has 0 ms stall: 0.89 to 1.35 ms cold / 0.96 to 1.03 ms warm on OpenGL vs 0.99 to 1.26 /
  0.94 to 1.09 ms on main), while `straight` and `lifted` build in `Canvas::finish_late` (`requestIdleCallback` /
  `setTimeout` on Safari after the first picture) with on-demand fallback if dragged before idle; GPU switches
  (`CanvasBuilder::step(..., warm_up = true)`) still compile and warm up every pipeline.
- A stroke that grows by a factor with every sample (20,000 of them) keeps 10 % more points: accepted, no handwriting.
- Software renderers draw straight lines at most 0.15 pt beside the curve (collapsing pauses consistently in
  `flattened`). The decision checks quadratic extrema. Drawing and ranking agree on the bend of tapered hairlines
  before widening them to a pixel. Both paths use the same polyline builder and hits share the core chord bound.
- Fast finger strokes, 16 ms between samples: the raw samples themselves turn by 11 degrees (median, half circle of
  80 pt in 0.25 s), thinning drops none of them. The stored stroke has no corners.

Wet ink as a curve (2026-12-29, revised 2026-12-30): those strokes were still angular until the lift, so wet ink is now
drawn as the same curve through its samples (`oxnote-canvas/src/wet.rs`, `WetStroke::curve`).

- It ends at the last sample, as the lines did: nothing waits for the next one. A new sample bends the two spans before
  it, which settles the last bit of the ink by a fraction of the spacing.
- Wet and stored ink use the same 1/256 pt grid. A single pen stroke keeps its linked instances. New samples
  change only the tail and up to eight earlier neighbour links. The input positions and factors are still compared
  to find the start of the change, including predictions taken back.
- On 15,000 synthetic strokes with repeated positions, unequal steps and equal times, the largest sample distance
  was 0.100 pt. Checking both directions at 16 intervals per piece gave 0.140 pt between wet and stored curves.
  The fixed-seed test checks 500 of these at eight intervals per piece with a 0.2 pt limit. This measures the fit
  alone, excluding predictions and the last filtered point catching up. Pressure dips at a pause may disappear.
- At two adjacent turns of at least 90 degrees the spline can pull up to 0.45 pt away from their common chord,
  leaving 0.05 pt for the quadratic approximation. A U with 8 pt sides used to bulge 0.844 pt. Turns up to 60 degrees
  keep their velocity, with a gradual change in between.
- Recheck against d1980b90 on the Intel GPU, interleaved with a second copy of the old build. For 3,200 letters
  at 100 / 200 / 800 %, the paired draw ratios were 0.875 / 0.939 / 0.986 on Vulkan and 0.838 / 0.945 / 0.980
  on OpenGL (36 rounds). Cold / warm start went from 99.4 / 8.6 to 71.9 / 6.1 ms on Vulkan and from
  158.3 / 19.1 to 126.0 / 16.5 ms on OpenGL (9 rounds).
- Whole lift for 400 synthetic letters in 121 rounds, mean / p99 of per-letter medians in us. Main 7.17 / 9.34,
  control 7.20 / 9.37, here 6.49 / 9.21. Across four runs of 45 to 301 rounds the p99 difference ranged from
  -0.13 to +0.08 us. The mean improved in every run.
- Sample to finished frame on that page, paired median change in us at samples 5-10 / 11-20 / 21-40.
  Vulkan (45 rounds) -5.28 / -3.69 / -1.06, control -7.60 / -1.79 / -4.98. OpenGL (120 rounds)
  -1.88 / -0.21 / -1.08, control -1.07 / -3.83 / -4.19. These differences are small beside run-to-run variation.
- Platforms: shared Rust core, fitter, curve, hit tests, SVG export and shaders cover Windows desktop (DX12 child HWND,
  threaded late pipelines; real-pen check open), Linux and macOS desktop (GPUI readback, Vulkan/Metal/software; done),
  and web (WebGPU storage buffer and WebGL2 data texture, bit-exact, `finish_late` in idle callback; real-finger check
  on iPhone open). Native iPad SwiftUI shell (M7, planned) will share the same Rust crates on Metal.

### M18-9 The pen tip trails the pen while hovering

Status: built, to be tried on the laptop (user report 2026-12-25, real pen on Windows; input to present 2.2/14.1/17.7 ms p50/p95/p99 in the app).

Problem: the drawn tip visibly follows behind and catches up.

Expected: it sticks to the pen like the system's cursor does. Candidate: give the tip to the system as the cursor image, as
it is not delayed by composition.

Built (2026-12-25): on Windows the system cursor is made from the tip's picture (`oxnote-canvas/src/tip_look.rs`, the same
pixels as the shader within 3 of 255, tested) and a hover move needs no frame. One cursor per tool, colour, width in quarter
pixels and display scale, made in 1 to 91 us, the last 8 are kept while the window is there. Tips over 128 px stay drawn.
Microsoft does not document whether a program's cursor shows under a hovering pen (`CURSOR_SUPPRESSED` says that it may
not): `GetCursorInfo` is asked until it is shown, after 100 ms without it the canvas draws the tip as before.
`OXNOTE_HOVER_TIP=drawn` or `cursor` sets one of them for a comparison.

### M18-10 A snapped highlight covers the first and last letter fully

Status: implemented (2026-12-29), open for the check with the real pen on Windows.

- **Format & model:** optional `Stroke::flat_ends: bool` (defaults to `false`, omitted in JSON when false so all other
  strokes cost 0 extra bytes in logs). Folder format bumped 8 -> 9 and snapshot format 20 -> 21 (older folders refused
  as before; binary cache packs `fit_to_curve` and `flat_ends` into the existing 1-byte stroke flags).
- **Shared geometry:** `oxnote_ink::segment_bounds` and `stroke_bounds` compute exact flat-ended bounds; `hit.rs` and
  `StrokeIndex` use exact oriented box / convex quad distance for hit testing and erasing at flat corners, and
  `lasso_selects` samples across the painted width of flat strokes. `oxnote-editor` (`geom.rs`, `editor.rs`,
  `editor/highlight.rs`) and `oxnote-export` (SVG `stroke-linecap="butt"` and HTML layers/bounds) reuse them. The
  upright-stroke special case in `editor/highlight.rs::filling` is removed; freehand marks, prior marks and wet strokes
  keep round ends.
- **Canvas & shaders:** `Shape` stays 48 bytes (`KIND_FLAT_BOX = 2`, `KIND_FLAT_A = 3`, `KIND_FLAT_B = 4` in the low
  byte of `Shape::kind`; `tag` in `shapes.wgsl` packs 3 kind bits, 1 `owns` bit, and 28 index bits). Pen strokes stay
  on the single-branch `kind == 0` path. Axis-aligned flat marks snap their flat ends to pixel edges,
  unless both are the same edge (golden `touching_flat_highlights_leave_no_seam`), so adjacent marks neither overlap nor leave a half-coverage seam under `Max` blending; flat-end quads trim the round-cap
  overhang. The fragment shader takes the exact pixel centre, not an interpolated place: that is off by up to 0.1 px
  on a renderer with few subpixel steps (SwiftShader) and would open seams at the snapped ends. Both WebGPU (storage buffer) and WebGL2 (data texture) paths match pixel-for-pixel (golden
  `flat_end_highlights_cover_first_and_last_letter_both_paths` at 200 %, 100 % and 50 % zoom, plus updated
  `highlighter_on_pdf_text`). Coarse detail levels keep endpoints on flat strokes (`keep_ends`), and `stroke_print` /
  `TileStroke` include `flat_ends`.
- **Speed rule (M18-2 open point):** implemented in `oxnote-editor/src/textline.rs` for PDF (`oxnote-pdf` `TextLine.flags`
  with `GLYPH_WORD`/`GLYPH_BREAK`, packed in `to_numbers`/`from_numbers` for the web worker) and typed text alike;
  sample timestamps verified on Windows (`WM_POINTER` `dwTime`), desktop mouse (`started.elapsed()`), and web
  (`PointerEvent.timeStamp`).
- **Review (2026-12-29):** a quick mark ended inside "don't", "3.14" or "E-Mail" (now one word), and a mark narrower
  than a pixel left a seam to its neighbours. The speed of a mark took 2 us per lift and the letter flags 1-3 % per
  page read, won back by measuring the path once and not sorting equal sizes. `highlight_bench` against the base, 20
  interleaved pairs on a quiet machine, median: lift on a PDF line -3 to -6 %, 12 lines at once 0 %, 2,000 typed
  paragraphs within noise, reading the lines of a page -0.3 % (1,000 pages of a lecture).
- **Open for the user:** whether a quick mark that touches only the first letter of the next word takes that word (it
  does now) or leaves it out, and whether words joined by a hyphen count as one (they do now).
- **Performance (interleaved against `4dfd590` on Intel ARL Vulkan):**
  - `bench --matrix --quick --against`: 152 cells compared, 0 slower.
  - `bench --matrix small --against`: 152 cells compared, 0 slower.
  - `bench --pdf-highlighter` (5 rounds): pan 100 % p50 1.590 -> 1.579 ms, pan 50 % 1.388 -> 1.379 ms, drag 50 % 0.643 -> 0.637 ms.
  - `bench --picture-highlighter` (5 rounds, 4,000 highlights across 100 printouts): pan 100 % p50 1.182 -> 1.221 ms (p95 2.265 -> 2.103), pan 50 % 1.168 -> 1.223 ms (p95 3.066 -> 2.553), drag 50 % 0.653 -> 0.653 ms, pan 10 % 2.659 -> 2.748 ms (p95 6.236 -> 4.666), drag 10 % 0.654 -> 0.636 ms. Again with 36 interleaved rounds and the old build against itself as control: -1 to +1 % in the median, control -3 to 0 %.
  - `bench --flat-highlighter` (5 rounds, 4,000 highlights on one page, 192,000 B GPU ink): upload 1.40 vs 1.42 ms; pan 100 % p50 1.040 -> 0.984 ms, pan 50 % 0.891 -> 0.876 ms, pan 20 % 0.822 -> 0.811 ms.
  - `step_bench lift` (21 rounds, core 0): `lift_50` median 11.11 -> 11.07 us (log 188,544 -> 188,544 B), `lift_5000` median 12.38 -> 12.29 us (log 188,652 -> 188,652 B).

Problem: the highlighter has round ends. A snapped mark (M18-2) is inset by their radius so that it does not reach into
the next word, and so leaves the corners of its first and last letter uncovered.

Expected: a snapped mark has straight ends exactly at the edges of the text, like marked text elsewhere. A longer line
with round ends is no fix: it would cover part of the neighbouring letters. Marks drawn freely keep their round ends.

How: a stroke says whether its ends are flat, and drawing, bounds, hit tests, eraser, lasso, export and the web follow
it. This changes the notebook format, so it goes with the next format change. Marks narrower than high no longer need
the upright stroke. Goes together with the open point of M18-2: quick marks snap to whole words, slow ones to letters.

Verify: golden tests at the first and last letter with WebGPU and WebGL, one letter, several lines, all highlighter
widths, zoomed and resized; bench of a page full of highlights before and after.

### M18-11 The highlighter marks typed text

Status: implemented 2026-12-29 (fixes after three reviews the same day). Open: the check with the real pen on Windows.
Rules and reasons: spec, "Highlighter on typed text".

- **Where:** `oxnote-editor/src/textline.rs` decides for PDF and typed text alike, `editor/highlight.rs` finds what is
  marked or erased, `marks.rs` holds a mark as an undo step and does it to the text, `oxnote-store/src/text/names.rs`
  tells characters apart by the numbers Yrs gave them. `Canvas::text_lines` gives the
  laid-out lines, `oxnote_core::text_layout` the number that tells whether they still fit. The hosts only hand the lines
  in at a lift and for the eraser (`sync_text_lines`).
- **Tables stay as they are** (decided 2026-12-29): see M18-12.
- **Review of the first version:** erasing after a pause wrote back an old copy of the text and lost what another device
  had typed; a mark in a table did the same to other cells; lines of an old layout were used when only styles, alignment
  or place had changed; one eraser move cleared only the first of several wrapped lines; text of both directions was
  marked beside the stroke; text under a picture was marked. Each has a test in `tests/mark_text.rs` that fails on that
  version.
- **Second review:** undo, redo and an erase tried again after a pause guessed from the text before and after where their
  characters went, and took old highlights or missed their word after two edits. They name them now. Lines of another
  text with the same number crashed the eraser; erasing beside a picture cleared letters below it; a move over ink and
  marks wrote twice, and looked at all text boxes of the page.
- **Third review:** undo looked for the marked phrase as a whole, so it took an old highlight from a word that stood in
  a longer mark, and refused everything because of "newspaper" beside "news". It goes word by word now. Erasing a word
  of many lines cleared it under a picture further down.
- **Speed** (`highlight_bench`, a box of 2,000 paragraphs, median of 7 runs; the limit is what a typed character takes in
  the same box): typed character 0.67 ms, mark at the lift 0.67 ms, slowest event of an eraser pass over marks 0.69 ms.
  Reading the numbers of the characters takes 0.2 ms of it. Right after the text changed: 0.78, 0.97 and 0.69 ms, so
  that one mark takes longer than a character.
- **2,000 text boxes** (`highlight_bench`, median of 5 runs, a move of 4 samples with asking for lines): over empty space
  0.29 us, over marked text 4.1 us, 0.03 ms at p99. `aca94b0`, which leaves text alone: 0.13 us. The boxes are listed
  once after a change of the page, 0.25 ms when the eraser comes down.
- **Everything else** (in turns with `aca94b0`): `bench --matrix` 152 cells on large and 152 on small pages, none slower;
  `step_bench lift`, 100 runs each in turns, median: 11.86 -> 11.86 us with 50 strokes and 13.29 -> 13.29 us with 5,000
  on one core, 8.97 -> 8.96 and 10.06 -> 10.06 us on a faster one, same bytes in the log. The highlighter has its own
  function (`add_highlight`) for that: as a part of `work` it cost each pen lift 0.1 us.

Request: the highlighter snaps to text typed with the keyboard as it does to text of a PDF.

Expected: the same rules for when a stroke snaps (M18-2) for text boxes, with their real lines, also wrapped ones, lists
and different sizes. The mark becomes the highlight colour of the text itself, which text boxes already have, and no
ink: so it stays on its words when text is typed before it, wraps anew or moves, and other devices merge it like other
text styles. One undo step gives back what was drawn. The eraser removes such a mark where it passes.

To decide in the design: how the see-through marker colours and the text's highlight colours are matched so that both
look the same, what a second pass with the same colour does, and tables.

Verify: editor tests with wrapped, mixed and moved text, the shared negative examples of M18-2, both hosts, frame and
lift times.

### M18-12 Marks on text in tables

Status: open (follow-up of M18-11, 2026-12-29).

A text box with a table, a picture, a file or a drawing in it does not merge per character: every change replaces its
whole content, and the last device wins. A mark there would take back what another device typed in any cell meanwhile, so
a highlighter stroke over such a box stays ink and the eraser leaves its highlights alone, also those from an import.

Expected: the highlighter and the eraser work in table cells as in other text, once cells merge per character.

Verify: two devices, one marks a cell while the other one types in the same and in another cell.

### M18-13 The side button of the pen erases in the web app as on the desktop

Status: implemented (2026-12-29), one shared rule for desktop and web; the check with real pens is open. The desktop half
was fixed on 2026-12-21 (M10-11).

Built: `PenButtons` in `oxnote-editor/src/pen.rs`. It takes one report (`PenFlags`: side button and eraser, `PenTip`: in
the air, lands, on), the kind it draws with and whether the pen's own report spoke, and says what the report means
(`PenStep`: begins, goes on, switches, lifts, ...). Numbers only, no allocation. What the desktop does is unchanged; the
rule takes 5.1 ns per event (4.7 ns before). The cases are `oxnote-editor/contracts/pen-buttons.json`; the same file
runs against the shared code, through the translation of the Windows messages (`oxnote-desktop/src/pen.rs`) and through
the automation channel of the app.

Web: the page passes the device and `buttons` as numbers in the calls it makes for a pen event anyway, and the `Viewer`
asks `PenButtons` (`oxnote-web/src/pen.rs` translates). All samples of a move go over in one call, through a buffer in
the memory of the wasm module, without an allocation. Pressed while the pen draws, the side button ends the stroke and
the eraser goes on, and back; over the page the toolbar shows the tool that would come. The side button opens no menu,
as pointer event or as `contextmenu`. A lift that `contacts.js` only guesses is not told to the rule. The cases run in
the browser as pointer events (`web/test/overlays.js`); those that need the pen's own report are named as not run, with
the reason from the capability table (`contracts/missing.json`, which a native test keeps equal to it).

A pen with Ctrl held draws on the web too, as on the desktop: it was taken for a mouse and moved the page.

Platforms (2026-12-30):
- Windows: done in code (`PenInput::route_pen` owns every pen contact from touch to lift for all tools including Text;
  with the Text tool, the tip runs `text_down`/`text_drag`, the side button and eraser end erase, and `PenButtons`
  switches between them mid-contact in both directions; page, notebook and cancelled-text tool changes silence the old
  contact until its lift; lost capture clears the eraser indicator; a second pen is swallowed without changing the
  toolbar or promoting to mouse; a repeated landing of the same pen id after a missed lift recovers in the shared
  `InputRouter` without losing written ink; a routed `WM_POINTERDOWN` activates an inactive window and gives the GPUI
  parent keyboard focus explicitly; Space held still promotes to mouse for panning). Open: check with a real S Pen on
  Windows (in the air, before touch, mid-stroke, and under the Text tool including inactive-window focus).
  Also there: if Windows ever ends a pen contact without a lift, a leave or a lost capture, a pen with another id is
  ignored until the first one is seen again (as before this change). Look in the raw events whether that happens.
- Linux: not affected (the GPUI readback host does not read pen input yet; desktop automation tests run the shared
  `PenInput::route_pen` path under Xvfb).
- macOS: not affected (the GPUI readback host does not read pen input yet).
- Web: done (uses the shared `PenButtons` rule, including erasing with the side button and eraser end under the Text
  tool; `contacts.js` already ends the previous contact on a repeated `pointerdown` of the same id, saving its stroke).
  Open: real-pen check in browsers that report the side button.

Report: in the web app the eraser is only chosen if the side button is held before the pen comes near the screen. Pressed
while the pen hovers or draws, it is ignored.

What the code did:

- The desktop erases with the side button (barrel) and with the eraser flags, and a press or release while drawing ends
  the stroke and goes on with the other tool (since 2026-12-29 the shared rule above).
- The web had a rule of its own (`kindOf` in `web/main.js`): only the eraser flag erased (`buttons & 32`), the side button
  (`buttons & 2`) drew, and the tool was chosen once, when the pen touched.
- Windows fixes the eraser flags of a pointer when the pen comes into range. The desktop reads the reports of the pen
  itself for that.
- Measured (user, S Pen, Chrome 159 on Windows, 2026-12-29, page with the raw events): pressed while the pen hovers or
  draws, the button changes neither `buttons` nor `button` and sends no event of its own. Held before the pen comes near,
  every touch is `button` 5, `buttons` 32, but the pen in the air still says 0: the eraser cannot be shown before the
  touch there. After a long touch comes a `contextmenu`, which the app already drops for a pen.
- WebHID is no way out: the browser offers only the other collections of the device (configuration and vendor), not the
  pen, and no report arrives.

Expected: one rule for all platforms in `oxnote-editor`: what the buttons mean, while hovering, at the touch and while
drawing. The hosts only pass on what the system reports (tip, side button, eraser, and on Windows the pen's own report).
The web then erases with pens whose side button the browser reports, also when it changes while drawing. Where the
browser reports nothing, the ways to the eraser are the toolbar, the keys of M18-14 and holding the button before the pen
comes near.
A pen's side button must then not open the menu of the right mouse button as well (`web/menu.js`, `button === 2`).

Verify: one table of button sequences, run against the shared rule and through the input of the desktop and of the web;
the real pen in the browser, first with a page that lists the raw events.

### M18-14 Keys for the tools, held for a moment or pressed to stay

Status: implemented (2026-12-29) in shared code, desktop and web; checks with real devices are open.

Built:

- `oxnote-editor/src/shortcuts.rs`: the table of all shortcuts (action, keys, group, where they work, and on which host,
  with the reason if not on all). It feeds the key handling, tooltips, the row behind "More" and the settings of the
  desktop. The names are in the catalog (`oxnote_i18n::format::shortcut`), a row without one does not compile.
- `oxnote-editor/src/tool_keys.rs`: the state machine. A tap is at most 200 ms (`TAP_MS`, the time Photoshop is reported
  to use for its spring-loaded tools). Cases: `oxnote-editor/contracts/tool-keys.json`, run against the shared code with
  a real editor and through the automation channel of the app.
- A combination that types a character is typing, everywhere (`shortcuts::mods`, `TYPES`): AltGr is Ctrl and Alt on
  Windows, so AltGr+0 (`}` on a German keyboard) fitted the page and AltGr+Z (Polish `ż`) undid, and neither could be
  typed in a text box; that was so before the table as well. Alt therefore counts: Ctrl+Alt+Z no longer undoes,
  Ctrl+Alt+N on the web stays. The system says whether a combination types (GPUI on Windows, `getModifierState("AltGraph")`
  on the web). `Key::pressed` takes the letter on the key where Option on a Mac makes another character of it. Cases:
  `oxnote-editor/contracts/shortcuts.json`.
- With the focus anywhere in the settings the keys of the page do nothing, those of the window (undo, redo, fit width)
  work.
- Rules the request left open: two tool keys at once always count as held, so letting go goes back to the tool before the
  first one, also if the second is pressed right when a drag or a text box ends. While a stroke or a drag of the
  selection is under way, or a text box is open that the held T made, the tool from before comes back when that ends.
  Other tool keys during a drag of the selection do nothing.
- `oxnote-editor/src/hint.rs`: when a tooltip shows (after 500 ms, the next one at once within 300 ms), where, and the
  measures of tooltip and key cap. `oxnote-desktop/src/app/hints.rs` and `web/hints.js` draw both, the only ones. They go with a
  press, a key, a scroll, a pinch and lost focus, and cause no frame of the canvas. A pen in the air gets them like a
  mouse; a finger, a pen that touches, and any drag or stroke do not. The last pointer event decides, as GPUI also tells
  of a hover while it paints. Names wrap at 320 px.
- The settings of the desktop are one panel without pages and search: the shortcuts are its last section. In windows
  lower than 480 px the row behind "More" has no key caps (they would take a row of the canvas) but tooltips.

Measured on Linux (readback host, software rendering, window 900 x 500, against the commit before M18-13, strokes in
turns, 2026-12-29): pen event to present p50 12.6 before and 12.1 ms after on a small page, 14.1 and 13.4 ms on one with
many strokes; CPU time per event 15.3 and 15.0 ms, 16.8 and 16.4 ms. The differences are within the noise.

Web:

- Every key goes through the table (`shortcut`, `web/keys.js`); the page knows actions, not combinations. Menus, tooltips,
  the settings and `aria-keyshortcuts` read it too. The settings list all rows by group, with the sentence about tapping
  and holding, and the search finds them by name, words and keys in both languages.
- `ToolKeys` lives in the `Viewer`. The lent tool goes back on key up, lost focus, a hidden page, `pagehide`, and when Cmd
  is let go (a Mac sends no key up for letters pressed with it). A lost GPU keeps the `Viewer`, so the key still counts.
- Space lends the hand on every host: mouse and pen move the page while it is held. A button that was clicked keeps the
  focus but not Space or the letters, one that was reached with Tab does. In the page list letters look for a page only
  after the arrow keys or Tab, after a click they are tool keys.
- Tooltips are a popover, so nothing cuts them off and they stand above dialogs. `data-hint` replaces `title` everywhere;
  `data-hint-cut` is a text that shows only while the element cuts it off (page names, notebook, sync state). They follow
  a change of the language while they show. Nothing listens to a pointer that moves over the page.
- The measures are custom properties in `web/shell.css`; a native test compares them with `hint.rs`.
- The width of a pen is one text for both hosts (`oxnote_i18n::format::width`): "0.35 mm", "0,35 mm" in German.

Differs: letters in the page list look for a page on the web (after the arrow keys or Tab), the desktop has no such
search.

Measured in headless Chromium (software WebGL2, 1000 x 700, 2026-12-30), M18-13 and M18-14 together against the commit
before, in turns with that commit twice. One event has four samples; ms:

| Page, pen | Build | Handler p50 / p95 | Event to frame p50 / p95 | Work in the frame p50 / p95 | Calls into wasm |
|---|---|---|---|---|---|
| small, hovers | before | 0.065 / 0.120 | 17.00 / 17.37 | 0.41 / 0.83 | 7 |
| | before again | 0.070 / 0.130 | 17.02 / 17.38 | 0.44 / 0.80 | 7 |
| | after | 0.055 / 0.095 | 17.01 / 17.38 | 0.43 / 0.77 | 7 |
| small, draws | before | 0.140 / 0.220 | 17.02 / 17.36 | 0.45 / 0.80 | 13 |
| | before again | 0.130 / 0.240 | 17.01 / 17.33 | 0.43 / 0.79 | 13 |
| | after | 0.125 / 0.200 | 17.01 / 17.29 | 0.42 / 0.61 | 9 |
| large, hovers | before | 0.060 / 0.115 | 16.96 / 17.24 | 0.38 / 0.71 | 7 |
| | before again | 0.065 / 0.120 | 16.96 / 17.30 | 0.38 / 0.74 | 7 |
| | after | 0.055 / 0.095 | 16.98 / 17.24 | 0.39 / 0.73 | 7 |
| large, draws | before | 0.110 / 0.205 | 16.97 / 17.28 | 0.40 / 0.76 | 13 |
| | before again | 0.115 / 0.195 | 16.99 / 17.30 | 0.40 / 0.77 | 13 |
| | after | 0.115 / 0.200 | 16.99 / 17.31 | 0.41 / 0.76 | 9 |

Start of the page, 40 rounds: 0.3 +- 3.9 ms against before (before against itself -1.3 +- 3.7). Download with gzip:
wasm 5,691,809 to 5,705,155 bytes (+13 KB, 0.2 %), scripts and styles 127,941 to 132,712 bytes (+5 KB).

Open, checks: Windows with the real app (key times come from the message, tooltips over the canvas window, which is a
window of its own, none for a finger, some for a pen in the air; AltGr with a German and a Polish layout); macOS (key
names and the Command key, a held letter with the accent menu of the system). On Linux and macOS GPUI does not say
whether a mouse event came from a pen or a finger: a finger gets tooltips there.

Request: shortcuts for the pens, the eraser and the other tools as in GIMP or Photoshop. A key that is held gives its tool
only for that time, then the tool from before comes back.

Expected:

- One key per tool, without Ctrl: P pen, N pencil, H highlighter, E eraser, L lasso, T text. Space stays the hand while
  held.
- The tool changes at once when the key goes down, nothing waits to see whether it is a tap or a hold.
- On release: a short tap keeps the new tool. If the tool was used while the key was down, or the key was held longer than
  a tap, the tool from before comes back with its pen settings.
- A stroke in progress is finished with the tool it began with, for the press and for the release.
- If the window loses the focus while a key is held, the tool from before comes back. Key repeat does nothing.
- While text is typed (text box, search, names, dialogs) letters are letters.
- The rule is one state machine in `oxnote-editor` (M11-8), the hosts pass on key down, key up and lost focus.

Where the keys are shown (proposed, look decided in the design revision of M20):

- Tooltips of our own instead of the browser's `title`: name of the control and its key as a key cap, on every button of
  the toolbar and title bar. Not for touch. The accessible name and `aria-keyshortcuts` stay on the control.
- The Shortcuts page of the settings, found by its search, lists all of them. Menu rows show the key at the right.
- One table in shared code (action, keys, text) feeds the key handling, tooltips, menus and settings of every host.

Later, on hold (user, 2026-12-29): the digits change a setting of the selected tool, such as its colour. Keys the user can
change.

Verify: one table of key and pen sequences against the shared rule and through both hosts; tap, hold and use, hold without
use, release during a stroke, two keys at once, lost focus, typing in every text field. Pen input and drawing are not
slower.

### M18-15 An eraser that takes only what is inside its circle

Status: open (user 2026-12-30). Needs a spec, with a prototype the user tries with the pen, before it is built.

Today the eraser removes whole strokes (`Gesture::Erase`, fixed radius of 4 pt). The user likes that and wants it to stay
the default. New: settings for the eraser like those of the pens, with a second kind that removes only the ink inside a
circle of adjustable size. OneNote (three sizes of a point eraser and a stroke eraser) and Goodnotes (precision, standard
and stroke eraser, a filter by kind of ink, back to the last tool on lift) are the reference. The user's measure for all
of it: the best experience any note app has. Every choice in the spec is held against that, and tried with the pen.

What users of other apps complain about, so what must be right here:
- Only a few fixed sizes, the smallest too big for details. Here: any size, with a few quick ones.
- More disappears than the circle shows. Here: the circle is the truth, at every zoom, also for thick and pressed ink.
- The app forgets the kind that was chosen. Here: kind and size are kept on the device like the pens' settings.

Expected:
- Settings in the same place, look and words as the pens': kind (whole strokes, or only inside the circle) and size. The
  circle at the pointer shows the real size while hovering and erasing, and while the size is changed.
- Only the highlighter (user 2026-12-30, liked in Goodnotes): a switch that works with both kinds. Handwriting under a
  highlight stays untouched, highlights on typed text (M18-11) go too. While it is on, the circle and the tool in the bar
  show it, so that nobody wonders why ink does not go away.
- The pen's eraser end, its side button, the key E tapped or held (M18-14) and the tool in the bar all use these settings.
- Cut ends look clean: round, with the width and pressure the stroke had there, no jump in what remains, no crumbs
  nobody can see or hit. Highlighter, pencil and curved ink (M18-8) as well.
- One drag is one undo step, and it brings back the same strokes. Cancelling as today.
- One rule in the shared crates; every platform only shows it.
- Not slower than the whole-stroke eraser is now, on small and large pages; nothing stalls on a dense page.

To decide in the spec, with measurements where they help:
- Storage: a cut stroke becomes several. Two devices that cut or move the same stroke while apart must merge without
  doubled or returning ink, and long erasing must not blow up the log. New strokes for the parts or stored cut ranges on
  the old stroke; both change the format.
- Size in points on the page or on the screen (how it feels at 50 and 400 %), and whether pressure changes it.
- Shapes from M18-1, highlighter marks on typed text, locked or read-only content: cut or whole.
- Extras, each only if it stays simple: back to the last tool on lift, a quick way between the two kinds.
- Export and a later way back to OneNote see only ordinary strokes.

Verify: contract cases for desktop and web, merge tests with two devices, golden pictures of cut ends at several zooms,
the bench matrix for erasing, and the user with the S Pen on Windows and a finger or pen on the web.

### M18-16 The pen on Linux and macOS

Status: open (2026-12-30). Hosts: Linux and macOS desktop; Windows and the web read the pen already.

The readback host reads no pen input, so there is no pressure, no eraser end and no pen button there. macOS: to be looked at. Wayland reports all
of it through `zwp_tablet_manager_v2`, X11 through XInput 2. Next: try a reader beside GPUI on its display connection, which
turns what it gets into the shared pen events and decides nothing itself. If that cannot work, the change belongs in GPUI.

### M18-17 Ctrl+A selects all in a text box

Status: open (found 2026-12-31). Hosts: desktop and web.

With the caret in a text box on the page, Ctrl+A (Cmd+A) does nothing. Web: tried in Chromium; "Select all" in the menu of
the text box works. Desktop: tried on Linux, and there is no menu of a text box, so nothing selects all at once. In the fields of the web (filter, names, search) the browser does it. The key belongs into the shared table
(`shortcuts.rs`, place "text box"), so that both hosts and the list of shortcuts have it.
