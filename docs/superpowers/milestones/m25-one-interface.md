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

Status: done (2027-01-02), checks on real devices open (Windows, macOS, iPhone, Android). Which regions, commands and
overlays there are at which size is decided in Rust.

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
or Settings open. One was unclear (web, `one-page`, menu open, 640 to 680) and is not with 240 values for each build:
median 41 and 41, 95 % 55 and 56. The steps between 600 and 680 px were measured once more on the desktop with 96 values
each: 600 to 640 is 8.3 and 8.3 on `one-page`, 15 and 14 on `ink-20000`; the other three are equal or faster. Scrolling
the list with 30,000 pages, which none of this touches, was measured before the change of the page cache: web 89 and 86,
desktop 12 and 12. The canvas benchmark (`--matrix --against` the canvas before the change of the page cache: pen,
scrolling, zoom) has no cell slower, neither of the 195 of the large pages nor of the 195 of the small ones.

Open from this task:

- Desktop, Settings open, 640 to 680 px: the main thread works 0.3 to 0.8 ms longer (2.9 to 3.7 ms with 20,000
  strokes). Each run alone is hardly beyond its noise, but all seven, on both pages, lean one way. The picture comes
  no later, with 20,000 strokes 6 ms sooner. Not looked into: the page, hidden at 640, comes back in this step.
- Windows: nothing of it was run there, neither the look nor the speed, nor the page cache that outlives a new size.
- The edge of the page list is 5 px wide and only for the mouse (with the page list, task 13).

**The bars give way in the same order** (task 12, 2027-01-01). Order and icons of the commands are in
`oxnote_ui::bars`, `Plan::command` says for each of them: with its name, as an icon or under "More".

- Commands: names above 1120 px, icons above 672, below that under "More". Undo and Redo stay in the bar down to 360.
  The desktop went from names to "More" at 1140 before, the web wrapped into a second row.
- Tools: one row on both hosts, names from 1280 on (gone since M25-4), icons below; what does not fit scrolls, with two
  arrows at the end.
  The plan had 1050 (from the desktop, which wrapped into a second row below it). With names the row takes 1156 px on
  the web in English, 1181 in German and 1268 with a finger, so at 1050 it would have scrolled. Beside the page the
  desktop keeps its column with names, the web its column of icons (one place for both: M25-4).
- "More" is the menu of the web. On the desktop it is still the row below the title bar, until the menus are one (M25-4).
- On the web the command to save is under "More" up to 672 px; the icon of "More" has the accent while there is something
  to save, and Ctrl+S works. The word beside the title ("Read-only", "Temporary edits") takes the place of the title there.
- At 320 px and 200 % text all buttons of the header and of the window are inside it: on the web they get narrower than
  a finger wants (but never than their icon) before one leaves the window. The title is what gets short first.
- A tool that Tab comes to is scrolled into view on both hosts.
- macOS and Windows: the same code, not run there; the room that macOS keeps for its own window buttons is not measured.

Entries of `known` in the layout that went: the close button outside of the window, the end of the row of tools cut off
(three entries), the gear of 28 px, the menu wider than the window at 200 % text. None is new; the entries of "More" and
the two arrows are now named in those for menus and for buttons under a finger (28 and 40 px, 32 px, task 13).

Speed (`90980686` against this task in turn, a page with few strokes and one with 20,000, drawn by the processor): nothing
is slower beyond the distance of two equal builds. Median in ms, before / after; desktop 6 rounds, web 5:

| What | desktop, few strokes | desktop, 20,000 | web, few strokes | web, 20,000 |
| --- | ---: | ---: | ---: | ---: |
| a sample of the pen | 23 / 23 | 23 / 23 | 23 / 22 | 22 / 23 |
| the pen is lifted | 20 / 19 | 30 / 28 | 26 / 27 | 434 / 430 |
| a wider window, no change of the layout | 9.9 / 9.0 | 16 / 15 | 34 / 36 | 216 / 217 |
| 640 to 680 with the sync menu open | 8.4 / 7.3 | 8.2 / 8.2 | 48 / 26 | 110 / 24 |

- On the web the step from 640 to 680 px was the expensive one, with 20,000 strokes 82 ms and now 25.
- The first version cost the desktop 6 ms at 680 to 800 px, where the tools begin to scroll: that they do was seen in the
  picture, and a second one had the arrows. It is now known before the first from the length of the row
  (`Strip::scrolls`); the step takes what it took before (15 ms narrower, 9 wider). `counts.rs` has the case "resize to
  arrows".
- Two steps from 640 to 680 px on the desktop were unclear (few strokes with the menu open, 20,000 strokes). The first had
  no slowdown in 12 more rounds (8.3 / 8.3). The second had one of 0.3 ms: the tools in one row leave 38 px more of the page
  to draw. It is now faster than before this task: 7.9 ms before, 7.1 after (8 rounds of 24 steps, 0.7 to 1.0 ms less, two
  equal builds 0.1 apart).
- What made room: a page with nothing above it is copied out of the cache of the canvas instead of being drawn once more,
  and rows, colour order and alpha are done in one pass (`render_step_to_bgra`). Linux and macOS, where the window gets
  the page as a picture; Windows and the web show the canvas itself and are not affected. 6 rounds of all steps and the pen
  on both pages: nothing slower, a wider window 9.9 to 9.0 and 16 to 15 ms, a sample of the pen 23 / 23. One value is
  unclear: few strokes, Settings open, 640 to 600, 0.4 ms more work on the main thread, the picture not later.
- The software renderer compiles for 8 ms when a shader first reads a texture of a new size. The copy would have left that
  to the first sample of the pen, so one pixel is drawn at each new size, into a target of its own, and only on a software
  adapter: a real GPU does nothing for it. The last 256 sizes are remembered, because the pixel takes 0.8 ms at each step
  of a resize. First sample after a new size 2.1 ms (2.0 before this task), 8.9 without the pixel; 640 to 680 with 20,000
  strokes as above. Tests: `a_bare_page_is_read_back_without_drawing_it_again`,
  `a_long_resize_does_not_grow_the_list_of_sizes`. Not measured: a real GPU, macOS.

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

All of these are within the distance of two equal builds (up to 6 ms with few strokes, 21 ms with 20,000). The 0.3 ms
more work that were unclear for the first stroke to undo on the web did not come back: 0.0 ms in 10 rounds, where equal
builds are 0.3 ms apart.

**Both together** (layout and focus, 2027-01-01), main before them (`92f322b4`) against the merged state, 5 rounds in
turn: nothing is slower beyond the distance of two equal builds, but for the work named above. Median in ms (95 %):

| What | `one-page` before | after | `ink-20000` before | after |
|---|---:|---:|---:|---:|
| desktop, a sample of the pen | 23 (31) | 23 (30) | 23 (31) | 23 (30) |
| desktop, the pen is lifted | 19 (25) | 19 (24) | 30 (46) | 29 (37) |
| desktop, the first stroke to undo | 15 (23) | 16 (22) | 31 (42) | 32 (41) |
| desktop, 600 to 640 | 7.8 (8.5) | 8.2 (9.9) | 16 (19) | 14 (23) |
| desktop, 640 to 600 | 14 (24) | 15 (31) | 15 (31) | 8.1 (23) |
| desktop, 640 to 680 | 8.1 (9.2) | 7.4 (9.2) | 16 (19) | 7.9 (11) |
| desktop, start with a notebook, cold | 512 (564) | 501 (535) | 662 (974) | 651 (1560) |
| desktop, to the page with 20,000 strokes, first time | | | 338 (355) | 331 (349) |
| web, a sample of the pen | 22 (30) | 22 (31) | 22 (31) | 23 (32) |
| web, the pen is lifted | 26 (34) | 27 (34) | 428 (458) | 431 (467) |
| web, the first stroke to undo | 21 (27) | 22 (28) | 423 (445) | 413 (441) |
| web, to the page with 20,000 strokes, first time | | | 914 (923) | 904 (919) |

Scrolling the list with 30,000 pages: web 85 and 86, desktop 12 and 12. One start of ten on the desktop took 1560 ms,
one of the old build 974. The steps of the desktop with `ink-20000` have 96 values each, the pen of the web with
`one-page` 10 rounds. Start on the web spreads too much to see less than about 100 ms: until the first control answers
it leaned to slower in 5 rounds on three notebooks, and not in 15 rounds on `one-page`. The pen of the web was measured
here before the change of the page cache; with that change alone its samples are the same (table of the layout), and
lifting it was not measured again.

**Fingers hit what they aim at** (task 13, 2027-01-02). `oxnote_ui::targets::Targets` holds the target sizes and when
they change for both hosts (`PointerTargets` on the web); `TARGET_TOUCH_WEB` is gone.

- With touch every control is at least 44 px (icons, colour swatches and stroke dots keep their size), rows are 34 px,
  and with a mouse controls are 32 px (caption buttons 38 px wide with a mouse, 44 px with touch; clear, notice, licence
  and menu controls included). Both hosts follow the finger or the mouse, whichever was used last, and never
  switch while a pointer is pressed. A pen changes nothing: with the palm it would move the page again and again; on the
  web a tap settles after its `click` so a menu does not grow out from under the finger before the command runs.
- At 390 px with touch, 44 px header buttons plus window buttons need 402 px. Instead of shrinking silently, on the
  desktop Undo and Redo move under "More" below `HISTORY_SHOWN_TOUCH` (448 px) in `oxnote_ui::layout`. The web has no
  window buttons: a phone keeps both in the bar down to 360 px, as with a mouse.
- The three overlaps on the web are gone: `#here` clears `#resize` while continuing its divider, clear buttons sit beside
  their fields inside `.field`, and `.entry input` sits beside the expand arrow at row height (`var(--row)`).
- Canvas redraws on switching mouse <-> finger: switching to touch (bars grow by 12 px) draws 0 page renders (the page
  cache carries over) and at most 1 canvas frame; switching back to mouse draws at most 1 strip render and 1 canvas
  frame; repeated events of the same pointer kind draw 0 frames. The desktop tool strip caches measurements per mode so
  switching does not trigger a second layout frame.
- Layout contracts (`layout.json`): `touch/390/844` added on both hosts; all desktop `small=*` entries and all web
  `small=*` and `overlap=*` entries are gone, leaving only the 7 px `#resize` edge on the web (5 px on desktop) and
  desktop's `cut` entries (task 15).
- Open: Windows, macOS and iOS real-device checks; touch target sizing for the list splitter edge (`#resize`).

**Long titles and large text** (task 15, 2027-01-02), on web and desktop:

- A title that is cut off shows all of it as a hint: in the page list, for the notebook and in the title bar. On touch the
  menu of a long press begins with it. What is not cut off has no such hint.
- Rows of the page list indent by 14 px up to the fourth level and by 4 px after it, and a title keeps at least 96 px
  (`oxnote_ui::layout::row_indent`, used by both).
- Desktop: text of 100, 125, 150 and 200 % in Settings; controls, bars and menus grow with it, the page does not. The web
  has the browser's own text size.

Open: on the desktop, at a width of 390 px and 200 % text, what is left of the title are two dots. It should go there.

**Review of the step** (Codex, 2027-01-02): five findings, all repaired, each with a test that fails without it.

- A tap that slid a little ran the command of another button on the web: the controls grew between the press and the
  click. They wait for the click now.
- They also grew under a finger that was scrolling. They wait until it is lifted.
- The pen paid for that with a listener for each of its moves on the web. It is gone.
- In a low window the hint with the whole title fitted on no side and did not come (both hosts). It now lies over the
  control, on the side with more room.
- The number of pages beside a section left 69 px of its title. It goes when the title would get less than 96 px (web).

### M25-4 Simple components and gallery

Status: open. Button, toggle, choice, tooltip, menu, card, notice; tool bar and title bar are built from them.

Done: Undo and Redo are off, on desktop and web, while there is nothing to undo or redo.

- Fixed (user, 2027-01-02), web only: the entry with two lines in the menu of the touch switch had 8 px too much above and
  below its second line, because the rule for the hint of an empty window applied to every `small`. The desktop lays its
  row out by itself and never had it.

- Done (user, 2027-01-02): the tools are icons only, at every size and place, on both hosts. Before, they had names from
  1280 px on. Why: seven tools that one uses all the time are known by their picture and place; with names the row took
  1181 px in German and its parts stood elsewhere in each window and language; the column at a side was 96 px wide on the
  desktop, now 40 like on the web. The name is in the tooltip with its key, for a finger after a hold, and is read out.
  The eraser that a pen's button lends has a dashed edge on both hosts. In the column of the desktop the sample of the
  stroke stands upright without its number. The commands of the title bar keep their names in a wide window: they are
  used rarely.

- Open (user, 2027-01-02): contrast and accessibility of what is drawn, not only of the values. The test in
  `oxnote-ui/src/values.rs` holds every text colour against every ground in both themes (4.5:1 after WCAG 2), and the edge
  of a control against the panel (3:1). It does not see opacity in the style sheet, the colours of sections in the page
  list, nor an edge on another ground (light: 2.84 under the pointer, 2.73 on a selected one; dark: 2.44 there). With the
  gallery: a check of each component in each state, both themes, in the browser with axe-core (names, roles, contrast;
  test only, MPL-2.0). To decide there: the selected tool stands out from the bar by 1.25:1 in the light theme and 1.47:1
  in the dark one and by the colour of its icon; now that the names are gone it needs a mark with 3:1. Also the high
  contrast mode of the system (`forced-colors`), which nothing looks at yet.

### M25-5 Field, list row, dialog

Status: open. The desktop gets a text field with input methods; a sample list works in the gallery.

### M25-6 The edges of the screen in Safari (user, 2027-01-01)

Status: in progress, device checks open. On the iPhone the paper stopped above the floating address bar and the header
below the clock. The page, the page list, the sync panel and tools at the side now go on to the end of the screen, and
what they hold scrolls clear of the bar. Measured on an iPhone 12 mini (812 high): the window begins below the clock (50)
with a top inset of 0, `100dvh` is 664, `100lvh` 704, so that it ends in the middle of the bar. Buttons, menus, notices and
panels stay inside the safe area. The screen keyboard and the bottom inset count once, also when the keyboard opens or
closes while the page is zoomed in. Desktop and native hosts do not use the web viewport.

Settings on a phone (web; the desktop has another layout and is not affected): WebKit put the headings of three settings
on the line above them, because it leaves a `legend` out of a grid. They are headings like the others now. The
categories stand two by two, and on a phone on its side the two columns use the whole safe area.

The scroll bar across lies in the gap between the address bar and the line for going home, 18 px from the sides, clear
of the round corners. The one at the side ends beside the address bar. On touch both are thinner: they only show the place.

Not done: an address bar that gets small (user, 2027-01-01). Safari does that only while the document scrolls, which it
never does here. A test page let Safari scroll first and the page take over then. On the iPhone it lagged, bounced at the
top, showed gaps, and the bar came back at the smallest step up. From the Home Screen there is no address bar.

Holding a finger down marked half of the interface as selected text (user, 2027-01-01): Safari knows only
`-webkit-user-select`, which `shell.css` did not set. Nothing can be selected now but fields and what is worth copying:
notices, the sync panel, questions, and the explanations and facts in Settings. The same in every browser. The desktop
has no text that can be selected outside of fields.

A menu took the page away behind the address bar again and left one colour there (user, 2027-01-01). Found with variants in
the Safari of the iPhone simulator (iOS 26.5): it does that while a popover without a backdrop is open, wherever it lies.
Menus and tooltips are plain elements now, and popovers only above an open dialog. Making them `absolute` instead of
`fixed` had changed nothing for the menu. Safari also laid the plain colour of the body over the end of the page, so that
is an image now, which it leaves alone.

The same pictures showed the tools over the title after Settings had been open. The paper past the end of the window
makes the document longer, and the browser's own choice of what gets the focus in a dialog scrolled it. The dialog takes
the focus first now. Set back to 0 while it still moved, the document stayed 40 px up on the screen and said 0, so
`shell.js` waits until it rests. `web/test/ios.js` takes pictures of the whole screen in the Safari of an iPhone simulator
(CI job `web-iphone`): the page behind the bar, and the bars where they were first. `web/test/shell.js` looks for popovers,
for anything fixed and at what gets the focus. The simulator does not show speed, the feel of scrolling or a real finger.

Cost of the taller paper, only where Safari shows it (software drawing, page 757 instead of 659 high, 4 rounds, p50): one
page step 32.4 to 33.6 ms on a page with little on it and 343 to 380 ms with 20,000 strokes; a sample of the pen 19.4 to
20.0 and 18.8 to 19.7 ms. The extra time is the 15 % more paper that is drawn. Not measured on the iPhone.

Checked with simulated insets and keyboard in Chromium (`web/test/shell.js`) and by hand in WebKit for Linux, which has
neither the floating bar nor the iOS rules of `shell.css`. To check on an iPhone, in Safari and from the Home Screen:

- the page reaches the end of the screen (user: yes), also with the page list, the sync panel or Settings open;
- the end of a page can be scrolled clear of the address bar;
- the keyboard, and turning the phone with it open;
- Home Screen only: the colour of the clock, and whether settings and notebooks of Safari are there.

Open:

- Text edited low on the page can lie behind the screen keyboard (older than this item): the paper stays still and
  nothing moves the caret into sight. Move the view just far enough, without a new size of the canvas. iPad and Android
  browsers too; the desktop has no screen keyboard of its own.
- A phone on its side can be wider than 672 px with the edges beside the cutout and narrower without them. The style
  sheet and `narrow` go by the first, `Around` by the second: the list then opens beside the page where it should lie
  over it. One width for both.
- On the desktop Tab does not scroll the touch switch into sight when the row of tools is longer than the window
  (`touch_focus` is not in `strip.focus`).
- "More" does not say why a command is off, and "Save" in it stays as it was when saving ends while it is open.
- Tooltips ignore the insets (`hints.js`). Only a mouse or pen on a phone with a cutout would show it.

### M25-7 Select typed text on the page (user, 2027-01-01)

Status: done on web and desktop (2027-01-02), but for the open points below. Before, only the desktop selected by dragging,
with the text tool, and nothing showed what was selected. On the web a drag did nothing. A double click selected no word
anywhere, and Ctrl+A did nothing (M18-17).

What a press means is decided once, in `oxnote-editor`; a host only says where in the text it was (`Canvas::text_hit`):

- With the text tool, mouse or pen: a press sets the caret, a drag selects, a double press selects the word, a triple
  press the paragraph, and a drag after those goes on by words or paragraphs. Shift and a press extends. Ctrl+A (Cmd+A)
  selects all in the text box.
- With the text tool, a finger that draws: the same. A second finger still moves and zooms, without a caret or
  selection left behind (`TextTouch` of the desktop moves into the shared code).
- With any tool, the right button on typed text, or a finger held there where a hold opens a menu: selects the word and
  opens the menu of the text box. Inside a selection that stays. The finger can go on to take more words; the menu
  opens when it lifts. The tool from before comes back when the text box closes, as with a held T.
- Somewhere else on the page nothing changes: the menu of the page, hold to snap while drawing.
- A notebook that can only be read, or whose edits are paused: selecting and copying work, the rest says why not.
- Holding to select does not bring up the screen keyboard; a tap with the text tool does.

Not part of it: handles at the ends of a selection, scrolling while a drag reaches the edge, one selection across several
text boxes (the lasso takes those).

Done:

- Shared: `text_pointer.rs`, `words.rs`, `Editor::text_press`, `text_drag` and `text_pick`, `ToolKeys::picked`; rules and
  reasons in `specs/2026-12-04-m4-editor-design.md` ("Selecting text with a pointer"). `TextTouch` is gone.
- What is selected is drawn now, by the canvas for both hosts (`Canvas::text_marks`). The caret stood in the wrong line after
  a soft line break, and a click there missed: repaired (`caret_rect`, `text_hit`).
- A press beside text that was picked for its menu closes the box and belongs to the tool from before. A pen always writes,
  also on that text, unless the text tool was chosen (`ToolKeys::tool_for`).
- With the hand, a pen goes on with the tool it had before the text tool (`Editor::pen_tool`): also after text was picked,
  a held T, or the text tool in the toolbar, where it was the pen until now.
- Where a finger draws and the text tool is chosen, holding it on typed text opens the menu as well.
- While edits are paused, the web says why a finger cannot draw once it lifts, not when it goes down: it can be the first
  of two that move the page.
- Speed: canvas bench `--matrix --quick` against the base, 195 cells, nothing slower. A move of a drag on the web takes
  0.2 ms (p95 0.3) in a text of 10 lines and of 3000.
- Tests: `text_select.rs` and the contracts in `oxnote-editor`, `web/test/text.js` (part `overlays`),
  `tests/automation/text.rs` on the desktop. At 125 % display scaling six selection tests and one tool shortcut test
  missed the text. All seven passed after the test helper converted page points to logical window pixels.

Open:

- Desktop: the right button selects the word, but there is no menu of a text box (the cards there hang on buttons). A
  finger that is held does nothing there, as no hold opens a menu on the page.
- Desktop: a finger that only moves the page leaves a picked text box open; on the web it closes. With the hand and "Touch:
  draw", a finger that drags beside picked text closes the box, but this one drag does not move the page: the window
  procedure routes it before the box is known to be left. The next one does.
- To check on a phone and a tablet: the screen keyboard stays away after a hold and comes with a tap (`inputmode`, tried in
  Chromium only).
- To check on Windows with a pen and fingers.

### M25-8 What the check on Windows found (2027-01-01)

Status: in progress. `23bc6718` against `ba623ad1` on a laptop with an Intel GPU, 125 % scaling. Caption buttons, all eight edges,
Alt+Space, Win+Left, the layouts from 440 to 1280 px, settings in both languages and a refused close with unsaved work are
fine. To repair before M25-3 reaches `main`:

- Fixed on Windows (2027-01-02). Right-click on the draggable caption opens the native system menu, including when
  maximised. Alt+Space still works. Other platforms keep their own caption handling.
- Open: pen to present on 20,000 strokes. The original comparison rose from 1.400 to 1.614 ms median (small page
  1.590 to 1.596). Six interleaved rounds per release at 850 by 663 canvas pixels narrowed it to `467ee4ce`.
  Compared with its parent `8a72e7d3`, median/p95 in ms went from 1.459/13.382 to 1.622/13.843 (1224/1227 samples,
  median higher in all six rounds). With one below-normal busy process on a logical processor excluded from both apps,
  1.308/13.081 to 1.378/14.053 (1224 each, higher median in four of six). The gap shrank but the rounds overlap.
  After pen down the median GPUI time fell from 1.072 to 0.219 ms without load and 1.003 to 0.183 with load.
  The page copy removed from `awaits_page` ran every frame. The extra frame on page arrival is outside the stroke.
  These traces do not measure clock speed. Repeat with only the page copy restored to isolate its effect.
- Fixed on Windows (2027-01-02). Changing the window height changed the space for notices even with none on screen.
  The page list stayed in place. The notice layout still updates, but the resize test now draws 0 canvas frames instead
  of 10. The readback host on other platforms still needs to render when its image size changes.

- On Windows at 125 %, all 18 original failures now pass in targeted runs. Besides resize, the tests now use the right
  units for input, block the log file instead of its directory, check the reported failure, let a new notice change
  width and use Rust for delayed reads and directory copies.
- Fixed the setup of `counts::an_action_builds_no_more_than_today`. A connected accessibility client needs every view
  built for the tree even when its state is unchanged. Only the cache test starts without that client. It includes the
  touch switch so the tools overflow at 680 px without changing the page list or title bar. With 300 and 3000 pages,
  60 stroke samples built no bars or list, and the menu built the dock three times for three whole-window refreshes.
  The limits, the polling and accessibility in the app are unchanged.

Open in both builds: no Snap Layouts on hover. Not checked: 100 and 150 % scaling, a real pen and fingers.
