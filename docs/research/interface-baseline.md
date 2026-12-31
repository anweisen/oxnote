# What the interface costs

Question: how long does a user wait for the interface today, on the web and on the desktop, and does a step of M25 make
any of it slower? The tools measure two builds of any age against each other, so the same question can be asked after
each step.

State 2026-12-31: tools and scenarios are ready and proven with a build that was made slower on purpose (below). **The
numbers of today are not measured yet**, the tables under "Results" are empty.

## How to run it

```sh
sh scripts/measure.sh web                        # today, against itself
sh scripts/measure.sh desktop
sh scripts/measure.sh web before=main after=HEAD # any two commits; a path of a build works too
```

The script builds the commits, makes the notebooks, says how long the measurement takes (with the 5 rounds it does by
itself, building not included: about 70 minutes for the web, 40 for the desktop, half as much again per further build),
runs it and prints the tables below as Markdown. The first build is the one the others are compared with.

- Stopped (Ctrl+C, power, usage limit)? The same command goes on after the last visit that came to its end. All values
  are in `target/interface-web.jsonl` and `target/interface-desktop.jsonl` (`OUT`), the builds in
  `$TMPDIR/oxnote-measure` (`WORK`; about 5 GB, may be deleted). `--report` prints the tables of a file without
  measuring.
- Only a part: `--groups pen,type`, `--notebooks one-page`, `--slow 1`. Another run with the other part and the same
  `OUT` adds to the same table.
- `--rounds 3` is the least for a comparison: with fewer, chance alone explains any difference.
- The web part needs Playwright (`npm ci --ignore-scripts` in `web/test`, or `NODE_PATH`), the desktop part `Xvfb`.
- Nothing else may run on the machine. The report names the highest load it saw before a visit.

## How it is measured

**A time ends with the picture, not with a function.** A click handler that returns after 1 ms says nothing about when
the user sees the result.

- Web: Chromium 60 Hz, headless, window of 1280 x 800, WebGL2 drawn by the processor (SwiftShader). A script in the page
  looks in each frame, after the layout and before the painting, whether the result is there; the end is the moment
  Chromium presented that frame, taken from its own frame trace. The start is the time the browser gave the event.
- Desktop: the released program on a display of its own (Xvfb), drawing with the processor, `--readback` canvas
  (`VK_LOADER_DRIVERS_SELECT` chooses another driver than Mesa's lavapipe). Keys, buttons and the pointer come through
  the X server as from a hand; the end is the moment the X server has the new pixels in the part of the window that
  shows the result. The program is not changed and does not know that it is measured. (The tests talk to the X server
  with `x11rb`, which GPUI brings along anyway; it is a dependency of the tests only.)

What every time leaves out: the way from the device to the browser or X server, and from there to the glass. Both are
the same for all builds. A real graphics chip draws faster than the processor does here: the numbers compare builds,
they are not what a user with a graphics chip waits.

**Work** is the time the main thread was busy for one action. It is steadier than the time to the picture, which is
rounded up to the next frame: a change that costs 3 ms may not move the picture at all today and lose a frame tomorrow.

**Missed frames** are the pictures a display of 60 Hz did not get while scrolling and drawing, as a share of those it
had room for.

### Notebooks

`one-page` (one empty page), `many-30000` (30,000 pages in 200 sections, titles of 12 to 40 letters), `ink-20000` (an
empty page and one with 20,000 strokes). `many-3000` on request. All come from `oxnote_core::synthetic` and are the same
in each run.

### Scenarios

"Drawn" means presented as described above. A group can be measured alone.

| Group | Scenario | Starts | Ends: drawn is | Not inside |
|---|---|---|---|---|
| start | first picture | web: the page is asked for. Desktop: the program is started | web: the gear in the bar. Desktop: the title bar has its content | installing; the network (web: files come from the same machine) |
| start | first control that answers | as above | the settings, opened by the first press of the gear that is not lost (web: tried in each frame; desktop: a click every 4 frames) | |
| start | open the notebook (web) | the button of the folder picker is released | the page, and its row marked in the list | choosing the folder |
| start | start with a notebook (desktop) | the program is started with the folder | page and list, nothing changes any more | |
| start | first point of the first stroke, of the next | the pen goes down | the first piece of ink, after a move of 7 points (web) or 14 (desktop) | |
| page | change of page, first picture | web: button released on the row. Desktop: pressed, released at once | the page | |
| page | page with 20,000 strokes, nothing left to do | as above | web: nothing is loading or waiting to be drawn. Desktop: the page looks as in the end | |
| type | a letter in the search (web) | key down | the letter in the field and the first hit marked in the list | hits further down, not in view |
| type | F2, a letter in a name, Enter (web) | key down | the field; the letter in it; the new name in the list and in the bar | writing to the folder |
| list | scrolling | each turn of the wheel, one per frame, 30 down and 20 up | the first picture after it with the list moved and filled to both edges | a picture that was already on its way when the wheel turned counts for it too, so the smallest times mean little; the median and the missed frames do |
| list | jump to the end or the start | key down (End, Home) | the list at its end, filled | |
| resize | narrower, wider, both with the settings open | the window has the new size, 20 points further (desktop: 40), 1280 to 600 and back over every change of the layout | every part follows from the new width, the canvas has a picture in it | the window manager |
| resize | over a change of the layout, menu open | as above, at three changes in both directions | as above, on the web with the menu closed (it closes at the first step, which is why this is one step only) | |
| panels | settings, menu of the sync button, menu of the touch switch (web, right click), page list | web: button released (right click: pressed). Desktop: pressed, released at once | the panel. Desktop: its first picture, web: from when it can be seen at all; what is left of an animation is not inside | |
| pen | a sample of the pen (in `ink-20000` on the page with the strokes) | each of 120 samples a second for one second, three strokes | the ink of it. Web: the first picture drawn after the sample came | what the pen itself takes |
| memory | at rest, after a walk through ten pages and the list, at most | | web: JavaScript after a collection, and the memory of the Rust code, apart. Desktop: the whole program | web: the browser itself and the graphics memory |

Cold is a start with nothing kept from before (web: a new browser; desktop: empty folders for settings and caches,
though the system may still have the program in memory). Warm is the start after it.

The size of the download is that of all files a first start asks for, plain and compressed (gzip 9, brotli 11).

Not on the desktop, because it does not exist there: a search in the page list, a field for the name of a page. Not
measured there: a slower processor (Chromium can do that for a page, nothing does it reliably for a program).

## How to read it

Machines have moods: the same program is some percent slower a minute later. Three things keep that out of the results.

1. **Order.** Each visit has a browser or program of its own. In a round the builds take turns, then again in the
   opposite order (A B A', then A' B A), so a machine that gets slower meets all alike.
2. **The first build runs twice**, as A and as A'. How far these two are apart is noise by definition. The report gives
   it for each scenario, and at the end how far apart they were in half and in 95 % of all scenarios.
3. **A difference counts only if** it is larger than the distance of the two equal builds and if hardly any random
   mixture of the visits of a round (2 in 1000) shows one as large. Everything else is listed as "no difference beyond
   chance".

So the numbers of a run are reliable if the last line says that the equal builds were not told apart and the distance is
small against what one wants to see. If it is not, the machine was busy: run it again, not longer. With hundreds of
comparisons one false alarm now and then is to be expected; a build is called slower when the scenario is still slower
in a second run of its group.

## Proof that it sees a difference

A tool that never reports anything looks just as calm. So today's build was compared with a copy that is slower on
purpose: every move of the pointer costs 5 ms more, and every step of a new size makes one more layout (web: the whole
page is laid out once more and back; desktop: one more frame is built). 3 rounds, `one-page`, processor at full speed,
2026-12-31. The machine was shared: the load before a visit was up to 8.7 in the web runs and 1.9 in the desktop run.

| Host | Scenario | Today | Slowed | Difference | Work today | Difference | Reported as |
|---|---|---:|---:|---:|---:|---:|---|
| web | a sample of the pen | 23 | 28 | **+5.3** | 1.1 | **+3.8** | slower, more work |
| web | narrower | 42 | 44 | +1.4 | 9.7 | **+2.4** | more work |
| web | wider | 41 | 45 | +3.4 | 9.1 | **+2.4** | more work |
| web | narrower, settings open | 50 | 55 | **+4.5** | 6.9 | **+3.8** | slower, more work |
| web | wider, settings open | 51 | 54 | **+3.3** | 5.7 | **+3.8** | slower, more work |
| web | over a change of the layout, menu open | 61 | not told | not told | 24 | not told | nothing |
| desktop | a sample of the pen | 23 | 28 | **+5.1** | 1.2 | **+4.7** | slower, more work |
| desktop | narrower, wider | 24, 9.6 | 23, 10 | -0.6, +0.4 | 3.6, 3.4 | **+1.2, +1.1** | more work |
| desktop | narrower, wider, settings open | 22, 9.4 | 22, 9.5 | -0.3, +0.2 | 3.7, 3.6 | **+1.6, +1.3** | more work |
| desktop | over a change of the layout, menu open | 12 | 12 | 0.0 | 4.7 | **+1.1** | more work |

All in milliseconds, bold is what the tool counts as a difference.

- The delay shows up in the scenarios it belongs to and in no other: opening panels on both hosts, and the search and
  the names on the web, were reported as unchanged.
- The equal builds were never told apart. In half of the scenarios they were at most 3 % apart in time and 5 % in work,
  in 95 % at most 10.4 % and 22.8 %.
- What it does not see: on the web the extra layout is lost in "menu open", which has only 6 steps per visit and costs
  24 ms anyway. A smaller extra layout (the page 1 % narrower and back, on an empty page) was not seen in any scenario
  either, neither in time nor in work: what costs so little is below the noise.
- The web rows come from two runs, one for the pen, one for resizing with the larger layout.

## Results

Not measured yet. To be filled in from the two commands above, 5 rounds on a quiet machine, with processor, graphics and
browser version as the report prints them.

### Web, processor at full speed

*(empty)*

### Web, processor slowed 6 times

*(empty)*

### Desktop (Linux)

*(empty)*

### Size of the download

*(empty)*

## What is open

Linux with a drawing processor is one of many places the interface runs. Nothing below has a number yet.

| Where | What differs | Who | How |
|---|---|---|---|
| Android, Chrome | slow processor, 90 or 120 Hz, touch, the page list as a drawer | the user, own phone | connect with USB, `chrome://inspect`, record page change, scrolling and one stroke in the Performance panel; later `measure-web.js` over the debugging port, which it cannot do yet |
| iPhone and iPad, Safari | another engine, the memory limit of a tab, no frame trace | the user, own device with a Mac | Web Inspector, Timelines: frames and memory for the same steps; the tools here do not run there |
| Safari on macOS | another engine | whoever has a Mac | as on the iPhone; Playwright's WebKit is not Safari and has no frame trace, so it is no substitute |
| macOS, desktop | Metal, its own text drawing, canvas read back into a picture | whoever has a Mac | not measurable with these tools (X11); the frame trace of the app and Instruments, or a port of `times.rs` to that system's events and screen capture |
| Windows, desktop | D3D11, the canvas in a window of its own, real pen | the user, own Windows machine | the frame trace of the app for a sample of the pen and resizing, PresentMon for frames that reach the display; `times.rs` has no part for Windows |
| Windows, web | the usual browser with a real graphics chip | the user, own Windows machine | `measure.js web` should run there with a build made elsewhere; not tried |
| Linux with a graphics chip | drawing costs less, copying costs more | an agent, once a machine with one is free for it | the web part without the SwiftShader switches, the desktop part on a real display |
