# M19 Responsiveness

Status: in progress (started 2026-12-22). Goes before every other open milestone.

Goal: oxnote feels at least as direct as OneNote on every page, with every tool. From user reports on Windows
(Intel iGPU laptop, `main` of 2026-12-22), on pages opened read-only from a OneNote file.

Rules for every item, and for all later work on input, canvas and hosts:

- Input and painting never wait for work whose size depends on the page, the notebook, the disk or the undo history.
  Such work runs in the background or in slices, and newer input goes first.
- The pointer, the pen and the view move at the display's rate whatever is still loading. Drawing a hovering tip, a
  lasso or a lifted selection never redraws the page.
- What is on screen never gets worse while something better loads: the sharpest content at hand stays until its
  replacement is ready.
- Content near the view is ready before it is scrolled into view, nearest first. Outdated work is dropped.
- No change makes any frame rate or input delay worse (user 2026-12-22). Before and after numbers belong to every change.
- Memory may be spent on speed where it pays off, never without need: budgets and worker counts fit the machine, and
  caches are freed when they are of no use.
- Each fix comes with a test or benchmark that fails without it, counting work (page redraws, bytes, jobs, time on the
  UI thread) where timing would be flaky.

### M19-1 Scrolling and the drawn cursor lag on pages with much ink

Status: implemented (2026-12-22), to be checked with a trace on the Windows laptop.

Report (user, 2026-12-22): a page with a lot of ink scrolls and pans at a low frame rate. With the lasso, the cursor
that oxnote draws has a low frame rate and much delay as well.

Known: the page picture is not reused while any ink tile, image or PDF tile is missing, so every pointer move then
redraws the whole page. Rendering alone does not explain the report: 3.5 to 4.5 ms per frame on a comparable Intel iGPU
under Linux, on the largest private page at 25 % zoom and 125 % display scaling.

Expected: the rules above. A trace that a user can record (time per stage of a frame, from the input to the present, and
why the page was redrawn) tells what a slow frame waited for on any machine.

Causes and fixes (20 000-stroke page, Intel iGPU, 125 % display scaling, medians):

- Every frame built one GPUI element per page of the notebook: 17 to 49 ms per scrolled frame with 3000 pages (release
  build). The list builds only the rows in view: 0.5 ms.
- While anything in view was missing, hover and lasso frames redrew the page: 15 ms at 25 % zoom, now 0.6 ms. The cached
  page is kept until something that it shows arrives.
- Highlighter ink in progress redrew the page: 16 ms at 25 %, now 1.6 ms (only its surroundings are drawn).
- On Windows the page was drawn for the whole monitor. A moving view draws and loads the part on screen; the
  remainder follows at rest. Half of the surface shown: 11 instead of 18 ms at 25 %.
- An ink tile was expanded and uploaded in one go, however large; now 4 MiB per frame to within a stroke.
- On Windows the window's thread waited (up to a second) for the swap chain once two frames were queued. It asks
  without waiting and draws the owed frame a moment later.
- A tip that frames cannot carry in the display's time gives way to the system cursor until they can (all hosts).

Frame trace: Ctrl+Shift+T or `OXNOTE_TRACE` (README, Desktop app).

### M19-2 Undoing many steps in a row freezes the app

Status: implemented (2026-12-23), feel to be checked on the Windows laptop. Left: a move merged with a text edit whose
write landed by half leaves an undo step that changes nothing (`FailedSteps::split`).

Report (user, 2026-12-22): pressing undo quickly after much editing freezes even the mouse pointer until every step is
undone, and each step takes long.

Expected: one undo costs a time that depends on its own size only, waiting steps are taken together before the next
frame, and the pointer keeps moving. The same for redo, and for every command that key repeat can trigger.

Done: copy-on-write `Arc`-backed `StrokePoints` with canonical-skip in `oxnote-core`, incremental ink stats and O(1)
stroke index plus writes that may start a log segment only between undo steps (`apply_prepared_edits`; since M20-9 each
step is one line of the log) in
`oxnote-store`, in-place and free-slot arena reuse with fast hashing in `StrokeIndex`, global-order coalesced `Batch`
(one update per text box and burst, so its text updates cannot clash) with commit-cost frame budgeting, where a failed
write leaves whole steps done and whole steps not (a write that failed after it reached the log is sorted out once the
log is read again: what arrived can be redone, the rest can be undone, nothing comes back twice), in `oxnote-editor`
(plus `Arc`-backed `page_snapshot`, net `PageDelta` stroke tracking and `StrokeIndex` preservation across text/image
edits), and shared `CommandQueue::flush` with key-release repeat cancellation and history-clamped queuing for desktop
and web. Undo steps share their blocks (`Arc<Placed>`) instead of copying them. Measured interleaved against `main`
(`undo_bench`, release, medians of 5 runs): 200-step bursts on the 20 000-stroke page 0.17 to 1.7 ms with 1 log append
(was 1.1 to 16 ms and 200 appends), 2 000-stroke lasso move undo 9.7 to 14.2 ms across all layouts and disk (was 15.7 to
21.1 ms and up to 2 000 appends), 19 alternating layer moves and erases 12.4 ms (was 614 ms), one step 0.010 to 0.071 ms
(was up to 4.5 ms). Deleting a PDF page beside 20 000 loose strokes takes 0.9 to 1.7 ms (was 2.9 to 3.4 ms). The first
undo of a picture or PDF delete in a session is 2 to 5 µs slower than before.

### M19-3 PDF pages load only once they are in view

Status: implemented (2026-12-23), DX12 and the feel to be checked on the Windows laptop.

Report (user, 2026-12-22): scrolling at medium speed through about 600 PDF pages at Fit width shows placeholders, then
blurred pages, then sharp ones, for nearly every page.

Expected: at medium scrolling speed pages are at least readable when they come into view and sharp soon after. Fast
scrolling never leaves a queue of pages that were passed long ago. Images on a page (printouts) follow the same rules.

Done (2026-12-23, waits for a check on Windows): the canvas lists everything a frame lacks, most urgent first by
distance, direction and speed, and the list replaces the host's queue (`schedule.rs`), so passed pages are dropped
before they start. Pages within about 4 s are kept whole at 1 px/pt (readable), then sharp tiles ahead; while zooming,
no sharp tiles are loaded ahead, nor another size of an image near the view, and one frame after the zoom asks for what
that left out. The desktop renders on one thread per two hardware threads (1 to 6), below the UI thread's priority,
several in one PDF, stages tiles into GPU memory on the workers (`stage.rs`, reusing textures and staging buffers), and
shows each tile as it is done (one job per frame before). Tiles are 1024 px on desktop and 512 px on web, because every
tile interprets its whole page. Images are decoded once at the size shown, not first as a thumbnail (16 to 40 ms either
way), and follow the same order. Unstaged uploads share 8 MiB per frame at rest and 1 MiB in row strips while the view
moves or a stroke/lasso/drag is active; an image that does not fit beside what a frame already uploaded waits for the
next one, which it has alone if it is in view and tiles were in its way. Frames drawn for a pointer event load nothing.

Memory: the tile budget is 12 times the view's pixels, at least 48 MiB, for the view, as much ahead and a third for
whole pages, and 48 MiB for tiles last seen, so going back to a place just left shows it at once: 96 to 256 MiB in all
(48 before, which held both). With 48 MiB in all and a quarter of it reserved, such a jump showed 26 to 48 ms later.
5 s after the last scroll what is near stays, with tiles last seen up to 48 MiB and 16 MiB of whole pages; another
notebook frees all, and workers pause while 16 MiB of finished tiles wait for a frame.

Found on the way: a frame that started a new block of GPU memory took about 19 ms on an Intel iGPU, because wgpu takes
128 MiB at once by default and the driver clears it first. The desktop now takes 16 MiB blocks and workers submit the
copy for newly allocated textures, keeping worst frames at the base's level (test `gpu_memory_grows_in_small_blocks`).

Simulated with the measured render times of a heavy PDF (2.5 ms + 8.6 ms per Mpx, 10 % slower per other worker busy),
600 pages, share of the view with nothing / readable / sharp: a laptop with 4 workers at half the speed shows 0 / 0 /
100 % at 2 and 6 pages per second and 0 / 96 / 4 % at 20; a weak one with 2 workers at a third 0 / 0 / 100 % at 2 and
0 / 39 / 61 % at 6; 2560x1440 at 200 % 0 / 0 / 100 % at 2 (215 of 216 MiB). Test
`crates/oxnote-canvas/tests/pdf_scroll.rs`.

Left: the web viewer has the same order and dropping, byte/time-capped worker concurrency and direct WebGL row uploads
(11.6 MB wasm memory in smoke, first zoom-out sharp after 32 ms against 42 before on the large PDF and 0 against 5 on
the small), but still one worker without a shared font cache.

### M19-4 Zooming makes parts blurry before they are sharp again

Status: implemented (2026-12-23), to be checked on the Windows laptop.

Report (user, 2026-12-22): while zooming in or out, parts of PDF pages get more blurred and then clear again.

Expected: the sharpest tiles at hand are drawn, whatever zoom they were made for, until those of the new zoom are there.

Done (2026-12-22, waits for a check on Windows): while tiles of the new zoom are missing, the nearest sharper tiles at
hand are drawn, else the sharpest coarser ones, and they are not evicted meanwhile. The same holds for images. Test: no
point of the view gets less sharp than it was, unless the zoom needs no more, over 360 zoom steps with slow workers and
budgets of 48 to 256 and 8 MiB. A tile that stands in at several places is drawn once.

### M19-5 Scrolling feels less smooth than in OneNote on every page

Status: implemented (2026-12-22), Windows check against OneNote open. Takes over the open part of M14-4.

Report (user, 2026-12-22): scrolling on any page feels much more laggy than in OneNote. Measured earlier: a wheel notch
shows after 50 to 65 ms (OneNote 33 ms) and jumps to its end at once, while OneNote glides for about 270 ms.

Expected: a notch starts to move the page with the next frame and glides to its end, further notches add up without a
stop, and the distance per notch stays as it is. Touchpads and touch, which are smooth already, are not eased again.
Off with reduced motion.

Cause: a notch panned by its whole 120 px in one frame. Now it glides over 250 ms, the first frame shows 18 % (22 px at
100 % scaling, 60 Hz), added notches keep the speed, and frames step by the time they are shown (rules and constants:
`specs/2026-12-16-m10-canvas-ux-design.md`, Wheel glide). Found on the way and fixed: a fling stood still for one frame
when the finger lifted, and the wheel or a touchpad moved the page under a stroke being drawn. Tests: `nav.rs`,
`a_wheel_notch_glides_and_then_rests` (desktop), `web/test/smoke.js`. For the laptop: real wheel, touchpad and a
high-resolution wheel, 60 Hz and faster displays, feel next to OneNote.

### M19-8 Repeated edits of a very long text box decode and encode the whole document

Status: implemented (2026-12-23, found with M12-5, 2026-12-22), first commit in a long box to be measured on the web.

Every commit built a second Yrs document from the encoded first one to work out the update, encoded the first again as a
backup, read all of the text back, and the undo history kept the text twice per step. Now the store keeps that second
document (`TextWriter`) for the text block edited last, one per store, until another block is edited, its page leaves
memory or the logs are replayed. An edit goes through the changed paragraphs only, and the history keeps only those for
texts from 64 paragraphs on. The first keystroke in a long text makes the writer on another thread (inline on the web).

Medians of 5 interleaved rounds before and after, in ms (`text_bench`, release, `MemoryStorage`; on disk the same):

| Box | 1st commit | 2nd to 100th | 1 undo | 10 undos at once | 10 redos |
|---|---|---|---|---|---|
| 20 formatted paragraphs | 0.50 -> 0.42 | 0.17 -> 0.02 | 0.19 -> 0.03 | 0.47 -> 0.22 | 0.58 -> 0.23 |
| 2,000 formatted paragraphs | 28.7 -> 3.7 | 20.6 -> 1.5 | 18.7 -> 1.6 | 450 -> 6.4 | 723 -> 6.3 |
| 500 x 1 KB prose | 9.9 -> 1.0 | 7.3 -> 0.3 | 7.2 -> 0.3 | 31.0 -> 1.7 | 42.8 -> 1.3 |

A commit in the box with 3,000 removed lines takes 0.21 ms (was 0.41), 0.11 with a bold next line (was 2.4).

100 commits in the 2,000 paragraphs take 15 MB instead of 213 MB. The first keystroke pays 0.05 ms for starting the
thread, also after switching to another long box (commit there 20.4 -> 2.3 ms) or after an update from another device
(30.8 -> 3.5 ms): what was kept for the old text is freed on a thread as well. A commit before the thread is done waits
for it, on the web always: up to 23 ms.

Found on the way and fixed: Yrs' `cleanup_formatting` made a document depend on how its updates arrived, so a device
that had read a snapshot could show other paragraph attributes than one that had read the log. Snapshot format 8, so
that older snapshots are not used.

Updates from the logs (another device, opening without a snapshot) each encoded the document as a way back from an
update that Yrs panics on, and read all of the text back. Now those of a text that follow each other are applied
together and the text is read once after them, before anything else reads or replaces it. After a single one only the
paragraphs it changed are read, named by Yrs' change event. The way back is kept with the document instead of made
anew: its encoded state and the updates since, renewed when those exceed a quarter of the state plus 16 KB. A document
has it from its snapshot or its first update from the logs on, until its page leaves memory. That is 0.8 MB beside the
5.9 MB of the document of 2,000 formatted paragraphs, 0.6 beside 1.2 MB for the prose. Bad updates in between are
skipped as before, at most 1 MB of updates waits, and conflicts are found per update as before.

Medians of 5 interleaved rounds before M19-8 and now, in ms (`text_bench reads`); "removed" is a box of 100 short
paragraphs out of which 3,000 lines were deleted over time, the next line in the same style or in bold:

| Box | 1 update | 10 updates | 100 updates | first update after a snapshot | open without a snapshot |
|---|---|---|---|---|---|
| 20 formatted paragraphs | 0.06 -> 0.02 | 0.59 -> 0.05 | 6.0 -> 0.25 | 0.06 -> 0.02 | 5.2 -> 0.3 |
| 2,000 formatted paragraphs | 5.4 -> 0.8 | 48 -> 3.0 | 473 -> 3.7 | 6.2 -> 0.9 | 404 -> 13 |
| 500 x 1 KB prose | 1.0 -> 0.2 | 8.2 -> 0.5 | 82 -> 0.9 | 1.3 -> 0.2 | 83 -> 2.4 |
| removed, same style | 0.30 -> 0.53 | 1.4 -> 0.6 | 12.4 -> 1.0 | 0.31 -> 0.69 | 730 -> 16 |
| removed, bold | 0.60 -> 0.32 | 3.9 -> 0.4 | 36.6 -> 0.5 | 0.61 -> 0.52 | 1,657 -> 17 |

Left:
- Marks of removed lines stay in the document, about 3 per line, as they did already where the styles of the line and
  the next one differ. Yrs' change event goes through all of them, 0.3 ms after 3,000 removed lines. A single update is
  slower than before only beyond about 1,000 removed lines (both 0.5 ms there). Yrs has no other way to say where an
  update changed the text and in which style, and deleting marks is unsafe. Solved by the text format of M12-7
  (2026-12-23).
- Concurrent edits can leave a paragraph without its attribute `p`, also before this change. Solved by M12-7 too.

### M19-7 Dragging highlighter ink redraws the page

Status: implemented (2026-12-23), DX12 to be checked on the Windows laptop.

With a PDF page (M18-2) or a picture (M18-4) in view, each move of a dragged selection with highlighter ink drew the
whole page again, as the ink is multiplied over it: 2.06 ms instead of 0.45 ms per frame (p50, Intel iGPU). M19-1 cut
that to the surroundings of the ink, which is the whole page for a large selection.

Now the dragged ink is put into the cached page in the overlay pass (`lift.wgsl`), over every kind of page: a move draws
nothing of the page. The alpha of the page cache, unused before, holds how much of a pixel ink and text cover, so they
keep their colour. On coloured or lined paper a see-through picture is sampled again, so that the ink blends with the
paper behind it (`lift_through.wgsl`): one draw per picture, more only where several overlap. The same pixels as after
the drop, give or take rounding, but for two cases, both until the drop: antialiased edges of light or coloured ink over
dark parts of a picture (up to 32 of 255 off in the tests, on edge pixels only), and pen ink below half see-through
pixels of a picture (up to 24, or 80 on an sRGB target). Writing with the highlighter still draws the surroundings of
the new ink only, over pictures too.

Found on the way: picking strokes up drew the whole page, now only their surroundings; every page frame sent all
highlighter ink of the page to the GPU, now only what is in view (runs, like other ink); and the highlighter layer is
blended and sampled only where that ink is, which pays for M18-4's tinted pictures.

A lift over a page with highlighter ink of its own needs a second layer texture (4 bytes per pixel, 8 MB at 1920x1080);
it is dropped when the lift ends.

1920x1080, Intel iGPU, p50 in ms before M18-4 and now (`--example bench -- --drags`), at 50 % / 100 %:

| | small page with a picture | 20 000 strokes over a picture |
|---|---|---|
| drag one stroke | 0.45 / 0.46 -> 0.38 / 0.42 | 0.45 / 0.47 -> 0.41 / 0.40 |
| drag 40 strokes | 0.49 / 0.56 -> 0.46 / 0.56 | 0.52 / 0.58 -> 0.47 / 0.56 |
| pick up 40 strokes | 0.99 / 1.07 -> 0.70 / 0.97 | 4.06 / 2.44 -> 1.23 / 1.25 |
| write | 0.45 / 0.44 -> 0.41 / 0.47 | 0.87 / 0.89 -> 0.48 / 0.52 |
| pan | 0.68 / 0.72 -> 0.61 / 0.72 | 3.62 / 1.98 -> 3.24 / 1.66 |

With M18-4 on M19-1 but without this, dragging one / 40 strokes took 0.92 / 1.32 ms on the large page at 50 %. Tests:
`dragged_highlighter_ink_draws_nothing_of_the_page`,
`dragged_highlighter_ink_blends_with_the_paper_behind_a_see_through_picture`,
`highlighter_ink_out_of_view_makes_no_difference`, `picking_up_ink_beside_a_loaded_picture_draws_no_page`.

Expected: the page picture is reused and the moving highlighter is multiplied over it in the overlay pass, with the same
pixels as after the drop. Verify by `page_renders()` and the existing goldens.

### M19-6 Budgets for all pages, tools and hosts

Status: implemented (2026-12-23), Windows OneNote check on private samples open.

One page x action matrix drives hover (all tip tools), pen and highlighter strokes, erase, lasso, drags (ink,
highlighter, picture), text typing and commit, undo/redo burst, wheel, pan, fling, zoom in/out, far jump and page switch
over synthetic ink, 600-page PDF, pictures and mixed pages (small and large).

- **CI work budgets (no timing):** `crates/oxnote-canvas/tests/budgets.rs` counts redraws, patches, instances, draws,
  upload bytes, jobs, prepares, strokes/blocks touched, log writes, UI-thread allocations and post-action frames on Mesa
  llvmpipe, with budgets per kind of page (a PDF page uploads no ink, an ink page no PDF). The hosts have their own table
  over the same actions on a small and a large page with ink, a PDF page and a picture:
  `each_action_stays_within_its_work_budget` in `crates/oxnote-desktop/tests/automation.rs` (readback host; replaces the
  wall-clock check `latency_relative`, `latency_full` stays for timing on request) and `web/test/budgets.js`, run by `web/test/smoke.js`. Both also have
  lower bounds: a text that is never prepared, or an edit that is never drawn, fails.
- **On-request time budgets:** `cargo run --release -p oxnote-canvas --example bench -- --matrix [--quick]
  [--against <base bench>]` reports per cell the longest frame, all frames, the time until the input shows and preparing
  the page of a run, and p50/p95 of a frame (about 40 s with `--quick` on an Intel iGPU; since M19-9, before that
  p50/p95/max of each time). It compares two builds interleaved, flagging only cells slower beyond the measured spread;
  cells that only one build has are listed, and nothing to compare is an error. Replaces `--cases`.
- **Found and fixed:** `Renderer::upload` recreated every ink buffer and tile whenever a page was prepared again (every
  text keystroke sent 12 to 24 MiB of coarse ink and 3.9 MiB of tiles: 83 ms per keystroke on the large mixed page). An
  ink buffer (`ink_buffer.rs`) now knows the fingerprint (`print.rs`) of what it holds: any write other than of exactly
  that content clears it, and an upload keeps only buffers that hold what the prepared page wants. Text keystrokes drop
  from 83 ms to 4.7 ms frame and 7.2 ms input-to-present there, and `undo burst` tile uploads from 3.9 MiB to 28 KiB.
  `a_page_prepared_after_random_edits_looks_new` (`tests/golden.rs`) compares random edits, undo, drags, zooms and
  evictions with a new canvas, pixel by pixel.

### M19-9 Whole-page prepare and coarse ink upload on non-text and first-stroke edits

Status: implemented (2026-12-24): blocks alone, the upload of a page in portions, the web's prepare in steps. Typing on a
large ink page to be checked on the Windows laptop.

Two classes of edits remain over the ideal M19 budget on large ink and mixed pages (recorded with `Over budget (M19-9)`
in `crates/oxnote-canvas/tests/budgets.rs`):

- **Per-keystroke whole-page prepare (the urgent one):** every change of a text block prepares the whole page
  again, and once more when the text is written after a pause: about 245 ms on 20,000 strokes and 165 ms on the large
  mixed page (release, Intel iGPU machine; 4 ms on the 600-page PDF, 1 ms on pictures). It was as slow before M19-6.
  - *Desktop:* a worker thread prepares, so scrolling and writing stay smooth, but a letter shows only once its prepare
    is done: about a quarter of a second after the key, and about four updates a second while typing.
  - *Web:* the page's only thread prepares, inside the frame: 250 ms per key on 12,000 strokes in Chromium, during which
    nothing else happens (no scrolling, no pen).
- **Coarse ink re-upload on block/ink prepare:** `Scene::shapes[1..LEVELS]` puts all coarse ink and image placeholders
  in one buffer per level. Whatever changes it sends 20 to 23 MiB on the UI thread: creating the first stroke layer
  (`stroke first`), moving a picture (`drag picture drop`), an `undo burst`/`redo burst` that prepares the page again,
  and **writing, then typing**: the first key after a stroke (`type after ink`) sends the coarse ink once, because the
  stroke was appended to the buffers. Intel iGPU input-to-present p95: 9.0 ms (`ink type after ink`), 26.9 ms (`mixed
  type after ink`), 16.0 to 32.0 ms (`stroke first`), 12.8 to 79.7 ms (`undo burst`), up to 39.6 ms (`redo burst`),
  78.6 ms (`mixed drag picture drop`), 79.5 ms (`mixed switch`).

Expected: a key lays out only its text block and shows in the next frame on both hosts; coarse ink buffers are updated
incrementally or separated from non-ink placeholders (and page-switch uploads staged/chunked). Verify by tightening
`ALL_INK_KIB` (gone since part 2) and `type keys` in `crates/oxnote-canvas/tests/budgets.rs`, the text rows of the two
host tables, and by the `prepare` column of `bench -- --matrix --against`.

**Design (2026-12-23).** Three ways were weighed:

- *Buffers of its own for each block.* Simple to replace, but a page of a thousand small blocks becomes a thousand buffers
  and as many draws in every frame: scrolling gets slower.
- *The edited box as an overlay on top of the page*, like strokes in progress. Cheap, but wrong wherever ink, a picture
  or another box lies above it.
- **Parts in shared buffers (chosen).** `Scene::parts` lists what each block has in the shared draw lists. A changed
  block is laid out alone and takes the place of its part, so the order on the page and the draws of a frame stay as
  they are. The cost is the block's own layout plus shifting a few indices.

What follows from it:

- Shapes that are not ink (rules, highlights, borders, placeholders) have a buffer of their own, the same for every level
  of detail. An edit writes only the shapes of its block, and the buffers of coarse ink change only with ink.
- `Canvas::update_blocks` replaces blocks that hold no ink, takes in new ink blocks and drops deleted ones. Paragraphs
  that did not change keep their shaped text. Strokes written since the page was prepared stay in the overlay as long as
  nothing above their block touches them.
- The whole page is prepared again, in the background, only for what an edit of one block cannot show exactly: ink that
  moves with its block or returns below other ink, content above strokes of the overlay, PDF pages, a picture of unknown
  size, very long text to shape at once.
- A prepared page that arrives after later edits gets them again, as strokes already did. It is shown before the next one
  is asked for, which starts the record of these edits anew.
- An erased stroke that comes back unchanged goes back into its place in the page's buffers, at every level of detail.
- What another device changed is told block by block too (`editor/news.rs`), as long as it is no ink and at most 16
  blocks. The stroke index of the eraser and lasso stays unless ink came, went or moved.

**Part 1, blocks alone (2026-12-23).** Done. One key on the large ink page (Intel iGPU, 20,000 strokes) is one frame of
3.5 ms from input to picture; before, 6.2 ms and a prepare of 250 ms. In the browser (800 long strokes, SwiftShader) the
longest call of a key went from 81 to 5 ms, of the first stroke of a layer from 90 to 3 ms, of an undo from 68 to 6 ms.
No single-block action of the budgets prepares the page or sends ink any more. `bench --against` called `type click`,
`close` and `after ink` slower by their p50: before, they were a frame that showed nothing new and one that showed the
text, and the p50 is the first of the two. It now compares whole runs of an action (longest frame, all frames, until the
input shows, preparing), and percentiles of frames only where both builds draw as many.

What still prepares the whole page for one edit: a key in a text box that holds ink, or in a paragraph of more than
20,000 characters; and the cases above. A text box between two layers of ink looks past layers that draw nothing in
between (empty ones, or with highlighter ink only) to know whether their ink is drawn at once.

**Part 2, the upload of a page (2026-12-23).** Done. The buffers of a page are made at their full size, and what goes in
them waits (`InkBuffer::later`): a frame first sends the ink it draws, so the picture is the finished one from the first
frame on, and what is left of its budget (4 MiB, shared with the tiles) takes the rest along, the level on screen first.
Ink that is hidden, erased or put back while it waits changes in the waiting copy too. A page opened at a zoom that
shows all of it still sends the level it draws at once, but only that one. The large pages of the budgets sent 20 to
23 MiB in the first frame, now no frame sends more than 4 MiB while the view stays; five more frames follow. Zooming out
in these frames sends the level it needs at once, up to 7.7 MiB at 12 %, about 1 ms.
Test: `ink_sent_in_portions_never_shows`. The browser sends the rest without frames since 2026-12-24
(`Canvas::send_ink`, one portion per animation frame): each frame drew and presented what was on screen already,
which without a fast GPU (SwiftShader) kept about 13 cores busy for longer and held up the next switch by 20 to 30 ms.

**Part 3, the web's prepare in steps (2026-12-23).** Done. A page is laid out by `Layout` (`oxnote-canvas/src/layout.rs`),
which can stop after every 4,096 points of ink or 2,000 bytes of text; the desktop's worker runs it to the end. The
browser gives it 8 ms in the call that asks for the page, so most pages show in the next frame, then tasks of 8 ms (4 ms
while a frame is asked for) from a `MessageChannel`: input and frames come in between.

- The old page stays on screen until the new one is done. Edits of the page itself go on, and are done again on the
  prepared page, as on the desktop. Another page chosen meanwhile drops the one on its way.
- What the user does while a page is being opened is kept for it, in order and with the times of the pointer
  (`Preparing::kept`), and done when it is there: strokes, clicks, keys, typed text, undo, scrolling, zooming, tools.
  Nothing of it lays the page out at once, asks for a frame or lands on the page still on screen; neither does the click
  on the page itself, and the tip of a hovering pen or mouse comes with the page (the cursor shows until then), as a
  frame beside the layout slows it down where frames are drawn in software. Another page or
  notebook opened meanwhile drops it, but for the tool and pen settings. Inserting a file and Save wait for the page.
  Copy and cut find nothing to copy before it is there. Test: `inputDuringSwitch` in `web/test/budgets.js`.
- A table is laid out in one step, and so are the culling runs and fingerprints of a level: 300 rows take 20 ms native.
  On pages of 8,000 strokes no step takes longer than 11 ms on a calm machine. Steps of 20 to 27 ms were seen on a busy
  one, where plain JavaScript without the viewer stalls as long.
- What the user does for a page that is still being opened goes if they go on to a third page before it shows.
- Found on the way, on both hosts: opening a page left the editor's request to load it standing, so the first tool,
  stroke or key after every page switch prepared the page a second time.
- (2026-12-25) Opening a notebook on the web began the layout of its first page twice: `Viewer::open` did, and the host
  then chose that page again. The second beginning cost 8 to 9 ms in the task that opens the notebook. Now the host only
  marks the page. From the opened notebook to the end of that task: 21 ms, now 11 (240 blocks of ink, Chromium,
  alternating runs on a calm machine; a small notebook 19.5 and 13.5). The page shows as soon as before. Test:
  `openedOnce`.
- (2026-12-25) A page that another device deletes while it is laid out again is dropped, and the canvas is empty if no
  page is left: it came back once its layout was done. Test: `deletedWhilePrepared`.

Switching to 8,000 strokes in Chromium was one call of 430 to 510 ms, now the longest are 8 to 11 ms, a few up to 18,
and the page shows after 220 to 270 ms; 800 strokes: 96 ms, now 12 ms and 50 ms. Reading a page that was not open before from its
log (`Editor::open_page`) is not part of this. Tests: `steps_make_the_same_page`,
`a_page_prepared_after_random_edits_looks_new` (half of its background prepares run in steps between the edits),
`text_shaped_ahead_is_not_shaped_again`, `preparedInSteps` and `framesOfSwitch` in `web/test/budgets.js`, and the `tool`
rows of both host tables.

### M19-10 The first eraser or lasso touch builds the index of the whole page at once

Status: implemented (2026-12-24), to be checked on the Windows laptop with the eraser on a large ink page.

Problem: on the web the stroke index (`Editor::prepare_hits`) was built in one block at the first touch of the eraser or
lasso after a page switch, or in the step that shows the page if the touch came during the switch: 48 to 58 ms on 8,000
strokes, 111 to 128 ms on 20,000 (Chromium). Before M19-9 that touch took 860 to 950 ms, as it also prepared the page
again. The desktop built it on the UI thread as well, after the page was shown and when the tool was chosen.

**Design (2026-12-24, `oxnote-editor/src/editor/hits.rs`).** The index is filled in steps, and a touch never waits for it:

- `start_hits` and `go_on_hits` work until the host's time is up: first they note where every stroke lies, then they take
  the strokes in, block by block. They begin when the eraser or lasso is chosen, once the page is there.
- Input and frames go before them. Browser: nothing while a pointer is down or ink is still being sent to the GPU, one
  step of 2 ms right after each frame, and steps of 6 ms one after the other only once no frame came for 100 ms. Desktop:
  steps of 1 ms, one after each frame, every 5 ms once no frame came for 100 ms, none during a stroke.
- A touch before the areas are noted notes the rest of them itself (one pass over their points). Each touch then takes in
  the strokes near it before it looks them up, so it goes through the same index and the same edits as later: nothing is
  missed or erased twice, and undo is the same single step. The lasso looks at the same areas.
- Edits, undo and strokes that move put theirs in at once. A stroke that comes or goes in the block that is half done has
  its strokes gone through again; those already in are skipped, and count for the time (2026-12-25: 30,000 of them were
  one step of 0.64 ms, now 15 of at most 0.07). What drops the index (ink from another device, a moved layer) drops the
  unfinished one, and the next touch or step starts anew.

Weighed against it: a worker thread (none on the web, and edits would have to be merged in), and testing the waiting
strokes directly at each touch (reads all points of the page again for each sample, a second way to hit test).

Found on the way: a tap with the lasso on two strokes that cross selected either of them, depending on the order in the
index; now the one that lies on top as drawn (highlighters are below all other ink, unless a picture or PDF page hides
that ink). The first lasso on a large layer
looked each stroke up by going through the layer.

Numbers (2026-12-24, before -> after, median ms of the longest call; Chromium with a software GPU, the `web` profile, a
shared machine whose CPU quota stops everything for 20 to 35 ms now and then, in both builds):

| Touch | 800 | 8,000 | 20,000 | 8,000 mixed |
|---|---|---|---|---|
| eraser, right after the switch | 3.8 -> 2.0 | 26.3 -> 6.0 | 71.2 -> 31.9 | 29.2 -> 25.7 |
| eraser, later | 3.9 -> 0.4 | 45.4 -> 0.6 | 111.8 -> 0.4 | 48.7 -> 0.8 |
| lasso, right after the switch | 3.4 -> 2.0 | 26.6 -> 6.0 | 69.8 -> 34.3 | 29.7 -> 27.1 |
| lasso, later | 3.7 -> 0.4 | 52.4 -> 0.5 | 102.3 -> 0.5 | 31.9 -> 0.7 |
| native, eraser at once | 1.4 -> 0.1 | 11.3 -> 1.4 | 29.9 -> 5.5 | |
| page there, eraser chosen | 41 -> 40 | 346 -> 321 | 619 -> 646 (base again 640) | 634 -> 606 |

The 32 ms at 20,000 strokes are not the touch: it takes 6.6 to 12 ms, and one of the steps after it is stopped by the CPU
quota, as is plain JavaScript that spins in their place. The touch took 12.5 ms in the shipped profile (optimised for
size) before `oxnote-ink` got `opt-level = 3` there (9 KB more download). Frames right after the switch, 2 s of panning,
wheel and writing on 20,000 strokes: no difference beyond that between two runs of the same build. `bench --matrix
--quick`: 148 cells, none slower. Memory: 42 to 43 MB for 20,000 strokes (2 % more than before) for each page opened with
the eraser or lasso chosen, also when it is only looked at. Speed goes before memory here; it is freed when the page or
the notebook is left.

Tests: `touches_find_the_same_strokes_while_they_are_made_ready` (random, against the complete index),
`the_first_touch_takes_in_only_the_strokes_near_it`, `a_tap_selects_the_stroke_drawn_last`,
`a_tap_selects_a_highlighter_only_without_other_ink`, `an_index_that_is_being_filled_keeps_its_room`,
`the_eraser_does_not_wait_for_the_strokes_of_a_page` (desktop), `firstTouch` and `strokesBesideInput` in
`web/test/budgets.js`.

### M19-11 Deleting a PDF page with thousands of ink blocks

Status: done (2026-12-24).

- Cause: the conflict tracker keeps the newest write to a page, and looked through the writers of all blocks left on it
  each time a block with that write went. Strokes moved in one operation are all written last, so every block did that.
  Redo did it on every page, as it deletes the newest block first, and opening such a log as well. Now the newest write
  is looked for once, after all deletes (`ConflictTracker::settle`, test `deleting_many_blocks_scans_the_page_once`:
  50 looks before, 1 now). The list of blocks for the canvas was also searched for each block.
- Before and after (`--example delete_bench`, ink blocks that were moved and moved back, beside 20,000 other strokes):
  1,000 blocks: delete 6.4 and 1.4 ms, undo 1.9 and 1.8, redo 5.2 and 0.9, open 38 and 30. 2,000 blocks: 18.5 and
  2.9 ms, 4.1 and 3.6, 15.0 and 2.0, 70 and 41. 8,000 blocks: 226 and 13 ms, 26 and 15, 173 and 9, 464 and 105.
  Not moved before, 2,000 blocks: delete 3.2 and 2.7 ms, redo 14.5 and 1.9. Single edits are level.
- Left: moving the ink and deleting the page redone in one batch still grows faster than the blocks (2,000: 20 ms).
  Hosts do not get there: a second step joins only if its estimate fits the frame, which is up to about 500 blocks.

Problem: deleting a PDF page takes longer than its ink blocks explain once their strokes were edited: 4.5 ms with 1,000
blocks and 13 ms with 2,000, against 1.3 and 3 ms when they were not. It runs on the UI thread, once per deletion.
Imported printouts have an ink block for each drawing.

Expected: the time grows with the number of blocks, whatever was done to them before.

Verify: a work count test, and the same deletion measured before and after with 1,000 and 2,000 blocks.

### M19-12 The lasso and a finger pan trail by a frame

Status: built, to be tried on the laptop (trace before, 2026-12-25: input to present 16.1/18.1/22.9 ms, of which 10 to
14.5 ms in GPUI and 1.2 in the canvas).

Expected: like pen ink, drawn from the window procedure.

Built (2026-12-25, `oxnote-desktop/src/pen.rs`, Windows host): the editor and the app still get every sample in order; the
window procedure works out the same line and the same view from the same samples.

- Lasso: the line is drawn with each sample, paced like ink. Not where the touch picks up the selection, nor while a lift
  waits for the app, as nobody knows the selection then; if the editor has no line, the drawn one goes.
- One finger: at most one frame for each the display shows, the app's next frame draws only what that one did not. Its
  frame loads tiles and images as before. Two fingers zoom with the app's frame as before.
- Text cursor, selection and lasso line are canvas strokes in page coordinates and move with the page; GPUI draws only the
  zoom badge and "Loading..." over the canvas, which stay with the window.
- `OXNOTE_DIRECT=0` is the way before, for a comparison.

### M19-13 Rare long holes without a frame

Status: open (laptop traces, 2026-12-25).

- 255 ms once when a highlighter stroke ended on a read-only page.
- 1.1 and 2.2 s without a frame while Undo was tapped very fast on the touchpad (6 and 9 undos waiting, all done in the one
  frame after it). OneNote freezes the pointer there, too. Not reproduced with injected clicks.
- Flaky low frame rate when scrolling after the window was open for a long time and switched between windows several times
  (user, 2026-12-25, Windows; no trace yet, user will record Ctrl+Shift+T when it recurs).

Done (2026-12-25):

- Trace: `messages`, `handler`, `handler_ms` (canvas window, GPUI window and the window GPUI runs its tasks in), `vsync_ms`,
  `refresh_ms`, `active`. The GPUI windows are watched only while a trace runs.
- Fixed: GPUI draws at most 30 frames a second in a window that is not the active one and in battery saver
  (`inactive_frame_interval`, `low_power_frame_interval`, both on by default), unless GPUI input changes something 60 times
  a second. That halves wheel glides, flings and page loads beside another window, which the wheel scrolls too, or on a
  low battery. Both are off now. Whether it is what the user saw is open.
- Undo taps keep to the 8 ms a frame has for commands (`undo_perf.rs`). It covers undoing and writing, not showing the
  result, and one large step is never split.

Not proven, for the next trace:

- Many `messages` in a hole without a long `handler_ms`: GPUI paints with `WM_PAINT`, which comes after all other messages.
  Few: Windows sent nothing, as in OneNote.
- `vsync_ms` far over `refresh_ms`: the compositor stood still. GPUI's frame thread waits for it with `DwmFlush` and, when
  that returns at once, sleeps for the refresh time it read at the start instead.
- `active` false while the window is in front: GPUI drops the activation if one arrives while it handles another.
- `refused` and `owed_ms` near 250 in every frame: the swap chain's tickets are lost (`src/tickets.rs`). One is given up
  when the surface has to be configured again after a ticket was taken.

Next: trace again.

### M19-14 A large page shows nothing until all of it is prepared

Status: open (2026-12-30). Hosts: all; on the web the page's only thread prepares, in steps (M19-9).

Measured (`ink_page`, 1920x1080, Intel iGPU, Vulkan, Linux): the page is prepared whole before its first frame: about 40 ms
for 2,000 strokes, 235 ms for 19,000. Showing it then takes 4 to 24 ms. A renderer that builds only what is in view shows the
same strokes after 13 to 16 ms and 63 ms.

Next: prepare what the first view needs, show it, then the rest in the background, and replace it without a visible change.
Before and after numbers for opening, the first scroll and memory. No frame may get longer when the rest arrives.

### M19-15 The first large ink upload while the view moves takes a frame of about 25 ms

Status: open (2026-12-30). Hosts: measured on Linux only (Intel iGPU, Vulkan); Windows, macOS and the web are to be measured.

Once per start, the first full upload budget (4 MB) that is sent while scrolling makes `queue.submit` take about 20 ms; later ones
stay under 7 ms of CPU time. Pipelines are not the cause: it stays with all of them warmed up. Likely the driver's first
allocation for a staging buffer of that size, not proven.

Next: prove the cause, then do that work before the first motion.

### M19-16 The notice "Loading..." stayed on a shown page

Status: done (2026-12-30). Desktop (Windows, Linux, macOS share the code); the web has a notice of its own and was not seen to keep it.

The notice is decided when the interface is built, the page arrives while it is painted, and nothing asked for another frame:
on a page without pictures it stayed until something else drew. The frame that shows the first page now asks for one more.
Test: `the_loading_notice_goes_when_the_page_shows`. Asking whether to show it copied the page in every frame of the
interface, loading or not (0.07 ms at 2,000 strokes, 0.22 ms at 20,000): now it only looks up the id.
