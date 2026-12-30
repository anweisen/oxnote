# M20 Motion, hover and right click

Rules for every control on every platform, approved by the user on prototypes (2026-12-30). Read before you add or change
an animation, an icon, a tooltip or a context menu. New controls follow them without asking; a rule changes only with the
user, and then here.

## Motion

The more often something happens, the less it moves.

| What | Time | Curve |
|---|---|---|
| Press of a button (its icon shrinks to 0.92) | 120 ms | out |
| Switching by a click: toggle, selected tool, colours | 180 ms | `ease` for colours, out for shapes |
| Menu or small card opens (from 0.97, from the side of its button) | 150 ms | out |
| First tooltip, after a wait of 400 ms | 125 ms | out |
| Next tooltip within 300 ms | none, no wait | |
| Ctrl+S confirms: one press of the sync icon to 0.86 | 200 ms | ease-in-out |
| Anything else done by a key | none | |
| A state changes by itself (sync icon) | 600 ms | below |

"Out" is `cubic-bezier(.23, 1, .32, 1)`. The values exist once and every platform takes them from there, like the look of
tooltips from `oxnote_editor::hint`.

- A change that interrupts another one starts from what is on screen. Nothing jumps, nothing queues.
- Reduced motion shows the result at once.
- Nothing moves while a state stays, and nothing starts during a stroke: a cue that comes then is dropped.

### An icon that changes by itself

One icon turns into the next, always in the same way:

1. **The frame** stays if both icons have the same one. Otherwise the old one goes and the new one comes at the same time
   (scale 0.72, blur 1.5 px, opacity), so that the eye sees one thing that changes. The colour changes along with it.
2. **The old sign turns away**: a quarter turn, round ones (clock hands, arrow in a circle) 270 degrees, to scale 0.8. It
   fades in the second half and is gone after 300 ms.
3. **The new sign is drawn like a stroke of a pen**, from 240 ms on, from where a pen would start.

An icon without a frame (a change was replaced) is drawn as a whole in order: stem from 180 ms for 170 ms, both arms from
290 ms for 190 ms, arrowheads from 420 ms to the end, curve `cubic-bezier(.3, 0, .3, 1)`. Drawn all at once, short lines
are finished far too early.

An icon that changes by a click (touch switch) only blends as in step 1, in 180 ms. What stays the same, the finger, does
not move.

## Icons

24 units wide, shown at 18 px, line 1.7, round ends and corners, no fill; the same optical size as their neighbours, also
in menus. A selected toggle looks like a selected tool.

| State | Frame | Sign |
|---|---|---|
| Up to date | circle `M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0` | `M7.5 12.5l3 3 6-6.5` |
| Waiting for files | the same circle | `M12 7v5l3.5 2.5` |
| Saved on this device, not in the folder yet | `M11 19H2V5h7l3 3h9v2` | `M15 20.3a4 4 0 1 0-.7-3.8M14 13v3.5h3.5` |
| Only in this browser | `M3 4h18v16H3z` | `M3 9h18M9 14.5h6` |
| A change was replaced | none: `M12 21v-7` | `M12 14L4 4.5M12 14l8-9.5M4 4.5V10M4 4.5h5.5M20 4.5V10M20 4.5h-5.5` |
| Some files cannot be read | `M12 4L2.5 20h19z` | `M12 10v5M12 17.5v.1` |
| Editing is paused | `M8.5 3h7L21 8.5v7L15.5 21h-7L3 15.5v-7z` | `M10 9v6M14 9v6` |
| View only | `M4 10.5h16V21H4z` | `M7.5 10.5V7.5a4.5 4.5 0 0 1 9 0v3M12 14.5v2.5` |

Touch switch, finger `M10 16v-6a2 2 0 0 1 4 0v4l4 1q2 .6 1.4 3l-1 4h-7l-4.5-6q0-2.5 2.6-1z` with a sign above it:

| Mode | Sign |
|---|---|
| Draw (the selected look) | `M2.5 7C4 1.5 6.5 1.5 7 4s2.5 3 4 0 4-2 4.5 0 2.5 2 5.5-1.5` |
| Move the page | `M3 5h18M6 2L3 5l3 3M18 2l3 3-3 3` |
| Automatic (menu only) | `M6.2 12a6.5 6.5 0 1 1 11.6 0` |

## When the notebook is saved

The shared resolver in `oxnote-store` receives the host's write facts (whether edits are not written yet and since
when, whether the last write failed, whether there is no folder to write to, and write access) and decides the sync
state and wording.

- Only confirm a save (`Ctrl+S`) or say "Up to date" / "Your changes are saved" when every edit up to the current
  revision has been written to the notebook's folder.
- Edits not yet written change the words immediately ("Not saved yet" / "Your latest changes are not in the notebook's
  folder yet.") while keeping the resting glyph for the first second. After one second they show the clock (`Waiting`);
  on the web until M24 the advice adds "Save them with Ctrl+S." using the platform's key text.
- Use a single deadline timer from the first outstanding edit and cancel it once written; no timer or wake-up runs
  while everything is written, and none per stroke beyond that one pending timeout.
- A failed write shows the clock immediately with "Not saved yet", the failure reason and "Try again now".
- An editable notebook opened without a folder shows the clock with "Not saved yet" and "This notebook was opened
  without a folder, so your changes last only until you close it." Neither case implies a durable local copy (M24).
- View only, paused access, unreadable files and unseen lost edits stay above unsaved writes in the priority order.
  German uses the same short tone. Keep the pending reason in details when another warning wins.

## Hover and right click

- **Hover: what is this, or what state is it in?** A few words and the key. No explanation, no advice, and nothing that is
  only there, for touch has no hover. Always our own tooltip.
- **Right click or a long press (500 ms): what does it mean, what can I do?** A state gets its name, one or two sentences
  anyone understands and what to do; a setting gets its choices with a tick and "Open in Settings"; then the actions.
- A control that has nothing to switch (sync icon) opens the same on a click.
- Every control with a setting of its own has this menu: touch, pen, pencil, highlighter, place of the tool bar, theme.
- An entry whose name does not explain itself gets a second, quieter line ("Automatic", "Draws until you use a pen"). No
  dots or dashes between name and explanation, and no second line where the name is enough.
