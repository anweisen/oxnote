# What the interface costs

Question: how long does a user wait for the interface today, on the web and on the desktop, and does a step of M25 make
any of it slower? The tools measure any two builds against each other, so the same question can be asked after each
step.

State 2026-12-31: tools and scenarios are ready and proven with builds that were made slower on purpose (below). **The
numbers of today are not measured yet**, the tables under "Results" are empty.

## How to run it

```sh
scripts/measure.sh web                        # today, against itself
scripts/measure.sh desktop
scripts/measure.sh report target/interface-web.jsonl
# any two commits; values of their own, next to those of today
OUT=target/compare-web.jsonl scripts/measure.sh web before=main after=HEAD
OUT=target/compare-desktop.jsonl scripts/measure.sh desktop before=main after=HEAD
# a second, independent run of one group, on the notebooks that have it, to believe or drop what the first one said
OUT=target/compare-web-pen.jsonl scripts/measure.sh web before=main after=HEAD --groups pen \
  --notebooks one-page,ink-20000
```

The script builds the commits as they are shipped, each in a source folder of its own and without any setting of the
caller, makes the notebooks, says how long the measurement takes, runs it and prints the tables below as Markdown. The
first build is the one the others are compared with. A finished build is used again only if its files still have the sum
they had.

- **One file of values is one experiment.** Its first line says what is measured: the builds in their order with the sum
  of their files, rounds, notebooks, groups, speeds, the sums of the notebooks and of the tool, processor, system,
  browser and what draws. If any of that differs, the file is refused; take another one with `OUT=<file>`.
- **Stopped** (Ctrl+C, power, usage limit)? The same command goes on after the last whole round of a notebook. A round
  that was not finished is measured again.
- **Any failure ends the run** with an error and what the program said: a visit that does not answer within its time, a
  browser that dies, a result that never shows. Nothing is tried twice, and no browser or app stays behind.
- Only a part, in a file of its own: `--groups pen,type`, `--notebooks one-page`, `--slow 1`. A group finds the same
  whether it runs alone or with others: each has a new browser or program and a new copy of the notebook.
- Both parts run on Linux only and need Node 22 (`NODE=<program>` if `node` is another one). The web part also needs
  Playwright and its Chromium: `npm ci --ignore-scripts && npx playwright install chromium` in `web/test`, or
  `NODE_PATH` for a Playwright that is there. The desktop part needs `Xvfb`. Builds and notebooks are in
  `$TMPDIR/oxnote-measure` (`WORK`; about 5 GB, may be deleted).
- Nothing else may run on the machine. The report names the highest load it saw before a visit; a part of that comes
  from the measurement itself.

**Time:** the full run takes about two hours on the web and 50 minutes on the desktop, 5 rounds each, and half as much
again with a second build to compare; building comes on top. The script says it before it starts.

## How it is measured

**A time ends with the picture that shows the result, not with a function.** A click handler that returns after 1 ms
says nothing about when the user sees anything.

- Web: Chromium, headless, 60 Hz, window of 1280 x 800, WebGL2 drawn by the processor (SwiftShader). A script in the
  page looks in each frame, after the layout and before the painting, whether the result is there. Chromium's own trace
  says which picture that frame became and when it was presented. A frame that was dropped or shown only in part does
  not count: its content is in the next whole picture. If the frame had nothing new to draw, the result is in the
  picture of the last one that had. A trace that cannot answer ends the run. The start is the time stamp the browser
  gave the input.
- Desktop: the released program on a display of its own (Xvfb), drawing with the processor (Mesa lavapipe, unless
  `VK_LOADER_DRIVERS_SELECT` says otherwise), `--readback` canvas. Keys, buttons and the pointer come through the X
  server as from a hand. The end is the moment the X server has the pixels of the result in the part of the window that
  is meant. The program is not changed and does not know that it is measured; its automation channel is asked only
  between the times. (The test talks to the X server with `x11rb`, which GPUI brings along anyway; it is a dependency of
  the tests only.)

Every time leaves out the way from the device to the browser or X server, and from there to the glass. A real graphics
chip draws faster than the processor does here: the numbers compare builds, they are not what a user with a graphics
chip waits.

**Work** is what the main thread did for one action. It is steadier than the time to the picture, which is rounded up to
the next frame: a change that costs 3 ms may not move the picture today and lose a frame tomorrow. Web: the time from
the input to the end of the frame with the result that lies in tasks of the page's main thread, waiting inside a task
included. Desktop: the processor time of the program's main thread until the picture was there. The two cannot be
compared with each other. What a build does after the picture is not in it.

For scrolling and the pen, work is everything from the first input to the picture with the last one, divided by the
number of inputs that were sent. How many of them can be seen, and so have a time, changes nothing in it. On the desktop
each stroke ends with a longer move onto empty paper, so that its last sample can always be seen; one that is never seen
ends the run with an error.

**Missed frames** are the pictures a display of 60 Hz did not get while scrolling and drawing, as a share of those it
had room for. Only pictures that show something new of the list or the ink count, from the first input until the last
one is shown, so a stall at the start or the end counts too. One frame between an input and its picture is no miss.

### Notebooks

`one-page` (one empty page), `many-30000` (30,000 pages in 200 sections, titles of 12 to 40 letters), `ink-20000` (an
empty page and one with 20,000 strokes). `many-3000` on request. All come from `oxnote_core::synthetic` and are the same
in each run.

### Scenarios

| Group | Scenario | Starts | Ends: this is in a picture |
|---|---|---|---|
| start | first picture | web: the page is asked for. Desktop: the program is started | web: the gear in the bar. Desktop: the title bar has more than one colour |
| start | first control that answers | as above | web: the settings, no longer transparent; the gear is pressed in each frame until they open. Desktop: the colours of the pen in the tool bar; the pen is pressed in each frame |
| start | open the notebook (web) | the button of the folder picker is released | the page, and its row marked in the list |
| start | start with a notebook (desktop) | the program is started with the folder | page and list as they stay |
| start | first point of the first stroke, of the next | the pen goes down | the first piece of ink, after one move of 7 points (web) or 14 (desktop) |
| page | change of page, first picture; for the first time and again | web: button released on the row. Desktop: pressed, released at once | web: the first drawing of the canvas for that page, its title in the bar. Desktop: its title on the page |
| page | the page with 20,000 strokes, nothing left to do | as above | web: the last picture before nothing was loading or waiting to be drawn. Desktop: the page as it stays |
| type | a letter in the search (web) | key down | the letter in the field and the first hit marked in the list |
| type | F2, a letter in a name, Enter (web) | key down | the field; the letter in it; the new name in the list and in the bar |
| list | scrolling | each turn of the wheel, 60 turns of 40 points down and as many up on the web, at most to the end of the list; 60 notches each way on the desktop; both 120 a second | the list moved at least as far as up to this turn, filled at both edges (desktop: at the one where rows come in) |
| list | jump to the end or the start | key down (End, Home) | the list at that end, filled at both edges |
| resize | narrower and wider, without and with the settings open | web: the page hears of its new size. Desktop: the window has it | web: everything around the page is where it was at this size in a walk before the times, and the canvas has a picture of its new size. Desktop: the bars and a line across list, page and settings are as they stay |
| resize | menu open | as above | as above. The menu was open before; on the web it closes with the first step, so each change is one step |
| panels | settings, menu of the sync button, sync details, menu of the touch switch (right click), page list | web: button released (right click: pressed). Desktop: pressed, released at once; the sync details by Enter in the menu | the panel can be seen at all; the rest of an animation is not inside |
| pen | a sample of the pen (in `ink-20000` on the page with the strokes) | each of 120 samples a second for one second, three strokes | web: the first drawing after the viewer was given the sample. Desktop: ink at the place of the sample |
| reader | a letter in the search, change of page, jumps in the list, opening the settings, with a screen reader on (web) | as above | as above |
| memory | at rest, during and after a walk through the list and ten pages | | see below |

- **Steps of the resizing:** 1280, 1160, 1120, 1080, 1040, 1000, 960, 840, 800, 680, 640, 600 and back, twice. A step
  over a change of the layout has a row of its own in each direction, the others are put together. Today it changes at
  1120, 960 and 672 on the web, at 1140, 1050, 820 and 610 on the desktop.
- **Cold** is a start with nothing kept from before (web: a new browser; desktop: empty folders for settings and caches,
  though the system may still have the program in memory). **Warm** is the start after it, with the notebook as it was
  then.
- **Not counted on the desktop:** samples of the pen over ink that is there already, which cannot be seen. The number of
  values says how many were left ("357 of 360").
- **The list on the web** has only the pages of the open section open, so in `many-3000` it is just about 500 points
  longer than its window; `many-30000` is long enough.
- **Not on the desktop,** because it does not exist there: a search in the page list, a field for the name of a page.
  Not measured there: a slower processor (Chromium can do that for a page, nothing does it reliably for a program).
- **Screen reader:** the browser is told that one is there and keeps its tree of the page up to date
  (`--force-renderer-accessibility`); the trace has to show that work. What a real screen reader asks for and says is
  not in it.
- **Memory, web:** what V8 holds for the page, the memory of its buffers (this includes the copy of the notebook that
  stands in for the folder), and that of the Rust code, which only ever grows. At rest it is read after a collection,
  during the walk after each step without one. Not in it: workers, the browser itself, the graphics memory. **Desktop:**
  what the whole program has in memory, and the most it ever had since its start, the start itself included.
- **Size of the download:** every file the first start asks for until nothing has been asked for during 2 seconds, no
  notebook open, each counted once: plain, and compressed one by one (gzip 9, brotli 11). The report lists them.

## How to read it

Machines have moods: the same program is some percent slower a minute later.

1. **Order.** In a round the builds take turns, then again in the opposite order (A B A', then A' B A), so a machine
   that gets slower meets all alike.
2. **The first build runs as if it were two,** A and A'. The number after ± is the largest distance those two had in any
   round. That is noise by definition: nothing smaller can be seen in this run.
3. **Each number is judged for itself:** median, 95 %, worst, missed frames and work. The difference in brackets is the
   middle one of the rounds. There are three answers:
   - **slower or faster** (more or less), bold in the table and in the list "Differences": further away than the noise,
     and on the same side of both A and A' in every round.
   - **unclear, measure again,** with a question mark and in a list of its own: further away than the noise in the
     middle, but not every round agrees. That is no "nothing changed".
   - **within the noise,** without a mark. Only if all rows are like this does the report say that there are no
     differences.
4. **5 rounds, not more, and nothing is judged below.** The more rounds, the less likely that all agree: more of them
   hide a small real change instead of finding it. A question that is left is answered by a second, independent run of
   that group, in a file of its own.
5. **Chance has its hits.** With equal builds and 5 rounds, about 2 of 1000 numbers come out as slower or faster, and
   about 17 of 1000 as unclear (tried with made-up values). A full comparison on both hosts has about 1400 numbers: 2 to
   3 differences by chance, and about 25 unclear ones. So a single small hit counts only when a second run of its group
   says the same. The same for an unclear one: a difference in the second run, or unclear again in the same direction,
   is to be taken as real.

A row that says nothing is not a proof that nothing changed. The ± says how restless the machine was, not how large a
change could hide; if it is large against what one wants to see, run it again.

Each build has as many values as any other: the first one has two rows, A and A' ("today" and "today again"). The 95 %
of 20 values is the second largest, that of 10 or fewer is the worst one: so for the starts, with 2 values in a round,
both columns say the same.

## Proof that it sees a difference

A tool that never reports anything looks just as calm. So today's build was compared with two copies that were made
worse on purpose, 5 rounds, `one-page`, processor at full speed, 2026-12-31:

- **slowed:** each move of the pointer costs 5 ms more, and each step of a new size makes one more layout (web: the
  whole page is laid out once more and back; desktop: one more frame is built).
- **late:** only one move of the pointer in 20 costs 60 ms more, which makes about one frame in 10 late. Resizing is as
  today.

The machine was shared: the load before a visit was up to 9.2 in the web run (groups `resize`, `panels`, `pen`) and 5.9
in the desktop run (`resize`, `pen`). In milliseconds, bold is what the tool called a difference:

| Host | Scenario | | Today | Slowed | Late |
|---|---|---|---:|---:|---:|
| web | a sample of the pen | median | 23 ±2.4 | **+5.3** | **+2.5** |
| | | 95 % | 33 ±1.9 | **+5.4** | **+44** |
| | | worst | 47 ±9.7 | +8.2 | **+61** |
| | | missed frames, points | 0.2 % ±0.5 | **+1.2** | **+20** |
| | | work | 1.2 ±0.1 | **+3.6** | **+1.5** |
| web | narrower, steps without a change | median | 33 ±2.2 | **+3.2** | -0.6 |
| | | work | 18 ±3.3 | +0.8 | 0.0 |
| web | narrower, settings open, steps without a change | median | 39 ±0.9 | **+3.8** | +0.7 |
| | | work | 4.0 ±0.6 | **+4.0** | -0.3 |
| web | narrower: 1000 to 960 | work | 4.0 ±1.4 | **+4.5** | +0.2 |
| desktop | a sample of the pen | median | 23 ±0.2 | **+4.9** | **+4.2** |
| | | 95 % | 30 ±0.2 | **+15** | **+53** |
| | | worst | 36 ±3.1 | **+15** | **+62** |
| | | missed frames, points | 0.0 % ±0.0 | **+19** | **+33** |
| | | work | 1.1 ±0.1 | **+4.8** | **+2.6** |
| desktop | narrower, steps without a change | work | 2.9 ±0.3 | **+0.5** | +0.1 |
| desktop | wider, steps without a change | work | 2.9 ±0.2 | **+0.4** | 0.0 |

- **Late frames are seen where they are:** in the 95 %, the worst value and the missed frames, many times larger than in
  the median.
- The late build resizes and opens panels like today's. It was called different in none of those rows, on either host.
  By today's rules 3 of them would be unclear, all by chance: web, wider from 640 to 680, work +3.1 with ±2.9; desktop,
  narrower from 1160 to 1120 with the settings open, 95 % and worst +4.7 with ±0.5.
- The slowed build was called different in one row where the reason is not known: opening the sync details on the web,
  median +3.2 ms with ±2.8. It may be chance; a second run would tell. 8 more of its rows would be unclear today, all in
  resizing, where it is slower.
- This run is from before later repairs of the tools: the first ink on the web was read one frame late, the work of a
  stream was divided by the samples that could be seen (119 of 120 on the desktop), the last sample of a stroke was not
  waited for there, and "unclear" did not exist. The first is not in these rows, the second and third change the work of
  the pen on the desktop by about 0.1 ms.
- **What it does not see:** on the desktop one more built frame costs about 0.5 ms. It shows in the two rows with the
  most values and was not called different in any row of a single change of the layout, nor with the settings or the
  menu open. On the web the extra layout, about 4 ms, counts in most rows of a single change of the layout, but not in
  all: a change that lays out much anyway (menu open at 1120 and 672, ±14 and ±21 ms of work) hides it.

## Results

Not measured yet. To be filled in from the first two commands above, 5 rounds on a quiet machine, with processor,
graphics and browser version as the report prints them.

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
| Windows, web | the usual browser with a real graphics chip | the user, own Windows machine | Performance panel of the browser, as on Android; the tools run on Linux only |
| Screen readers as people use them | what they ask the browser for and when they speak; on the desktop GPUI rebuilds all parts for one | the user on Windows (NVDA), whoever has a Mac (VoiceOver); Linux desktop (Orca): an agent, on a machine with a session | by hand with each step that touches a control: list, menu, dialog, field; time from key to speech from a screen recording with sound. The web group `reader` measures only the work of the browser |
| Linux with a graphics chip | drawing costs less, copying costs more | an agent, once a machine with one is free for it | the web part without the SwiftShader switches, the desktop part on a real display |
