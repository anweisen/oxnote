# M25 One Interface for All Platforms: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Lay the shared base of the interface; this part measures and pins down what is there before anything is moved.

**Architecture:** Step 1 of the spec changes nothing a user sees. It adds a type check of the web layer, data files that
describe the interface once for both platforms, tests that read the real layout, counters, and numbers to compare with.

**Tech Stack:** Rust, GPUI automation channel (`crates/oxnote-desktop/tests/automation.rs`), Playwright (`web/test`), TypeScript 7.1.2 (check only).

**Spec:** `docs/superpowers/specs/2026-12-30-m25-one-interface-design.md`; the tasks of steps 2 to 5 are added here when the step begins,
with what the spec lists under "Settled before the code of a step".

## Global Constraints

- No visible change and no change of behaviour in this step. Product code changes only for test hooks: on the desktop under `#[cfg(gui_test)]`, on the web only by annotations (JSDoc) or from the test itself.
- No case may get slower: annotations do not reach the running program differently, hooks are not in a normal build.
- A mistake of today that a test finds is recorded as known with its reason, not repaired here; a known entry that no longer occurs fails the test.
- Nothing measured in milliseconds decides a CI job. Counters do.
- Every new test must be seen red once: break the thing it guards, run, restore. The report quotes that run.
- Touch 44 px, mouse 32 px; areas to hit never overlap; rows count with their whole height (26 px, 34 px on touch).
- Sizes: 320×568, 390×844, 844×390, 390×420, 507×1024, 768×1024, 640×360, 1280×800, 1920×1080, 2560×1440.
- TypeScript is exactly `7.1.2`, a dev dependency of `web/test` alone, never part of a release.
- Conventional Commits, subject only, item number `(M25-1)`, no em dashes, 2 spaces, 120 columns, minimal comments. `cargo xtask ci` before each commit.
- No real notebook, name or machine detail in fixtures, results or docs.

## Review Focus

- A case skipped silently because a selector or key no longer exists: must fail, not pass. (Task 3, Task 5)
- A control that is covered by another element yet inside the window: must be found. (Task 3)
- Titles of right-to-left text, unbreakable 300-character words and empty titles in the narrowest window: the row keeps its height and the list does not scroll sideways. (Task 2, used by Task 3)
- A counter that reads 0 because its hook never ran: each counter has a case in which it must rise. (Task 4)
- A slow or loaded machine: no new case waits a fixed time; it waits for a state. (all)

---

### Task 1: Types of the web layer are checked

**Files:**
- Modify: `scripts/build-web.sh`, `web/test/package.json`, `web/test/package-lock.json`, `.gitignore`, `.github/workflows/ci.yml` (job `web`), `README.md` (Tests and CI)
- Create: `web/test/tsconfig.json`, `web/test/types.js`
- Modify by annotations only: `web/*.js`

**Interfaces:**
- Produces: `npm run types` in `web/test` (exit 0 when clean); generated declarations in `web/test/types/oxnote_web.d.ts` (gitignored).

- [ ] **Step 1:** `build-web.sh` runs `wasm-bindgen` without `--no-typescript` and then moves `web/pkg/*.d.ts` to `web/test/types/`, so that no declaration is in `web/pkg` or a release.
- [ ] **Step 2:** `tsconfig.json`: `allowJs`, `checkJs`, `noEmit`, `strict: false`, `noImplicitAny: false`, `target` and `module` `esnext`, `lib` `esnext`, `dom`, `dom.iterable`, `webworker` where the workers need it (a second project if the two conflict), `include` `../*.js`, `paths` that lead `./pkg/oxnote_web.js` to `types/`.
- [ ] **Step 3:** Type the viewer where `main.js` keeps it (`/** @type {import("./pkg/oxnote_web.js").Viewer | null} */`) and wherever a module receives it, so every call is checked. An `any` is allowed for elements of the page, never for the viewer or for messages of a worker.
- [ ] **Step 4:** Repair what the check finds with annotations. A real mistake in the code goes into the report first. A file that cannot be made clean gets `// @ts-nocheck` and an entry with the reason in the list `UNCHECKED` in `types.js`; `main.js`, `shell.js`, `tree.js` and the workers may not be in it.
- [ ] **Step 5:** `types.js` runs the check, fails if a file has `@ts-nocheck` without an entry or an entry without it, and proves itself with three temporary copies: a viewer method that does not exist, one argument too many, a worker message with a wrong `type`. Each must be reported.
- [ ] **Step 6:** CI: a step `types` in the job `web` after the build (`npm ci --ignore-scripts` in `web/test`, `npm run types`). Check that `rsync` in `release.yml` still ships no declaration and that `web/pkg` is byte for byte the same as before (`wasm`, `oxnote_web.js`).
- [ ] **Step 7:** Commit `test(web): the types of the browser layer are checked (M25-1)`.

### Task 2: Difficult notebooks

**Files:**
- Modify: `crates/oxnote-core/src/synthetic.rs`
- Create: `crates/oxnote-store/examples/hard_notebooks.rs`
- Test: in `synthetic.rs`

**Interfaces:**
- Produces: `pub enum Hard { Empty, OnePage, LongTitles, Scripts, Deep, Many(usize) }`, `pub fn hard_notebook(kind: Hard) -> Notebook` (same ids on every call), and `cargo run -p oxnote-store --example hard_notebooks -- <dir>`, which writes `empty`, `one-page`, `long-titles`, `scripts`, `deep`, `many-3000` as `.oxnote` folders; `--large` adds `many-30000`.

- [ ] **Step 1:** Tests: `Empty` has no page; `LongTitles` has a title of 300 letters without a break, one of 300 with spaces and an empty one; `Scripts` has Arabic, Hebrew, Chinese, an emoji with joiners and combining marks, and all of them mixed in one title; `Deep` has 12 levels of groups, then a section with pages at levels 1 to 5; `Many(n)` has exactly `n` pages in 20 groups with 10 sections each, their titles of 12 to 40 letters; two calls are equal.
- [ ] **Step 2:** See them fail, implement, see them pass. No randomness beyond the generator already in the file.
- [ ] **Step 3:** The example writes the folders with a fixed device id; a second run into the same folder replaces nothing and says so with exit code 1.
- [ ] **Step 4:** Commit `test(core): difficult notebooks for layout and speed (M25-1)`.

### Task 3: The layout of today, read from both real interfaces

**Files:**
- Create: `crates/oxnote-editor/contracts/layout.json`, `web/test/layout.js`, `crates/oxnote-desktop/tests/layout.rs` (or a module of `automation.rs` if its helpers cannot be shared)
- Modify: `web/test/smoke.js` (part `layout`), `.github/workflows/ci.yml` (matrix), `crates/oxnote-desktop/src/app/automation.rs` (bounds that are missing, `gui_test` only), `README.md`

**Interfaces:**
- Consumes: notebooks of Task 2.
- Produces: `layout.json`:

```json
{
  "sizes": [[320, 568]],
  "states": ["plain", "list", "settings", "menu", "sync", "rename"],
  "controls": [{ "id": "settings", "web": "#settings-button", "desktop": "settings_button", "always": true }],
  "known": [{ "host": "web", "size": [320, 568], "state": "list", "rule": "cut", "id": "title", "why": "..." }]
}
```

`always`: must be reachable at every size, directly or through a named second control (`"via": "more"`). A control that a host lacks has `null` and a reason in `missing`.

- [ ] **Step 1:** List every control of the bars, the pane and the panels in `controls`, both hosts beside each other, from `web/index.html` and `app.rs`; the file is the independent list, not generated from either.
- [ ] **Step 2:** Rules, the same words in both tests: `outside` (not wholly in the window), `covered` (the point in the middle of its area hits something else), `overlap` (two areas to hit share more than 0.5 px), `small` (under 32, with touch 44, rows by their height), `cut` (text is cut off and no hint tells it), `sideways` (the page or the list scrolls sideways), `canvas` (the canvas is under 200 px in width or height while a panel lies beside it).
- [ ] **Step 3:** Both tests go over all sizes and states with the mouse and the pages of the fixture; touch, 200 % text, German and the pseudo-language at 320×568, 768×1024 and 1280×800; `long-titles`, `scripts` and `deep` at 320×568 and 1280×800. One page or window for many sizes: resize, wait for the state, read. Target: under 60 s per host.
- [ ] **Step 4:** What fails today goes into `known` with a sentence on what is wrong. An unused `known` entry, an unknown selector or key, and a size without any reading fail.
- [ ] **Step 5:** Also try one pixel below, at and above each width at which a host changes its layout today (desktop 610, 820, 1050, 1140; web 42, 60, 70 rem).
- [ ] **Step 6:** Show each rule red once by a style (web) or a changed value (desktop).
- [ ] **Step 7:** Write the differences between the hosts that the list shows (order, form, missing controls) into the report; they are the input of step 3 of the spec.
- [ ] **Step 8:** Commit `test: the layout of both interfaces is read at every size (M25-1)`.

### Task 4: Counters

**Files:**
- Create: `web/test/counts.js` (runs in the part `shell`)
- Modify: `crates/oxnote-desktop/src/app/automation.rs`, `crates/oxnote-desktop/tests/automation.rs`

**Interfaces:**
- Consumes: `many-3000` and, made in the test by adding pages, a list a tenth of its size.
- Produces: `counts(page, action) -> { calls, treeRows, treeBytes, rowsBuilt, layouts, styles }` in `counts.js`: `calls` by wrapping the methods of `Viewer.prototype` from the test, `treeRows` and `treeBytes` from the answers of the list, `rowsBuilt` with a `MutationObserver` on `#tree`, `layouts` and `styles` from `Performance.getMetrics` (`LayoutCount`, `RecalcStyleCount`). Desktop: `stats.built`, `stats.canvas_draws`, `stats.tree_rows` (rows of the list built).

- [ ] **Step 1:** Cases on both hosts: 60 samples of a stroke; a scroll of the page; one scroll step of the list inside the reserve; a jump to its end; one new name; a refresh that brings one new page; ten steps of resizing inside one layout and ten over a change; opening and closing a menu.
- [ ] **Step 2:** Limits are today's counts, in a table at the top of each file, as "at most". What grows with the number of pages is marked `grows: true` (today: a new name and a refresh send every row) and must really grow, so that the entry goes when M26-1 repairs it.
- [ ] **Step 3:** Each counter has one case in which it must be above 0.
- [ ] **Step 4:** A stroke builds no part of the interface on either host (today's rule, now tested): expected 0 for `built` and `rowsBuilt`.
- [ ] **Step 5:** Commit `test: what an action costs is counted on both hosts (M25-1)`.

### Task 5: Every control is pressed once

**Files:**
- Create: `crates/oxnote-editor/contracts/controls.json`, `web/test/controls.js` (part `overlays`)
- Modify: `crates/oxnote-desktop/tests/automation.rs`

**Interfaces:**
- Consumes: the ids of `layout.json`; both files must name the same ids.
- Produces: per control `{ "id", "press": ["click", "long", "right", "enter", "space"], "effect", "focus" }`. `effect` is one of `opens:<surface>`, `closes:<surface>`, `tool:<name>`, `toggles:<state>`, `edits`, `asks:<picker>`, `nothing` (with `why`).

- [ ] **Step 1:** Entries for all controls, the items of each menu and the buttons of each dialog included, with the effect that is intended (from the texts, the specs of M18 and M20 and the shared menus, not from what the test happens to see).
- [ ] **Step 2:** Both tests open a fresh notebook copy per group of controls, press, and check in this order: the effect, where the focus is, that nothing else of the listed state changed. Pickers are answered by the stub that exists; nothing leaves the test folder.
- [ ] **Step 3:** The time to the first frame that shows the effect is written to the log of the test for the twelve slowest; it fails nothing.
- [ ] **Step 4:** A difference between the hosts or from the intended effect goes into `known` as in Task 3 and into the report.
- [ ] **Step 5:** Red once: take the handler of one control away.
- [ ] **Step 6:** Commit `test: every control does what it says, on both hosts (M25-1)`.

### Task 6: Today's numbers

**Files:**
- Create: `web/test/measure.js` (by hand, not in CI), `docs/research/interface-baseline.md`
- Modify: `crates/oxnote-desktop/tests/automation.rs` (ignored test `interface_times`), `AGENTS.md` (Files), `README.md`

**Interfaces:**
- Consumes: `one-page`, `many-3000`, `many-30000`, the page with 20,000 strokes of `oxnote_core::synthetic`.
- Produces: `node measure.js <name>=<built web folder>... [--rounds N] [--slow 6]` and `interface_times`, both printing one table: median, 95 %, worst, missed frames.

- [ ] **Step 1:** Scenarios with start and end marks written down first in the document: first picture, first control that answers, first point of a stroke on the page (cold and warm); change of page; one letter in the search and in a name; scrolling and jumping in the list; resizing in both directions over every change, with and without an open menu; opening each panel; sample of a pen to its picture; memory at rest and at peak (web: JavaScript heap and wasm apart); size of the download, compressed.
- [ ] **Step 2:** Builds are run in turns (A B B A), web with the shipped `web` profile, and the same build is given twice as control. The document tells how far those two are apart; smaller differences count as none.
- [ ] **Step 3:** Run on the quiet machine: 5 rounds, processor at full speed and slowed 6 times, small and large notebook. Note processor, graphics chip and browser version, nothing that names the machine.
- [ ] **Step 4:** Table of what is open: iPhone and Android, macOS, Windows, Safari, each with who measures it and how.
- [ ] **Step 5:** Commit `docs(m25): what the interface costs today (M25-1)`.

## Closing step 1

- [x] Review by another provider over the whole range, CI green.
- [x] M25-1 `landed`, device checks open, with the number of known errors found per host in one line. The tasks of step 2 are added to this plan.

# Step 2: values (M25-2)

**Goal:** colours, sizes, motion and icons have one definition in the shared crate `oxnote-ui`; the web's CSS and icons are generated from it, the desktop reads it.

Settled for this step, where it differs from the spec or fills a gap:

- **Generated at the build, not checked in.** `scripts/build-web.sh` writes `web/pkg/values.css` and `web/pkg/values.js` (ignored by git like the rest of `web/pkg`) with `cargo run -p oxnote-ui --example web -- web/pkg`. Nothing can be stale, so no check for it is needed, and `xtask` keeps compiling nothing but itself.
- **No visible change in tasks 7 to 9.** Where the hosts differ today, both values stand in the crate with the host in their name. Task 10 removes the desktop's.
- **The web's values win** where the hosts differ: its dark theme and icons are those the user has looked at last. The revision of the look (after step 5) can change every one of them in one place.
- Focus rules and "off" states that M25-2 collected are behaviour, not values: they move to M25-3 (focus after opening and closing, Tab inside Settings, keys for every control, deep rows) and M25-4 (Undo and Redo with nothing to do).

Constraints as above, but: product code changes, and since 2026-12-31 the rules under "Pace" in `AGENTS.md` hold: `cargo xtask check` before a
commit, everything on CI, no red proofs but for bug fixes, one review at the end of the step. In addition:

- Compared with `c632afea` by `scripts/measure.sh`: group `start` before the merge of a task that touches it, `panels` and `resize` once at the end of M25. Web download, brotli: at most 1 kB more.
- `oxnote-ui` depends on `oxnote-editor`, `oxnote-store` and `oxnote-i18n` at most; none of them on it; no platform crate (`CORE` in `xtask/src/layers.rs`).
- Every UI task: look first at `~/.local/share/oxnote-ui-tools/.agents/skills` where it exists, and at `specs/2026-12-30-m20-motion-and-hints-design.md`.

Review focus of this step:

- The first picture before the generated CSS has arrived, or if it never does: no white flash in the dark theme, the start's error message stays readable. (Task 8)
- `meta theme-color` and the page's colour in both themes, also after switching while the page is open. (Task 8)
- A release archive or a cached build without the new files, or with those of another build. (Task 8)
- Reduced motion, and a glyph that changes while it moves: same end picture as before. (Task 8, Task 9)
- Selected, hovered, focused and disabled controls in the new dark theme: contrast at least 4.5 for text, 3 for icons and focus ring. (Task 10)

### Task 7: The crate `oxnote-ui`

**Files:**
- Create: `crates/oxnote-ui/Cargo.toml`, `crates/oxnote-ui/src/lib.rs`
- Move with their tests: `crates/oxnote-editor/src/{hint,motion,icons,menus}.rs` to `crates/oxnote-ui/src/`; `format::sync_action` with its tests from `crates/oxnote-i18n/src/format.rs` to `menus.rs`
- Modify: `Cargo.toml`, `xtask/src/layers.rs` (`CORE`), `xtask/src/i18n.rs` (sources it reads), users in `oxnote-desktop` and `oxnote-web`, `README.md` (crate layout), `AGENTS.md`

**Interfaces:**
- Produces: `oxnote_ui::{hint, motion, icons, menus}` with the names of today; `oxnote_ui::menus::sync_action(lang: Lang, action: SyncAction) -> &'static str`.
- `hint::By`, `Side` and `route::TouchMode` keep their meaning; `TouchMode` stays in the editor.

- [ ] **Step 1:** Test in `layers.rs`: a made-up workspace in which `oxnote-editor` or `oxnote-i18n` depends on `oxnote-ui` is reported. See it fail, add the rule, see it pass.
- [ ] **Step 2:** Move the files with `git mv`, no re-export in the editor left behind. `oxnote-i18n` loses its dependency on `oxnote-editor` if nothing else uses it.
- [ ] **Step 3:** `cargo xtask ci`, web build. The wasm may not grow by more than 1 kB.
- [ ] **Step 4:** Commit `refactor(ui): hints, motion, icons and menus have a crate of their own (M25-2)`.

### Task 8: Values once, the web's are generated

**Files:**
- Create: `crates/oxnote-ui/src/values.rs`, `crates/oxnote-ui/src/web.rs`, `crates/oxnote-ui/examples/web.rs`
- Modify: `crates/oxnote-ui/src/icons.rs`, `scripts/build-web.sh`, `web/shell.css`, `web/icons.js`, `web/menu.js`, `web/index.html`, `web/test/types.js`, `crates/oxnote-web/src/hint.rs` (its two tests that read `web/` go), `.github/workflows/release.yml` (both files must be there)

**Interfaces:**
- Produces in `values.rs`: `pub struct Rgba(pub u32)` (`0xrrggbbaa`); `pub struct Colors { rail, panel, raised, fg, dim, hover, sel, on, line, edge, accent, warn, bad, bad_fill, shade: Rgba, lift: Shadow }`; `pub const LIGHT: Colors`, `pub const DARK: Colors` with today's values of `web/shell.css`; `pub mod size` with `TARGET_MOUSE = 32.0`, `TARGET_TOUCH = 44.0`, `ROW = 26.0`, `ROW_TOUCH = 34.0`, `ICON = 18.0`, `RADIUS = 6.0`, `TEXT = 13.0` and what else is used in more than one place on either host; `pub fn contrast(a: Rgba, b: Rgba) -> f32` (WCAG).
- Produces in `icons.rs`: `pub enum Icon` with one variant for each entry of `paths` in `web/icons.js`, `Icon::ALL`, `Icon::name(self) -> &'static str`, `Icon::path(self) -> &'static str`; the constants `TICK` to `GEAR` go.
- Produces in `web.rs`: `pub fn css() -> String` (the custom properties of `:root` and `:root[data-theme="light"]`, colours, sizes, motion, hints and key caps, under the names of today), `pub fn js() -> String` (`export const PATHS`, `export const MOTION`, `export const LONG_PRESS_MS`).

- [ ] **Step 1:** Save the computed values of today: a script in the scratch folder reads every custom property and each icon's `d` in both themes from the running page.
- [ ] **Step 2:** Tests: names in `Icon::ALL` are unique and each path starts with `M`; `css()` has every property once per theme; `contrast` is 21 for black on white and 1 for equal colours; text on its grounds (`fg`, `dim`, `warn`, `bad`, `accent` on `panel`, `rail`, `raised`; `on` on `sel`) reaches 4.5, `edge` on `panel` 3. A pair of today that misses it is listed with its value in the test as known, not repaired here.
- [ ] **Step 3:** Implement; `shell.css` and `icons.js` lose the definitions and keep the use. `values.css` is a `<link>` before `shell.css`, `values.js` a `modulepreload` like the other modules: nothing loads one after the other that loaded together before.
- [ ] **Step 4:** The colours `index.html` needs before any file (`theme-color`) are written into it from nowhere else: a test in `web/test/shell.js` compares them with `--rail` of both themes.
- [ ] **Step 5:** Step 1 again: no difference. Browser parts `shell`, `overlays`, `layout`, `language`, types; `scripts/measure.sh web` against `c632afea`, group `start`, both speeds. If the start is slower for the extra file, the build puts `values.css` in front of `shell.css` in one file instead.
- [ ] **Step 6:** Commit `refactor(web): colours, sizes, motion and icons come from the shared crate (M25-2)`.

### Task 9: The desktop reads the values, and nobody adds new ones

Done together with task 10 (2026-12-31): the desktop went to the shared values at once, so `DESKTOP_DARK` and
`desktop_path` never were in the crate, and there is no commit of the desktop without a visible change.

**Files:**
- Modify: `crates/oxnote-desktop/src/app/chrome.rs` (`Palette`, `icon`, `control`), `glyph.rs`, `card.rs`, `hints.rs`, `messages.rs`, `crates/oxnote-desktop/src/app.rs`
- Create: `xtask/src/values.rs`; Modify: `xtask/src/{lib,main}.rs` (`ci`, `pre-commit`), `README.md`

**Interfaces:**
- Consumes: `values::{Colors, LIGHT, DARK, size}`, `Icon`.
- Produces: `values::DESKTOP_DARK: Colors` and `icons::desktop_path(Icon) -> Option<&'static str>`, both only until Task 10; `Palette` is made from `Colors`; `cargo xtask values`.

- [ ] **Step 1:** Save pictures of the window (both themes; plain, settings, sync menu, touch menu, narrow) from the GUI test image.
- [ ] **Step 2:** `Palette::new(light)` takes its ten colours from `Colors`; `icon(id, ...)` takes an `Icon` instead of a string; the SVG documents are built once per icon and kept, not in each frame.
- [ ] **Step 3:** The pictures are the same, byte for byte.
- [ ] **Step 4:** `cargo xtask values` fails for a colour (`#rgb`, `rgb(`, `rgba(`, `hsl(`, `0xrrggbb` in a colour call) or icon path outside `oxnote-ui` in `web/*.{js,ts,css,html}` and `crates/oxnote-{desktop,web}/src`. Exceptions stand in a list with the reason (ink colours, the caption buttons of Windows, tests), and an unused exception fails. Tests: one made-up file for each kind, one comment that does not count.
- [ ] **Step 5:** The job that runs for changes in `web/` alone runs it too (`gate` in `ci.yml`, beside `xtask i18n`).
- [ ] **Step 6:** `scripts/measure.sh desktop` against `c632afea`, group `start`.
- [ ] **Step 7:** Commit `refactor(desktop): colours and icons come from the shared crate (M25-2)` and `test: no new colours or icons in the shells (M25-2)`.

### Task 10: One dark theme and one set of icons

**Files:**
- Modify: `crates/oxnote-ui/src/{values,icons}.rs`, `crates/oxnote-desktop/src/app/chrome.rs`

- [ ] **Step 1:** `DESKTOP_DARK` and `desktop_path` go; the desktop has `DARK`, the shared icons, their line of 1.7 and their size of 18 px. Selected controls use `on` on `sel` as on the web.
- [ ] **Step 2:** The contrast test of Task 8 covers the pairs only the desktop uses. Pairs listed there as known are repaired here in `values.rs` for both hosts, as little as is needed.
- [ ] **Step 3:** Layout and control tests of both hosts are green without a new `known` entry. Pictures of before and after, both themes, side by side for the user; they are not in the way of the merge.
- [ ] **Step 4:** Commit `feat(desktop): the dark theme and icons of the web (M25-2)`.

## Closing step 2

- [ ] Review by another provider over the range; CI green; M25-2 `done`; the rows 6, 7 and 8 of the decision list go as far as they are decided once; the tasks of step 3 are added, with what the spec wants settled before.

---

# Step 3: layout plan (M25-3)

**Goal:** what is shown at which window size is decided once in `oxnote_ui::layout`, and both hosts do the same with it.
Each task ends in something a user sees, lands alone and is under half a day. Order: 11 and 14 can run side by side,
then 12, 13, 15. One review at the end of the step.

Of the constraints at the top, "no visible change" and "seen red once" were for step 1. Here the rules of `AGENTS.md`
hold: only the test of a repaired mistake is seen red first.

**The rules** (the numbers are the first version; the revision of the look can change each in one place). Lengths are
logical px divided by the text scale, so that 200 % text acts like half the window. `page` is what is left for the
canvas.

| What | Rule |
|---|---|
| Page | at least 320 wide and 200 high beside whatever is open; what does not fit beside it lies over it |
| Page list | beside the page above 672, width of the user (180 to 560, at most half the window, 248 if never changed); up to 672 over the page, `min(304, 88 %)`, closed at the start, closes with a press outside or on a page |
| Sync, settings of the desktop | beside the page from 960 on, 304 wide; below that over the page at the right; up to 672 the whole window but the title bar |
| List and panel together | if the page would get less than 320, the list gives way first: it closes and comes back when the panel closes |
| Commands of the title bar | above 1120 with text; above 672 as icons with their hint; up to 672 under "More", Undo and Redo stay in the bar as the last ones to go |
| Title | shortens before any button goes, and goes before the window buttons, which never give way |
| Tools | one row on both hosts, names from 1280 on, else icons; what does not fit scrolls and an arrow at the edge says so |
| Notices | over the page at the bottom, at most 480 wide, never higher than 40 % of the page, on both hosts |
| Emergency (page under 200 high with all this) | the open panel takes the whole window but the title bar and scrolls |

`pub fn plan(input: Input) -> Plan` is plain data in and out, no state: `Input { width, height, text, touch, dock, list:
List, panel: Option<Panel> }`, `Plan { list, panel, commands, tools, notices }` with small enums (`Beside(f32)`,
`Over(f32)`, `Whole`, `Closed`; `Named`, `Icons`, `More`). It is asked in every frame: no allocation. The web gets the
same numbers generated (`oxnote-ui/src/web.rs`): the first picture already has the right form, without waiting for wasm
and without another request that holds it up.

Checks of the step: unit tests of `plan` over all widths 240 to 3840 and the heights 320, 420, 568, 800, 1440, text 1,
1.5, 2, both list states and panels: the page keeps its minimum or everything over it can be closed. The layout and
control tests of both hosts: an entry of `known` that is repaired goes, none is added. A list of causes for every entry
with file and line is in the notes of the supervisor.

### Task 11: Nothing squeezes the page any more

- [x] `layout.rs` with the rules above and its tests; the desktop's `820`, `1454`, `tree` width and panel width come
  from it.
- [x] Desktop: list, sync and settings lie over the page where the plan says so (reported by `lies_over`, so that
  Windows cuts them out), the list closes with a press outside. The list's width can be dragged and is kept in the
  settings, as on the web.
- [x] Desktop: notices lie over the page. The canvas keeps its origin and size when one comes.
- [x] Web: 60 rem, 42 rem and the widths of the list come from the same numbers.
- [x] Opening or closing the list during a stroke waits for its end, as today. Pen, scrolling and resizing are under the
  strict speed rule: `resize` and `pen` before and after.
- [x] Commit `feat(ui): panels and the page list lie over the page when it gets narrow (M25-3)`.

### Task 12: One set of bars

- [x] The commands go from text to icons to "More" on both hosts by the same rule; the web gets the "More" menu instead
  of a second row, the desktop gets the icons between.
- [x] The tools are one row on the desktop too, with the arrows of the web; names by the plan (from 1280 on, not 1050:
  with names the row takes 1181 in German, 1268 with a finger).
- [x] Title and window buttons: the window buttons stay in the window at 320 px and 200 % text.
- [x] Commit `feat(ui): the bars give way in the same order everywhere (M25-3)`.

### Task 13: Fingers hit what they aim at

- [x] With touch every control has an area of 44 px (glyphs keep their size), rows 34 px as today, with a mouse 32 px;
  clear, notice and licence controls included; the web's `TARGET_TOUCH_WEB` goes. The desktop knows touch from the last
  pointer that was used, and changes size only while nothing is pressed.
- [x] The areas that overlap today (list edge and section on top, clear button and field, arrow and name field) no
  longer do.
- [x] Commit `feat(ui): controls are big enough for a finger (M25-3)`.

### Task 14: The focus goes where one goes on

One rule on both hosts: what opens by keys takes the focus (list: the open page's row; panel: its first control; menu:
its first entry), what opens by a click leaves it on the page; what closes gives it back to the control that opened it
after keys and to the page after a click. A press in the list leaves the focus in the list, but a page chosen in a list
over the page closes it and takes the focus. A control that turns off
gives the focus to the page.

- [x] The rule as a function in `oxnote-ui` with its cases in `contracts/`, used by both hosts; the nine known entries
  of `controls.json` go.
- [x] Undo and Redo are off when there is nothing to undo or redo, on both hosts.
- [x] Desktop: Tab stays inside Settings while it covers the whole window, else it goes on.
- [x] Commit `feat(ui): the focus follows one rule everywhere (M25-3)`.

### Task 15: Long titles and large text

- [ ] A shortened title shows the whole one as a hint, on touch by a long press. Rows indent by 14 px up to the fourth
  level and by 4 px after it, and a title keeps at least 96 px, on both hosts.
- [ ] Desktop: text of 100, 125, 150 and 200 % in the settings (the web has the browser's), controls grow with it,
  nothing is cut off.
- [ ] Commit `feat(ui): long titles can be read and large text fits (M25-3)`.

## Closing step 3

- [ ] One review by another provider over the step; CI green; pictures of both hosts at 390, 768 and 1280 px side by
  side for the user; M25-3 `done`; decisions 9 and following of the list that are decided once now are ticked.
