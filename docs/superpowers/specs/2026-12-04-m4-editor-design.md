# M4: ink and editor

Status: planned 2026-12-04; store rule, `oxnote-ink` and `oxnote-editor` implemented 2026-12-04, canvas and desktop
integration next. Milestone M4 ("Ink + editor"). Builds on M2 (`oxnote-store`) and M3 (`oxnote-canvas`,
`oxnote-desktop`).

## Goal

Write on a page with a pen (pressure, tilt) or mouse, erase, select and move strokes and blocks, type into text boxes,
insert images, undo and redo; every edit goes through the store's operation log, so it is saved immediately and syncs
later (M6). Windows desktop first; the readback host (Linux, macOS) gets mouse input with the same tools.

## Latency budget

Wet ink must not wait for anything but the GPU: pen sample to present at most the M3 spike's 20 ms p50 (child window,
Mailbox, render on input). Storing the stroke, re-tessellating and the GPUI tree happen after pen up or off the input
path.

## Crates

### `oxnote-ink` (new, no GPU, wasm32)

- `Sample { x, y, pressure: Option<f32>, tilt: Option<f32>, azimuth: Option<f32>, t_ms: u32, predicted: bool }` in
  page points, plus a `PointerKind` (pen, eraser end, mouse, touch).
- `StrokeBuilder`: collects samples of one contact (coalesced samples included, predicted ones shown but never
  committed), light smoothing that never lags more than one sample (e.g. a one-euro filter on position, decided by
  measurement), point thinning for straight runs, and `finish() -> Stroke` on the canonical grid.
- Tools: pen, pencil, highlighter (colour, width), stroke eraser (removes strokes it touches), lasso select.
- Hit testing: point/segment vs stroke capsule distance with pressure width; lasso polygon vs stroke (fraction of
  points inside, threshold 0.6); a coarse grid or BVH per ink block so erasing on a 600k-segment page stays below 1 ms.

#### Implemented (2026-12-04)

- `StrokeBuilder::new(style, pointer_kind)`, `push(&[Sample])` per input event (coalesced samples in order, predicted
  ones last; predictions of the previous event are dropped), `wet() -> &WetStroke { style, points, committed, curve }`
  (`points[..committed]` will be stored, the rest are predictions), `finish(id) -> Option<Stroke>`. Consecutive
  duplicate samples are skipped, non-finite values become 0 or `None`, coordinates are clamped to the grid range.
- Lag bound: every smoothed point lies at most as far from its raw sample as that sample is from the previous one,
  and `finish` moves the last point onto the last raw sample, so a stroke ends where the pen lifted.
- Stored points (`fit`, M18-8). The centre line must come within 0.1 pt (0.035 mm) of each smoothed sample.
  The fit checks the stored grid positions of the knots, even for straight lines. Pressure tolerance is 0.02,
  width factor 0.03, tilt and azimuth 0.02 rad. At a pause on one grid position only the incoming, widest and outgoing
  widths matter. A pressure dip there can disappear. Changes of angle still count.
- A guess at the knots starts the fit. First `ReverseSpans::look` splits spans that would need more than two pieces
  near their middle. Then the fitter restores samples where the curve misses a sample or the line shown across a
  gap over 0.8 pt. It checks the quarter points of the quadratic pieces across the gap, targeting 0.085 pt there,
  with a 0.2 pt allowance for straight hatching. These are sampled checks. The regression test measures both
  directions between the curves, including gaps below 0.8 pt, with a 0.2 pt limit. This excludes the last sample
  catching up to the pen and the removal of predictions.
- On short strokes without pressure the fitter also tries removing knots again. If a curve costs too many pieces
  (budget based on 1.5 times the initial span count), straight lines are tried. When those miss the shown line,
  the fit can keep as many knots as needed. Only bent strokes get `fit_to_curve`. Snapped shapes stay straight.
- Shape of a stroke (`oxnote_core::curve`, one definition for canvas, bounds, hits, eraser and SVG): a centripetal
  Catmull-Rom spline through the points whose velocity is damped at sharp corners (`CORNER = 0.5 pt` from 90 degrees on,
  unchanged up to 60 degrees, graded in between). Where two sharp turns pull a span the same way, their combined
  displacement is at most 0.45 pt on the spline, leaving 0.05 pt for its approximation. It is cut into pieces
  that are quadratic Bezier curves, usually one per span and at most 8. Pieces keep the spline's directions at their
  ends where a parabola can, else a corner stands out at most 0.05 pt; they are within 0.05 pt of the spline. The canvas
  draws a piece as one instance: `Shape::bend` is the control point relative to the middle of the chord, bends fade in
  from 0.3 to 0.4 px (`STRAIGHT_PX = BEND_LO_PX`), and the fragment shader finds the nearest place on it (a guess that
  is exact on the line, then two Newton steps on the CPU and one in the shader, with a second for pronounced tapers).
  Both the curved (`shapes.wgsl`) and straight (`shapes_cpu.wgsl`) shaders share one `owners.wgsl`
  per-stroke ranking parameterized by `const BENDS`. Both rank and draw with the bend weight based on the original
  radii before the widening of hairlines. Renderers without a graphics card (`DeviceType::Cpu`) use the
  straight shader and cut spans whose quadratic extrema are over 0.15 pt off their chord (collapsing pauses
  consistently); `CanvasOptions::force_curves` draws the curves there for tests. Coarse levels are lines; a width
  between stored points never adds to them, or the motion level of a page full of ink no longer fits and is dropped.
- Hit testing uses the canvas's radius rule (`radius(width, pressure)`, 0.25 to 1.75 of half the nominal width, OneNote's curve since M15-3),
  interpolated along the segment at the closest point; an eraser sample is a capsule from the previous sample to the
  current one, so fast swipes do not skip strokes.
- `StrokeIndex<K>`: a uniform 16 pt grid of segments, generic over the key, so the editor keeps one index per page
  keyed by (block, stroke) instead of one per ink block (imported pages have one ink block per stroke). Removal
  leaves stale cell entries that are compacted once more than half of the entries are dead.

#### Smoothing (measured 2026-12-04, `examples/smoothing.rs`)

Synthetic 240 Hz streams of known curves (slow and fast loops, a line, small letters) with Gaussian noise, and a
mouse case with positions rounded to whole pixels at 100 % (0.75 pt). Per filter: RMS distance to the true curve
(shape error) and mean distance to the true position at sample time (noise + lag), in pt, worst path:

| Input | none | EMA 0.5 | one-euro (1 to 15 Hz, beta 0.05 to 0.1) |
|---|---|---|---|
| noise 0.02 pt (good digitizer) | 0.025 / 0.03 | 0.119 / 1.12 | 0.116 to 0.127 / 1.10 to 1.16 |
| noise 0.1 pt | 0.123 / 0.13 | 0.123 / 1.09 | 0.122 to 0.131 / 1.09 to 1.16 |
| mouse, whole pixels | 0.370 / 0.38 | 0.195 / 1.10 | 0.185 to 0.209 / 1.09 to 1.24 |

Decision: pens are not smoothed (digitizers filter already, the remaining jitter is below 0.2 px at 100 % and any
filter cuts corners of fast writing and adds up to one sample of lag); mouse and touch get an EMA of 0.5, which
halves the staircase of whole-pixel positions. Under the one-sample lag bound a one-euro filter gains nothing over the
EMA (the bound clamps it most of the time) and needs three parameters, so it is not used (`Smoothing::OneEuro` stays
for experiments).

#### Eraser benchmark (release, Linux x86_64 dev machine, `examples/erase_bench.rs`)

20 000 handwriting-sized strokes of 30 segments (600 000 segments): index built in 40 ms; eraser sample (4 pt
capsule from the previous sample) p50 1.2 us, p99 3.0 us, max 115 us; brute force 3.0 ms per sample.

### `oxnote-editor` (new, no GPU, wasm32)

The platform-independent editing session: owns a `Store` (or a read-only notebook for OneNote files opened without
import), the current page, tool state, selection and the undo history. Hosts feed input events and draw what it
reports.

- Commands produce store ops: a finished stroke is `add_strokes` into the page's ink layer block (one ink block per
  page per device session, created on first use, so a page does not grow thousands of blocks), erase is
  `remove_strokes`, moving a selection is `update_block` position or, for strokes inside a shared ink block, remove +
  add with moved points.
- **Undo/redo** per editor session as inverse op groups: add <-> remove of the same stroke ids (store rule needed:
  `add_strokes` of an id that exists replaces it, so redo after undo is idempotent), `update_block` with the previous
  values, delete block <-> create with a new id (delete is a tombstone). Undo only touches the local user's ops; a
  remote change to the same item since then makes that undo step a no-op (detected by comparing the current state).
- Change notifications for the canvas: `PageDelta { added_strokes, removed_strokes, changed_blocks }`, so the canvas
  updates incrementally instead of re-preparing the page.
- Text boxes: click with the text tool creates a text block; typing edits it (insert/delete characters, enter for a new
  paragraph, backspace across paragraphs, arrow keys, home/end, shift selection, copy/paste of plain text, bold/italic
  toggles). The edit is applied to the model in memory per keystroke and written as one `update_block` content op
  when typing pauses (500 ms) or the box loses focus, to keep the log small. IME composition comes from the host.
- Images: insert from bytes (file dialog, drag and drop, paste): `put_asset` + `create_block` at the drop point,
  scaled to at most the visible width.
- Editing a OneNote file: it is imported into a new `.oxnote` folder first (the host asks where); OneNote files are
  never written.

#### Implemented (2026-12-04)

- `Editor<S, C>::new(store)`; `Editor::read_only(&notebook)` for a notebook without a store (state built from
  `ops_for_notebook`): viewing and selecting work, every edit returns `EditorError::ReadOnly`.
- Time is an input: `tick(now_ms)` before events and from a timer while `needs_tick()`; no clock inside.
- Undo steps are lists of changes (`from`/`to` of one block or one stroke). Undo and redo apply the inverse of a
  step item by item and skip an item whose current state is not the step's `to` (changed by another device since);
  the applied items become the redo (undo) step. A deleted block comes back under its id with `restore_block`, as the
  store has it, so with what other devices did to it meanwhile (M12-14). If another device brought it back already, the
  undo changes nothing in sight and can be redone. Only a text box that is open while its creation is
  undone, or that an older copy of the folder no longer has, goes on under a new id, and every step, the selection and
  the ink-layer map are remapped for the second.
- Moving strokes uses `add_strokes` with the same ids (replace in place, one op, ids and z-order kept) instead of
  remove + add; undoing an erase puts strokes back with `add_strokes.after` at their old place and `revive: true`
  (removed strokes are tombstoned, so a concurrent move on another device cannot bring an erased stroke back). Removal steps anchor
  each stroke to its nearest neighbour that stays. Since M12-6 the store knows the place of an erased stroke, so the
  anchor only matters for strokes the layer never had.
- Moved ink that a picture, PDF page or text box with a picture above its layer would hide goes above it, like ink drawn
  there (M18-5, `editor/lift.rs`). If that is so for one selected stroke, all of them go, in the order they are drawn
  in: it looks as it did while dragged. Ink that lay completely below one picture before the drop stays
  in its layer, whatever the rest of the selection does: nobody saw it there. The ink goes
  to the topmost layer with the same anchor if that is above all of it and not hidden there, else to an empty layer on
  top of the page, else to a new one; with several anchors, one for each run of strokes with the same one. Otherwise
  strokes stay in their layers, also when they leave a picture. The anchor stays: loose ink dropped on a PDF page stays
  loose.
- A selection that also holds pictures, text boxes, PDF pages or files goes above everything on the page, as a whole
  and in its order, if it runs into one of those pictures: that hides a visible part of it where it is dropped and did
  not lie on that part before, or it hides all of the part now (M18-6, `editor/raise.rs`). Otherwise nothing changes
  its order. Edges that only touch hide nothing. One undo step. The ink anchored to a moved block counts as one part per
  layer.
  - It stays below all the same if on top it would hide something that is not selected, was in sight and lay on a
    visible part of a block of it that goes up: strokes, text boxes, pictures. A sheet that is moved a little never
    hides the notes on it, but then a part of it can be below the picture it ran into. These keep nothing below:
    - a note that lies on the sheet only where other pictures hide the sheet, such as one on the margin of the next
      sheet, which overlaps this one: it lies on that one. Several pictures count together;
    - a note on a selected block that nobody sees or that does not go up;
    - what would be hidden without going on top, too, as by a picture above both;
    - a picture that would hide all of the sheet: one of the two has to be hidden.
  - What is anchored to a selected block goes with it, selected or not: the annotations of a PDF page stay on it. Two
    blocks can show the same PDF page, and ink anchored to that page is on the lower one: if that one goes above the
    other, its ink is anchored to the block instead.
  - What a selected picture hides goes along and stays hidden below it. What a picture that is not selected hides
    completely stays in its place in the order, ink or not, unless it lies on something that goes. A text box of which
    a part shows goes.
  - Pictures set as background never go up; what lies on them does, what they hide stays below. Files and text boxes
    without a picture hide nothing, so nothing goes up because of them.
  - Blocks get a new `pos`; the selected strokes of an ink layer go into other layers (`move_strokes`), one for each run
    between two blocks of the selection. An ink block that goes as a whole keeps its strokes and its id.
  - Limit: if another device adds the first ink layer of such a doubly shown PDF page while its lower block goes up, that
    layer is on the other block afterwards.
- The canvas shows a new order of known blocks at once; if ink drawn as one has to be split for it, the page is prepared
  in the next pause (M10-21). Limit: until then a picture or text box that undo puts back between such ink is below all
  of it, also below strokes that it hides.
- The ink layer is one block at (0, 0) on top of the page, created with the first stroke. Undo never deletes an ink
  layer that was made for a stroke, a drop or a PDF page, it leaves it empty: another device may have moved other ink
  into it (M18-5). Such layers are used again. The eraser end of a pen erases with any tool; one gesture is one undo step;
  a stroke snapped to a shape by holding still is two, the first undo gives the drawn ink back (M18-1).
  A rest taken from silence alone is undone when the next event's time shows that the app had only stalled.
- Lasso: strokes of any ink block (imported pages have one block per stroke) by the 0.6 point fraction, other blocks
  when 6 of 9 sample points of their rectangle are inside; a tap selects the topmost stroke within 3 pt, else the
  topmost block; dragging inside the selection moves it at pointer up (`drag_offset` for the preview). Block
  rectangles come from the host (`set_block_bounds`, the canvas scene has them) or an estimate.
- Text: the open box is a copy of the block's content; `page()`/`block()` show it, `PageDelta.changed_blocks` names it
  per keystroke. Written as one `create_block`/`update_block` per 500 ms pause or on blur (`text_blur`, tool change,
  page change, undo); a new box left empty is never written. A box left empty is deleted if this user made it or
  emptied it in this visit; one that was empty when it was opened stays, because its words may be in a log that is not
  here yet (M20-9). It shows nothing; a lasso around it selects it, and Delete removes it. Caret positions
  are (top-level paragraph, char offset); up/down and line-wise home/end need the layout, so the host sends
  `text_set_caret`.
- Selecting text with a pointer (M25-7): the host gives the events of the text tool to `TextPointer` and hands the steps
  that come back to `text_press` and `text_drag`, with the canvas's `text_hit` for the place in the text. All decisions
  are there: two presses within 500 ms and 4 (mouse), 12 (pen) or 24 (finger) screen pixels take a word, three a
  paragraph, a drag goes on by what the press took, and a finger does nothing until a second one cannot join any more
  (300 ms and 16 px). `text_pick` is the right button or a held finger with any tool: it opens the box of the text that
  shows there, and `ToolKeys::picked` lends the text tool until it closes; `tool_for` says which tool a press is for
  meanwhile (a pen always writes), and `Editor::pen_tool` keeps what a pen writes with. None of this writes, so it also
  works in a notebook that is read-only or paused. Words are those of Unicode (UAX #29, `unicode-segmentation`, which
  cosmic-text has in the build anyway); there is no dictionary, so each Han or Hiragana character is its own.
  `Canvas::text_marks` draws the caret or the selection, of a long one only what is within a screen of the view.
- Images: `insert_image(bytes, pixel_size, at, max_width, file_name)`: the host passes the pixel size (decoding stays
  in the canvas), 96 dpi scaled down to `max_width`.
- Undo is per session, not per page; a step on another page changes the store but reports no delta for the open
  page.

### `oxnote-canvas` additions

- Wet layer (done 2026-12-04): `Canvas::set_wet(device, queue, &[Stroke])`, strokes in page coordinates (hosts map
  `WetStroke` points into a core `Stroke`), drawn above everything and replaced on every call; only these instances are
  written (one growable buffer, doubled on growth), the uploaded page is untouched. Highlighter wet strokes go into
  the highlighter layer like dry ones. Since M18-8 (2026-12-29) wet ink is the curve through its samples (`WetCurve` in
  `wet.rs`). Wet knots use the same 1/256 pt grid as stored knots. The canvas compares positions and factors to
  find the unchanged prefix. A single growing pen stroke keeps its instances and neighbour links. Only the tail
  and up to eight earlier links need updating unless the GPU buffer grows. Mixed overlays use the general path.
- Incremental dry updates (done 2026-12-04), fed from `PageDelta`:
  - `remove_strokes(device, queue, &[(BlockId, StrokeId)])` overwrites the stroke's instances in the page buffer with
    empty ones (the scene records each stroke's instance range per top-level ink block).
  - `add_strokes(device, queue, block, origin, &[Stroke])` (block coordinates; `origin` = the block's page position
    from the editor) draws them from a second buffer above everything until the next `set_page`/`set_prepared`;
    adding an id that is shown replaces it, so the editor's remove + add for a replaced stroke works either way.
  - `added_strokes()` counts strokes drawn that way: hosts prepare the page again in the background (with
    `PagePreparer`) when it grows or when `changed_blocks` is non-empty, then `set_prepared` restores exact z-order.
  - `block_rects()` returns the laid-out rect of every top-level block, for `Editor::set_block_bounds`.
  - Tests: a GPU-free test of the recorded instance ranges; goldens on llvmpipe check that remove + add renders like a
    fresh page with the final strokes and that wet strokes render like dry ones (a mutation that skips hiding fails
    with 24 % of pixels different).
- Selection overlay (lasso path, selection bounds with handles), text caret and selection highlight, hover cursor
  hints are drawn by the canvas so they share its present.

### `oxnote-desktop`

- Pen and touch from `WM_POINTER` in the child window (`GetPointerPenInfo`, `GetPointerPenInfoHistory` for coalesced
  samples, eraser end flag, barrel button), rendered directly from the child's message handler (M3 spike: approach A,
  render on input). Done: the window procedure queues pen samples for the editor (same `pointer_*` calls as the mouse
  path) and presents the wet stroke itself, 14.7 ms p50 / 23 ms p95 input to present (`spikes/gpui-wgpu` latency
  probe, injected pen). Mouse and wheel are forwarded to GPUI; with Hand or Text the pen falls back to mouse input.
- Toolbar: pen, highlighter, eraser, lasso, text, image; colour palette and width presets; undo/redo (Ctrl+Z,
  Ctrl+Y / Ctrl+Shift+Z).
- Readback host: mouse input through GPUI events into the same editor.
- Keyboard focus: GPUI holds focus; text input and IME events are forwarded to the editor when a text box is active.

## Store changes

- `add_strokes` with an id that already exists on that block replaces the stroke (no duplicates), so undo/redo and
  re-sent ops are idempotent.
- `add_strokes` gets an optional `after` (stroke id or `null` for the front), so undoing an erase restores the old
  z-order of the strokes.
- Spec text and conflict tests updated with it (done 2026-12-04).

## Tests

- `oxnote-ink`: builder output for recorded sample streams (golden JSON), smoothing lag bound, hit testing and lasso
  against brute force on random strokes, eraser performance on a 600k-segment synthetic page.
- `oxnote-editor`: command -> ops -> reopen equals the edited model; undo/redo sequences (random, seeded) return to the
  exact earlier model; undo after a concurrent remote edit; text editing operations; image insert.
- Canvas: wet-layer and incremental-update goldens (incremental result equals a fresh `set_page`).
- Desktop on Windows: synthetic pen injection (`InjectSyntheticPointerInput`, as in the spike) draws a stroke that ends
  up in the store; e2e latency re-measured with the spike's `latency` tool.

## Out of scope

Shape recognition, handwriting recognition, rich text beyond bold/italic, partial (point) eraser, rotation, PDF
insertion (M5), sync UI (M6), iPad (M7).

## Tree commands (M20-7, 2026-12-28)

`Editor::tree_edit(TreeEdit)` creates, renames, indents, outdents and deletes pages, sections and groups for every host,
`tree_facts` counts what a delete takes along. Undo and redo steps on pages deleted here leave the history, the rest
stays valid.

The editor closes the open page only when the page, its section or a group around it has a tombstone: no page is open,
the gesture, text box and selection are dropped, and the undo history loses its steps on that page. A page the tree does
not show for another reason (its log or that of an ancestor is away, with or without a sign of it, or groups were moved
into each other) stays open with its text box and stroke; what is written meanwhile appears when the data returns.

`settle` stores typed text and a stroke in progress. The `revision` of `tree_facts` covers ids, names, parents, kinds,
positions, page levels and counts. If it differs, `delete_unchanged` fails with `Changed` and deletes nothing; typed
text and a running stroke are stored all the same.

A finished gesture that cannot be stored (a pause, a full disk, a folder without write access) stays visible and is held
in one queue (`editor/held.rs`). It is stored by the same code as a live lift, in order, as one undo step. It waits
while the log of a stroke or block it changes is away and ends when that was deleted, or its page. Each refresh tries
again and reports each distinct cause once. After a failed append the log is read again and only what is missing is
written, worked out anew and behind the line that was cut off, which becomes void (M2 spec). What is taken back
meanwhile, or ends with its page, is not written and leaves nothing. A stroke keeps its id, those of its marks and that
of the new layer from the first try on, so it is there once also if the first try arrives later.
Palm rejection and undo also take back held gestures, undo also during a pause; what is undone while it waits
cannot be redone. `undo_many(n)` is n single undos. While a gesture waits on a failing write no other begins. A store
that never could write keeps nothing. `take_dropped` reports typed text and strokes that ended because another device
deleted their box or page, which is no error, whatever notices it; the shells ask after every refresh, also a failed
one, and tell the user. Limit: a palm stroke stored before an older erase whose log returns in the same moment stays.

Choosing a tool always takes effect, also when it returns an error. Text that cannot be written stays visible without a
caret, as an entry of the same queue, and is written before anything drawn after it. After an error from an input call,
`has_pending_input()` tells whether the input is kept and tried again or gone.

An open text box closes only on evidence of a delete. Typed text whose box is away
is saved as a new box when it is closed, so there are two when the old one returns.
