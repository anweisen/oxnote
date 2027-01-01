# M25 One interface for all platforms

Status: in progress (2026-12-30)
Spec: [design](../specs/2026-12-30-m25-one-interface-design.md), [list of decisions](../specs/2026-12-30-m25-decision-list.md)
Plan: [plan](../plans/2026-12-30-m25-one-interface.md) (each step adds its tasks when it starts)

The interface is defined once in Rust and looks and behaves the same on every platform and screen size, and no platform
gets slower for it. This milestone lays the base; the page list and the other surfaces follow in M26, after the user has
revised the look.

### M25-1 Measure what there is

Status: landed (2026-12-31), checks on real devices open (iPhone, Android, Windows, macOS, Safari). Type check of the web layer, layout tests of today's interface with its known errors, difficult
notebooks, counters, every control pressed once, and today's numbers. Nothing visible changes but five repairs below.
Known errors found: web 31 in the layout and 3 in the controls, desktop 36 and 6.

Pressing every control found five mistakes that are repaired (2026-12-31):

- Desktop: what was done on the sync or touch menu also reached the page below. A click on an entry left a dot of ink, the
  wheel scrolled the page and a pinch zoomed it. The menu only told the Windows canvas where it lies, not GPUI. All that
  lies over the page now goes through `lies_over`, which has to say whether it takes the pointer (the menus) or lets it
  through (hints, the zoom level and "Loading", which are only to read). Everything else (title bar, More, settings, sync
  panel, notices) is beside the page, not over it. Web: not affected, as a menu is an element of its own over the page; a
  test holds that.
- Web: a button of a notice pressed again while the notice faded out ended in a `TypeError`. The button keeps the focus
  for those 200 ms, so a second Enter was enough. Desktop: not affected, a notice there goes at once.
- Desktop: Enter or Space on the settings button while Settings is open closed it and opened it again: the window toggled
  it when the key went down, the button itself when it came up. The keys now work it as any other button. Web: not
  affected, Settings is a dialog over the button.
- Web: a result notice that was solved under the pointer set its timer again as the pointer left it. Four seconds later it
  took away a new notice about the same thing, or threw. Desktop: not affected, no timer hangs on the pointer there.
- Desktop: Enter or Space on a choice of the pen pressure took effect when the key went down, with each repeat, and once
  more when it came up, saving the settings each time. The same cause as with the settings button. Web: never twice,
  as the key does not reach the button, but it acts when the key goes down and a held Enter or Space chooses the same
  again; that goes with the shared choice (M25-4).

The other mistakes are in `known` of `crates/oxnote-editor/contracts/controls.json` and in M25-3, M25-4, M26-3 and M18-17.

### M25-2 Values

Status: done (2026-12-31). Crate `oxnote-ui`; colours, sizes, motion and icon paths once, CSS and icons of the web generated, a guard
against new values in the shells.

Done: the crate; the web's values and icons made from it at the build (`web/pkg/values.css`, `web/pkg/values.js`); the
desktop reads the same colours, icons, line, icon size and corners, so both have one dark theme; `cargo xtask values`
refuses a colour or an icon path in a shell that is not in its list of exceptions. Selected is `on` on `sel` on both, without
the desktop's line below it. An icon of 18 px instead of 17 does not make the bars of the desktop wider: the gap before a
name is 4 px, and a control without a name has 6 px beside its icon.
The size of a control for a finger is still 40 px on the web, not 44: with the layout plan (M25-3).

### M25-3 Layout plan

Status: open. Which regions, commands and overlays there are at which size is decided in Rust.

**Nothing squeezes the page any more** (task 11, 2027-01-01). `oxnote_ui::layout::plan` says for both hosts what is
beside the page, over it or closed:

- Up to and including 672 px the page list is a drawer over the page and a panel (Settings, Sync) fills the window.
  Above, the list is beside the page; a panel lies over the page up to 960 and is beside it from there.
- The commands keep their names above 1120 px, as before. An edge at 1120 itself made the web lay out the bar anew in
  the step from 1120 to 1160 (33 ms became 79), so the edge went back.
- Desktop: a notice is 48 px above the lower edge where it could reach the zoom, else 12. Web: not affected.
- Desktop, where the picture of the page is copied into the window (Linux, macOS): the page is not drawn while a panel
  hides all of it, but once when the panel goes. Before that, each step of the window with Settings open drew a page
  that nobody saw. Windows draws as before, not measured. Web: the browser keeps the canvas, no difference measured.
- The page cache of the canvas (`carry_over` in `oxnote-canvas/src/render.rs`, so on every platform) outlives a change
  of the size. A smaller target draws nothing of the page, a larger one the strip that comes into sight, in the same
  frame. Before that, the page was drawn whole at each step, and with the list over it, it is up to 248 px wider than it
  was beside the list: 4 ms more on the desktop from 600 to 640 px with 20,000 strokes. All of the page is still drawn
  when the view, the content or a picture in the kept part changes too, and when a light page grows: with few strokes,
  little text and no pictures that is up to 0.4 ms faster than the copy (`LIGHT_SHAPES`, `LIGHT_TEXT_PX`).

What it costs, main before the task against the branch, 5 rounds in turn (web with 20,000 strokes 3) on the same machine
and in the same way as [today's numbers](../../research/interface-baseline.md), median in ms (95 %):

| What | `one-page` before | after | `ink-20000` before | after |
|---|---:|---:|---:|---:|
| desktop, a sample of the pen | 23 (31) | 23 (31) | 23 (31) | 23 (31) |
| desktop, 600 to 640 | 7.9 (9.3) | 8.4 (9.9) | 15 (17) | 13 (16) |
| desktop, 640 to 600 | 15 (32) | 14 (26) | 23 (40) | 15 (31) |
| desktop, 640 to 680 | 8.1 (11) | 7.6 (8.7) | 16 (20) | 7.9 (10) |
| desktop, 680 to 640 | 15 (32) | 15 (25) | 26 (35) | 23 (32) |
| desktop, 1120 to 1160 | 11 (12) | 11 (13) | 26 (31) | 18 (22) |
| desktop, 1160 to 1120 | 18 (32) | 18 (36) | 31 (49) | 18 (28) |
| desktop, 600 to 640, Settings open | 7.8 (9.8) | 5.4 (6.2) | 15 (16) | 5.5 (7.6) |
| desktop, 640 to 680, Settings open | 8.5 (11) | 8.4 (9.9) | 15 (19) | 8.1 (11) |
| web, a sample of the pen | 23 (32) | 23 (33) | 23 (32) | 23 (32) |
| web, 640 to 680 | 32 (37) | 33 (42) | 235 (245) | 82 (88) |
| web, 680 to 640 | 22 (26) | 22 (26) | 272 (288) | 240 (261) |
| web, 1120 to 1160 | 32 (38) | 34 (40) | 385 (409) | 209 (220) |
| web, 1160 to 1120 | 34 (36) | 33 (35) | 373 (389) | 34 (39) |

No step of the sweep is slower beyond the distance of two equal builds, on either host and page, with nothing, the menu
or Settings open; one is unclear (web, `one-page`, menu open, 640 to 680: the median is 51 and 51, the 95 % of 10 values
56 and 62). The steps between 600 and 680 px were measured once more on the desktop with 96 values each: 600 to 640 is
8.3 and 8.3 on `one-page`, 15 and 14 on `ink-20000`; the other three are equal or faster. Scrolling the list with 30,000
pages, which none of this touches, was measured before the change of the page cache: web 89 and 86, desktop 12 and 12.
The canvas benchmark (`--matrix --quick --against` the canvas before the change of the page cache: large pages, pen,
scrolling, zoom) has none of its 195 cells slower.

Open from this task:

- Windows: nothing of it was run there, neither the look nor the speed, nor the page cache that outlives a new size.
- The edge of the page list is 5 px wide and only for the mouse (with the page list, task 13).
- `plan.commands` and `plan.tools` are not read by the hosts yet, and the desktop has its own edge for "More" (task 12).

Also decided once here, in the shared crate, not repaired per host before (found 2026-12-31 by pressing every control on
both hosts; "keys" means Enter or Space on the control):

- **Focus after the page list opens** (its button in the title bar). Desktop: stays on the button after keys, goes to the
  page after a click. Web: goes to the open page in the list.
- **Focus after the sync panel opens** by "Show details". Desktop: goes back to the sync button after keys. Web: goes to
  the close button of the panel.
- **Focus after a press on a section** (or its arrow) in the page list. Desktop: goes to the page, while a press on a page
  row leaves it in the list. Web: stays in the list for both; only the section that stays on top while the list scrolls
  leaves it on the page. The desktop has no such line.
- **Focus after the settings button closes Settings.** Desktop: a click leaves it on that button, which no other button
  does. Web: the question does not come up, Settings is a dialog over the button.
- **Focus after Save by keys.** Web: the button is off once all is saved, and the focus is lost with it. Desktop: there is
  no Save button, and Ctrl+S leaves the focus where it is.
- **Controls that keys do not reach.** Desktop: the window buttons (the system has keys for them), the arrow of a section
  (Left and Right on the row do it), the sync button while its menu is open (Escape closes it). Web: the arrow of a
  section (as above), "+" on a row (its menu does it), the section on top of the list and its "+" (they repeat a row), the
  sync button while its menu is open (Escape), and Space on the licence link, which scrolls as on any page. To decide:
  whether that is the rule everywhere.
- **Tab while Settings is open.** Desktop: goes on to the rest of the window, Settings is a panel in it. Web: stays inside,
  Settings is a dialog.
- **Deep pages in a narrow list.** Desktop: each level moves the row in, in a window of 320 px nothing but 4 px is left of
  the ninth. Web: the row keeps room for its title.

### M25-4 Simple components and gallery

Status: open. Button, toggle, choice, tooltip, menu, card, notice; tool bar and title bar are built from them.

Decided once here as well:

- **Undo and Redo with nothing to undo or redo.** Desktop and web: both buttons look, press and take Tab as always and do
  nothing. The menu of the page on the web does show them as off.

### M25-5 Field, list row, dialog

Status: open. The desktop gets a text field with input methods; a sample list works in the gallery.
