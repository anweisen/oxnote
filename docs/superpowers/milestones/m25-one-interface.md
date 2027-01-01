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

The other mistakes are in M25-3, M25-4, M26-3 and M18-17.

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

Where the focus goes (done; the rule is `oxnote-ui/src/focus.rs`, its cases `contracts/focus.json`; web and desktop follow
it, the same mistakes on both had been found by pressing every control):

- What opens by keys takes the focus (the open page's row, the first control of the panel), what opens by a click leaves
  it on the page. A menu and Settings take it either way, as they take all keys.
- What closes gives it back to the control that opened it after keys, to the page after a click. A menu that came up at a
  place gives it back to what had it.
- A press in the page list leaves it in the list. An open text box keeps it.
- A page chosen in the list that lies over the page, by a click, Enter or Space, closes the list and takes the focus.
  Escape chooses none: the focus goes back to the button of the list. Beside the page the list stays and keeps the focus.
- A control that turns off or goes away gives it to the page, on the web too, where nothing had it then.
- Tab comes to every control but those whose work a key does already: the arrow of a section (Left and Right on its row),
  "+" on a row (its menu), the section on top of the list and its "+" (they repeat a row), the sync button while its menu
  is open (Escape), the window buttons (the system has keys). Space on the licence link scrolls, as on any page.
- Tab stays inside what covers the whole window or is a dialog: always in Settings on the web, on the desktop where the
  panel leaves nothing of the window beside it.
- The sync panel of the desktop has a button to close it, as the web's has.

Speed of the pen with it (web and desktop, a page with few strokes and one with 20,000, before and after interleaved):
no difference is left. A sample of the pen takes 22 ms on the web and 23 ms on the desktop, as before. Undo turning on
with a stroke had cost the web two things, both repaired:

- The picture of the stroke waited for the button to be painted anew: 14 ms more for the first stroke to undo (20 to
  35 ms). After a lift the buttons now change in the frame after the stroke's.
- Their fading by opacity made the next picture with a change in the header slower: 35 to 42 ms, for one lift after Undo
  had turned on, with the processor slowed 6 times. They are faded by colour now and look the same.

| The pen is lifted, median ms before / after | web, few strokes | web, 20,000 | desktop, few strokes | desktop, 20,000 |
| --- | ---: | ---: | ---: | ---: |
| any stroke | 27 / 30 | 429 / 429 | 20 / 19 | 29 / 29 |
| the first stroke to undo | 21 / 21 | 413 / 418 | 16 / 16 | 34 / 33 |
| any stroke, processor slowed 6 times | 33 / 33 | 468 / 460 | | |
| the first to undo, slowed 6 times | 21 / 22 | 453 / 449 | | |

All of these are within the distance of two equal builds (up to 6 ms with few strokes, 21 ms with 20,000). Unclear: 0.3 ms
more work for the first stroke to undo on the web at full speed, where equal builds are 0.2 ms apart.

Still to decide once here:

- **Deep pages in a narrow list.** Desktop: each level moves the row in, in a window of 320 px nothing but 4 px is left of
  the ninth. Web: the row keeps room for its title.

### M25-4 Simple components and gallery

Status: open. Button, toggle, choice, tooltip, menu, card, notice; tool bar and title bar are built from them.

Done: Undo and Redo are off, on desktop and web, while there is nothing to undo or redo.

### M25-5 Field, list row, dialog

Status: open. The desktop gets a text field with input methods; a sample list works in the gallery.
