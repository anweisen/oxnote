# M25 One interface for all platforms: design

Status: approved (user, 2026-12-30), after three independent proposals and three independent reviews. Milestones:
`milestones/m25-one-interface.md` (steps 1 to 5) and `milestones/m26-page-list-and-surfaces.md` (steps 6 to 10).

**Nothing here is final** (user, 2026-12-30): if building it, or something new outside, shows that another division or
another architecture is better, it is changed. That needs numbers, not a reason why this text was wrong.

## Goal

The interface is defined once and looks and behaves the same on every platform and screen size, and no platform gets
slower for it. A change of the design is made in one place.

Requirements (user), in order of weight: the best performance everywhere; same layout and behaviour; logic exists once;
correct on every screen size, proven by tests; at home on each system; ready for a heavy revision of the look; the choice of
technology is re-evaluated regularly.

Not part of this: the canvas and the pen path (M19, M11-8), the new look itself (M20), the mobile apps (M7), always
saving (M24).

## Where we are (checked in the code, `ab943399`)

- Shared already: texts, shortcuts, tooltip rules, pen buttons, icons and motion of sync icon and touch switch with their
  menus, settings values, the command queue.
- Decided on both platforms separately: 46 kinds of decisions, listed in `2026-12-30-m25-decision-list.md`. Examples:
  - Colours (`app/chrome.rs`, `shell.css`) with different dark themes; icons with lines of 1.75 and 1.7.
  - Layout changes at 610, 820, 1050 and 1140 px on the desktop, at 42, 60 and 70 rem on the web.
  - The page list is made from the index twice (`tree.rs`, `notebook.rs`), folded and walked twice, searched on the web only.
  - 68 lines that pass text commands on (`app.rs`, `viewer.rs`), one of them different.
- On the web every edit of the page list and every sync that brought something sends all rows as JSON: about 10 ms at 30,000 rows for one
  new title, 1 ms at 3,000, without Rust's part. Rust itself walks all pages for it.
- The desktop has **no text field** in its interface and no input method there (`EntityInputHandler`: 0 places). List search, renaming
  and settings search exist on the web only.
- Screen readers on the desktop: names and roles exist, actions do not (`on_a11y_action`: 0 places). GPUI answers "press" with a
  click in the middle of the control, which can hit something else.
- Layout tests exist on both platforms, but few sizes, mostly 800 px high, and nothing compares the two.

## Decision 1: who draws

| Platform | Drawn with | Why |
|---|---|---|
| Web | HTML and CSS, thin JavaScript | first picture before Rust is loaded, real text fields, phone keyboards, screen readers |
| Windows, Linux, macOS | GPUI with own components | in place, no browser engine to start, connection to screen readers |
| iPad, iPhone, Android | open, by trial on devices (M7) | nothing is measured on a device |

**Language of the web layer**: every decision in Rust, the browser layer in strict TypeScript, no framework.

- M8 chose "a few hundred lines of plain JS" and said to revisit it once the web app has its own toolbar and panels. It grew from 760 to 7,483 lines
  between 2026-12-20 and 2026-12-30. Translating them would keep the repeated decisions; moving the decisions removes them.
- Rust that writes the page itself (`web-sys`) is slower for bulk changes, measured twice independently (Chromium, medians): 2,000 rows 7.1 against 2.5 ms,
  with the processor slowed 6 times a new selection 5.9 against 1.0 ms. Rust that decides and lets the browser layer write: level with JavaScript (2.5, 1.0 to 1.1).
  The sample says nothing about the pen, a phone or the finished app.
- What must survive a stopped Rust module stays outside it: start, error message, frame watchdog. A lost graphics device is another case: there Rust still runs.
- Types are removed by the build and cost nothing at run time; what is delivered is checked in size. Today the build throws the types of the border away
  (`--no-typescript`), a few calls are looked up at the start, the rest of 176 is checked by nothing before the tests run.
- Way: step 1 checks the present files with generated types (`checkJs`), with a list of unchecked files that only gets shorter; a wrong argument and a wrong
  message variant must fail. A file becomes TypeScript when its step rewrites it, never only translated, with syntax that is only removed, not compiled.
  The JSON inside calls, row buffers and effects get generated types too, not only the calls.
- Revisit when browsers give WebAssembly direct access to the page and a sample shows a gain.

All three proposals and all reviews came to the same division of who draws for today. What speaks for others, and why not now:

- **GPUI on the web too** is the strongest alternative: one drawing instead of two. In a small sample it scrolled with slightly less work
  than HTML (0.8 against 1.0 ms per frame), but its first picture came later (125 against 26 ms, with WebGL 653 against 60) and the
  browser needed 72 to 115 MiB more. These are rough indications: the start marks differ and no phone was measured. Decisive today: no screen readers there.
- **GPUI on mobile**: iOS experimental, no screen readers, no history of pen samples; no Android in the official source.
- **Web view everywhere**: a browser engine on every desktop start and web content over the fast canvas. The cost is assumed, not measured.
- **An own painter on our wgpu canvas**: one graphics device, but text fields, focus and screen readers become ours. Candidate for the mobile trial.
- **Slint**: its licences are outside the list we allow. **Blitz, Xilem**: beta or experimental. **Flutter, Compose Multiplatform**: a second
  language and engine. **egui, iced, Makepad**: not examined deeply enough to rule out for good.
- **GPUI Kit**: helps only the desktop, brings its own focus rules and needs another GPUI than ours. Its text field is at most a sample apart from the app.

## Decision 2: what is shared

New crate `oxnote-ui`, free of platform code (in `CORE` of `xtask layers`), above editor, store and i18n; none of these uses it.
`hint`, `motion`, `icons` and `menus` move there from `oxnote-editor`; documents, input routing, shortcuts and capabilities stay. The formatting of
`SyncAction` moves with `menus` out of `oxnote-i18n`, or the two crates would need each other. `xtask layers` checks the direction, `xtask i18n` reads the new crate and `.ts`.

1. **Values**: colours by role for both themes, spacing, radii, type, sizes for mouse and touch, shadows, motion, icon paths.
   The build of the web generates its CSS and icons (not checked in, so never stale; changed 2026-12-31, was `cargo xtask ui`). Swift and Kotlin only when needed.
2. **Layout plan** (decision 3).
3. **State and rules of each surface**: page list, menus and cards, settings with search, sync panel, dialogs, notices, stack of overlays.
4. **Components**: small typed states, not a general toolkit: identity, role, name, value, state, command. Sizes and motion come from the values.
   Button, toggle, choice, field, list row, menu, card, dialog, notice, tooltip.

Platform code: drawing, text editing with input methods, focus and screen reader objects of the system, scrolling, window buttons, file pickers,
clipboard, raw input, storage of settings, start before Rust is loaded.

Differences a system expects are values in the shared code (like `capability.rs`): window buttons and their side, Ctrl or Cmd, menu bar of
macOS, back gesture, safe areas, reduced motion. What a platform lacks today is listed there too, not hidden.

## Decision 3: who calculates positions

Two proposals wanted all rectangles from Rust, one only the kind of layout. Rectangles per frame risk slower resizing, and text differs by up to some
pixels between systems anyway.

**Rust decides everything about the arrangement, the layout engine of the platform computes boxes from it.** The plan contains choices, no positions:

- which regions exist, beside the page or over it, their order, gaps and size rules
- each command: with text, as icon, or under "More", in a fixed order of what gives way first
- list indents, dialog centred or filling the window, the order of overlays, and on which side a menu opens from its control
- the range of width and height for which these choices hold, for exactly the inputs they were made from. Any other change (place of the tools, text
  size, screen scale, language, dragging the edge of the list) asks again. Step 3 measures first whether simply asking per frame is just as fast; if so, the range goes.

**A valid plan does not mean that nothing moves.** In each frame in which a box moves or changes its size, canvas area, clip, cutouts, drag areas and hits are taken
from the same finished layout before it is drawn; shared edges are rounded once. The canvas is drawn again only if size, scale or content changed. The size of the canvas
memory on Windows stays as it is (M10-19). A forced change of size during a stroke keeps the stroke and its points.

Details:

- Input: usable width and height, safe areas, space of the window buttons on each side, text size, mouse or touch, language, place of the
  tools, width of the list, what is open, area hidden by the screen keyboard (counted once).
- Widths of the few fixed labels in the tool and title bar come from a small generated table with a reserve; if a font differs, the text shortens
  and can be read in full by tooltip and, on touch, by long press. Web and desktop use the same weights; the added download is measured first.
- When nothing fits (a phone in landscape with its keyboard open), an emergency form applies: the active surface scrolls, the field in
  use and a way to close stay reachable, the canvas may be covered.
- A change the user asks for waits for the end of a stroke, as today. A menu follows its button; it closes when the button is gone.

**Start of the web:** the CSS before Rust is generated from the same table as a small fixed set of forms; a few lines before the first picture choose one from what is
stored (theme, language, tools, list width and state) and reserve the places of what comes later. Taking over must not move those places, also with a late font, late module or
late graphics. If loading fails, the page stays usable enough to say so.

## Decision 4: what crosses the border

| What | How often | How |
|---|---|---|
| Pen, touch, scrolling and hover of the page | up to 240 per second | past `oxnote-ui`, as today; no additional work per sample |
| Resizing | per frame | nothing inside the valid range, else one plan; positions stay on the platform |
| Scrolling the list | per frame | nothing while rows are ready; a jump beyond them asks once for a window of rows in one buffer |
| Click, key, menu, screen reader action | seldom | event with the identity of the control in; back in the same call: handled or not, which surfaces changed and what to do (focus, file picker, copy, reveal) |
| List changed | seldom | changed rows by identity, with the revision before and after |

- One action has one path, whether it comes from mouse, key or screen reader. A long press never also clicks.
- Later results (file picker, saving, sync, search) carry the notebook session, a request number and the revision they are about. **An outdated result is not shown, but always
  accounted for:** a save of revision 5 that ends when 6 exists marks 5 as written and leaves 6 unsaved; its error still counts. List changes apply only to the revision they start from.
- What the browser allows only in the event itself (file picker, clipboard) is done there, right after Rust answers. Changed surfaces are in place before focus moves; events that causes wait for that.
- No JSON per frame in new interface traffic. Steady writing rebuilds no surface that did not change. Counted apart: the first pen (switches "Auto"), a change of tool, and an active
  screen reader, for which GPUI rebuilds all parts today.

### Page list

- Rows have an identity of their own within the open notebook, apart from the id for commands, because imported notebooks can repeat ids; it is checked again when a command arrives.
- The editor reports each accepted change with the revision before and after and the ancestors it touches. The model changes single rows; a full rebuild only if the revision does not fit, and
  then it is counted as one. Renaming no longer reloads the open page, sorts or copies all pages.
- Order, folding, filter with its matches, headings, counts and permitted commands come from this one model.
- The half-typed name, focus, selection and scroll position belong to identities and survive scrolling and sync. Changing the search finishes the edit first, as on the web today; a
  refused name keeps the field. If the page may come back, the draft waits. If it was deleted, editing ends and a notice keeps the typed text for copying. Text never goes to a deleted page.

### Text fields

- The system's text editing owns the text that is being composed, the selection and undo. The shared code gets the **whole value once per edit** with "accept" or "cancel" and a number.
- Keys that an input method uses never reach list, shortcuts or dialogs. Enter during composition does not rename. While text is composed, the field is neither refilled nor reused.
- Leaving the field for its own menu or because the window goes to the back does not end the edit; leaving it otherwise accepts.
- GPUI supplies only the connection to input methods. The desktop's buffer, selection, undo and layout are ours to build; one field is proven before anything needs it. Canvas text is not part of this (M11-8).

## Same look, behaviour and every screen size: how it is proven

1. **Layout plan alone** (Rust, seconds): all widths 240 to 3840 at typical heights, all heights at the widths where something changes, one pixel on both sides
   of each change, random sizes; text 100, 150, 200 %; both languages and lengthened text; mouse and touch; all places of the tools; safe areas; keyboard.
   Each command stays reachable, the canvas keeps its minimum outside the emergency form, nothing overlaps except overlays.
2. **Real interface**, one list of cases on web and desktop: 320×568, 390×844, 844×390, 390×420 (keyboard), 507×1024, 768×1024, 640×360, 1280×800, 1920×1080,
   2560×1440 and both sides of each change; text at 200 %, touch, reduced motion and German on chosen sizes. Probes read what was really laid out and
   shaped, not what was planned: cut-off text, covered or squeezed elements, hits, focus ring, hit areas.
   - Areas to hit never overlap. Buttons: 44 px on touch, 32 px with a mouse; Android later 48. Rows count with their whole height; today's 34 px on touch are kept
     until the revision of the look decides on compact or larger rows.
   - Every surface over the page must report itself for the cutout of the canvas window on Windows. That is checked on Linux.
3. **Web against desktop**, with equal space for content: regions, bars, icons and gaps at most 1 px apart; controls with text have the same form and number of lines and are at most 4 px apart.
4. **Behaviour** as data (like `oxnote-editor/contracts`), against shared code, desktop and browser: order of Escape, return of focus, name, role, state and
   *action* (own action handlers; on Linux pressed by a real accessibility client, in the browser by its own), interrupted and reduced motion, no motion starting during a stroke, composition.
5. **Same mistake on both**: contrast of all colour pairs is calculated; a few pictures per platform (selection, focus, missing characters, themes) are compared
   with their own earlier version. One deliberately broken sample must turn each check red.
6. **Difficult notebooks**: empty; one page; very long and unbreakable titles; emoji, Chinese, Arabic; deep levels; 2,000 pages; every sync state; deletion elsewhere
   while renaming. 30,000 pages for speed. Counted, not timed, each with its own limit: rows drawn, text copied, calls, nodes looked at, files read. With the same rows in view, scrolling
   depends on the window alone and a change on what it touches and the depth of the tree, not on 3,000 or 30,000 pages. A full rebuild that returns one row must turn it red.
7. **Gallery** with every component in every state on both platforms, for the eye and the design revision; not a test. Beside it a test goes through every control of the real app from an
   independent list, menus and dialogs included: first the right effect and focus, then the time to the right picture. A click that does nothing is an error, not a fast one.
8. **Guard** in `cargo xtask ci` and as a job on GitHub: colours, icon paths, width queries and menu entries in platform code, with an explained list of exceptions instead of a count.

Not provable here and kept as open checks with an owner: real phones, macOS, Windows display, screen readers as people use them, Safari. A step may land with such a check open; it closes only with it.

## Speed

Compared in turn with the version before and with step 1, on small and large notebooks. Reliably worse in one case means not merged; an average never hides it;
unclear means measuring more. Step 1 fixes scenarios, start and end marks, builds, fixtures and how noise is handled, with the same build against itself as control, before it takes numbers;
median, tails, worst and missed frames count.

- Times: first picture, first usable control, first writable page (cold, warm, processor slowed 6 times); page change; typing; list scrolling and jumps;
  **resizing in both directions over each change, also with a menu open**; pen to picture; with a screen reader active.
- Memory at rest and at peak, separately for JavaScript and Rust on the web; download.
- Counters in CI, because times vary there: surfaces rebuilt by steady writing 0; for one new name of a visible page without a search at most 1 row; arrangements applied and canvas drawings
  per resize step at most 1; rows kept in the page at most visible plus reserve and the few that hold focus or an edit.

**Rust against JavaScript on the web** (user, 2026-12-30: nothing noticeable may be lost). Every step that moves a decision from JavaScript to Rust measures the
same action before and after in the real app, with the shipped `web` profile, also with the processor slowed 6 times, and on the iPhone (against a build from before) before the step closes:

- One interaction crosses the border once and gets everything it needs back. Never a call per row or per element. A later result is a call of its own. A counter in CI checks it.
- Rust and the crossing together take at most 2 ms per interaction with the processor slowed 6 times (a frame at 120 Hz has 8.3). Longer work is cut into pieces, with a limit for the whole
  until the right result shows and with outdated work stopped.
- Pen, scrolling and hover of the page get no additional crossing. Animations run in the browser (CSS or its animation interface), not frame by frame from Rust.
- Text that Rust searches or sorts stays in Rust and is not copied over for each key.
- If a part misses this after honest optimisation, it stays in the browser layer, listed with its number, as `AGENTS.md` allows.

Sample (Chromium, 6 times slower, web profile, measured twice): 30 rows 0.18 ms in JavaScript, 0.19 decided in Rust; search of 30,000 titles 5.9 and 8.1 ms, **over the limit**, and a
simpler search than ours (no accents, several words, headings). Step 6 compares the real one, cold and warm, and then chooses pieces or an index.

The steps most likely to slow something are 3 (resizing), 6 (list through Rust) and the growing download. Their counters come before the change.

Kept apart: on Linux and macOS the finished page picture goes from the graphics chip through main memory to GPUI. Item for M19. GPUI 0.3 (M11-7) is a step of its own; it helps at most on Linux.

## Checked again regularly

One slice stands for the interface: tool bar, touch switch with menu, long list with renaming and an input method, a card over the live page, a warning, resizing.

- **Every three months (next: end of March 2027) and with each GPUI update**, by whoever supervises the project then: read what changed in the frameworks and write it down with date and open blockers.
- **Build the slice** when a blocker has gone, a mobile platform starts, or a warning sign shows: the same layout error returns on one platform, or an update needs own patches twice in a row.
- **Change** if the candidate is no worse, beyond measurement noise, in anything the user feels (start, memory, download, pen, typing, scrolling), has screen readers and full text input, and brings a
  reliable gain or removes a second drawing. If it wins much and loses a little somewhere, the user decides with the numbers.
- A change replaces the drawing; notebooks, settings and `oxnote-ui` stay.

## Steps

Each lands alone, removes what it replaces in the same step, is made of parts small enough for one review, and is reviewed by another provider. Steps 1 to 5 are M25, 6 to 10 a milestone of
their own with the revised look.

1. **Measure**: today's numbers, counters, probes, difficult notebooks, list of the 46 decisions, tests of today's layout with known errors; type check of the web layer.
2. **Values**: `oxnote-ui`, generated CSS and icons, guard. First without a visible change; the desktop's new dark theme is a change of its own. Release packages and caches know the new files.
3. **Layout plan**: with "Settings", "More" and the touch switch first (on Linux and macOS, where it does not show, switched on by the test; its absence is tested too), with the rules every surface over the page
   needs: open, close, focus back, one action per press. Then all regions; start of the web; comparison of both platforms.
4. **Simple components and gallery**: button, toggle, choice, tooltip, menu, card, notice; tool bar and title bar built from them.
5. **Field, list row, dialog**: the desktop's text field with input method and screen reader actions; a working sample list with scrolling, renaming and a narrow dialog in the gallery.

**Revision of the look with the user.** Meanwhile step 6 and M11-8 go on.

6. **Page list, model**: one model on both platforms, with everything today's web list asks of it (order, filter, permitted commands, renaming, creating, moving, deleting); the web's own one goes.
   Changes instead of the whole list. Screen readers learn level, position among siblings and open or closed, and reach rows that are not drawn.
7. **Page list, desktop**: search, renaming, creating, moving, deleting as on the web.
8. **Overlays**: one stack; right-click menus on the desktop; dialogs and notices.
9. **Settings and sync panel**, search included. "Save" stays until M24 replaces it.
10. **Close**: guard without open entries, everything measured against step 1, independent review, named open device checks.

### Settled before the code of a step

Part of the plan of that step, with test values, reviewed before the code:

- Step 3: table of the fit rules (order of giving way, minimum of the canvas, limits of list and panels, emergency form), one coordinate system with window frame, safe areas, visible area and keyboard,
  where the desktop's text size comes from, how the cutout on Windows treats shadows and opening motion.
- Step 5: events of the field for composition, cancel, clipboard and undo on both platforms.
- Step 6: contents of a window of rows, limits of the counters, how long a buffer is valid.

M11-8 (pen, touch, keys, passing on of commands, fit width, canvas text with input methods) runs beside it and owns raw input and shortcuts; M25 owns focus and keys inside the interface.

## Decided with the user (2026-12-30)

- TypeScript as a build tool of the web layer: yes.
- The look is revised after step 5, without stalling the rest. It does not wait for M24, which only has to name the controls that will go or come (save button). Until step 7 the desktop
  looks unfinished in places.
