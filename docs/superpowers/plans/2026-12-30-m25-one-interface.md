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
- [ ] **Step 3:** The time to the first frame that shows the effect is written to the log of the test, slowest first; it fails nothing.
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

- [ ] Review by another provider over the whole range, `land.sh`-equivalent checks green, CI green.
- [ ] M25-1 `done`, with the number of known errors found per host in one line. The tasks of step 2 are added to this plan.
