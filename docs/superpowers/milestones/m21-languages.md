# M21 Languages

Status: in progress (user request 2026-12-29).

Spec: `docs/superpowers/specs/2026-12-29-m21-languages-design.md`.
Plan: the seven tasks at the end of the spec.

Goal: the whole interface in German and English, in the system's language at first, with one catalog per language
and a verified plural rule. Notebook content is never translated.

Direction (2026-12-29, confirmed by the measurements of M21-1):

- One place for all platforms: a shared Rust crate holds one directory per language with plain message files. The shells
  ask it for texts and hold none themselves, so web, desktop and the later iPad app cannot drift apart.
- Whole sentences with named arguments and plural rules, never sentences put together from parts: word order and plurals
  differ by language. Fluent files are the first candidate, because translators and tools know them.
- Checked when building: each message is a typed function or id, so a missing text, an unknown name or a wrong argument
  fails the build or `cargo xtask ci`, not the user. English is the source and the fallback.
- Store and editor report what happened as data (a kind with its arguments), not as English text. The shells turn it
  into text. Logs and the CLI stay English.
- Language is a device setting: System (default), Deutsch, English. It changes at once, without a restart.

### M21-1 Choose the format and the library

Status: done 2026-12-29: Fluent files compiled into typed Rust functions when building, `fluent-syntax` for the build
only. The prototype compares implementations on 60 messages. See M21-2 for measured delivery sizes.

Task: compare Fluent at runtime, Fluent compiled at build time and MessageFormat 2 with our real messages:
checks at build time, plurals, download size of the web build, time to start, memory, license, upkeep. Whether the web
loads only the language it needs. The page list and canvas must not get slower. The choice and its numbers go into the
spec.

### M21-2 Move every text into the shared files

Status: in progress. Menus, tooltips, settings with their search words, dialogs, notices, sync states, accessible names, key
names (Ctrl or Strg), default names of new sections and groups.

2026-12-29: Tasks 1, 2 and 5 implemented. The shared crate compiles 84 English and German messages and a layout test
language. English parity tests cover errors, sync, pen settings and dropped edits. The shell check starts at 378
literal occurrences in 14 files. Tasks 3 and 4 migrate the shells and lower their allowances to zero.

The 84 messages and language resolver add 12,096 bytes gzip in isolation (roughly 50 KB at 350 messages if the
same rate holds). With all formatters and tables the isolated increase is 22,206 bytes, of which 3,107 bytes are
the second language. Keep both embedded and measure the actual web download again after task 3.

2026-12-29: Task 4 done. The desktop has no text of its own left, its allowances are gone. The pseudo-language in a real
window showed the last one, the zoom badge.

2026-12-29: Task 3 done. The web viewer takes every text from the catalog, `cargo xtask i18n` has no allowances left.
How and why: spec, "Web shell".

### M21-3 German and the language setting

Status: built 2026-12-29 (desktop and web). System language on Windows, macOS, Linux and in browsers, with regional forms (de-AT, de-CH) falling back
to German and unknown ones to English. The setting search finds words of the shown language and English ones.

The desktop offers System, Deutsch and English. The active window changes immediately. Other windows pick up the
saved settings when activated, without polling or restarting. Each save merges only the changed fields under a
file lock (see the spec, "Desktop shell"). The desktop has no setting search.
On the desktop, the bars of a frame in which nothing changed, against `f7c95a4` (interleaved on one core, median): 2.00 us after
2.04 us before on a page with 1 stroke, 1.99 us after 1.98 us before with 5,000 strokes.
Not tested: the system language and the look on real Windows and macOS.

The web viewer offers the same setting in its settings dialog, changes without reloading, and tabs keep each other's
choices (see the spec, "Web shell").
Web, against `4c66aac` (2026-12-29, headless Chromium, the two builds alternated):

- Download (gzip -9 per file: the page's scripts, styles and HTML, `pkg`'s texts, glue and wasm): 5,826,683 bytes
  after 5,798,107, +28,576 (0.5 %): the wasm module +15,270, `texts.js` 7,602, `failed.js` 193, the rest scripts.
- Start to "ready" on localhost: 2.6 +- 2.6 ms earlier than before the languages (120 paired loads, about 172 ms). The
  texts alone made it 3 to 4 ms later: the document is read 8 ms later, and the version check of the scripts waited for
  that. The check now starts in the head, and the modules load all at once after it, instead of in a chain of imports.
  First paint is not later.
- Page list with 5,050 rows (first fill, refresh, 300 scroll steps, filter): unchanged within the noise.
- Pen event to frame: no code on that path changed; the work budgets of the browser test (`web/test/budgets.js`) pass.

For M21-4, seen in German: the sync button's label is cut at 1200 px (its tooltip has it), at 390 px the settings'
categories need scrolling sideways and "Nur in diesem Tab" covers part of the Insert button.
Not tested: Firefox, Safari, key names on macOS, real Windows.

### M21-4 Layout with longer texts

Status: open. German is often a third longer. A made-up language with long, accented texts runs in the layout tests at
all widths, so that later languages fit too. No text is cut off without a tooltip.
