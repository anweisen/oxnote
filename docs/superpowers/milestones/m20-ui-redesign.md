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

Status: open (user 2026-12-30). A prototype with every state comes first.

The button in the title bar has no text any more, on every platform and at every width: each state has its own icon, and
the change from one state to the next is animated in a way that fits it (a file arrived, all is well again, an edit was
lost). The words stay in the tooltip, the accessible name and the panel. This settles "Sync" or "Synchronisierung" for
the button, and its width never changes, so the canvas below never moves.

- One rule in `oxnote-store` turns a `SyncStatus` into the state; web (`problems > 0`) and desktop (`SyncButton::of`)
  each have their own now. Candidates: in sync, waiting for files that are still arriving, edits lost, something cannot
  be read, edits paused, read-only import.
- Only what oxnote knows: another program carries the files, so no icon says that something was uploaded.
- States differ in shape, not only in colour. Reduced motion shows the new icon at once.
- An animation runs once per change and ends; nothing repaints while the state stays, and none starts during a stroke.
  Frame rate and input delay before and after.

The icon also tells when a change is kept only in this browser or cannot reach its folder yet (M24-3).

Web, Windows, Linux and macOS together; the iPad shell (M7) takes the same states.

Decided with the user on the first prototype (2026-12-30):

- The icons describe their states well. They keep line width, size and corners of the other icons.
- One icon turns seamlessly into the next, no morphing of pixels or lines. Every change follows the pattern of the one to
  "up to date": the frame stays, or blends into the new one; the old sign turns away; the new sign is drawn like a
  stroke of a pen. 0.6 s.
- A click and a right click say in words anyone understands what the state means and what to do, and offer that action.
- Every one of these controls and entries uses our own tooltip, never the browser's or the system's.

### M20-13 The switch for what a finger does shows it as a picture

Status: open (user 2026-12-30). Prototype together with M20-12.

"Touch: draw" and "Touch: pan" in the tool bar become an icon without text that shows at a glance which of the two is
on, with a transition between them. The words stay in the tooltip and the accessible name. Web and desktop.

Decided on the first prototype (2026-12-30): a toggle whose icon stays in its place and changes, not two positions side by
side. A right click, or a long press on touch, opens the choices of the setting and the way to it in Settings. The same
holds for every control that has a setting of its own: pen, pencil, highlighter, the place of the tool bar, theme.

Second prototype (2026-12-30): the finger stays in the icon, the sign above it changes. Drawing is the selected state and
looks like any selected tool; Automatic has an icon as tall as the others and a second, quieter line that explains it.

For all controls:

- A click answers in 180 ms at most (press 120 ms, menus 150 ms, tooltips 125 ms, the next tooltip at once). Only what
  changes by itself may take longer. Something done by a key does not animate, except a short press of the icon for
  Ctrl+S.
- Hover says what it is or what state it is in, in a few words, with its key. No explanation, no advice, nothing that is
  only there: touch has no hover.
- A right click or long press says what can be done: the choices, the actions, the way to Settings, and for a state what
  it means.
