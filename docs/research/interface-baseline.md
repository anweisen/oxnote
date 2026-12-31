# What the interface costs

Question: how long does a user wait for the interface today, on the web and on the desktop, and does a step of M25 make
any of it slower? The tools measure any two builds against each other, so the same question can be asked after each
step.

State 2026-12-31: tools and scenarios are ready and proven with builds that were made slower on purpose (below). Today's
numbers are under "Results", first in short, then every row.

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
| resize | narrower and wider, without and with the settings open (in `ink-20000` on the page with the strokes) | web: the page hears of its new size. Desktop: the window has it | web: everything around the page is where it was at this size in a walk before the times, and the canvas has a picture of its new size. Desktop: the bars and a line across list, page and settings are as they stay |
| resize | menu open | as above | as above. The menu was open before; on the web it closes with the first step, so each change is one step |
| panels | settings, menu of the sync button, sync details, menu of the touch switch (right click), page list | web: button released (right click: pressed). Desktop: pressed, released at once; the sync details by Enter in the menu | the panel can be seen at all; the rest of an animation is not inside |
| pen | a sample of the pen (in `ink-20000` on the page with the strokes) | each of 120 samples a second for one second, three strokes | web: the first drawing after the viewer was given the sample. Desktop: ink at the place of the sample |
| pen | the pen is lifted; the same for a stroke that is the only one to undo, which turns Undo on (since M25-3) | the lift, after a rest with the pen down | web: the first drawing after the stroke was stored. Desktop: the next picture of the window; its work is all until the window rests |
| reader | a letter in the search, change of page, jumps in the list, opening the settings, with a screen reader on (web) | as above | as above |
| memory | at rest, during and after a walk through the list and ten pages | | see below |

- **Steps of the resizing:** 1280, 1160, 1120, 1080, 1040, 1000, 960, 840, 800, 680, 640, 600 and back, twice. A step
  over a change of the layout has a row of its own in each direction, the others are put together. Today it changes at
  1120, 960 and 672 on the web, at 1140, 1050, 960, 672 and 610 on the desktop (820 instead of 960 and 672 before M25-3).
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

Build `c632afea`, 2026-12-31, the first two commands above, 5 whole rounds each. Processor Intel Core Ultra 7 255H, Linux
6.12, **no graphics chip used on either host**: Chromium 158 draws with SwiftShader, the desktop with Mesa's lavapipe. No
build or test of ours ran beside it, but the machine is shared: the highest load before a visit was 10.3 (web) and 9.0
(desktop) on 16 threads. The number after ± is the distance of today's build to itself; the rows "today again" are left
out. Times in milliseconds.

### In short

Median, and 95 % after the stroke. Web and desktop have different start and end marks (table above), so a row compares the
hosts only roughly.

| What | Notebook | Web | Web, slowed 6 times | Desktop |
|---|---|---:|---:|---:|
| a sample of the pen | `one-page` | 23 / 34 | 25 / 35 | 23 / 30 |
| first point of the first stroke, warm | `one-page` | 87 / 183 | 135 / 158 | 17 / 25 |
| first point of the next stroke, warm | `one-page` | 22 / 58 | 24 / 37 | 18 / 20 |
| first control that answers, cold | `one-page` | 1012 / 1082 | 1578 / 1660 | 373 / 397 |
| change of page, first time | `many-30000` | 41 / 101 | 47 / 121 | 33 / 41 |
| scrolling the list | `many-30000` | 90 / 219 | 88 / 221 | 12 / 19 |
| its missed frames | `many-30000` | 43 % | 49 % | 0 % |
| opening the settings | `many-30000` | 155 / 206 | 196 / 283 | 21 / 35 |

- **A running stroke is about as fast on both hosts**: medians of 23 ms on an empty page, 95 % 34 ms on the web and
  30 ms on the desktop, 0 to 0.7 % missed frames. On the page with 20,000 strokes the desktop can show only 2,070 of
  3,600 samples as ink of their own, so its times there are of those. A slower processor was tried on the web only and
  hardly changes the stroke.
- **Scrolling the list on the web misses the most frames**: 43 %, with a slowed processor 49 %. Its work is 4.2 ms for
  each turn of the wheel that was sent, slowed 5.8 ms, which is half of the 8.3 ms between two turns. The browser joins
  turns, so about 900 of 1,200 have a time, and several are on their way at once: the work cannot be taken off the
  90 ms to find the rest. What the wait consists of is open (drawing without a graphics chip, or the page): M26-1 has
  to measure it on a real one before and after.
- **The first stroke on the web** waits 85 to 172 ms at full speed, with little work of the main thread in it (7 to
  10 ms on the empty page). Desktop: 16 to 19.
- **The first control that answers on the web**, cold, takes about 1.0 s, and the main thread is busy for 0.9 of it.
  That includes what the browser itself does there, so it is the place to look, not yet proof that it is all ours. The
  first picture is there after 0.35 s.
- Numbers with a large ± (first strokes and first pictures on the web, 10 values each) are only an order of magnitude.

### What step 1 itself changed

Step 1 repaired five mistakes in the app and added checks beside the code. The app before it (`c08c56e8`) against
`c632afea`, 2026-12-31, groups `panels` and `pen`, notebooks `one-page` and `many-30000`, 5 whole rounds, both hosts, the
web at both speeds: no median, tail, missed frame or amount of work further apart than the equal builds in every round,
and the download is the same size. One row was unclear (desktop, menu of the sync button, work +0.2 ms); a second run
of 10 rounds found no difference there.

Not measured: the settings button and the choices of the pen pressure on the desktop now act when the key comes up, as
all other buttons do, no longer when it goes down. By keyboard they answer later by the time the key is held.

### Web, processor at full speed

| Notebook | Scenario | Median | 95 % | Worst | Missed | Work | Values |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| one-page | start: first picture, cold | 346 ±301 | 647 ±295 | 647 ±295 |  | 61 ±278 | 10 |
| one-page | start: first control that answers, cold | 1012 ±262 | 1082 ±278 | 1082 ±278 |  | 919 ±229 | 10 |
| one-page | open the notebook: its page is there, cold | 303 ±95 | 393 ±172 | 393 ±172 |  | 144 ±89 | 10 |
| one-page | first point of the first stroke, cold | 172 ±96 | 215 ±82 | 215 ±82 |  | 9.6 ±6.3 | 10 |
| one-page | first point of the next stroke, cold | 23 ±17 | 69 ±29 | 69 ±29 |  | 3.4 ±1.9 | 10 |
| one-page | start: first picture, warm | 123 ±109 | 282 ±177 | 282 ±177 |  | 79 ±72 | 10 |
| one-page | start: first control that answers, warm | 553 ±154 | 678 ±212 | 678 ±212 |  | 491 ±182 | 10 |
| one-page | open the notebook: its page is there, warm | 201 ±82 | 233 ±72 | 233 ±72 |  | 69 ±39 | 10 |
| one-page | first point of the first stroke, warm | 87 ±102 | 183 ±184 | 183 ±184 |  | 6.6 ±99 | 10 |
| one-page | first point of the next stroke, warm | 22 ±18 | 58 ±36 | 58 ±36 |  | 3.2 ±1.4 | 10 |
| one-page | a letter in the search | 32 ±1.8 | 76 ±33 | 149 ±59 |  | 3.2 ±2.2 | 120 |
| one-page | F2 opens the field for a name | 24 ±4.5 | 68 ±18 | 73 ±18 |  | 2.5 ±0.5 | 30 |
| one-page | a letter in a name | 24 ±1.7 | 54 ±7.9 | 67 ±14 |  | 1.9 ±0.2 | 120 |
| one-page | Enter: the new name is in the list and above | 27 ±5.9 | 38 ±2.6 | 45 ±2.6 |  | 4.6 ±1.4 | 30 |
| one-page | narrower: steps without a change | 33 ±2.9 | 80 ±20 | 105 ±20 |  | 17 ±2.2 | 160 |
| one-page | narrower: 1160 to 1120 | 38 ±4.6 | 46 ±16 | 47 ±16 |  | 7.4 ±5.6 | 20 |
| one-page | narrower: 1000 to 960 | 30 ±3.0 | 34 ±2.4 | 36 ±2.4 |  | 3.7 ±0.7 | 20 |
| one-page | narrower: 680 to 640 | 23 ±1.1 | 26 ±3.0 | 29 ±3.0 |  | 5.1 ±1.0 | 20 |
| one-page | wider: steps without a change | 35 ±3.6 | 77 ±4.8 | 90 ±13 |  | 20 ±2.4 | 160 |
| one-page | wider: 640 to 680 | 36 ±6.5 | 48 ±4.4 | 53 ±4.4 |  | 11 ±2.4 | 20 |
| one-page | wider: 960 to 1000 | 30 ±3.8 | 38 ±9.3 | 39 ±9.3 |  | 4.0 ±1.4 | 20 |
| one-page | wider: 1120 to 1160 | 33 ±2.4 | 39 ±6.8 | 44 ±6.8 |  | 4.0 ±0.8 | 20 |
| one-page | menu open: 1160 to 1120 | 84 ±18 | 113 ±32 | 113 ±32 |  | 42 ±29 | 10 |
| one-page | menu open: 1120 to 1160 | 35 ±4.4 | 39 ±5.9 | 39 ±5.9 |  | 3.4 ±1.8 | 10 |
| one-page | menu open: 1000 to 960 | 32 ±8.7 | 35 ±8.4 | 35 ±8.4 |  | 4.0 ±1.9 | 10 |
| one-page | menu open: 960 to 1000 | 31 ±2.8 | 34 ±3.3 | 34 ±3.3 |  | 3.5 ±0.7 | 10 |
| one-page | menu open: 680 to 640 | 22 ±2.7 | 25 ±4.7 | 25 ±4.7 |  | 4.6 ±2.4 | 10 |
| one-page | menu open: 640 to 680 | 50 ±12 | 55 ±11 | 55 ±11 |  | 20 ±16 | 10 |
| one-page | narrower, settings open: steps without a change | 39 ±1.8 | 49 ±6.0 | 55 ±3.7 |  | 4.3 ±0.5 | 160 |
| one-page | narrower, settings open: 1160 to 1120 | 43 ±8.0 | 55 ±13 | 60 ±13 |  | 4.2 ±0.6 | 20 |
| one-page | narrower, settings open: 1000 to 960 | 42 ±4.6 | 47 ±6.6 | 48 ±6.6 |  | 4.2 ±0.8 | 20 |
| one-page | narrower, settings open: 680 to 640 | 35 ±5.9 | 44 ±5.9 | 45 ±5.9 |  | 4.8 ±0.8 | 20 |
| one-page | wider, settings open: steps without a change | 40 ±1.5 | 49 ±6.6 | 53 ±6.7 |  | 4.1 ±0.4 | 160 |
| one-page | wider, settings open: 640 to 680 | 37 ±4.8 | 41 ±6.0 | 42 ±6.0 |  | 6.5 ±1.2 | 20 |
| one-page | wider, settings open: 960 to 1000 | 42 ±2.9 | 48 ±3.6 | 48 ±3.6 |  | 4.3 ±2.3 | 20 |
| one-page | wider, settings open: 1120 to 1160 | 45 ±8.4 | 53 ±11 | 55 ±11 |  | 3.9 ±1.3 | 20 |
| one-page | open: settings | 125 ±52 | 182 ±57 | 229 ±57 |  | 11 ±4.3 | 50 |
| one-page | open: menu of the sync button | 43 ±2.7 | 124 ±48 | 161 ±48 |  | 6.5 ±2.1 | 50 |
| one-page | open: menu of the touch switch | 63 ±4.8 | 128 ±41 | 165 ±41 |  | 8.2 ±2.0 | 50 |
| one-page | open: sync details, from its menu | 39 ±1.5 | 61 ±32 | 78 ±32 |  | 8.3 ±5.9 | 50 |
| one-page | open: page list | 41 ±2.5 | 54 ±17 | 81 ±17 |  | 8.6 ±1.2 | 50 |
| one-page | a sample of the pen | 23 ±2.3 | 34 ±2.6 | 38 ±6.7 | 0.4 % ±0.5 | 1.1 ±0.1 | 3600 |
| one-page | screen reader on: a letter in the search | 71 ±20 | 132 ±118 | 190 ±118 |  | 5.2 ±5.9 | 30 |
| one-page | screen reader on: open: settings | 139 ±10 | 188 ±30 | 192 ±30 |  | 16 ±4.9 | 30 |
| one-page | JavaScript, notebook open, at rest | 4.5 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, buffers, notebook open, at rest | 1.1 MB ±0.0 |  |  |  |  | 10 |
| one-page | Rust (wasm), notebook open, at rest | 6.6 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, most after any step of the walk | 5.0 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, buffers, most after any step of the walk | 1.1 MB ±0.0 |  |  |  |  | 10 |
| one-page | Rust (wasm), most after any step of the walk | 6.6 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, after the walk | 4.6 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, buffers, after the walk | 1.1 MB ±0.0 |  |  |  |  | 10 |
| one-page | Rust (wasm), after the walk | 6.6 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | start: first picture, cold | 357 ±127 | 632 ±256 | 632 ±256 |  | 79 ±128 | 10 |
| many-30000 | start: first control that answers, cold | 1040 ±152 | 1118 ±79 | 1118 ±79 |  | 910 ±171 | 10 |
| many-30000 | open the notebook: its page is there, cold | 485 ±73 | 544 ±59 | 544 ±59 |  | 318 ±50 | 10 |
| many-30000 | first point of the first stroke, cold | 123 ±109 | 228 ±121 | 228 ±121 |  | 24 ±21 | 10 |
| many-30000 | first point of the next stroke, cold | 68 ±29 | 101 ±61 | 101 ±61 |  | 12 ±11 | 10 |
| many-30000 | start: first picture, warm | 144 ±74 | 339 ±126 | 339 ±126 |  | 94 ±66 | 10 |
| many-30000 | start: first control that answers, warm | 513 ±79 | 605 ±105 | 605 ±105 |  | 449 ±88 | 10 |
| many-30000 | open the notebook: its page is there, warm | 366 ±50 | 386 ±113 | 386 ±113 |  | 224 ±77 | 10 |
| many-30000 | first point of the first stroke, warm | 106 ±37 | 172 ±43 | 172 ±43 |  | 34 ±36 | 10 |
| many-30000 | first point of the next stroke, warm | 41 ±20 | 87 ±24 | 87 ±24 |  | 4.9 ±2.7 | 10 |
| many-30000 | change of page, for the first time: first picture | 41 ±4.0 | 101 ±29 | 107 ±29 |  | 5.9 ±2.5 | 70 |
| many-30000 | change of page, again: first picture | 39 ±2.3 | 46 ±5.3 | 49 ±5.3 |  | 4.7 ±2.4 | 70 |
| many-30000 | a letter in the search | 38 ±3.0 | 159 ±25 | 169 ±25 |  | 14 ±5.4 | 120 |
| many-30000 | F2 opens the field for a name | 24 ±3.0 | 37 ±4.7 | 39 ±4.7 |  | 2.8 ±0.9 | 30 |
| many-30000 | a letter in a name | 24 ±3.4 | 45 ±7.5 | 49 ±16 |  | 1.9 ±0.5 | 120 |
| many-30000 | Enter: the new name is in the list and above | 85 ±9.2 | 111 ±17 | 111 ±17 |  | 65 ±8.0 | 30 |
| many-30000 | scrolling the list | 90 ±9.8 | 219 ±35 | 256 ±43 | 43 % ±9.7 | 4.2 ±1.3 | 916 of 1200 |
| many-30000 | jump to the end or the start of the list | 53 ±10 | 107 ±19 | 130 ±19 |  | 6.5 ±2.1 | 60 |
| many-30000 | narrower: steps without a change | 36 ±4.4 | 83 ±7.0 | 102 ±18 |  | 17 ±2.5 | 160 |
| many-30000 | narrower: 1160 to 1120 | 38 ±5.1 | 53 ±11 | 58 ±11 |  | 9.2 ±8.2 | 20 |
| many-30000 | narrower: 1000 to 960 | 34 ±2.7 | 40 ±4.4 | 41 ±4.4 |  | 4.3 ±1.2 | 20 |
| many-30000 | narrower: 680 to 640 | 23 ±2.3 | 25 ±4.5 | 27 ±4.5 |  | 5.1 ±1.4 | 20 |
| many-30000 | wider: steps without a change | 37 ±3.5 | 82 ±8.8 | 104 ±15 |  | 19 ±3.8 | 160 |
| many-30000 | wider: 640 to 680 | 43 ±8.4 | 50 ±7.6 | 53 ±7.6 |  | 16 ±5.4 | 20 |
| many-30000 | wider: 960 to 1000 | 35 ±5.5 | 40 ±6.9 | 42 ±6.9 |  | 5.0 ±2.0 | 20 |
| many-30000 | wider: 1120 to 1160 | 36 ±4.2 | 45 ±8.4 | 46 ±8.4 |  | 4.3 ±1.0 | 20 |
| many-30000 | menu open: 1160 to 1120 | 89 ±32 | 121 ±35 | 121 ±35 |  | 46 ±29 | 10 |
| many-30000 | menu open: 1120 to 1160 | 37 ±3.5 | 46 ±6.5 | 46 ±6.5 |  | 4.9 ±0.6 | 10 |
| many-30000 | menu open: 1000 to 960 | 33 ±7.4 | 40 ±9.0 | 40 ±9.0 |  | 5.0 ±2.6 | 10 |
| many-30000 | menu open: 960 to 1000 | 34 ±11 | 47 ±13 | 47 ±13 |  | 3.9 ±1.5 | 10 |
| many-30000 | menu open: 680 to 640 | 23 ±7.1 | 24 ±17 | 24 ±17 |  | 5.0 ±7.5 | 10 |
| many-30000 | menu open: 640 to 680 | 49 ±12 | 57 ±5.2 | 57 ±5.2 |  | 20 ±16 | 10 |
| many-30000 | narrower, settings open: steps without a change | 42 ±1.6 | 50 ±3.7 | 58 ±6.7 |  | 4.3 ±0.5 | 160 |
| many-30000 | narrower, settings open: 1160 to 1120 | 46 ±4.4 | 52 ±8.3 | 54 ±8.3 |  | 4.6 ±1.4 | 20 |
| many-30000 | narrower, settings open: 1000 to 960 | 44 ±5.2 | 49 ±7.7 | 55 ±7.7 |  | 4.5 ±1.8 | 20 |
| many-30000 | narrower, settings open: 680 to 640 | 40 ±6.0 | 43 ±4.7 | 43 ±4.7 |  | 4.9 ±1.7 | 20 |
| many-30000 | wider, settings open: steps without a change | 43 ±1.4 | 51 ±3.5 | 56 ±4.4 |  | 4.1 ±0.6 | 160 |
| many-30000 | wider, settings open: 640 to 680 | 41 ±3.3 | 46 ±8.5 | 48 ±8.5 |  | 8.3 ±3.4 | 20 |
| many-30000 | wider, settings open: 960 to 1000 | 45 ±3.4 | 52 ±5.1 | 56 ±5.1 |  | 4.9 ±1.2 | 20 |
| many-30000 | wider, settings open: 1120 to 1160 | 50 ±4.0 | 52 ±2.4 | 56 ±2.4 |  | 5.4 ±2.1 | 20 |
| many-30000 | open: settings | 155 ±36 | 206 ±61 | 240 ±61 |  | 13 ±6.2 | 50 |
| many-30000 | open: menu of the sync button | 44 ±13 | 126 ±49 | 130 ±49 |  | 6.7 ±1.4 | 50 |
| many-30000 | open: menu of the touch switch | 66 ±4.1 | 130 ±35 | 144 ±35 |  | 8.4 ±1.3 | 50 |
| many-30000 | open: sync details, from its menu | 45 ±24 | 83 ±30 | 104 ±30 |  | 18 ±15 | 50 |
| many-30000 | open: page list | 44 ±1.6 | 56 ±13 | 58 ±13 |  | 11 ±1.8 | 50 |
| many-30000 | screen reader on: a letter in the search | 137 ±18 | 170 ±24 | 176 ±24 |  | 32 ±9.9 | 30 |
| many-30000 | screen reader on: open: settings | 138 ±5.7 | 180 ±42 | 181 ±42 |  | 16 ±7.5 | 30 |
| many-30000 | screen reader on: change of page | 65 ±10 | 92 ±18 | 93 ±18 |  | 7.7 ±2.2 | 40 |
| many-30000 | screen reader on: jump to the end or the start of the list | 53 ±6.1 | 119 ±14 | 127 ±14 |  | 9.8 ±5.1 | 40 |
| many-30000 | JavaScript, notebook open, at rest | 12 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | JavaScript, buffers, notebook open, at rest | 7.7 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | Rust (wasm), notebook open, at rest | 49 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | JavaScript, most after any step of the walk | 16 MB ±0.3 |  |  |  |  | 10 |
| many-30000 | JavaScript, buffers, most after any step of the walk | 7.7 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | Rust (wasm), most after any step of the walk | 49 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | JavaScript, after the walk | 13 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | JavaScript, buffers, after the walk | 7.7 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | Rust (wasm), after the walk | 49 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | start: first picture, cold | 357 ±144 | 645 ±273 | 645 ±273 |  | 105 ±129 | 10 |
| ink-20000 | start: first control that answers, cold | 999 ±226 | 1151 ±263 | 1151 ±263 |  | 889 ±199 | 10 |
| ink-20000 | open the notebook: its page is there, cold | 481 ±54 | 563 ±61 | 563 ±61 |  | 322 ±48 | 10 |
| ink-20000 | first point of the first stroke, cold | 85 ±42 | 184 ±74 | 184 ±74 |  | 10 ±8.5 | 10 |
| ink-20000 | first point of the next stroke, cold | 25 ±27 | 88 ±52 | 88 ±52 |  | 5.7 ±8.1 | 10 |
| ink-20000 | start: first picture, warm | 182 ±51 | 240 ±40 | 240 ±40 |  | 130 ±41 | 10 |
| ink-20000 | start: first control that answers, warm | 583 ±93 | 648 ±94 | 648 ±94 |  | 483 ±144 | 10 |
| ink-20000 | open the notebook: its page is there, warm | 350 ±59 | 455 ±89 | 455 ±89 |  | 237 ±81 | 10 |
| ink-20000 | first point of the first stroke, warm | 89 ±47 | 121 ±63 | 121 ±63 |  | 21 ±51 | 10 |
| ink-20000 | first point of the next stroke, warm | 54 ±67 | 113 ±93 | 113 ±93 |  | 7.4 ±13 | 10 |
| ink-20000 | to the page with 20,000 strokes, for the first time: first picture | 916 ±18 | 944 ±26 | 944 ±26 |  | 492 ±10 | 10 |
| ink-20000 | to the page with 20,000 strokes, for the first time: nothing left to do | 916 ±18 | 944 ±26 | 944 ±26 |  | 505 ±10 | 10 |
| ink-20000 | to the empty page, again: first picture | 40 ±4.7 | 45 ±4.6 | 48 ±4.6 |  | 5.9 ±0.8 | 30 |
| ink-20000 | to the page with 20,000 strokes, again: first picture | 835 ±17 | 892 ±64 | 910 ±64 |  | 432 ±8.9 | 20 |
| ink-20000 | to the page with 20,000 strokes, again: nothing left to do | 835 ±17 | 892 ±64 | 910 ±64 |  | 439 ±8.3 | 20 |
| ink-20000 | a sample of the pen | 22 ±1.6 | 32 ±2.3 | 41 ±2.6 | 0.2 % ±0.5 | 1.2 ±0.1 | 3600 |
| ink-20000 | JavaScript, notebook open, at rest | 4.5 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, buffers, notebook open, at rest | 19 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | Rust (wasm), notebook open, at rest | 52 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, most after any step of the walk | 5.0 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, buffers, most after any step of the walk | 19 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | Rust (wasm), most after any step of the walk | 101 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, after the walk | 4.7 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, buffers, after the walk | 19 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | Rust (wasm), after the walk | 101 MB ±0.0 |  |  |  |  | 10 |

### Web, processor slowed 6 times

| Notebook | Scenario | Median | 95 % | Worst | Missed | Work | Values |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| one-page | start: first picture, cold | 465 ±68 | 484 ±65 | 484 ±65 |  | 307 ±96 | 10 |
| one-page | start: first control that answers, cold | 1578 ±65 | 1660 ±54 | 1660 ±54 |  | 1320 ±262 | 10 |
| one-page | open the notebook: its page is there, cold | 431 ±49 | 499 ±64 | 499 ±64 |  | 364 ±59 | 10 |
| one-page | first point of the first stroke, cold | 148 ±29 | 162 ±44 | 162 ±44 |  | 55 ±30 | 10 |
| one-page | first point of the next stroke, cold | 28 ±19 | 60 ±22 | 60 ±22 |  | 12 ±3.4 | 10 |
| one-page | start: first picture, warm | 140 ±68 | 317 ±162 | 317 ±162 |  | 139 ±100 | 10 |
| one-page | start: first control that answers, warm | 1175 ±137 | 1226 ±180 | 1226 ±180 |  | 1035 ±183 | 10 |
| one-page | open the notebook: its page is there, warm | 279 ±47 | 379 ±81 | 379 ±81 |  | 156 ±38 | 10 |
| one-page | first point of the first stroke, warm | 135 ±33 | 158 ±43 | 158 ±43 |  | 52 ±33 | 10 |
| one-page | first point of the next stroke, warm | 24 ±38 | 37 ±72 | 37 ±72 |  | 11 ±14 | 10 |
| one-page | a letter in the search | 35 ±3.0 | 104 ±51 | 155 ±12 |  | 13 ±2.4 | 120 |
| one-page | F2 opens the field for a name | 27 ±5.4 | 82 ±38 | 88 ±38 |  | 9.8 ±1.3 | 30 |
| one-page | a letter in a name | 24 ±2.1 | 58 ±10 | 65 ±4.9 |  | 6.7 ±0.8 | 120 |
| one-page | Enter: the new name is in the list and above | 33 ±15 | 52 ±13 | 53 ±13 |  | 22 ±1.5 | 30 |
| one-page | narrower: steps without a change | 39 ±2.2 | 86 ±9.9 | 104 ±29 |  | 25 ±2.4 | 160 |
| one-page | narrower: 1160 to 1120 | 39 ±4.2 | 46 ±5.4 | 46 ±5.4 |  | 12 ±0.9 | 20 |
| one-page | narrower: 1000 to 960 | 37 ±2.8 | 44 ±9.0 | 45 ±9.0 |  | 11 ±0.8 | 20 |
| one-page | narrower: 680 to 640 | 31 ±1.3 | 34 ±4.9 | 34 ±4.9 |  | 15 ±1.8 | 20 |
| one-page | wider: steps without a change | 42 ±5.0 | 80 ±23 | 85 ±29 |  | 26 ±1.9 | 160 |
| one-page | wider: 640 to 680 | 42 ±6.3 | 45 ±5.8 | 47 ±5.8 |  | 20 ±3.1 | 20 |
| one-page | wider: 960 to 1000 | 37 ±6.2 | 44 ±7.7 | 45 ±7.7 |  | 11 ±1.0 | 20 |
| one-page | wider: 1120 to 1160 | 42 ±4.0 | 50 ±8.2 | 52 ±8.2 |  | 11 ±1.0 | 20 |
| one-page | menu open: 1160 to 1120 | 100 ±51 | 141 ±61 | 141 ±61 |  | 65 ±49 | 10 |
| one-page | menu open: 1120 to 1160 | 41 ±3.0 | 47 ±5.5 | 47 ±5.5 |  | 14 ±2.0 | 10 |
| one-page | menu open: 1000 to 960 | 42 ±7.7 | 49 ±11 | 49 ±11 |  | 17 ±7.5 | 10 |
| one-page | menu open: 960 to 1000 | 43 ±3.6 | 47 ±3.3 | 47 ±3.3 |  | 16 ±4.5 | 10 |
| one-page | menu open: 680 to 640 | 32 ±1.4 | 37 ±4.2 | 37 ±4.2 |  | 16 ±2.0 | 10 |
| one-page | menu open: 640 to 680 | 57 ±10 | 69 ±14 | 69 ±14 |  | 34 ±9.0 | 10 |
| one-page | narrower, settings open: steps without a change | 47 ±3.0 | 54 ±5.9 | 58 ±5.5 |  | 12 ±0.3 | 160 |
| one-page | narrower, settings open: 1160 to 1120 | 51 ±2.5 | 59 ±4.6 | 60 ±4.6 |  | 12 ±0.8 | 20 |
| one-page | narrower, settings open: 1000 to 960 | 50 ±3.4 | 55 ±5.4 | 56 ±5.4 |  | 13 ±1.0 | 20 |
| one-page | narrower, settings open: 680 to 640 | 44 ±4.7 | 48 ±3.2 | 49 ±3.2 |  | 15 ±1.0 | 20 |
| one-page | wider, settings open: steps without a change | 47 ±0.9 | 55 ±2.0 | 59 ±4.7 |  | 12 ±0.6 | 160 |
| one-page | wider, settings open: 640 to 680 | 50 ±3.2 | 55 ±5.5 | 57 ±5.5 |  | 19 ±1.6 | 20 |
| one-page | wider, settings open: 960 to 1000 | 51 ±3.4 | 57 ±6.2 | 60 ±6.2 |  | 12 ±1.2 | 20 |
| one-page | wider, settings open: 1120 to 1160 | 54 ±4.3 | 63 ±9.5 | 67 ±9.5 |  | 13 ±0.7 | 20 |
| one-page | open: settings | 190 ±39 | 228 ±28 | 260 ±28 |  | 54 ±11 | 50 |
| one-page | open: menu of the sync button | 44 ±5.4 | 126 ±57 | 165 ±57 |  | 21 ±0.7 | 50 |
| one-page | open: menu of the touch switch | 64 ±3.9 | 119 ±43 | 132 ±43 |  | 27 ±1.7 | 50 |
| one-page | open: sync details, from its menu | 53 ±13 | 90 ±11 | 96 ±11 |  | 35 ±4.3 | 50 |
| one-page | open: page list | 44 ±3.0 | 55 ±14 | 64 ±14 |  | 20 ±2.0 | 50 |
| one-page | a sample of the pen | 25 ±1.1 | 35 ±1.2 | 47 ±9.5 | 0.4 % ±0.5 | 3.9 ±0.3 | 3600 |
| one-page | screen reader on: a letter in the search | 91 ±9.2 | 106 ±40 | 106 ±40 |  | 22 ±5.3 | 30 |
| one-page | screen reader on: open: settings | 144 ±42 | 185 ±12 | 199 ±12 |  | 56 ±6.1 | 30 |
| one-page | JavaScript, notebook open, at rest | 4.5 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, buffers, notebook open, at rest | 1.1 MB ±0.0 |  |  |  |  | 10 |
| one-page | Rust (wasm), notebook open, at rest | 6.6 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, most after any step of the walk | 5.0 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, buffers, most after any step of the walk | 1.1 MB ±0.0 |  |  |  |  | 10 |
| one-page | Rust (wasm), most after any step of the walk | 6.6 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, after the walk | 4.6 MB ±0.0 |  |  |  |  | 10 |
| one-page | JavaScript, buffers, after the walk | 1.1 MB ±0.0 |  |  |  |  | 10 |
| one-page | Rust (wasm), after the walk | 6.6 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | start: first picture, cold | 482 ±50 | 554 ±68 | 554 ±68 |  | 317 ±22 | 10 |
| many-30000 | start: first control that answers, cold | 1603 ±47 | 1677 ±31 | 1677 ±31 |  | 1380 ±172 | 10 |
| many-30000 | open the notebook: its page is there, cold | 1322 ±60 | 1358 ±32 | 1358 ±32 |  | 1243 ±47 | 10 |
| many-30000 | first point of the first stroke, cold | 158 ±35 | 191 ±25 | 191 ±25 |  | 63 ±32 | 10 |
| many-30000 | first point of the next stroke, cold | 23 ±24 | 56 ±23 | 56 ±23 |  | 12 ±6.5 | 10 |
| many-30000 | start: first picture, warm | 141 ±40 | 165 ±38 | 165 ±38 |  | 100 ±3.6 | 10 |
| many-30000 | start: first control that answers, warm | 1147 ±124 | 1191 ±198 | 1191 ±198 |  | 1009 ±183 | 10 |
| many-30000 | open the notebook: its page is there, warm | 876 ±43 | 947 ±48 | 947 ±48 |  | 755 ±47 | 10 |
| many-30000 | first point of the first stroke, warm | 146 ±26 | 174 ±38 | 174 ±38 |  | 49 ±8.5 | 10 |
| many-30000 | first point of the next stroke, warm | 42 ±13 | 77 ±31 | 77 ±31 |  | 17 ±4.6 | 10 |
| many-30000 | change of page, for the first time: first picture | 47 ±2.7 | 121 ±14 | 125 ±14 |  | 21 ±0.9 | 70 |
| many-30000 | change of page, again: first picture | 41 ±2.3 | 45 ±3.6 | 47 ±3.6 |  | 15 ±0.6 | 70 |
| many-30000 | a letter in the search | 61 ±1.6 | 155 ±15 | 204 ±34 |  | 38 ±1.6 | 120 |
| many-30000 | F2 opens the field for a name | 37 ±7.0 | 69 ±24 | 87 ±24 |  | 12 ±1.6 | 30 |
| many-30000 | a letter in a name | 32 ±2.9 | 65 ±29 | 99 ±15 |  | 8.7 ±0.7 | 120 |
| many-30000 | Enter: the new name is in the list and above | 377 ±22 | 451 ±14 | 455 ±14 |  | 372 ±5.1 | 30 |
| many-30000 | scrolling the list | 88 ±7.5 | 221 ±33 | 263 ±44 | 49 % ±2.9 | 5.8 ±0.4 | 906 of 1200 |
| many-30000 | jump to the end or the start of the list | 64 ±3.3 | 122 ±36 | 140 ±36 |  | 25 ±1.9 | 60 |
| many-30000 | narrower: steps without a change | 42 ±2.4 | 89 ±12 | 135 ±41 |  | 25 ±1.8 | 160 |
| many-30000 | narrower: 1160 to 1120 | 44 ±3.7 | 49 ±5.3 | 54 ±5.3 |  | 15 ±0.9 | 20 |
| many-30000 | narrower: 1000 to 960 | 42 ±3.6 | 46 ±1.8 | 46 ±1.8 |  | 13 ±0.9 | 20 |
| many-30000 | narrower: 680 to 640 | 32 ±3.0 | 35 ±2.4 | 36 ±2.4 |  | 16 ±3.5 | 20 |
| many-30000 | wider: steps without a change | 44 ±1.2 | 87 ±17 | 106 ±20 |  | 28 ±2.3 | 160 |
| many-30000 | wider: 640 to 680 | 49 ±3.6 | 54 ±6.2 | 55 ±6.2 |  | 26 ±1.1 | 20 |
| many-30000 | wider: 960 to 1000 | 42 ±2.8 | 49 ±7.5 | 51 ±7.5 |  | 13 ±0.7 | 20 |
| many-30000 | wider: 1120 to 1160 | 44 ±1.6 | 47 ±6.3 | 49 ±6.3 |  | 13 ±1.6 | 20 |
| many-30000 | menu open: 1160 to 1120 | 87 ±12 | 129 ±23 | 129 ±23 |  | 56 ±11 | 10 |
| many-30000 | menu open: 1120 to 1160 | 46 ±4.5 | 54 ±9.8 | 54 ±9.8 |  | 14 ±2.2 | 10 |
| many-30000 | menu open: 1000 to 960 | 43 ±5.0 | 53 ±10 | 53 ±10 |  | 15 ±1.1 | 10 |
| many-30000 | menu open: 960 to 1000 | 44 ±5.6 | 53 ±10 | 53 ±10 |  | 16 ±4.9 | 10 |
| many-30000 | menu open: 680 to 640 | 32 ±3.6 | 36 ±3.6 | 36 ±3.6 |  | 17 ±3.1 | 10 |
| many-30000 | menu open: 640 to 680 | 59 ±10 | 71 ±17 | 71 ±17 |  | 36 ±11 | 10 |
| many-30000 | narrower, settings open: steps without a change | 50 ±2.4 | 58 ±7.9 | 62 ±7.2 |  | 13 ±0.5 | 160 |
| many-30000 | narrower, settings open: 1160 to 1120 | 56 ±3.7 | 61 ±5.2 | 62 ±5.2 |  | 14 ±0.8 | 20 |
| many-30000 | narrower, settings open: 1000 to 960 | 53 ±8.6 | 59 ±14 | 60 ±14 |  | 15 ±0.4 | 20 |
| many-30000 | narrower, settings open: 680 to 640 | 46 ±5.0 | 53 ±8.7 | 57 ±8.7 |  | 15 ±2.1 | 20 |
| many-30000 | wider, settings open: steps without a change | 50 ±1.5 | 56 ±6.2 | 61 ±7.1 |  | 12 ±0.4 | 160 |
| many-30000 | wider, settings open: 640 to 680 | 58 ±4.0 | 61 ±3.4 | 66 ±3.4 |  | 24 ±1.6 | 20 |
| many-30000 | wider, settings open: 960 to 1000 | 55 ±8.2 | 60 ±2.6 | 64 ±2.6 |  | 14 ±2.1 | 20 |
| many-30000 | wider, settings open: 1120 to 1160 | 56 ±4.3 | 64 ±7.4 | 65 ±7.4 |  | 15 ±3.3 | 20 |
| many-30000 | open: settings | 196 ±16 | 283 ±43 | 287 ±43 |  | 57 ±7.0 | 50 |
| many-30000 | open: menu of the sync button | 46 ±6.0 | 137 ±66 | 179 ±66 |  | 23 ±3.9 | 50 |
| many-30000 | open: menu of the touch switch | 69 ±5.5 | 118 ±36 | 159 ±36 |  | 27 ±4.7 | 50 |
| many-30000 | open: sync details, from its menu | 66 ±17 | 110 ±36 | 112 ±36 |  | 42 ±8.0 | 50 |
| many-30000 | open: page list | 50 ±3.2 | 60 ±11 | 72 ±11 |  | 25 ±1.1 | 50 |
| many-30000 | screen reader on: a letter in the search | 122 ±4.0 | 173 ±21 | 174 ±21 |  | 58 ±4.0 | 30 |
| many-30000 | screen reader on: open: settings | 170 ±38 | 207 ±31 | 217 ±31 |  | 63 ±7.4 | 30 |
| many-30000 | screen reader on: change of page | 49 ±10 | 100 ±42 | 114 ±42 |  | 23 ±2.9 | 40 |
| many-30000 | screen reader on: jump to the end or the start of the list | 74 ±11 | 157 ±33 | 174 ±33 |  | 29 ±3.3 | 40 |
| many-30000 | JavaScript, notebook open, at rest | 12 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | JavaScript, buffers, notebook open, at rest | 7.7 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | Rust (wasm), notebook open, at rest | 49 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | JavaScript, most after any step of the walk | 16 MB ±0.3 |  |  |  |  | 10 |
| many-30000 | JavaScript, buffers, most after any step of the walk | 7.7 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | Rust (wasm), most after any step of the walk | 49 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | JavaScript, after the walk | 13 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | JavaScript, buffers, after the walk | 7.7 MB ±0.0 |  |  |  |  | 10 |
| many-30000 | Rust (wasm), after the walk | 49 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | start: first picture, cold | 473 ±22 | 484 ±17 | 484 ±17 |  | 311 ±19 | 10 |
| ink-20000 | start: first control that answers, cold | 1555 ±89 | 1632 ±96 | 1632 ±96 |  | 1349 ±103 | 10 |
| ink-20000 | open the notebook: its page is there, cold | 1745 ±33 | 1783 ±38 | 1783 ±38 |  | 1693 ±26 | 10 |
| ink-20000 | first point of the first stroke, cold | 138 ±13 | 158 ±16 | 158 ±16 |  | 44 ±7.9 | 10 |
| ink-20000 | first point of the next stroke, cold | 34 ±26 | 62 ±38 | 62 ±38 |  | 15 ±9.2 | 10 |
| ink-20000 | start: first picture, warm | 142 ±151 | 334 ±169 | 334 ±169 |  | 132 ±178 | 10 |
| ink-20000 | start: first control that answers, warm | 999 ±225 | 1215 ±235 | 1215 ±235 |  | 929 ±333 | 10 |
| ink-20000 | open the notebook: its page is there, warm | 1400 ±84 | 1490 ±60 | 1490 ±60 |  | 1297 ±47 | 10 |
| ink-20000 | first point of the first stroke, warm | 145 ±27 | 160 ±20 | 160 ±20 |  | 49 ±13 | 10 |
| ink-20000 | first point of the next stroke, warm | 38 ±13 | 65 ±26 | 65 ±26 |  | 16 ±7.2 | 10 |
| ink-20000 | to the page with 20,000 strokes, for the first time: first picture | 3523 ±39 | 3564 ±51 | 3564 ±51 |  | 3089 ±37 | 10 |
| ink-20000 | to the page with 20,000 strokes, for the first time: nothing left to do | 3523 ±39 | 3564 ±51 | 3564 ±51 |  | 3156 ±42 | 10 |
| ink-20000 | to the empty page, again: first picture | 56 ±7.2 | 70 ±14 | 72 ±14 |  | 30 ±7.2 | 30 |
| ink-20000 | to the page with 20,000 strokes, again: first picture | 3254 ±62 | 3310 ±62 | 3337 ±62 |  | 2820 ±36 | 20 |
| ink-20000 | to the page with 20,000 strokes, again: nothing left to do | 3254 ±62 | 3310 ±62 | 3337 ±62 |  | 2871 ±28 | 20 |
| ink-20000 | a sample of the pen | 26 ±2.2 | 37 ±4.0 | 48 ±6.2 | 0.7 % ±0.8 | 4.0 ±0.4 | 3600 |
| ink-20000 | JavaScript, notebook open, at rest | 4.5 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, buffers, notebook open, at rest | 19 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | Rust (wasm), notebook open, at rest | 52 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, most after any step of the walk | 5.0 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, buffers, most after any step of the walk | 19 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | Rust (wasm), most after any step of the walk | 101 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, after the walk | 4.7 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | JavaScript, buffers, after the walk | 19 MB ±0.0 |  |  |  |  | 10 |
| ink-20000 | Rust (wasm), after the walk | 101 MB ±0.0 |  |  |  |  | 10 |

### Desktop (Linux)

| Notebook | Scenario | Median | 95 % | Worst | Missed | Work | Values |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| one-page | start: first picture, cold | 373 ±21 | 397 ±29 | 397 ±29 |  | 131 ±14 | 10 |
| one-page | start: first control that answers, cold | 373 ±21 | 397 ±29 | 397 ±29 |  | 131 ±14 | 10 |
| one-page | start with a notebook: its page and list are there, cold | 515 ±47 | 549 ±60 | 549 ±60 |  | 142 ±16 | 10 |
| one-page | first point of the first stroke, cold | 17 ±8.3 | 27 ±9.4 | 27 ±9.4 |  | 4.1 ±1.9 | 10 |
| one-page | first point of the next stroke, cold | 17 ±2.1 | 19 ±1.3 | 19 ±1.3 |  | 3.0 ±1.2 | 10 |
| one-page | start: first picture, warm | 154 ±33 | 181 ±38 | 181 ±38 |  | 113 ±12 | 10 |
| one-page | start: first control that answers, warm | 154 ±33 | 181 ±38 | 181 ±38 |  | 113 ±12 | 10 |
| one-page | start with a notebook: its page and list are there, warm | 210 ±39 | 242 ±39 | 242 ±39 |  | 124 ±12 | 10 |
| one-page | first point of the first stroke, warm | 17 ±4.4 | 25 ±9.2 | 25 ±9.2 |  | 3.8 ±1.7 | 10 |
| one-page | first point of the next stroke, warm | 18 ±0.9 | 20 ±1.3 | 20 ±1.3 |  | 2.8 ±0.4 | 10 |
| one-page | narrower: steps without a change | 17 ±1.8 | 31 ±5.6 | 39 ±7.9 |  | 3.0 ±0.4 | 140 |
| one-page | narrower: 1160 to 1120 | 19 ±1.8 | 27 ±16 | 32 ±16 |  | 3.5 ±0.6 | 20 |
| one-page | narrower: 1080 to 1040 | 18 ±2.2 | 31 ±7.4 | 33 ±7.4 |  | 3.0 ±1.3 | 20 |
| one-page | narrower: 840 to 800 | 16 ±1.5 | 24 ±9.3 | 25 ±9.3 |  | 2.6 ±0.5 | 20 |
| one-page | narrower: 640 to 600 | 14 ±2.5 | 25 ±12 | 29 ±12 |  | 2.3 ±0.3 | 20 |
| one-page | wider: 600 to 640 | 8.3 ±0.7 | 8.8 ±0.6 | 8.9 ±0.6 |  | 2.3 ±0.4 | 20 |
| one-page | wider: steps without a change | 10 ±0.6 | 13 ±1.1 | 15 ±2.0 |  | 3.0 ±0.2 | 140 |
| one-page | wider: 800 to 840 | 9.2 ±1.6 | 11 ±2.2 | 11 ±2.2 |  | 3.0 ±1.1 | 20 |
| one-page | wider: 1040 to 1080 | 10 ±0.5 | 11 ±1.6 | 13 ±1.6 |  | 3.0 ±0.6 | 20 |
| one-page | wider: 1120 to 1160 | 11 ±0.6 | 12 ±0.9 | 13 ±0.9 |  | 3.3 ±0.4 | 20 |
| one-page | menu open: 1160 to 1120 | 11 ±1.4 | 12 ±2.8 | 12 ±2.8 |  | 3.6 ±0.5 | 10 |
| one-page | menu open: 1120 to 1160 | 12 ±2.1 | 15 ±3.7 | 15 ±3.7 |  | 4.3 ±2.0 | 10 |
| one-page | menu open: 1080 to 1040 | 11 ±3.1 | 15 ±4.5 | 15 ±4.5 |  | 3.8 ±2.4 | 10 |
| one-page | menu open: 1040 to 1080 | 11 ±0.2 | 14 ±1.1 | 14 ±1.1 |  | 3.7 ±0.3 | 10 |
| one-page | menu open: 840 to 800 | 9.3 ±1.5 | 10 ±3.2 | 10 ±3.2 |  | 3.0 ±1.2 | 10 |
| one-page | menu open: 800 to 840 | 9.9 ±1.1 | 11 ±0.8 | 11 ±0.8 |  | 3.3 ±0.6 | 10 |
| one-page | menu open: 640 to 600 | 8.8 ±2.2 | 11 ±2.7 | 11 ±2.7 |  | 2.9 ±1.8 | 10 |
| one-page | menu open: 600 to 640 | 8.6 ±2.0 | 11 ±2.5 | 11 ±2.5 |  | 3.1 ±1.0 | 10 |
| one-page | narrower, settings open: steps without a change | 16 ±1.9 | 27 ±6.0 | 33 ±5.9 |  | 3.0 ±0.4 | 140 |
| one-page | narrower, settings open: 1160 to 1120 | 17 ±2.3 | 25 ±3.1 | 25 ±3.1 |  | 3.5 ±1.4 | 20 |
| one-page | narrower, settings open: 1080 to 1040 | 17 ±2.1 | 25 ±12 | 33 ±12 |  | 2.9 ±0.4 | 20 |
| one-page | narrower, settings open: 840 to 800 | 8.7 ±1.4 | 9.7 ±2.6 | 11 ±2.6 |  | 3.0 ±0.8 | 20 |
| one-page | narrower, settings open: 640 to 600 | 7.7 ±0.7 | 9.1 ±0.9 | 9.2 ±0.9 |  | 2.4 ±0.4 | 20 |
| one-page | wider, settings open: 600 to 640 | 7.8 ±0.4 | 8.6 ±0.5 | 9.3 ±0.5 |  | 2.3 ±0.3 | 20 |
| one-page | wider, settings open: steps without a change | 9.6 ±0.4 | 12 ±1.6 | 14 ±1.9 |  | 3.0 ±0.4 | 140 |
| one-page | wider, settings open: 800 to 840 | 8.8 ±1.2 | 10 ±2.0 | 11 ±2.0 |  | 3.1 ±0.6 | 20 |
| one-page | wider, settings open: 1040 to 1080 | 9.7 ±1.3 | 11 ±2.1 | 12 ±2.1 |  | 3.0 ±1.2 | 20 |
| one-page | wider, settings open: 1120 to 1160 | 11 ±1.3 | 12 ±2.9 | 15 ±2.9 |  | 3.4 ±1.2 | 20 |
| one-page | open: settings | 22 ±2.7 | 32 ±8.7 | 37 ±8.7 |  | 4.7 ±0.5 | 50 |
| one-page | open: menu of the sync button | 14 ±2.3 | 57 ±40 | 87 ±40 |  | 1.8 ±0.2 | 50 |
| one-page | open: menu of the touch switch | 13 ±2.5 | 20 ±2.5 | 21 ±2.5 |  | 1.9 ±0.5 | 50 |
| one-page | open: sync details, from its menu | 14 ±0.8 | 25 ±3.2 | 25 ±3.2 |  | 4.6 ±0.7 | 50 |
| one-page | open: page list | 16 ±4.5 | 26 ±3.0 | 28 ±3.0 |  | 4.2 ±1.1 | 50 |
| one-page | a sample of the pen | 23 ±0.2 | 30 ±0.3 | 33 ±0.9 | 0.0 % ±0.0 | 1.2 ±0.1 | 3600 |
| one-page | whole program, notebook open, at rest | 256 MB ±1.5 |  |  |  |  | 10 |
| one-page | whole program, after the walk | 256 MB ±1.6 |  |  |  |  | 10 |
| one-page | whole program, most since its start | 256 MB ±1.6 |  |  |  |  | 10 |
| many-30000 | start: first picture, cold | 371 ±30 | 378 ±49 | 378 ±49 |  | 132 ±15 | 10 |
| many-30000 | start: first control that answers, cold | 371 ±30 | 378 ±49 | 378 ±49 |  | 132 ±15 | 10 |
| many-30000 | start with a notebook: its page and list are there, cold | 632 ±48 | 647 ±54 | 647 ±54 |  | 167 ±29 | 10 |
| many-30000 | first point of the first stroke, cold | 16 ±6.6 | 24 ±7.3 | 24 ±7.3 |  | 3.1 ±1.5 | 10 |
| many-30000 | first point of the next stroke, cold | 19 ±1.8 | 21 ±2.1 | 21 ±2.1 |  | 3.2 ±1.9 | 10 |
| many-30000 | start: first picture, warm | 149 ±17 | 170 ±18 | 170 ±18 |  | 111 ±12 | 10 |
| many-30000 | start: first control that answers, warm | 149 ±17 | 170 ±18 | 170 ±18 |  | 111 ±12 | 10 |
| many-30000 | start with a notebook: its page and list are there, warm | 289 ±22 | 309 ±46 | 309 ±46 |  | 143 ±16 | 10 |
| many-30000 | first point of the first stroke, warm | 19 ±4.4 | 24 ±6.8 | 24 ±6.8 |  | 3.2 ±1.0 | 10 |
| many-30000 | first point of the next stroke, warm | 19 ±1.3 | 20 ±1.2 | 20 ±1.2 |  | 2.9 ±0.4 | 10 |
| many-30000 | change of page, for the first time: first picture | 33 ±2.1 | 41 ±3.0 | 46 ±3.0 |  | 6.8 ±1.2 | 70 |
| many-30000 | change of page, again: first picture | 34 ±1.6 | 42 ±1.8 | 43 ±1.8 |  | 6.3 ±1.0 | 70 |
| many-30000 | scrolling the list | 12 ±0.7 | 19 ±0.5 | 21 ±2.0 | 0.0 % ±0.0 | 0.6 ±0.0 | 1200 |
| many-30000 | jump to the end or the start of the list | 12 ±2.9 | 19 ±3.2 | 20 ±3.2 |  | 1.7 ±0.3 | 60 |
| many-30000 | narrower: steps without a change | 18 ±1.9 | 30 ±2.5 | 39 ±9.2 |  | 3.4 ±0.3 | 140 |
| many-30000 | narrower: 1160 to 1120 | 20 ±0.5 | 34 ±9.2 | 36 ±9.2 |  | 3.9 ±0.7 | 20 |
| many-30000 | narrower: 1080 to 1040 | 17 ±1.5 | 28 ±13 | 38 ±13 |  | 3.4 ±0.9 | 20 |
| many-30000 | narrower: 840 to 800 | 16 ±2.2 | 24 ±3.8 | 25 ±3.8 |  | 2.9 ±0.6 | 20 |
| many-30000 | narrower: 640 to 600 | 16 ±0.8 | 24 ±6.2 | 28 ±6.2 |  | 3.0 ±0.2 | 20 |
| many-30000 | wider: 600 to 640 | 8.5 ±1.3 | 9.3 ±4.1 | 9.6 ±4.1 |  | 2.7 ±1.2 | 20 |
| many-30000 | wider: steps without a change | 10 ±0.5 | 13 ±1.1 | 15 ±1.3 |  | 3.3 ±0.4 | 140 |
| many-30000 | wider: 800 to 840 | 9.1 ±0.5 | 10 ±1.6 | 11 ±1.6 |  | 3.0 ±0.5 | 20 |
| many-30000 | wider: 1040 to 1080 | 11 ±0.9 | 14 ±2.0 | 14 ±2.0 |  | 3.6 ±0.6 | 20 |
| many-30000 | wider: 1120 to 1160 | 11 ±1.8 | 14 ±3.6 | 14 ±3.6 |  | 3.8 ±1.2 | 20 |
| many-30000 | menu open: 1160 to 1120 | 11 ±3.3 | 16 ±4.3 | 16 ±4.3 |  | 4.1 ±2.2 | 10 |
| many-30000 | menu open: 1120 to 1160 | 12 ±1.7 | 16 ±3.1 | 16 ±3.1 |  | 4.9 ±1.7 | 10 |
| many-30000 | menu open: 1080 to 1040 | 11 ±1.0 | 13 ±1.2 | 13 ±1.2 |  | 3.9 ±0.5 | 10 |
| many-30000 | menu open: 1040 to 1080 | 12 ±2.4 | 16 ±3.7 | 16 ±3.7 |  | 4.4 ±2.0 | 10 |
| many-30000 | menu open: 840 to 800 | 10 ±3.0 | 15 ±4.5 | 15 ±4.5 |  | 4.5 ±2.6 | 10 |
| many-30000 | menu open: 800 to 840 | 11 ±2.2 | 14 ±2.6 | 14 ±2.6 |  | 4.2 ±2.4 | 10 |
| many-30000 | menu open: 640 to 600 | 8.9 ±3.2 | 13 ±3.9 | 13 ±3.9 |  | 3.8 ±3.0 | 10 |
| many-30000 | menu open: 600 to 640 | 9.2 ±3.7 | 13 ±6.3 | 13 ±6.3 |  | 3.8 ±2.2 | 10 |
| many-30000 | narrower, settings open: steps without a change | 17 ±1.2 | 29 ±9.0 | 38 ±8.2 |  | 3.3 ±0.6 | 140 |
| many-30000 | narrower, settings open: 1160 to 1120 | 17 ±1.6 | 32 ±8.4 | 35 ±8.4 |  | 3.8 ±0.8 | 20 |
| many-30000 | narrower, settings open: 1080 to 1040 | 17 ±1.8 | 26 ±6.9 | 34 ±6.9 |  | 3.2 ±1.1 | 20 |
| many-30000 | narrower, settings open: 840 to 800 | 8.9 ±3.5 | 12 ±3.7 | 13 ±3.7 |  | 3.2 ±2.5 | 20 |
| many-30000 | narrower, settings open: 640 to 600 | 7.7 ±0.8 | 9.2 ±1.6 | 10 ±1.6 |  | 2.5 ±0.8 | 20 |
| many-30000 | wider, settings open: 600 to 640 | 8.1 ±0.8 | 12 ±3.2 | 12 ±3.2 |  | 3.0 ±0.8 | 20 |
| many-30000 | wider, settings open: steps without a change | 9.7 ±0.5 | 13 ±1.6 | 15 ±1.3 |  | 3.4 ±0.5 | 140 |
| many-30000 | wider, settings open: 800 to 840 | 9.5 ±1.7 | 11 ±4.6 | 11 ±4.6 |  | 3.5 ±1.9 | 20 |
| many-30000 | wider, settings open: 1040 to 1080 | 11 ±1.2 | 13 ±3.0 | 13 ±3.0 |  | 3.7 ±1.0 | 20 |
| many-30000 | wider, settings open: 1120 to 1160 | 11 ±1.3 | 15 ±2.2 | 16 ±2.2 |  | 4.4 ±1.8 | 20 |
| many-30000 | open: settings | 21 ±3.2 | 35 ±5.7 | 36 ±5.7 |  | 4.5 ±0.6 | 50 |
| many-30000 | open: menu of the sync button | 15 ±3.0 | 58 ±13 | 60 ±13 |  | 2.1 ±0.4 | 50 |
| many-30000 | open: menu of the touch switch | 14 ±3.1 | 20 ±2.1 | 21 ±2.1 |  | 2.1 ±0.8 | 50 |
| many-30000 | open: sync details, from its menu | 14 ±2.2 | 24 ±1.2 | 25 ±1.2 |  | 4.4 ±1.3 | 50 |
| many-30000 | open: page list | 15 ±6.5 | 27 ±2.2 | 28 ±2.2 |  | 3.9 ±0.5 | 50 |
| many-30000 | whole program, notebook open, at rest | 315 MB ±0.9 |  |  |  |  | 10 |
| many-30000 | whole program, after the walk | 319 MB ±1.6 |  |  |  |  | 10 |
| many-30000 | whole program, most since its start | 319 MB ±1.6 |  |  |  |  | 10 |
| ink-20000 | start: first picture, cold | 363 ±14 | 376 ±17 | 376 ±17 |  | 128 ±4.3 | 10 |
| ink-20000 | start: first control that answers, cold | 363 ±14 | 376 ±17 | 376 ±17 |  | 128 ±4.3 | 10 |
| ink-20000 | start with a notebook: its page and list are there, cold | 663 ±17 | 676 ±12 | 676 ±12 |  | 146 ±2.9 | 10 |
| ink-20000 | first point of the first stroke, cold | 18 ±4.2 | 19 ±1.7 | 19 ±1.7 |  | 3.9 ±1.0 | 10 |
| ink-20000 | first point of the next stroke, cold | 19 ±1.3 | 21 ±2.0 | 21 ±2.0 |  | 2.6 ±0.6 | 10 |
| ink-20000 | start: first picture, warm | 153 ±20 | 165 ±16 | 165 ±16 |  | 114 ±11 | 10 |
| ink-20000 | start: first control that answers, warm | 153 ±20 | 165 ±16 | 165 ±16 |  | 114 ±11 | 10 |
| ink-20000 | start with a notebook: its page and list are there, warm | 227 ±30 | 241 ±17 | 241 ±17 |  | 126 ±11 | 10 |
| ink-20000 | first point of the first stroke, warm | 17 ±6.4 | 24 ±8.2 | 24 ±8.2 |  | 3.8 ±1.4 | 10 |
| ink-20000 | first point of the next stroke, warm | 19 ±0.4 | 21 ±1.9 | 21 ±1.9 |  | 2.8 ±0.9 | 10 |
| ink-20000 | to the page with 20,000 strokes, for the first time: first picture | 335 ±7.4 | 340 ±8.8 | 340 ±8.8 |  | 12 ±2.8 | 10 |
| ink-20000 | to the page with 20,000 strokes, for the first time: nothing left to do | 335 ±7.4 | 340 ±8.8 | 340 ±8.8 |  | 12 ±2.8 | 10 |
| ink-20000 | to the empty page, again: first picture | 32 ±5.4 | 41 ±4.5 | 42 ±4.5 |  | 6.8 ±2.0 | 30 |
| ink-20000 | to the page with 20,000 strokes, again: first picture | 291 ±8.6 | 296 ±31 | 307 ±31 |  | 8.4 ±0.9 | 20 |
| ink-20000 | to the page with 20,000 strokes, again: nothing left to do | 291 ±8.6 | 296 ±31 | 307 ±31 |  | 8.4 ±0.9 | 20 |
| ink-20000 | a sample of the pen | 23 ±0.4 | 31 ±0.5 | 33 ±6.7 | 0.0 % ±0.3 | 1.2 ±0.1 | 2070 of 3600 |
| ink-20000 | whole program, notebook open, at rest | 289 MB ±1.2 |  |  |  |  | 10 |
| ink-20000 | whole program, after the walk | 389 MB ±0.9 |  |  |  |  | 10 |
| ink-20000 | whole program, most since its start | 389 MB ±0.9 |  |  |  |  | 10 |

### Size of the download

Web, a first start without a notebook: 25 files, 16.00 MB plain, 6.18 MB with gzip, 4.50 MB with brotli. Desktop: the
program has 76 MB, not compressed.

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
