# M20 UI redesign

Status: in progress (started 2026-12-28).

Spec: [UI redesign](../specs/2026-12-28-m20-ui-redesign-design.md).
Plan: [UI redesign](../plans/2026-12-28-m20-ui-redesign.md).

Goal: give writing as much room as possible. Make tools easy to reach with a pen and keep notebook navigation,
settings and sync readable in both light and dark themes. Cover desktop and web. Keep page rendering unchanged.

### M20-1 Choose the layout and component approach

Status: done (2026-12-28). Outline with Noto Sans. Stay on current GPUI for this milestone. The widget trial
introduced window-wide Tab handling and dependencies outside the license policy. M11-7 remains independent.

Compare two working shell prototypes at wide and narrow widths, including real labels, long titles, empty states
and both themes. Compare type at actual control sizes. Try GPUI Kit alongside the M11-7 dependency change in
isolation. Verify that controls integrate with the desktop host and record compatibility and performance before
adoption.

### M20-2 Shared visual rules and appearance

Status: in progress.

Define colors by role, type, spacing, focus, motion and control states for both shells. Let users switch themes
without changing notebook data or document colors. Check contrast, scaling, keyboard use and persistence after restart.

### M20-3 Integrated desktop title bar

Status: in progress. Native caption behavior still needs platform checks.

Combine the title and app actions in one row. Preserve drag space, resizing and platform double-click behavior.
Check that controls never drag the window. Verify caption buttons, system menu and Snap Layouts on Windows,
traffic lights and full screen on macOS, and window manager behavior on Linux. Measure usable page height.

### M20-4 Notebook navigation and tools

Status: in progress.

Display nested sections, pages and subpages. Let users dock writing tools at the top, left or right.
Rework page selection, tool groups, pen presets and overflow. Test long names, narrow windows,
keyboard navigation, touch and pen access, and switching tools without unintended marks.

### M20-5 Panels and feedback

Status: in progress.

Cover settings, sync, dialogs, loading, errors, empty and read-only states. Check focus return, dismissal,
recovery actions and Windows overlay cutouts. Verify that a visible panel never passes input to the page underneath.

### M20-6 Web and desktop verification

Status: in progress. At 1280 × 800 with navigation open, the Linux desktop page area grew from
1000 × 724 to 1040 × 724. The test used server decorations.

Exercise the browser and desktop flows in both themes. Keep browser window controls native. Check screenshots,
control bounds, accessibility and platform behavior. Compare small and large page performance per M19, including
input latency and frames during shell interactions. Require independent review before closing.

### M20-7 Second round after the preview

Status: in progress (user feedback 2026-12-28).

Compact page tree with filter, page and section commands, Settings as a modal with search, no status bar, canvas
scroll bars, plain selection, neutral dark colours and own context menus. Spec: second round. Web first, then desktop.

### M20-8 No input is lost while edits pause or a write fails

Status: done (2026-12-29). Found in the reviews of M20-7, parts of it older than M20.

A stroke, an erase, a move or text that cannot be stored (the folder is away or not this notebook, no write access, a
full disk) is held in one queue, stays visible and is stored in order once that is possible. What ends because another
device deleted its page or box is told. A random test compares sessions with and without such trouble. Rules:
[M4](../specs/2026-12-04-m4-editor-design.md), [M2](../specs/2026-12-04-m2-store-design.md).

### M20-9 A crash in the middle of moving a selection can leave half of it moved

Status: done (2026-12-29). Found in review, older than M20; not seen by a user. Folder format 8, snapshot format 20.

A step wrote a line of the log for each of its operations, so a file that ended between them held half of it, for every
device. Cutting the file at every byte found 28 kinds of steps: moving, deleting or erasing over several layers, mixed
selections, the first stroke of a page, inserting, replacing and deleting PDF pages, and undo and redo of these.

Now a step is one line, whatever is in it; one with a single operation is written as before. `Op::TreeEdits` of format 7
is gone, page and section commands use the same. Rules and what is still several lines (a running erase gesture):
[M2, "Steps of several operations"](../specs/2026-12-04-m2-store-design.md). Tests: `whole_steps.rs` in `oxnote-editor`.

Measured against 38a53cf, builds in turn (`--example step_bench`, best of 5 to 30 runs, ms):

| | before | after |
|---|---|---|
| pen lift, 50 / 5,000 strokes on the page | 0.0118 / 0.0095 | 0.0098 / 0.0096 |
| 5,000 strokes in three layers: move / undo / redo | 24.2 / 13.5 / 12.7 | 24.1 / 13.2 / 12.7 |
| delete / undo | 1.95 / 11.8 | 1.83 / 11.3 |
| 5,000 blocks of one stroke: move / undo / redo | 29.9 / 20.1 / 20.3 | 30.0 / 21.2 / 20.1 |
| delete / undo | 8.6 / 19.3 | 8.5 / 18.8 |
| log of that move / delete | 5.09 / 0.82 MB | 4.91 / 0.64 MB |
| open, log of 374 MB | 2,520 | 1,517 |
| open, 20,000 blocks moved and deleted, 88 / 85 MB | 633 | 418 |
| open, 2,000 texts with 40,000 commits | 86 | 73 |

The review added: a skipped operation is told at every start and is a sync problem (before, only until the first
snapshot, also for a single unknown operation), and a text update that cannot be decoded is skipped with its step and
told. Checking each update took 4 % more at open; reading base64 with a table and without a copy more than pays for it,
for ink too.

Also from the review: a text box whose words were in a segment that had not arrived looked empty, and clicking into it
and leaving deleted it, words included. Now leaving deletes a box only if this user made or emptied it in this visit
([M4](../specs/2026-12-04-m4-editor-design.md), "Text").

### M20-10 Theme follows the system

Status: in progress (user 2026-12-29; web done, desktop open).

The theme setting gets a third choice, Auto, which is the default: it follows the system's light or dark setting, also
when that changes while the app runs. Whoever chose a theme before keeps it. Web and desktop.

### M20-11 Smooth canvas in the battery saver of iPhones

Status: built 2026-12-29, last check on a phone open.

Browsers of iOS halve the page's frame rate in battery saver. While they do, a worker gives the beat and shows the
pictures the page draws. Everywhere else nothing changes. Measured on a phone at 60 frames per second.
A canvas that is lost or stands still is replaced since 2026-12-29, with WebGPU and WebGL2; before, the next upload to a
lost WebGPU device ended the viewer.
Design, switch rules and tests: `docs/superpowers/specs/2026-12-04-m8-web-design.md`.

### M20-12 The sync button is an icon that shows the state

Status: in progress (built 2026-12-30; web and Linux desktop verified; Windows cross-checked; macOS and real Windows
hardware checks pending; Linux/macOS reduced motion open below; M24 states `on_device` and `browser_only` stay unwired
until M24-3 can prove them; iPad shell open in M7).

The button in the title bar has no text any more, on every platform and at every width: each state has its own icon, and
the change from one state to the next is animated in a way that fits it (a file arrived, all is well again, an edit was
lost). The words stay in the tooltip, the accessible name and the panel. This settles "Sync" or "Synchronisierung" for
the button, and its width never changes, so the canvas below never moves.

- One rule in `oxnote-store` (`SyncState::resolve`, `WriteState`, `WriteTracker`) turns a `SyncStatus` and host
  write/access facts into the state in strict priority order: `ReadOnly`, `Paused`, `OnDevice`, `ReadError`,
  `LostEdits`, `Waiting`, `BrowserOnly`, `InSync`. "Up to date" and Ctrl+S confirmation only apply when every edit up to
  now reached the folder; unsaved edits change the words immediately ("Not saved yet") and show the clock after 1 s (or
  immediately on a failed write with its reason and Retry, or when opened without a folder), and details keep naming a
  pending or failed write even when another warning wins.
- Unbounded `ConflictId`s track lost edits (`SNAPSHOT_FORMAT = 22`; `FOLDER_FORMAT` unchanged), cached in
  `ConflictTracker` (`OnceLock<Arc<Vec<ConflictId>>>`) and `SeenConflicts` until conflicts change, with compact status
  reads when the sync panel is closed. "Mark as seen" is bound to the conflicts actually presented when the card or
  panel opened, merges per notebook under a lock (`seen-conflicts/<notebook>.json` with `.lock` on desktop;
  `oxnote-seen-conflicts/<notebook>` under Web Locks on web, or separate append keys compacted on the next open or mark
  without Web Locks), treats corrupt values as empty and replaces them on mark while still surfacing I/O and quota
  failures, drops unreported IDs on mark only when nothing is missing or unreadable, and lifts back to `LostEdits`
  whenever a new unseen conflict arrives.
- Shared 24-unit icon paths, motion timings and curves, and card/menu action lists live in `oxnote-editor`
  (`icons.rs`, `motion.rs`, `menus.rs`), consumed via `glyph_manifest()` on web and flattened directly from the shared
  path strings on desktop; English and German texts live in `oxnote-i18n` (`format::sync_copy`).
- Only what oxnote knows: another program carries the files, so no icon says that something was uploaded.
- States differ in shape, not only in colour. Reduced motion shows the new icon at once. Interrupted morphs continue
  from the visible strokes; hidden tabs and suppressed cues commit the final state silently.
- An animation runs once per change and ends; nothing repaints while the state stays, and none starts during a stroke.
  Buttons animate the 120 ms icon press to 0.92, cards open with the 0.97 scale and full keyboard navigation (Shift+F10 /
  ContextMenu, arrows, Home/End, Escape/Tab, focus return), and Ctrl+S triggers the 200 ms confirmation press on both
  web and desktop (`Action::Save` enabled on every host) when the state and write durability allow it.
- Desktop note: GPUI `Svg` has no Gaussian blur filter, so the 1.5 px blur of the web spec is omitted on desktop in
  favour of the same scale and opacity crossfade plus `PathBuilder::stroke` draw-in.
- Interleaved measurements (`d1980b90` -> `5c3cacd3`):
  - Web static assets (excl. tests): 307,258 -> 326,159 B raw (+18.9 KB), 90,938 -> 96,350 B gzip (+5.4 KB); wasm
    14,815,358 B. Zero layout reads during `pointermove` (0). Interleaved `beat` (2 rounds): switch to direct
    25.7/24.8 ms vs 28.0/26.3 ms, switch to worker 27.4/31.2 ms vs 30.2/28.1 ms, worker frames in step 59/59 vs 56/58,
    zero worker wake-ups when idle.
  - Desktop Linux Xvfb (2 rounds): small page `frame_p50` 17.9/18.1 ms vs 17.7/17.6 ms (with sync change 18.0/17.7 ms),
    large page `frame_p50` 18.1/18.3 ms vs 18.1/18.1 ms (with sync change 17.9/18.5 ms), large page `input_p50`
    33.5/33.7 ms vs 23.0/30.4 ms (with sync change 32.9/33.6 ms), idle refreshes 0 on every run.
- Open (Linux and macOS reduced motion): `oxnote-desktop` wires `gpui::App::reduce_motion()` alongside Windows
  `SPI_GETCLIENTAREAANIMATION`, but pinned GPUI (`zed-industries/zed@2b74b9c`) defaults `App::reduce_motion` to `false`
  (`crates/gpui/src/app.rs:1180,1519-1530`) and no platform backend populates it (see M20-13 below).

Platforms: Web (done), Linux (done except OS reduced motion below), Windows (done in shared GPUI shell, cross-checked
via `win.sh`, real hardware check open), macOS (done in shared GPUI shell except OS reduced motion below, real hardware
build/check open), iPad shell (open in M7, shares `SyncState`, icons, motion, menus and texts).

Icons, texts of hover and menu, and the one pattern all changes follow: [Motion, hover and right click](../specs/2026-12-30-m20-motion-and-hints-design.md).

### M20-13 The switch for what a finger does shows it as a picture

Status: in progress (built 2026-12-30; web and Windows shared GPUI path done; Linux/macOS native touch/pen input and
reduced motion open below; real Windows and macOS hardware checks pending; iPad shell open in M7).

"Touch: draw" and "Touch: pan" in the tool bar become a 32 x 32 icon toggle without text, separated from the tool group
by a hairline, showing at a glance which of the two is on (wave for draw, double arrow for pan, finger still across the
180 ms sign blend, reversed from visible opacity on interruption). The words stay in the tooltip and the accessible
name. Left click or tap toggles draw/pan via shared `TouchRouter::toggled_touch`; right click, a 500 ms touch press or
the ContextMenu key opens the shared mode menu (`Auto`, `Always draw`, `Always pan`, `Open in Settings...`) with radio
selection, keyboard navigation and focus return without also toggling on long press.

- Open (Linux and macOS touch/pen input and reduced motion in pinned GPUI `zed-industries/zed@2b74b9c`):
  - `oxnote-desktop` wires `gpui::Window::last_input_was_touch()` (`crates/gpui/src/window.rs:4093-4095,6542`) for
    pointer modality (`pointed_by`) and `gpui::App::reduce_motion()` (`crates/gpui/src/app.rs:1519-1520`) for motion
    suppression, but pinned GPUI only emits `PlatformInput::Touch` on iOS (`crates/gpui_ios/src/ios/window.rs:547`) and
    web (`crates/gpui_web/src/events.rs:272,345,461,595`), never on Linux or macOS:
    - **Linux Wayland:** `crates/gpui_linux/src/linux/wayland/client.rs:1976-2029` handles only
      `wl_seat::Capability::Keyboard` and `wl_seat::Capability::Pointer`, never `wl_seat::Capability::Touch`
      (`wl_touch`) or `zwp_tablet_manager_v2`.
    - **Linux X11:** `crates/gpui_linux/src/linux/x11/window.rs:723-736` selects only `XIEventMask::MOTION`,
      `BUTTON_PRESS`, `BUTTON_RELEASE`, `ENTER`, `LEAVE` and pinch gestures (no `XI_Touch*`), and
      `crates/gpui_linux/src/linux/x11/client.rs:1239-1350` emits only mouse and scroll events.
    - **macOS:** `crates/gpui_macos/src/events.rs:130-325` translates only keyboard, mouse, pressure, swipe, pinch and
      scroll `NSEvent`s, never `TabletPoint`/`TabletProximity` or `NSTouch`.
  - Consequently `ReadbackHost` (`crates/oxnote-desktop/src/host/readback.rs:28-38`) has no native pen/touch input on
    Linux or macOS (the touch switch stays hidden there unless `OXNOTE_PEN_INPUT=1` is set for tests, and touch long
    press / hover suppression cannot distinguish fingers from a mouse).
  - **Linux and macOS reduced motion:** `crates/gpui/src/app.rs:1180,1519-1530` initializes `App::reduce_motion` to
    `false` and never reads the OS setting on any desktop backend: Linux
    `crates/gpui_linux/src/linux/xdg_desktop_portal.rs:13-22,49-125` reads only color scheme, cursor theme/size, button
    layout and text scale (not `enable-animations` or portal reduced motion), and macOS
    `crates/gpui_macos/src/platform.rs` / `window.rs` never query
    `NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion`. Native Linux/macOS touch/pen input and OS
    reduced-motion detection remain open.

Platforms: Web (done), Windows (done in shared GPUI shell with Win32 `GetMessageExtraInfo` and
`SPI_GETCLIENTAREAANIMATION`, cross-checked via `win.sh`, real hardware check open), Linux (shared GPUI shell wired to
GPUI's `last_input_was_touch` / `reduce_motion`, native touch/pen and OS reduced motion open above), macOS (same as
Linux, real hardware build/check open), iPad shell (open in M7, shares icons, motion, menus and texts).

All controls follow the same rules: [Motion, hover and right click](../specs/2026-12-30-m20-motion-and-hints-design.md).
