# M10 Canvas UX: design

Milestone: [m10-canvas-ux.md](../milestones/m10-canvas-ux.md). Builds on the M3 viewer
([2026-12-04-m3-viewer-design.md](2026-12-04-m3-viewer-design.md)), the M4 editor
([2026-12-04-m4-editor-design.md](2026-12-04-m4-editor-design.md)) and the M10-3 input router
(`crates/oxnote-editor/src/route.rs`).

## Intent

Pen, touch, mouse, wheel and trackpad must feel like OneNote and iPad note apps on a Windows pen tablet and in the
browser: the pen always writes, fingers navigate, zoom is a smooth motion, a flung page keeps gliding and stops at
the content, and none of it slows down on a huge page. Today the pen pans when the hand is selected, Ctrl+wheel jumps
in steps, the page can be scrolled into nothing, a flick stops dead, and every pen sample redraws the whole page.

## Goals

- M10-6: GoodNotes rules. The pen always writes with the current writing tool; one finger pans, two zoom; the hand
  tool applies to finger and mouse only. Start mode from the platform (Windows digitizer) or a pen seen before.
  Keyboard and mouse only: Ctrl + left drag pans, middle drag pans, wheel scrolls, Shift + wheel scrolls sideways,
  Ctrl + wheel zooms.
- M10-1: continuous zoom. A wheel notch starts an eased, frame-rate independent zoom animation anchored at the
  cursor; more notches retarget it; precise wheels, touchpads and pinches apply their deltas directly.
- M10-7: kinetic scrolling after a touch pan, with exponential decay independent of frame rate.
- M10-2: scrolling bounded to the content plus margins; the range grows as the page grows.
- M10-11: the toolbar shows the eraser while the pen's eraser is in contact.
- M10-4: pen latency and frame time independent of page size: no full-page redraw per pen sample, only visible ink
  drawn, level of detail for whole-page views (incl. fit-to-curve ink).
- M10-10: lasso and selection drag follow the pen like writing on huge pages.
- M10-3 (left over): the palm check with Windows' own palm setting off, in the final Windows session.

## Non-goals

- M10-9 (shared PDF ink) and M10-12 (pen width and pressure settings): moved to M16 Canvas follow-ups (scope).
- Memory per page (M14), visible-region GPU buffers for memory (M14-1); M10 only culls draw calls.
- Animated wheel scrolling (added later, M19-5), rubber-band bounce at the bounds, a redesigned toolbar.
- iPad (M7): the iPad start-mode signal is specified here and implemented in M7.

## Anti-goals

- A second pan/zoom implementation per shell: navigation (bounds, zoom animation, fling) is one pure module used by
  desktop and web, like the router.
- Animation steps that depend on the frame rate (per-frame multipliers): every animation is a closed form of elapsed
  time.
- Optimising before measuring: M10-4 and M10-10 start with numbers on the synthetic large page and end with budgets
  checked by a bench or test.
- Pixel changes from performance work at full detail: culling and caching keep every existing golden byte-identical.

## Constraints

- Desktop and web share `oxnote-canvas` (View, renderer) and `oxnote-editor` (router, editor); shell code stays thin.
- No new dependencies. Windows API calls via the existing `windows` crate features (add `Win32_UI_WindowsAndMessaging`
  items only if missing).
- Tests: unit tests for all pure logic; goldens on llvmpipe; desktop input through the M11-5 automation channel under
  Xvfb in CI; web through CDP in `web/test/smoke.js`. Real pen, touch and trackpad only on the Windows laptop (W-steps
  in the plan).
- Performance is measured on the rdev Intel iGPU (`WGPU_ADAPTER_NAME=intel`) with
  `cargo run --release -p oxnote-canvas --example bench -- --synthetic-large`, and end to end with the automation
  channel. M15 budgets stay: 100 % zoom mean <= 9.87 ms, full page mean <= 79.5 ms (M10 tightens both, below).
- Item status changes in the milestone file in the commit that does the work.

## Design

### Navigation core (M10-1, M10-2, M10-7)

New pure module `crates/oxnote-canvas/src/nav.rs` (both shells depend on `oxnote-canvas`; no GPU). A `Navigator`
holds the animations and fling state and changes a `View` passed in. The desktop's `ViewState` is replaced by
`oxnote_canvas::View` so both shells navigate the same type.

- **Bounds (M10-2).** Per axis, with `c` the content bounds (`Canvas::page_bounds`, `None` = empty page):
  `lo = min(0, c.min) - SCROLL_MARGIN_PT` (24 pt) and `hi = max(lo, c.max + SCROLL_EXTRA * viewport - viewport)`,
  viewport in points at the current zoom, `SCROLL_EXTRA = 1.0` (0.5 until the Windows check, user 2026-12-21: one
  page past the content like OneNote). The origin is clamped into `lo..=hi` after every
  navigation input (pan, wheel, zoom, fling step); content shrinking never moves the view by itself. Writing near the
  right or bottom edge grows `c`, so the range grows: the page grows like OneNote's. When the content is smaller than
  the viewport, the content can still scroll up and left until its far edge reaches the view's top and left; an
  empty page stays at `lo`.
- **Zoom animation (M10-1).** A notch sets `target = clamp(target_or_current * ZOOM_PER_NOTCH^notches)`
  (`ZOOM_PER_NOTCH = 1.2`, zoom 5 % to 1600 % as today) and restarts an ease-out cubic of `ZOOM_ANIM_MS = 120` from
  the current zoom, anchored at the cursor. Each step sets `zoom(t)` from the closed form and applies it with
  `View::zoom_at(zoom(t) / zoom, anchor)`, so the anchored page point stays exactly under the cursor every frame and
  pans during the animation compose. Precise deltas zoom directly: `factor = exp(-dy_px / ZOOM_PX)` (web sign,
  `deltaY < 0` = wheel away = zoom in; GPUI's sign is the opposite) with
  `ZOOM_PX = NOTCH_PX / ln(1.2)` (`NOTCH_PX = 120`, one Windows notch of 3 lines at 40 px), so a precise wheel and a
  notch zoom equally per distance.
- **Notch detection.** Desktop: GPUI `ScrollDelta::Lines` with `|y| >= 1` is notched (Windows reports
  `delta / 120 * lines`; precision touchpads give fractions); `Pixels` and fractional lines are precise. Web:
  `deltaMode` line (3 lines = one notch) or page (one page = one notch), or pixel `|deltaY| >= 50` is notched;
  Chrome and Edge send 100 per notch (120 on some setups), so a notched pixel event counts
  `max(1, round(|deltaY| / 100))` notches. Desktop notches = lines / 3.
- **Wheel glide (M19-5).** `Navigator::scroll`: a whole notch moves the target of its axis (clamped to the bounds)
  and the origin follows on a closed form over `GLIDE_MS = 250`: from rest a cubic ease-out at full speed, whose first
  frame shows one frame of it (at most `FRAME_MS = 16`, 18 %); a notch added on the way keeps the speed, reaches the new peak within 32 ms
  and eases out again. Turning back drops what was left and starts from where the page is. Not eased: pixel deltas,
  parts of a notch and anything within 100 ms after one (a touchpad's stream), reduced motion. Notches: on Windows the
  system's lines and characters per notch, elsewhere 3 lines; web line or page mode, or `|delta| >= 50` px with a
  `wheelDelta` of whole 120s. Any contact, pan (also by such finer deltas), zoom, page switch, fit or key other than a modifier stops it, and
  wheel, touchpad and pinch do nothing while a pointer draws. Steps use the time the frame is shown: the next
  compositor refresh on Windows, the browser's frame time on the web; time never runs backwards. A notch after a stall
  is charged at most 34 ms of it.
- **Fling (M10-7).** Touch pans feed `(t_ms, dx, dy)` samples. On the last finger's lift the velocity is the sum of
  the deltas of the last `FLING_WINDOW_MS = 100` ms over their time span, capped at `FLING_MAX_SPEED = 8` px/ms; no
  fling below `FLING_MIN_SPEED = 0.15` px/ms or when the last sample is older than 50 ms at the lift (the finger had
  stopped). Offset after `t` ms: `v * TAU * (1 - exp(-t / TAU))`, `TAU = 325` ms; each step applies the difference to
  the previous step's offset. It ends below `FLING_STOP_SPEED = 0.01` px/ms, per axis when that axis hits a bound,
  and at once on any pointer down (pen, touch, mouse) or a new pan or zoom. Velocity uses the input events' times; the
  decay runs on the frame clock from the first frame after the lift. Only one-finger pans record samples; a pinch
  (zoom factor other than 1) drops them, so lifting after a pinch never flings.
- **Reduced motion.** `Navigator::set_reduced_motion(true)` makes notches jump to the target and disables fling. Web:
  `prefers-reduced-motion: reduce` (also on change). Desktop Windows: `SPI_GETCLIENTAREAANIMATION` off. Elsewhere off.
- Hosts call `Navigator::step(view, now_ms) -> bool` before each render and request another frame while it is true;
  the frame after the last step is still redrawn (that step moved the view too).

### Input routing (M10-6, M10-11)

`InputRouter` (`oxnote-editor/src/route.rs`) decides every pointer for both shells; the desktop mouse goes through it
too (today only `WM_POINTER` and automation do), so the rules exist once. The desktop has one router per viewer: the
Windows child window's, else one owned by the viewer (today the fallback lives in the automation state, so readback
hosts without automation would get a fresh router per event). Each mouse button is its own pointer id.

- **Pen mode** = `TouchMode::Pan`, or `Auto` with a pen seen (persisted, M10-3) or a pen expected by the platform.
  `TouchMode::Draw` beats every signal (explicit choice). The first pen event (hover or contact) switches to pen mode
  and is persisted, as today.
- **Start mode (user decision 2026-12-05):** Windows `GetSystemMetrics(SM_DIGITIZER)` with `NID_INTEGRATED_PEN`
  (0x04) or `NID_EXTERNAL_PEN` (0x08) sets `pen_expected` at startup (the test laptop's `0xC5` qualifies); not
  persisted. iPad (M7): `UIPencilInteraction.prefersPencilOnlyDrawing`. Web: no signal before the first pen event.
- **Pen:** always draws with the editor's tool, also with the hand selected (the editor keeps the last non-hand tool,
  default pen; when that is the text tool, the pen writes with the pen tool). Eraser end or barrel button:
  `PointerKind::Eraser` as today (web: `buttons & 32` or `button == 5`). Selecting the hand closes an open text box
  on desktop as it does on the web. A read-only notebook (web) treats mouse and finger as the hand.
- **Touch:** pen mode: one finger pans, two zoom (with any tool). Otherwise: with a tool, one finger draws; with the
  hand, fingers pan and zoom. Palm rules of M10-3 unchanged.
- **Two fingers where touch draws (M10-22, 2026-12-25).** The second finger takes over the first one's stroke while it has
  just begun (300 ms, or no further than 16 canvas pixels); the stroke is dropped through `Palm::cancel`.
- **Palm before the pen (M10-3, 2026-12-21, Windows W2 with "Touch: draw").** The pen arriving (hover or contact) takes
  back touch input from just before it: `InputRouter::take_palm` after every pen event gives `Palm { cancel,
  retract_since }`. `cancel` (at contact: `Route::CancelThenPointer`): the touch gesture in progress is dropped first
  with `Editor::palm_cancel`, as if it never happened (an eraser's removals come back without an undo step, the
  selection is as before). `retract_since` = pen time - `PALM_RETRACT_MS` (1000 ms): `Editor::retract_touch` takes back
  the touch gestures that lifted that late or later (hosts pass the lift time, `pointer_up_at`), without an undo step,
  with the selection before them and the redo history they cleared; a step whose removal fails stays undoable. An action
  of the user's own in between keeps them: an edit, undo, redo, tool (the hand or the tool already set too) or page
  change, a pen gesture, and any mouse press or key in the window (`Editor::keep_touch_strokes`). The desktop GPUI root
  handles mouse and key presses, including standalone modifiers. The web window captures `pointerdown`, `keydown` and
  `click` outside the stage. Mouse presses on the stage count in `route_down`. Timing cannot tell a palm from a deliberate
  finger stroke right before the pen with nothing in between: that is taken back too. Pen hover also ends a touch pan
  or pinch in progress (no fling). A touch contact whose larger side exceeds `PALM_CONTACT_MM` (20 mm; fingertips
  8-12 mm) is ignored in every mode, also when it grows past it mid-gesture (`InputRouter::touch_size` on every move;
  Windows: `rcContact` scaled by the digitizer's himetric size per pixel; web: `PointerEvent.width`/`height` as 1/96
  inch).
- **Mouse:** middle drag pans; left drag pans with the hand or with Ctrl held, else draws with the tool; right button
  is ignored on the canvas. Space + drag (desktop) keeps panning as today.
- New router outputs: `Route::Pan` (this pointer drags the view; its moves come back as `Route::View`), and
  `Route::Release` (the last finger of a touch gesture lifted: start a fling). `down` takes a `Press { hand, button,
  ctrl }` instead of `tool: bool`.
- **Toolbar (M10-11):** `Editor::erasing() -> bool` is true while an erase gesture runs. Shells highlight
  `if erasing { Eraser } else { selected }`; the stroke eraser selected by hand shows the same. Back to the selected
  tool at pen up or cancel.

### Huge pages (M10-4, M10-10)

Measured cause (code reading, to be confirmed by Task 6's numbers): every frame draws every ink shape of the page;
the Windows window procedure renders the whole page for each pen sample (`render_wet`); lasso path and drag frames go
through the same full render; a whole-page view runs the per-stroke coverage check on 2.49 M sub-pixel segments
(72.3 ms, fit-to-curve 116 ms against 34.3 ms without coverage).

- **Page layer cache.** The renderer keeps the page (everything below the wet overlay) in a texture keyed by the view
  and a content generation bumped by every upload, `clear_page`, hide, added or removed stroke, image or PDF tile
  upload (or tile failure) and page-background change. While the key matches, a frame is one full-screen blit (own
  pipeline sampling the cache texture, no blending; render targets only have `RENDER_ATTACHMENT`, so no texture
  copy) plus the wet overlay. PDF tile bookkeeping (`want`, eviction) runs on cached frames too, so visible tiles are
  not evicted; a frame that needs a missing tile is a cache miss. A wet highlighter stroke (drawn into the
  highlighter layer below ink) bypasses the cache.
- **Run culling.** At upload each `Cmd::Shapes` range is cut into runs of `RUN_SHAPES = 256` consecutive shapes (1,024 until M18-8) with
  their union bounds; render draws only runs intersecting the visible rect, adjacent visible runs merged into one
  draw. Order is kept, so z-order and the coverage windows (`owners.rs`) are unchanged.
- **Level of detail.** Per stroke, coarse levels of the expanded polyline (after the fit-to-curve curve) by
  Douglas-Peucker at `DETAIL_TOLERANCE_PT = [2.0, 8.0]`, radius kept at the kept points; a stroke whose points all
  lie within the tolerance of its first point becomes one dot. A frame uses the coarsest level with
  `tolerance * px_per_pt <= 0.5` px, so every view at 25 % zoom or more stays at full detail (existing goldens
  unchanged) and the synthetic whole page (0.054 px/pt) uses 8 pt. Built in the page preparer (worker thread). A
  level is a full copy of the page's shapes with ink slices replaced and every non-ink shape (rules, tables,
  highlights, frames) kept in order; each has its own buffer and runs, and its coverage windows are built the first
  time it is drawn. Highlighter shapes have no levels.
- **Lasso and drag (M10-10).** The lasso path stays a wet overlay (now cheap with the cache). The selection's bounds
  are cached in the editor until the selection or its strokes change. A drag lifts the selected strokes: the canvas
  hides them wherever they are drawn (page buffers at every level, or strokes added since the upload) and uploads
  them once into a lifted overlay drawn with the uniforms' origin shifted by the drag offset (same pipeline, second
  bind group), so a move costs one uniform write. Drop: when the editor's move delta replaced them the lift is
  cleared; otherwise (zero offset, read-only, error, cancel) they are shown again with their coverage links rebuilt.
  A page prepared again mid-drag keeps them hidden. Selected blocks (images, text, PDFs) keep the moving frame until
  the drop.
- **Budgets** (rdev iGPU, `bench -- --synthetic-large`, 3 runs): 100 % zoom mean <= 8.97 ms (M9 figure) for plain
  and fit-to-curve ink; full page mean <= 37.7 ms (34.3 ms without coverage + 10 %) for both; a wet-only frame
  (cached page, growing stroke) mean <= 2.0 ms; upload time no more than 25 % above Task 6's baseline. End to end
  (automation channel, same machine and build): writing on the synthetic large notebook p95 input-to-present <=
  small-page p95 x 1.2 + 2 ms; lasso drawing and selection drag p95 <= writing p95 on the same page x 1.2 + 2 ms,
  each over painted move samples only. CI (llvmpipe, debug) checks the relative budgets on a 4 000-stroke page; the
  20 000-stroke run is manual (release, iGPU and Windows).

## Decisions taken without the user

Each with its reason; the user may overrule any of them.

1. Middle-button drag pans (proposed in M10-6): every desktop canvas app does it, and it was already the M3 pan.
2. Right button does nothing on the canvas: reserved for a context menu.
3. With the hand selected the pen writes with the last non-hand tool (default pen; the pen tool if that was text):
   "the pen always writes with the current writing tool", and the hand applies to finger and mouse only.
4. Only touch pans fling. Mouse drags never fling (desktop convention); wheels and touchpads never get our momentum,
   so platform momentum is never applied twice.
5. Notch rule and constants above (1.2 per notch, 120 ms ease-out cubic, `ZOOM_PX` matched to a notch): OneNote's
   per-notch step is close to 10-20 %; 100-150 ms was the requested range.
6. Fling constants (100 ms window, tau 325 ms, 0.15 px/ms start, 0.01 px/ms stop, 8 px/ms cap, 50 ms stale): the
   iOS-style decay commonly used for iPad feel; tuned on the laptop in W5.
7. Bounds: 24 pt margin above and left, one viewport beyond the content right and down, hard stop without
   bounce, clamped on navigation only: OneNote keeps room to write below the content and never yanks the view.
8. Wheel scrolling without Ctrl was immediate in M10; since M19-5 whole notches glide (Wheel glide above).
9. Reduced motion: web `prefers-reduced-motion`, Windows client-area animation setting; both disable fling and zoom
   animation: platform accessibility settings.
10. The toolbar shows the eraser only while the eraser is in contact, not while hovering with the button held: the
    item asks for "while the pen erases".
11. During a drag only strokes move live; selected blocks keep the moving frame: strokes are the reported lag, block
    dragging is a separate feature.
12. (Since M19-1 the cached page is redrawn only around the stroke.) The page cache is bypassed while a highlighter stroke is wet: it is drawn below ink, so it cannot sit on top of a
    cached layer.
13. Level-of-detail tolerances 2 and 8 pt with a 0.5 px threshold: below half a pixel the simplification is
    invisible, and views at 25 % zoom or more never leave full detail.
14. The synthetic large page moves from the bench example into `oxnote_core::synthetic` (hidden module), so the bench
    and the desktop automation test share it without a new crate.
15. `pen_expected` is not persisted; only a real pen event sets the persisted flag: a device sold without its pen
    still starts in pen mode, but nothing is written until a pen is used.
16. M10-9 and M10-12 move to a new milestone M16 Canvas follow-ups: M10 is at the 10-task limit with the user's
    priorities.

## Left to the builder

- Field layout of `Navigator`, sample storage of the fling, names of private helpers.
- How the page cache texture is allocated and resized (one texture at the target size and format).
- Douglas-Peucker variant (recursive or stack), as long as the property tests pass.

## Verification

- Unit: navigation (bounds, animation at several frame rates, retargeting, fling distance and stop time at several
  frame rates, reduced motion), router (pen mode rules, Ctrl and middle drag, release), editor (`erasing`, cached
  selection bounds), canvas (runs, detail level choice and simplification).
- Goldens (llvmpipe): every existing golden byte-identical; cached frame equals a full render; lifted selection
  equals the moved result; the coarse whole-page view within a small difference of full detail.
- Desktop (automation channel under Xvfb): mouse Ctrl drag pans and draws nothing, plain drag draws, middle drag
  pans, pen with the hand draws, notched and precise Ctrl+wheel, bounds, touch fling, shown tool with the eraser
  flag, relative latency on the synthetic large notebook (writing, lasso, drag).
- Web (`web/test/smoke.js`): the same through CDP, plus `prefers-reduced-motion`.
- Bench (iGPU): the budgets above. Windows laptop: W-steps in the plan, incl. the M10-3 palm check.
