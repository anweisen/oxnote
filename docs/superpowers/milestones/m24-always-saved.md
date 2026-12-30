# M24 Always saved

Status: open (user 2026-12-30). Before the design of the interface is final (M20): it decides which controls exist.
Spec: none yet. Plan: none.

Goal: nobody ever has to save, and closing the window or the tab loses nothing, on every platform.

Today:

- Desktop: a stroke is appended to this device's log when the pen lifts, typed text after a pause of 0.5 s. Closing
  writes the rest. The log is forced to the disk only when a session or a segment ends, so after a power cut the last
  changes can be missing. If the folder cannot be written (gone, full disk), closing asks.
- Web: edits stay in the memory of the tab until Save, and Save needs a picked folder, which only Chromium has.
  Elsewhere, and for a notebook that was dropped, nothing is ever kept. A tab the system ends takes the edits with it.

### M24-1 The web viewer keeps every change in the browser

Status: open.

Each change goes to a journal in the browser's private storage (OPFS, appended in place by a worker with a sync access
handle, so no file is copied and the page does not wait), and a notebook without a folder is kept there as a whole. The
next start brings everything back, after a crash or an ended tab too. To settle in the spec: when typed text goes there,
two tabs, quota, private windows, what happens to the journal of a notebook that has moved on elsewhere, and which
browsers need another way. The browser may delete this storage, Safari above all (persistent storage is asked for; an
app on the home screen is treated better): told to the user where it applies, together with M24-3.

### M24-2 The web viewer writes the folder by itself

Status: open.

With a picked folder, changes are written after a short pause, when the tab is hidden and before another notebook opens.
A write replaces a whole segment of up to 4 MB, so not after each stroke: the journal is what makes each stroke safe. The
folder is remembered (its handle in IndexedDB); where the browser asks again for access, writing on goes with one click.

### M24-3 No save button

Status: open. After M24-1 and M24-2.

- The button goes, on the web too. Ctrl+S stays: it writes at once and the sync icon confirms it.
- A notebook that is only in the browser gets a different offer: keep it in a folder, or where the browser has no
  folders, export a copy. That is about the place, not about saving.
- Normal saving is silent. The sync icon (M20-12) tells when a change cannot reach its folder yet or is only in this
  browser. No question when closing, unless a change is really nowhere but in memory.

### M24-4 Desktop: a power cut and a missing folder lose nothing

Status: open.

The log is forced to the disk in the background soon after a change, never on the input path. What cannot be written to
the folder goes to a journal beside the settings and is stored in order at the next chance, so closing never asks.

### M24-5 Proof

Status: open.

Ending the app or the tab at any moment, a full disk, a folder that goes away and refused access: every finished stroke
and all text up to the last pause is there again, once. Input delay, frame rate, page start and the amount written to
the disk are measured before and after.
