# M4: ink and editor

Status: planned 2026-12-04. Milestone M4 ("Ink + editor"). Builds on M2 (`oxnote-store`) and M3 (`oxnote-canvas`,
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

### `oxnote-canvas` additions

- Wet layer: `set_wet(&[WetStroke])` drawn on top, rebuilt per input event from the active builder (only the active
  stroke's segments are uploaded, the dry page stays as is).
- Incremental dry updates from `PageDelta`: append and remove strokes without re-preparing the page (free-list or
  rebuild of one ink block's instance range).
- Selection overlay (lasso path, selection bounds with handles), text caret and selection highlight, hover cursor
  hints are drawn by the canvas so they share its present.

### `oxnote-desktop`

- Pen and touch from `WM_POINTER` in the child window (`GetPointerPenInfo`, `GetPointerPenInfoHistory` for coalesced
  samples, eraser end flag, barrel button), rendered directly from the child's message handler (M3 spike: approach A,
  render on input). Mouse and touch fall back to the same path. The child now owns input over the canvas; GPUI keeps
  the toolbar and tree.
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
