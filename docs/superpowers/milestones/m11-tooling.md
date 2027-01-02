# M11 Tooling

Status: in progress (closed 2026-12-07, reopened 2026-12-22 for M11-6 and M11-7; M11-8 to M11-10 open).

Goal: every build a tester runs is traceable to a commit, CI is reproducible and hardened, and repo rules (style,
private names, crate layers) are checked by machines instead of remembered. No new dependencies without the user's OK
(Dependabot and GitHub attestations are GitHub features, not crates).

Result: every binary and the web footer show version, commit, `-dirty` and profile; `release.yml` builds attested,
checksummed zips (Windows check passed); CI runs on a pinned toolchain with SHA-pinned actions, Dependabot and one
gate (`cargo xtask ci`, opt-in hooks); goldens reject wrong renders; the desktop app has an opt-in automation channel
tested under Xvfb in CI and smoke-tested on Windows. Open with the user: the `OXNOTE_PRIVATE_NAMES` CI secret.

Spec: [`specs/2026-12-06-m11-tooling-design.md`](../specs/2026-12-06-m11-tooling-design.md).
Plan: [`plans/2026-12-06-m11-tooling.md`](../plans/2026-12-06-m11-tooling.md).

### M11-1 Release builds from main that say which commit they are

Status: done (2026-12-07). Windows check of release run 47839698892: zip matches `SHA256SUMS`,
`gh attestation verify` passes (release.yml on main, commit `33f2f1d`), `oxnote --version` prints
`oxnote 0.1.0 (33f2f1d75, release)`, the desktop title ends with ` · oxnote 0.1.0 33f2f1d75` (no ` debug`).

Problem: testers run whatever build is lying around; a stale debug build already produced a false bug report (M9-1).

Expected: every binary and the web bundle show version, short commit, `-dirty` flag and profile (About/title bar,
`oxnote --version`, web footer), so a stale build is visible on screen. A manual workflow (optionally nightly) builds
release `oxnote-desktop` and `oxnote` for Windows and Linux plus the web bundle with `--locked`, names artifacts with
the commit, attaches SHA-256 sums and a build provenance attestation, and a release step publishes exactly those
artifacts without rebuilding. Windows code signing: M23-6.

Verify: run the workflow once; the Windows build started on the test machine shows the same commit as the workflow
run; `gh attestation verify` passes on a downloaded artifact.

### M11-2 Reproducible toolchain and hardened CI

Status: done (2026-12-06).

Problem: CI follows floating stable, so a new lint can fail a commit that changed nothing; actions run by mutable tags;
jobs have no time limit; superseded pushes keep running.

Expected: `rust-toolchain.toml` pins the toolchain (plus clippy, rustfmt, wasm32 target), the MSRV job stays as the
floor; actions pinned by commit SHA with the tag in a comment; Dependabot bumps actions and grouped cargo updates
weekly (toolchain bumps in their own commit); `timeout-minutes` on every job; `concurrency` cancels superseded runs of a
pull request (push runs on main never cancel or replace each other, so no pushed range goes untested); workflow
`permissions` least privilege (`contents: read` by default); `--locked` on every cargo call; Rust jobs skipped when only
prose changed.

Verify: CI green; a deliberately new-lint toolchain bump on a branch fails only that commit.

### M11-3 One gate for CI, hooks and agents

Status: done (2026-12-07).

Problem: style and privacy rules live in `AGENTS.md` and are checked by memory (one em dash already slipped into
`docs/research/`), crate layering is a convention, and parsing crates may `unwrap` on untrusted bytes.

Expected: one entry point (`cargo xtask ci`, plain Rust, no new dependency) that CI, the git hooks and agents run:
- fmt, clippy, tests (as today);
- text check on tracked text files: no em dash, BOM, curly quotes or CRLF;
- private-names check whose patterns come from a gitignored local file or a CI secret, never from the repo;
- layering check via `cargo metadata`: core crates (model, store, ink, editor, canvas, import-one, pdf) never depend
  on gpui, windows, web-sys or winit; the canvas is the only core crate with wgpu;
- workspace `[lints]`: `unsafe_code` denied except where a crate needs it (allowed per crate with a reason);
  `clippy::unwrap_used`, `expect_used`, `panic`, `indexing_slicing` denied in code that reads untrusted bytes
  (importer, store log reader, PDF wrapper), with tests exempt.
- Opt-in hooks in `.githooks/` (`core.hooksPath`): pre-commit runs only the fast checks (fmt, text, private names),
  commit-msg checks the Conventional Commits subject; CI stays the authority.

Verify: each check fails on a planted violation in a test and passes on `main`.
- (2026-12-30) `cargo xtask ci` gives the tests a temp folder of their own and fails when something is left in it: the
  automation server tests never removed their 13 folders per run, one CLI test left its lock folder.

### M11-4 Golden tests that cannot pass by accident

Status: done (2026-12-07).

Problem: goldens compare with a per-channel tolerance of 24, which can hide anti-aliasing regressions (M9-3).

Expected: every golden family also renders a deliberately wrong variant (aliased, shifted by 1 px, wrong width) that
must fail the comparison; AA-sensitive goldens use a tighter tolerance or measure a line profile.

Verify: negative controls fail and real goldens pass on llvmpipe in CI.

### M11-5 Automation channel for the desktop app

Status: done (2026-12-07; `09794f5`, CI run 47854590091 ran the Xvfb test green; Windows smoke passed 2026-12-07 on
release `6e9fbca`: port on 127.0.0.1 only, open, tool, pen stroke, screenshot, stats, quit all ok, one new stroke in
the store, info file deleted on quit, wrong token refused and closed, port refused after 3 failures). The smoke found
that on Windows a session idle longer than the auth timeout was dropped (the timeout was cleared on the other cloned
socket handle); fixed in `6e9fbca`.

Problem: real-app checks on Windows (latency, input routing, UX) need a person or ad-hoc injection code.

Expected: an opt-in control channel in `oxnote-desktop`, off by default: loopback only, a random token in a file only
the user can read, JSON lines; commands reuse the CLI/editor command layer (open notebook, inject pen/touch samples
with pressure and tilt, switch tool, screenshot, read frame and latency stats). Used by the M10 tests on Windows and by
the M10-4 benchmark.

Verify: a CI test (Linux, Xvfb) that starts the app with the channel, draws a stroke and checks the store; a test that
a wrong token is refused.

### M11-6 New releases and advisories for every dependency

Status: done (2026-12-22).

Problem: Dependabot alerts were off, advisories were checked only when code changed, and neither Dependabot nor
`cargo deny` looks at crates pinned to a git commit.

Expected: Dependabot alerts and security updates on; `audit.yml` checks advisories daily for the main and fuzz
lockfiles; `cargo xtask pins` reports crates.io releases newer than the reviewed one and OSV advisories for all git
crates.

Verify: unit tests with planted releases and advisories; a manual run of `audit.yml` passes on `main`.

### M11-7 GPUI from crates.io

Status: open (2026-12-22).

Problem: GPUI is pinned to a Zed commit because the crates.io release was stale. `gpui` and `gpui_platform` 0.3.0 were
published on 2026-12-09. The git pin brings most of our git crates and their `deny.toml` allowances.

Expected: check whether 0.3.0 has what the desktop shell uses; if so, move to it and drop the allowances, else note here
what is missing.

Verify: desktop tests on all three systems, the GUI tests, and a Windows check of the canvas host.

Approved by the user (2026-12-05, test tooling only): line coverage with `cargo-llvm-cov` (reported, not gated) and a
spelling check on docs and identifiers.

### M11-8 One implementation, and a test for what still differs

Status: in progress (user, 2026-12-29, after M18-13). Done on 2026-12-29 for shared code, desktop and web: the buttons of the
pen (M18-13), and the keys, tool keys and tooltip times (M18-14), with contract cases as data files in
`oxnote-editor/contracts/` that run against the shared code, through the desktop and in the browser (point 3). Capabilities (4) are
`oxnote-editor/src/capability.rs`: a case names what it needs (`needs`), `missing` says for each host why it lacks that,
and only then may the host skip the case; so far the pen's own report and event times that a test chooses. Shortcuts have
their hosts in the table. The rest of the list (1), the other moves (2) and the check (5) are open.

The list of everything both shells decide (point 1) is `specs/2026-12-30-m25-decision-list.md`. Its interface rows are work of
M25 and M26; pen, touch, mouse, keys, text on the page and the course of opening and saving stay here.

The list for pen, keys and tooltips:

| Decision | Where | Why there |
|---|---|---|
| what side button and eraser mean in the air, at the touch and while drawing; when a stroke ends and the other tool goes on | `pen.rs` | shared |
| flags of the system to `PenFlags` | `oxnote-desktop/src/pen.rs`, `oxnote-web/src/pen.rs` | translation |
| whether a pen touches (`touches` in `web/main.js`) | web | browsers report a pressed button in the air as a contact; only `pressure` and `buttons` together tell |
| lifts that never arrive (`web/contacts.js`): lost capture, hidden page, contact that seems over and goes on | web | second implementation: what is guessed from does not exist elsewhere. The desktop gets every lift, or a cancel. It says when a stroke goes on, the shared rule says with which tool |
| palm while the pen is near, which pointer has the canvas | `oxnote-editor` router | shared |
| pen with the Text tool | both | open: the desktop makes it a mouse, the web keeps erasing |
| which key does what, and how it is written | `shortcuts.rs` | shared |
| tap or hold, when the tool goes back | `tool_keys.rs` | shared |
| whether a key belongs to the control with the focus | both | the focus of the browser is not that of GPUI; the web also tells focus by click from focus by key |
| Undo and Redo with the page list focused | both | open: works on the desktop only |
| when and where a tooltip shows, its measures | `hint.rs` | shared; CSS repeats the measures, a test compares them |
| whether a text is cut off | both | only the layout of the host knows |

The desktop fix of the side button (M10-11) left the web as it was, with a sentence in the milestone and no open item.
What pen events mean is decided twice, in `oxnote-desktop/src/pen.rs` and in `web/main.js` with `web/contacts.js`, and no
test compares the two.

Way: remove the second implementation first, then test the thin rest. A comparison of two implementations finds only the
cases somebody thought of; one implementation cannot differ from itself.

1. **List** every decision both shells make for themselves (pen, touch, mouse, keys, gestures, menus, notices, settings,
   page list). Each row: move it to a shared crate, or keep it, with the number or the incompatibility that is the reason.
2. **Move:** one event type for all hosts (pointer id, device, phase, position, pressure, buttons, time) and one state
   machine in `oxnote-editor` for hover, contact, tool and lost lifts, with the cases of `web/contacts.js` and of
   `pen.rs`. The hosts keep only the translation. Pen event to frame measured before and after.
3. **Contract tests:** sequences of raw events as data files, each with the expected shared events, edits and shown tool.
   The same files run against the shared code (fast, all of them), through the automation channel of the desktop and in
   the browser. This tests the translation, the only part left that can differ.
4. **Capabilities:** what a system does not report is a value in the code (one enum, one table per host), not a remark in
   a document. A new entry does not compile until every host answers it, and a test that a host skips needs that entry.
5. **Check in `cargo xtask ci`:** decisions on raw input in a shell (buttons, keys, pointer types outside the translating
   file) fail like texts outside the catalog do, with a count per file that may only go down.

**Speed comes first** (user, 2026-12-29): a move into shared code lands only if nothing gets slower: time spent per pen
event, pen event to frame (p50, p95), frames per second, start and download, each interleaved against the version before,
on a small and a large page. In the browser that means: no more calls into wasm per event than today, numbers instead of
JSON or strings, no allocation per event, coalesced samples in one call. What stays slower stays separate, with its
number in the list.

Order: the pen (with M18-13), then touch, mouse and keys, then the rest of the list.

Verify: undoing the rule of M18-13 on one host turns the check red; adding a capability without an answer from every host
does not build.

### M11-9 Browser cases that failed once on a busy machine

Status: open (2026-12-30). Each passed in every other run, most beside other parts.

- `tabs`: after a tab took over a notebook whose log could not be read for a while, the sync status still named a problem
  after 10 seconds ("without a problem", one of the three cases with that text).
- `canvas`: "the notebook still open was saved". After a folder that did not open, Save was still enabled. The test may read
  the first message in the status row too early, or the open notebook was not saved.
- `tabs`: "Open again" on a folder with another notebook (`newerFormat`) never showed the number of pages. The case alone
  passed 220 times after that, up to 20 at a time. A status that does not come now fails with what the page shows.
- `language` (2027-01-01): "a choice stored by a tab that was not heard is kept" and "tabs keep each other's choices" in the
  same run, each after 10 seconds of waiting. Two runs of the same code after that passed all 20 cases.
- Desktop (2027-01-02, CI): `frames_that_keep_the_title_bar_still_have_its_caption_areas` got too few frames for a stroke
  after one frame of 942 ms. Such a stroke is drawn again now, up to 20 times.

Found and fixed: the settings on a phone were measured while they still opened (`overlays`, a fault of the test). "The
click of a long touch does not open the row": the page takes such a click for a second after the release, the test sent
it in a step of its own that came later than that. "The browser's own menu never opens": the test closed each menu 80 ms
after the click, which can be before it opens.
"A held tool goes when its release is not seen": the page let the key go by a timer of 300 ms, the test looked after 400.
Two cases looked for a tooltip 700 ms after the pointer came: too early on a page that is held up for 1.5 seconds.
"Frames halved from the start": a page looks for that once, and a busy machine disturbs the look (also on a build from
before); the test waited 15 seconds for each of four looks, now 6 seconds for each of up to eleven.
"Controls kept between frames show every change" (desktop): the test waited until the app knew the new sync state and read
the title bar at once, which shows it a frame later.
"Contexts lost during the start" (`losses`): the test counted the calls of one start and lost the context at 90 and 99 % of
them in another, which was sometimes ready with fewer calls, so nothing was lost. It now draws until the call comes.
"A notice waits for fingers on a trackpad" (desktop, 2026-12-31): the app asks the host for a touchpad gesture once per
frame, and the test sent the notice before the first frame that knew of the resting finger. Answers held back for 40 ms on
the test's socket hid that. With quick answers (`OXNOTE_TEST_QUICK=1`) it failed in 4 of 16 runs. The test waits now until
the app says that it is touched.
Also fixed: the desktop's work budgets counted the upload of the last drawn frame again whenever the window repainted
("small tool: upload_kib 21, budget 0" without a redraw, once in 33 runs).
"The notebook still open was saved" (2026-12-31): the test read Save as soon as any message was there. It waits now until
the folder is refused and Save is off. Opening, dropping a file, a stroke of the pen and the pages of a PDF are waited for
by their state too, no longer by a fixed time.
"The text went with its box" and "which stays until it is dismissed" (`tabs`, 2027-01-01): the test typed and paused the
edits in a step of its own. Typed text is written to the log half a second after the last key, so a machine held up
between the two had it stored before its box was deleted, and the notice is only for text that was not. Nothing was lost:
the text is in the log in the folder, and the sync panel says "edit lost to a delete". The edits pause now in the same
task that sees the text wait. With 900 ms between the steps the old test failed with the messages of CI, the new one
passes; "dropped notice shown" and "text waits in the open box" had the same gap.
"Resize inside" in `counts` (41 styles, at most 40, 2027-01-01): the pointer was still on the Sync button, which moves away
with the width, and on a quick machine the scroll bars of an action before had not faded yet. Both are waited for now. It
always is 30 styles and 110 calls since then, so its limits went down with it, from 40 to 37 and from 130 to 119: one more
of either with each step is still too many.
"A stroke holds it up" (`faults`, 2027-01-02, CI): the test looked 700 ms after it asked for the other canvas, and the
page was still fetching the script of its worker. It waits now until the switch has begun. With that script 1.5 seconds
late the old test fails with the message of CI, the new one passes.
"The lent tool survives the change to another canvas" (`overlays`, 2027-01-02): with many pages on the software GPU of a
busy machine one answer of it takes 1 to 3 seconds and a new canvas needs about 20 of them. The app gives a try up after
5, 10 and 20 seconds and begins anew, so it had its canvas after more than the 40 seconds that the test waited. It waits
90 now. Four runs of the part on a calm machine and 32 of the case alone passed before that.
"One stroke, ended once" (`canvas`, 2027-01-02, CI: 2 down, 3 up): a pen that rests for half a second gives way to a
mouse, as it should, and a machine held up between two events of the test looks the same. With a pause of 600 ms there the
old test fails with the same numbers. Its events carry their own times now, 8 ms apart, and it passes with that pause.
"Budget large, zoom out: 1 frames at rest" (`canvas`, 2027-01-02, CI): half a second after a finger lifts, the controls
get the size for it, which makes the canvas lower and takes a frame, as it should. That came in the middle of the zoom
two steps after a swipe. With four runs at once the old test failed in 3 of 4, 1200 zooms without a swipe before them had
no such frame. The test waits for the new size after the swipe.
The iPhone simulator of CI (2027-01-02) refused five times within two minutes of its start to open the page, so nothing was
tested. After five refusals it is started again, twice at most.
"New page" in `counts` (76 calls, at most 75, 2027-01-01): a page is laid out for 8 ms and then goes on in another call, and
sometimes another frame, on a machine slowed down 8 times. No time passes inside a call into the viewer any more while the
calls are counted. The limit is as before, and calls or frames more than that still fail.

Not repaired: "stroke" and "stroke with a rest" in `counts` ask more often than the limit of 250 (up to 298) when four
browsers run beside each other at low priority. The calls are made by timers while the test waits. Not seen on CI.

Find out which it is, the test or the app, with the machine slowed down on purpose, and fix that. No longer waits.

### M11-10 The canvas tests died with SIGSEGV on Ubuntu

Status: done (2027-01-02). Three unit tests in `render.rs` each made a Vulkan instance and device and dropped them, side by
side. The Vulkan loader (`libvulkan.so.1`) crashes when one thread makes a device while another drops its own. They share
one device now that is never dropped, one test at a time, as the golden tests do. The app has one device: not affected.

Measured with the three tests in a container with the Mesa of CI (26.2.4): 23 of 400 runs crashed, none of 400 with
`--test-threads=1`, none of 400 with the shared device. With Mesa 25.2.8 none of 300 crashed before the change either.
Second case: CI run 53260281843, job "rust (ubuntu-latest, canvas)". The notes from before:

What is known, from CI run 53059640820, attempt 1, commit `d402b287`, job "rust (ubuntu-latest, canvas)":

- `cargo test -p oxnote-canvas --locked` with `OXNOTE_REQUIRE_GPU=1`: the process of `--lib` ended with "signal: 11,
  SIGSEGV: invalid memory reference". No assertion failed and no test is named.
- Of 181 tests 136 had reported `ok`. The last was `scene::tests::missing_image_and_file_box` at 00:07:22.33 UTC, the
  process was gone at 00:07:24.70. Tests run side by side, so the last name is not the one to blame.
- Image `ubuntu-26.04` 20261220.41.1, `mesa-vulkan-drivers` 26.2.4-1ubuntu1~26.04.1 (llvmpipe). All other jobs of the run
  were green, those of the canvas on Windows and macOS too.
- Nothing in `crates/oxnote-canvas` changed between `92f322b4` and that commit. In `Cargo.lock` only `oxnote-ui` got
  `serde_json`, for its tests.

### M11-11 Click the close button where it is after the next edit

Status: done (2027-01-01). In the desktop test `giving_up_loses_only_what_was_asked_about`, Delete changed the
message and moved the button down 21 px on Linux. A click at its old position drew a dot. The first question still
said the notebook was kept open, so the test took that for a second question.

The test waits for the new layout, clicks the button there and checks that the question covers a different set of
edits. The old click failed that check. Only desktop test automation changed, on all desktop systems. The web
does not use this test.
