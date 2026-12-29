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

Status: open (2026-12-28, found in review, older than M20; not seen by a user).

Moving a selection over several ink layers writes one log line for each layer. If the machine stops between them, only
the first layers are moved after the next open. Nothing is lost. Idea: one line for the whole move, as page and section
commands have since folder format 7 (`Op::TreeEdits`).

Also undo (review 2026-12-29): an undo that moves several strokes writes one line per operation, so a disk that fails
between them leaves some strokes back and others not, on every device. A step of several operations has to count for
every reader only when all of it is there; the simplest form is one line per step. That changes the folder format, so it
is cheapest before real notebooks exist. Verify: cut the file at every byte of a move, an undo and a redo of strokes,
text and blocks; time of a pen lift and of an undo of 5,000 strokes before and after.

### M20-10 Theme follows the system

Status: in progress (user 2026-12-29; web done, desktop open).

The theme setting gets a third choice, Auto, which is the default: it follows the system's light or dark setting, also
when that changes while the app runs. Whoever chose a theme before keeps it. Web and desktop.

### M20-11 Smooth canvas in the battery saver of iPhones

Status: in progress (user 2026-12-29).

Browsers of iOS halve the page's frame rate in battery saver. While they do, a worker gives the beat and shows the
pictures the page draws. Everywhere else nothing changes. Measured on a phone at 60 frames per second.
