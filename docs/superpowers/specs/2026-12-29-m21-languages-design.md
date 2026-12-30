# M21 languages

Status: approved (user, 2026-12-29). Milestone: `docs/superpowers/milestones/m21-languages.md`.

## Goal

Show the whole oxnote interface in German and English, starting in the system language, with instant switching and no
restart. Regional variants take one file. New languages also need verified plural rules. Notebook content (page titles, notes, section names from users) is
never translated. Logs and `oxnote-cli` stay English.

Performance rule (`AGENTS.md`): start time, the page list and the canvas must not become slower. Web download growth
must stay small and measured.

## Current text inventory

Collected 2026-12-29 from `web/`, `oxnote-web`, `oxnote-desktop`, `oxnote-editor`, `oxnote-store`, plus `Untitled` in
`oxnote-core` and `PdfError` in `oxnote-pdf`.

- **Total:** 378 entries / 416 individual message units (`web/`: 242, `oxnote-desktop`: 89, `oxnote-store`: 39,
  `oxnote-editor`: 31 + 7 `PdfError`, `oxnote-web`: 7, `oxnote-core`: 1).
- **Duplicated today:** 43 concepts appear in two or more places (68 redundant copies; ~348 unique units before
  splitting composed sentences). Examples: all 7 tool names stand in `web/index.html`, `web/shell.js` and
  `oxnote-desktop/src/app.rs`; `Open folder`, `Undo`, `Redo`, `Fit width`, `Settings`, `Sync`, `Dismiss`, `Untitled`,
  `Touch: draw/pan` and `Not an image or PDF` are repeated across shells.
- **By kind** (non-exclusive): 281 plain, 106 with arguments, 18 with plurals, 62 put together from fragments today,
  4 with inline HTML markup (`<strong>`, `<small>`, `<a>`), 11 with key names (`Ctrl`/`Strg`, `Shift`/`Umschalt`,
  `Del`/`Entf`, `Wheel`/`Mausrad`, `Ctrl+O`, `Ctrl+V`), and 26 settings search keyword lists.
- **Biggest refactoring need:** 62 messages are currently glued together from parts in JS or Rust (for example
  `remove()` in `web/shell.js` joining sections/pages/strokes with English `" and "` and `s`-plurals, `SyncStatus`
  appending `, 1 conflict...` and `, N merged`, `web/shell.js` `dockMenu()` writing `` `Tools on the ${side}` ``,
  and desktop `edit_failed()` joining `"{undone}. {error}"`). M21-2 turns every one into whole sentences with named
  arguments and CLDR plural rules.

## Recommendation

**Format:** standard **Fluent (`.ftl`)** files under `crates/oxnote-i18n/locales/<tag>/main.ftl`, with English (`en`)
as the source and fallback. Translators, tools (Weblate, Crowdin, Pontoon, editor extensions) and agents know Fluent
well, and it models named arguments, plurals and terms cleanly.

**Implementation:** **compile `.ftl` files to typed Rust functions at build time** in `crates/oxnote-i18n/build.rs`,
using **`fluent-syntax = "0.12.0"` as a build-only dependency** (zero new runtime crates) and generated inline CLDR
cardinal plural rules per shipped language.

Why this wins over every other candidate:

- **Zero runtime overhead vs hand-written Rust:** on our 60-message 4-language benchmark, compiled `.ftl` is within
  25 bytes raw (-48 B gzip, +14 B brotli) and 0.8 us/1,000 lookups of hand-written Rust.
- **Smallest web download:** +8.7 KB gzip (+6.9 KB brotli) for 60 messages in 4 languages (EN, DE, PL, AR), and
  ~4.5 KB gzip (~3.7 KB brotli) for EN + DE. The first delivery below measures the actual compiler on longer messages.
  Recheck the integrated web bundle after task 3.
- **Fastest everywhere:** 0.6 us native start, 0.2 ms browser start, 21 us native / 18 us browser per 1,000 mixed
  lookups, 0.02-0.03 us language switch, 0 heap allocations for plain messages (`&'static str`).
- **Strictest build-time checks (4/4):** missing translation, unknown message id, wrong argument name or wrong argument
  type, and unknown or missing CLDR plural categories all fail the build.
- **Clean dependencies and MSRV:** 0 new runtime crates, 1 build-only crate (`fluent-syntax` 0.12.0,
  `Apache-2.0 OR MIT`, MSRV 1.64, passes MSRV 1.95). `oxnote-i18n` joins `CORE` in `xtask/src/layers.rs` with zero UI
  or OS crates.

## Candidates and ecosystem state (checked 2026-12-29)

| Candidate | Latest version (date) | License | Status / notes |
|---|---|---|---|
| Fluent runtime (`fluent-bundle`) | `0.16.0` (2025-05-22) | `Apache-2.0 OR MIT` | Maintained; pulls unmaintained `intl-pluralrules 7.0.2` (2022-10-19). Wrappers: `fluent-templates 0.15.1` (2026-08), `i18n-embed 0.16.0` + `i18n-embed-fl 0.10.1` (2026-07), `fluent-typed 0.10.1` (2026-11). All run `fluent-bundle` at runtime. |
| Fluent build-time crate (`fluent-static`) | `0.6.0` (2026-08-18) | `MIT` | Active; pulls unmaintained `intl-pluralrules` and `proc-macro-hack` at runtime, always inserts Unicode bidi isolates (no toggle), misses wrong arg types and misspelled plural keys. |
| Fluent compiled by own `build.rs` | `fluent-syntax 0.12.0` (build-dep) | `Apache-2.0 OR MIT` | Official Mozilla FTL parser at build time only; emits typed Rust functions + inline CLDR plural rules. Zero runtime deps. Also measured with `icu_plurals 2.4.0` (`Unicode-3.0`, 2026-10-22). |
| MessageFormat 2 (`mf2` + `mf2-build`) | `3.0.0` (2026-10-08) | `MIT AND Unicode-3.0` | **ICU4X 2.4.x (`icu_experimental 0.7.0`) still has no official MF2 crate.** `mf2 3.0.0` (`EvanCarroll/rust-mf2`, 17k downloads, 3 major versions in 12 days) compiles W3C draft `.mf2` files to `.mf2b` binary catalogs. `mf2_rs 1.0.1` (2026-12-14, 65 downloads) is too new. `mf2-parser 0.1.1` (2024-10-13) is **left out** (unmaintained and `GPL-3.0-or-later`, fails `deny.toml`). |
| Hand-written typed Rust module | none | workspace | Smallest possible baseline (0 crates); poor translator workflow (translators cannot edit Rust source). |

## Benchmark measurements

Measured on 2026-12-29 (Rust 1.100.1, MSRV check with Rust 1.95, `wasm-bindgen 0.2.130`,
`CARGO_BUILD_JOBS=4`, oxnote's `[profile.web]`, headless Chromium via `mcr.microsoft.com/playwright:v1.65.0-noble`).
All candidates ran the same **60 real oxnote messages** (32 plain, 16 with args, 12 with plurals) in **4 languages**:
English (2 plural forms), German (2), Polish (4: `one`/`few`/`many`/`other`) and Arabic (6:
`zero`/`one`/`two`/`few`/`many`/`other`), plus a 2-language (EN + DE) baseline to measure per-language scaling. The sources of the benchmark are
not kept.

### Size, speed, memory and dependencies (deltas vs `bench-none`)

Baseline `bench-none`: wasm 20,197 B raw / 9,108 B gz / 7,721 B br; JS glue 8,615 B raw / 2,249 B gz / 2,005 B br;
wasm linear memory 1,179,648 B; native live heap 128 B; clean web build 3.69 s; 10 normal / 11 total crates.

| Candidate | +Wasm raw | +Wasm gz | +Wasm br | Native start / 1k / switch | Browser init / 1k / switch | Native heap / 1k allocs | +Wasm mem | Clean / incr build | New crates (run / all) | MSRV 1.95 |
|---|---:|---:|---:|---|---|---|---:|---|---|---|
| `typed-rust` (2 langs: EN, DE) | +13.5 KB | +4.5 KB | +3.7 KB | 0.6 us / 20.0 us / 0.02 us | 1.2 ms / 22 us / 0.03 us | 0.5 KB / 38 KB (522) | 0 B | 3.7 s / 0.46 s | 0 / 0 | pass |
| `typed-rust` (4 langs) | +25.9 KB | +8.8 KB | +6.9 KB | 0.6 us / 20.2 us / 0.02 us | 1.2 ms / 18 us / 0.03 us | 0.6 KB / 38 KB (522) | 0 B | 3.8 s / 0.51 s | 0 / 0 | pass |
| **`fluent-own` (recommended)** | **+25.9 KB** | **+8.7 KB** | **+6.9 KB** | **0.6 us / 21.0 us / 0.02 us** | **0.9 ms / 18 us / 0.03 us** | **0.6 KB / 38 KB (522)** | **0 B** | **4.7 s / 0.49 s** | **0 / 1** | **pass** |
| `fluent-own` + `icu_plurals` | +74.3 KB | +27.6 KB | +23.6 KB | 6.3 us / 21.8 us / 0.09 us | 1.6 ms / 30 us / 0.12 us | 0.6 KB / 38 KB (522) | 0 B | 4.6 s / 0.68 s | 3 / 4 | pass |
| `fluent-static 0.6.0` | +138.9 KB | +53.7 KB | +46.1 KB | 2.5 us / 60.6 us / 0.01 us | 1.3 ms / 80 us / 0.04 us | 0.7 KB / 68 KB (2,061) | 0 B | 4.7 s / 1.14 s | 12 / 12 | pass |
| `fluent-bundle 0.16.0` (rt) | +193.5 KB | +72.3 KB | +62.3 KB | 51.9 us / 135.3 us / 19.1 us | 2.1 ms / 140 us / 26.5 us | 90.7 KB / 272 KB (2,371) | +131 KB | 4.4 s / 0.98 s | 8 / 8 | pass |
| `mf2 3.0.0` (`.mf2b`) | +77.6 KB* | +32.6 KB* | +28.1 KB* | 9.8 us / 166.7 us / 0.29 us | 1.6 ms / 280 us / 0.45 us | 6.5 KB / 259 KB (2,096) | 0 B | 11.9 s / 0.85 s | 10 / 15 | pass |

*`mf2` also grew the wasm-bindgen JS glue by +1,416 B raw / +366 B gz / +343 B br (`host-web` bindings); all other
candidates kept JS glue unchanged (+0 to +8 B gz). All 7 candidates passed license checks against `deny.toml` (0
issues). Note that `icu_locale_core 2.4.0`, `icu_provider 2.4.0`, `icu_collections 2.4.0` and `sys-locale 0.3.2` are
already in `oxnote/Cargo.lock` (via `cosmic-text`), which is why `fluent-own-icu` adds only 3 runtime crates, yet
`icu_plurals_data` alone still costs +18.9 KB gzip for ~200 unshipped languages.

### Compile-time error checks (empirically verified)

| Candidate | Missing translation | Unknown message id | Wrong argument (name / type) | Misspelled plural (`[onee]`) |
|---|---|---|---|---|
| `fluent-bundle 0.16.0` | runtime fallback | runtime `None` | runtime error / fallback | runtime fallback |
| `fluent-static 0.6.0` | build error | build error | name: N/A (pos.); **type: missed** | **missed** (silent literal) |
| `mf2 3.0.0` | warning (configurable to error) | build error | name: build error; **type: missed** | warning (configurable to error) |
| **`fluent-own` / `typed-rust`** | **build error** | **build error** | **build error (name & type)** | **build error** |

### Why not load languages lazily on the web (yet)?

Standalone 60-message per-language file sizes (raw / gzip -9 / brotli -11):

- `en.ftl`: 3,939 / 1,368 / 1,170 B (`en.mf2b`: 2,767 / 1,477 / 1,214 B)
- `de.ftl`: 4,351 / 1,615 / 1,471 B (`de.mf2b`: 3,154 / 1,649 / 1,476 B)
- `pl.ftl`: 5,871 / 1,860 / 1,669 B (`pl.mf2b`: 3,840 / 1,934 / 1,689 B)
- `ar.ftl`: 7,887 / 2,207 / 1,802 B (`ar.mf2b`: 5,831 / 2,280 / 1,908 B)

In `fluent-own`, adding PL + AR on top of EN + DE added **4.2 KB gzip / 3.2 KB brotli** (~2.1 KB gzip per language for
60 messages). The delivery measurement below compares one and two complete catalogs.

Decision: **embed both languages**. In the 84-message delivery below, removing German saves 3,107 bytes gzip
with all formatters linked. At the same rate, 350 messages might save about 13 KB (0.25% of a 5.09 MB download)
for an English user. That small saving does not justify lazy loading now. The actual saving depends on code
sharing and the format of a separate file. A separate language file needs a loader, another request before the first
translated paint, a way to handle cache skew and offline switching, and a way to format dynamic messages. Revisit
this tradeoff after measuring the integrated web build in task 3 and when more languages ship.

## Architecture and API

### Crate layout

New workspace crate **`crates/oxnote-i18n`**, added to `CORE` in `xtask/src/layers.rs` (no `gpui`, `windows`,
`web-sys`, `winit` or `wgpu`).

```
crates/oxnote-i18n/
  Cargo.toml               # normal deps: oxnote-store, oxnote-editor, oxnote-pdf, uuid
                           # build-deps: fluent-syntax = "0.12.0"
  build.rs                 # parses locales/<tag>/main.ftl, validates against en, emits OUT_DIR/messages.rs
  generator.rs             # tested compiler and layout test language
  locales/
    en/main.ftl            # source of truth (English)
    de/main.ftl            # German
  src/
    lib.rs                 # Lang, resolve(), plural rules, include!(OUT_DIR/messages.rs)
    format.rs              # shared formatters for SyncStatus, StoreError, EditorError, PdfError, colors, pressure
    web_bundle.rs          # task 3 will serialize the active language's static UI dictionary once for web JS
```

**Data vs text boundary:** `oxnote-store`, `oxnote-editor`, `oxnote-pdf` and `oxnote-core` do not depend on
`oxnote-i18n`. They keep their English `Display` for logs and `oxnote-cli`, and return typed enums/structs
(`SyncStatus`, `StoreError`, `EditorError`, `PdfError`, `InkColor`, `Response`, `Dropped`). `oxnote-i18n/src/format.rs`
matches exhaustively on those types, so desktop, web and iPad all format errors and sync lines identically and adding a
new error variant fails to compile until it has a message.

### How `build.rs` works

1. Reads every `locales/<tag>/main.ftl` (first line comment `# @name Deutsch` gives its native name for the language
   picker). `en` is required and defines the message schema.
2. Parses each file with `fluent-syntax 0.12.0`. Rejects unsupported FTL features (such as nested selects or custom
   runtime functions) with file and line numbers.
3. Plain variables are `&str`. A plural selector and `{ NUMBER($value) }` take `u64` and print plain digits.
   This covers the full range of log sequence numbers and bitmap sizes on wasm32 as well as native. Comments are
   translator notes. Naming a variable `count` has no special effect. Each message can have one outer cardinal select,
   with exactly `[one]` and `*[other]` for these languages. Both branches must use every argument except the selector,
   which may be implicit. The `other` branch must print the selector exactly when English does.
   Terms, attributes, nested or embedded selects and other functions are rejected. The prototype
   discarded text around a select and missed missing variables. Compiler fixtures test these errors directly.
4. Message ids use lowercase letters, digits and hyphens. The compiler checks ids, argument names and types against
   English. Missing messages fail unless `OXNOTE_I18N_ALLOW_PARTIAL=1` is set and `CI` is absent, in which case
   English fills gaps. Every shipped file, including regional variants, must be complete. There is no parent
   catalog fallback. A language can use a plural where another prints a number.
5. The generated `msg` module replaces hyphens with underscores. A single argument follows `Lang` directly.
   Two or more use named fields, so renaming a variable in both catalogs forces callers to change too.
   For example, `msg::pdf_large(lang, msg::PdfLarge { width, height })`.
   Plain messages return `&'static str`, the others `String`. The two languages share the integer rule `n == 1`.
   `msg::STATIC_STRINGS` holds (snake_case key, label function) pairs. `LANGUAGES` holds (Lang, tag, native name)
   triples for the picker. The pseudo-language is excluded from that list.

### First delivery (2026-12-29)

The first 84 messages cover shared data. Pass `Store::header_error()` to `format::sync_lines`. The pause reason
can be read-only even when the header has changed. Status alone stores header errors as English diagnostics. Paths, field identifiers and library details remain verbatim.
The summary uses whole templates with a status argument for optional conflict and merge counts. Each language owns
the punctuation and placement. Web color labels use spaces, desktop currently uses raw preset ids for accessibility.
Keep the ids stable and use `format::color` for the label.

A cause embedded in another message has no final full stop. The caller owns punctuation. The English singulars
now say "1 page", "1 op", "operation 5 missing" and "Your last text and stroke were not saved". The store's
sync lines and warnings and the PDF error display use the same singulars.

An isolated wasm32 cdylib built with the web profile and Rust 1.100.1 measured as follows (bytes, gzip -9,
Brotli -11). The baseline formats a string and a number. The catalog builds call every function with a runtime language
and black-box each result. Full builds also retain the shared formatters and both static tables. The English-only
comparison uses the same source with the German catalog omitted in an isolated copy.

| Build | Raw | Gzip | Brotli |
|---|---:|---:|---:|
| Baseline | 16,524 | 6,757 | 5,855 |
| Resolver and English catalog | 44,722 | 15,820 | 12,279 |
| Resolver and both catalogs | 54,734 | 18,853 | 14,785 |
| Full, English only | 70,262 | 25,856 | 20,632 |
| Full, both languages | 80,457 | 28,963 | 23,391 |

The resolver and 84 messages add 12,096 bytes gzip. Scaling that alone linearly to 350 messages gives about 50 KB.
This is a rough extrapolation from unusually long messages. The full isolated delta is 22,206 bytes gzip including
harness calls, error formatting and supporting code already linked in the app. No shell uses the crate in this step.
Measure the actual web bundle before and after task 3. There is no fixed size budget.

### API examples (web bundle follows in task 3)

```rust
use oxnote_i18n::{Lang, format, msg};

// 1. Plain label (zero allocation, returns &'static str; GPUI wraps via SharedString::new_static)
let label: &'static str = msg::pressure_off(lang);
// en: "Off"

// 2. Typed arguments
let title: String = msg::editor_page(lang, "abc");
// en: "page abc does not exist"

// 3. CLDR plural message (whole sentence, never glued from parts)
let line: String = msg::sync_skipped_ops(lang, msg::SyncSkippedOps { id: &short_id, n: skipped_count });
// en (1): "device a1b2c3d4: 1 operation skipped that this version cannot read"

// 4. Structured store/editor data formatted in one shared place for every shell
let summary: String = format::sync_summary(lang, &sync_status);
let lines = format::sync_lines(lang, &sync_status, store.header_error().as_ref());
let err_text: String = format::editor_error(lang, &editor_err);
// Adding a new EditorError or StoreError variant breaks the exhaustive match in format.rs at build time.

// 5. Web shell one-shot UI dictionary + bilingual settings search (shown language + English)
let ui_json: String = oxnote_i18n::web_bundle_json(lang, is_mac);
// Called once at startup and once on language switch (~0.15 ms). JS caches the parsed object `t`
// and reads `t.cmd_open_folder`, `t.untitled`, `t.kind_section` with zero wasm calls on hot paths.
// Settings rows receive `search_words` containing both `msg::search_*(lang)` and `msg::search_*(Lang::En)`.
```

## How each shell uses `oxnote-i18n`

### Web shell (`web/` + `crates/oxnote-web`)

Built 2026-12-29 (task 3). It differs from the first draft, which read one JSON dictionary from the wasm module.

- **Texts:** `cargo xtask web-texts web/pkg/texts.js` (part of `scripts/build-web.sh`) writes every message of every
  language that the files in `web/` name as a string or a small function into a classic script, from the same parser
  and checks as the Rust code. A name that is no message fails the build, so `t` in those files is only for texts.
  Reason: some texts must show before or without wasm (it does not load, the browser cannot draw, the crash notice,
  every static label at the first paint). One generated file keeps one source for those and all others, so no text is
  written twice and the page calls into wasm for none of them. It costs a second copy of the two catalogs in the
  download (numbers in the milestone).
- **Choosing:** `web/lang.js`, a classic script in the head. The setting from `localStorage`, else
  `navigator.languages`, resolved as `oxnote_i18n::resolve` does. It fills `[data-i18n]`, `[data-i18n-hint]` (tooltips; `title` until M18-14),
  `[data-i18n-aria]`, `[data-i18n-placeholder]` and `[data-i18n-words]` before the first paint. `index.html` holds no
  text, so there is no flash of another language. If an update left an old `texts.js` in the cache, its version differs
  from the one on the server and it runs again, as does a `lang.js` of before an update.
- **A file that does not load** (the wasm module, a script, no WebAssembly): `index.html` says so itself, with "Load
  again", and never downloads again after an HTTP error. Its two texts are in `pkg/failed.js`, written by the same
  command, so that they do not depend on `texts.js`.
- **Changing at once:** every text on the page is a function of the shown language (`oxLang.live` for elements, notices
  and questions take functions). The `oxnote-language` event makes the tree, the menus, the settings, the sync panel
  and the tool bars write theirs again.
- **From Rust:** errors and pause reasons cross as one object with every language, so what is on screen changes without
  asking again. The sync status is formatted in the language it is asked in; why a file cannot be read is kept as a
  type (`said::Reason`), not as a sentence. Libraries' and the browser's own messages stay as they are.
- **Tabs:** each stores only what was changed in it (`SettingsChanges`, `oxnote-web/src/settings.rs`) and takes over
  the others' choices on `storage`, focus and visibility. Nothing of another tab, the theme included, changes while a
  pointer is down: a write of this tab that would take something over waits for the lift too. Settings stored
  before there was a language load as they are and follow the browser.
- **Pseudo-language:** `PSEUDO=1 sh scripts/build-web.sh` adds it; the setting `"language": "pseudo"` in
  `oxnote-settings` shows it. The `language` part of the browser test walks the page in it. Only `PSEUDO=1` adds it;
  the release fails if its bundle has it.
- The `web/pkg is missing` and `older or newer` messages of `index.html` are for developers and stay English.

### Desktop shell (`crates/oxnote-desktop`, GPUI)

- Keep a nullable language tag in device settings (absent means system). Resolve it in the shell with
  `tag.as_deref().and_then(Lang::from_tag).unwrap_or_else(|| resolve(preferred))`. Unknown tags follow the system.
  The stored choice resolves to `Option<Lang>` before system fallback. Storing the i18n type in the editor would
  introduce a dependency cycle. Preserve the stable pen preset names in storage and use translated labels for display.
- `Viewer` holds `lang: Lang` (1-byte `Copy` enum, resolved from `settings.language` + system locales) and includes
  `lang` in `TitleState`, `TreeState` and `DockState`.
- Switching language updates `self.lang`, saves `settings.json`, refreshes `self.sync_label` and `self.title`, and
  calls `cx.notify()`. Because `lang` is part of the `PartState` structs, GPUI rebuilds the title bar, tree pane,
  dock, sync panel and settings panel on the next frame with no restart. Plain messages return `&'static str`, so
  GPUI's `SharedString::new_static` allocates nothing.

Built 2026-12-29:

- `Settings::language` in `oxnote-editor` is an optional tag (`LanguageTag`, at most 35 ASCII letters, digits and
  hyphens, `Copy` like the rest of the settings). `oxnote_i18n::choice` and `set_choice` are the shared rule for
  reading and writing it: absent or unknown means the system. An unknown tag stays in the file until the user chooses.
- Every desktop window runs in its own process. A change shows immediately in that window. Other windows keep
  their settings in the background. On activation each reads `settings.json` once off the UI thread, after its
  queued writes and any replacement holding the lock. A later activation invalidates an earlier read. If a local
  edit overtakes the read, the window reads again after the edit. There is no settings timer.
- The writer holds an exclusive lock on the permanent `settings.json.lock` beside the file while reading, merging
  and atomically replacing the document. The shared `oxnote_editor::settings::SettingsChanges` compares the old
  and new window preferences by field, including individual pen properties. Fields from other windows and unknown
  fields survive. Failed changes take precedence on activation and are retried on the next save and once at exit.
- Missing, empty or malformed files leave a running window alone. A save creates a missing file from the window's
  preferences. Before replacing a broken file with those preferences, the writer keeps the first broken copy as
  `settings.json.broken`.
- A language can change the size of the bars, so it waits for the end of a stroke like every command that moves the
  canvas.
- Notices, errors and unsaved-work messages keep their text in every language (`Text`), because the error or file they
  came from is gone when the language changes.
- Page lists hold the stored title. A page without one shows "Untitled", in the shown language, when it is drawn. Nothing
  compares a title with that word: a page the user named "Untitled" keeps its name in every language. The desktop
  creates no pages, sections or groups yet, so it writes no default names.

### Future iPad shell (SwiftUI)

- **Recommended path:** SwiftUI reads texts from the same Rust `oxnote-i18n` crate over the shared FFI bridge: one
  snapshot dictionary call on startup/language change for static SwiftUI labels (cached in an `@Observable` store, zero
  FFI per list row) plus Rust calls for dynamic/sync/editor messages. This guarantees identical wording across desktop,
  web and iPad, supports live in-app language switching (including independent of iOS per-app settings), and keeps
  bilingual settings search shared.
- **System-owned Apple strings** (App Store metadata, `InfoPlist.strings`, share sheet, permission prompts that iOS
  reads before Rust loads): if needed later, a small `cargo xtask xcstrings` subcommand can generate an `.xcstrings`
  JSON catalog straight from `crates/oxnote-i18n/locales/*/main.ftl` as a build output, never a second source of truth.

### Dates and numbers

Kept formatted by the host, as today:
- Page header date/time: Windows `GetDateFormatEx`/`GetTimeFormatEx` (`crates/oxnote-desktop/src/header_date.rs`),
  browser `Date.toLocaleDateString`/`toLocaleTimeString` (`crates/oxnote-web/src/viewer.rs`), English UTC fallback on
  Linux/macOS/`oxnote render`/goldens (`crates/oxnote-canvas/src/header.rs`), and `DateFormatter` on iPad later.
- In-dialog save timestamps (`askToLose`): browser `toLocaleTimeString()` (already localized).
- Numbers inside UI strings: plain digits on native (or `toLocaleString()` on web for large counts like stroke counts);
  do not bundle `icu_decimal` into wasm.

## System language, fallbacks and translator workflow

### Detecting the system language

Each shell collects an ordered list of BCP-47 tags and hands them to `oxnote_i18n::resolve(tags) -> Lang`:

- **Windows:** `GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, ...)` (full user-ordered fallback list, e.g.
  `["de-AT", "de-DE", "en-US"]`). Note `oxnote-desktop` already enables `Win32_Globalization`.
- **macOS (and later iPad):** `CFLocaleCopyPreferredLanguages` / `Locale.preferredLanguages`.
- **Linux:** as gettext does it: the first of `LC_ALL`, `LC_MESSAGES` and `LANG` that is set names the locale. `C` or
  `POSIX` there (also `C.UTF-8`) means English, whatever `LANGUAGE` says. Otherwise `LANGUAGE` (colon-separated list)
  comes first, then `LC_ALL`, `LC_MESSAGES`, `LANG`, converting POSIX tags (`de_AT.UTF-8@euro` -> `de-AT`).
- **Browser:** `navigator.languages` (falling back to `[navigator.language]`).
- The desktop calls `sys_locale::get_locales()` on Windows and macOS and reads the variables itself on Linux, because
  `sys-locale` does not treat `C` as English there.

### Fallback chain

`oxnote_i18n::resolve(preferred)` walks the tags in order. For each tag, it normalizes `_` to `-`, lowercases, and
tries exact match then progressively drops trailing subtags (`de-AT` -> `de`, `de-CH` -> `de`, `en-GB` -> `en`,
`zh-Hant-TW` -> `zh-Hant` -> `zh`). The first supported `Lang` wins; if none matches, it returns `Lang::En`.

### German labels

Use the familiar short form on controls when it is equally clear, such as "Auto" for an automatic choice.
The app says "du", never the formal address (`crates/oxnote-i18n/tests/catalogs.rs`).
Keep one name for each choice throughout the interface and write explanations and tooltips in full.

### Spelling

`cargo xtask spell` checks English with typos and every other catalog with Hunspell, which knows German compounds. Right
words it lacks stand in `words.txt` beside the catalog. A language without a dictionary in `xtask/src/spell.rs` fails.
Hunspell and its GPL dictionary are tools of the check only and not in the repository. Grammar and wording stay with the
reviewer.

### Adding a new language

Add `crates/oxnote-i18n/locales/<tag>/main.ftl` (starting with `# @name <Native Name>`). Regional variants of
English or German need only the file. For another language, register its primary tag in `generator.rs`, verify the
integer rule against CLDR samples and extend the validator and code generation for any additional categories. Add
the new non-English directory to the spelling exclusions. Unknown plural rules fail closed.

### How translators and agents check it

- `cargo xtask ci` builds `oxnote-i18n` (running all `build.rs` validations), runs unit tests (plural samples, fallback
  chains, exhaustive error/sync coverage), and runs the new `cargo xtask i18n` shell check.
- German catalogs are excluded from spelling checks. The German closing quotation mark U+201C is allowed there.
  BOM, em dash and CR checks apply in every language.
- **Pseudo-locale for M21-4:** `Lang::Pseudo` (behind `#[cfg(any(debug_assertions, test, feature = "pseudo"))]`)
  transforms every English message at build time into accented characters
  expanded by ~35% and wrapped in `[...]` (preserving `{ $var }` placeholders), so layout tests catch clipping and
  missing tooltips at all widths and also spot any untranslated string visually because it lacks `[...]`.

## Check that finds texts left in the shells (`cargo xtask i18n`)

Added to `xtask/src/i18n.rs` and wired into `cargo xtask ci` (and `pre-commit`). It scans shell files with zero extra
dependencies, reporting `file:line: untranslated UI text: ...` unless marked with an explicit allow comment
(`// i18n-ok:` or `<!-- i18n-ok: -->` for brand name `"oxnote"`, `"MIT"`, technical tokens, etc.):

1. **`web/index.html`:** parses element text nodes and user-facing attributes (`title=`, `data-hint=`, `data-hint-cut=`,
   `aria-label=`, `aria-description=`, `placeholder=`, `data-words=`) outside `<script>` and `<style>`. Fails if any
   contains ASCII letters (except allowed brand/license
   literals like `oxnote` or `SIL Open Font License 1.1` if not localized, or `data-i18n*` placeholder-free nodes).
2. **`web/*.js`** (excluding `web/test/` and `web/pkg/`): flags string/template literals passed to UI sinks:
   - `notice(...)`, `status(...)`, `ask(...)`, `openMenu(...)`
   - `.textContent =`, `.title =`, `.dataset.hint =`, `.dataset.hintCut =`, `.placeholder =`, `setAttribute("aria-label", ...)`, `.ariaLabel =`
   - object properties `label:`, `why:`, `reason:`, `cancel:`, `other:` in menu/dialog literals
   when the literal contains words (two or more letters, not an icon/CSS token or `t.*` lookup).
3. **`crates/oxnote-desktop/src/**`** (outside `#[cfg(test)]`, `main.rs` `USAGE`, and `eprintln!`/`println!`/`trace::`):
   flags string literals in `.child("...")`, `.aria_label("...")`, `p.button(_, "...")`, `p.toggle(_, "...")`,
   `self.feedback("...")`, `self.fail("...")`, `self.lose("...")`, and `format!(...)` passed to those sinks, unless
   coming from `oxnote_i18n::*` or an explicit `// i18n-ok:` comment (e.g. `"{:.0}%"`, `"{width} mm"` if unit is
   non-translatable, `"oxnote"`).
4. **`crates/oxnote-web/src/**`** (outside tests): flags `js_err("...")`, `Err("...".into())` and `format!(...)`
   returned to JS instead of structured codes or `oxnote_i18n` calls.
5. **Corpus hygiene:** public generated functions do not trigger Rust dead-code warnings. Scan production sources for
   `msg::key`, `t.key` or a double-quoted HTML localization attribute per English key. Keep references explicit.

In the UI modules (`web/{main,shell,settings,tree,notices,menu,modal}.js` and desktop `app.rs`, `app/chrome.rs`,
`app/messages.rs`, `sync_panel.rs`, `load.rs`), scan multiword literals even outside known calls. Exclude logging,
selectors, assertions, attributes, SVG paths and font families. Known sinks also catch single words in append,
innerText, innerHTML, title attributes and properties, Error, tooltip, SharedString, ok_or and JsValue::from_str.
The tokenizer handles common regex literals, quoted Rust characters and nested template examples. It is heuristic
and does not implement full Rust or JavaScript grammars.

The heuristic checks tracked files. Use same-line allow comments for technical literals. During migration,
`ALLOWED` in `xtask/src/i18n.rs` records exact counts per file (378 occurrences in 14 files initially). A new file
starts at zero. Lower counts in the migration commit, remove zero entries and never increase the list. An equal
number of removals and additions in one file can cancel out, so review new literals as well.

## Dependencies

### Recommended (1 build-only crate, 0 runtime crates)

- **`fluent-syntax = "0.12.0"`** (`Apache-2.0 OR MIT`, MSRV 1.64, build-dependency of `oxnote-i18n` only): official
  Mozilla Fluent `.ftl` parser. Never linked into desktop, web wasm, or iPad binaries. Approved by the user 2026-12-29.
- **`sys-locale = "0.3.2"`** (`MIT OR Apache-2.0`, MSRV 1.56, direct dependency of `oxnote-desktop` since M21-3): asks
  Windows and macOS for the user's ordered list of languages. It replaces about 60 lines of own FFI for two systems.
  Size: 0 new crates in `Cargo.lock`, no dependencies of its own on the desktop systems, and `cosmic-text` already
  links it. On Linux nothing calls it from the desktop. The few bytes on Windows and macOS are not measured. `cargo deny` passes.

### Best way with zero new dependencies

Use the **exact same `.ftl` files and generated typed Rust API**, replacing `fluent-syntax` in `crates/oxnote-i18n/
build.rs` with a ~250-line hand-written parser for oxnote's Fluent subset (comments, `id = value`, indented multiline
continuations, `-term` references, `{ $var }`, `{ $n -> [cat] ... *[other] ... }`, string literals `{ "{" }`), and
detecting the system language in `oxnote-desktop` with ~60 lines of direct OS calls (`GetUserPreferredUILanguages` via
the existing `windows` dependency, `CFLocaleCopyPreferredLanguages` on macOS, `LANGUAGE`/`LC_*`/`LANG` on Linux).

Tradeoff: runtime size, speed, memory, compile-time safety and translator `.ftl` compatibility are **100% identical**
between both options. `fluent-syntax` avoids maintaining a parser and gives standard FTL syntax diagnostics for
translators; the zero-dep parser avoids any new crate approval and is trivial to swap for `fluent-syntax` later because
the `.ftl` files and generated Rust API are unchanged.

The user approved `fluent-syntax` and with it the recommended way; `sys-locale` as a direct dependency goes with it.

## Implementation plan (7 tasks)

1. **Create `crates/oxnote-i18n` and `build.rs` compiler (M21-1/M21-2 foundation):** add `oxnote-i18n` to workspace and
   `xtask/src/layers.rs` `CORE`, implement `Lang`, `Lang::from_tag`, `resolve()`, CLDR plural rules (with CLDR sample
   tests), `build.rs` `.ftl` parser/validator/codegen, `locales/en/main.ftl` starter, and `pseudo` locale.
2. **Add `oxnote-i18n/src/format.rs` for store, editor and PDF data:** move user-facing text formatting for
   `SyncStatus`, `StoreError`, `EditorError`, `PdfError`, ink color names, pressure options and `Dropped` into
   `oxnote-i18n`, keeping English `Display` on the core crates for CLI and logs.
3. **Migrate `oxnote-web` and `web/` to `oxnote-i18n` (M21-2):** move all 242 web + 7 `oxnote-web` texts into
   `locales/en/main.ftl` (de-duplicating and turning composed sentences into whole messages), expose one-shot
   `ui_strings(is_mac)` JSON dictionary + dynamic helpers on `Viewer`, and verify zero wasm calls per page-list row.
4. **Migrate `oxnote-desktop` to `oxnote-i18n` (M21-2):** move all 89 desktop texts to `oxnote-i18n`, wire `Lang` into
   `TitleState`/`TreeState`/`DockState` and panels for live switching, and remove duplicated wording differences.
5. **Add `cargo xtask i18n` shell-text check and CI updates (M21-2):** implement `xtask/src/i18n.rs` scanning
   `web/index.html`, `web/*.js`, `oxnote-desktop` and `oxnote-web`, add it to `cargo xtask ci`, and update `_typos.toml`
   for non-English locale files.
6. **Add German (`locales/de/main.ftl`), system-language detection and the Language setting (M21-3):** translate all
   messages and settings search words into German (including key names `Strg`/`Umschalt`/`Entf`), wire system-locale
   detection on Windows/macOS/Linux/browser with fallback chains (`de-AT`/`de-CH` -> `de` -> `en`), add the Language
   setting (`System` / `Deutsch` / `English`) with live switching, and enable bilingual settings search (active language
   + English).
7. **Layout and performance verification with pseudo-locale (M21-4):** run desktop and web Playwright layout tests in
   `de` and `pseudo` at narrow, medium and wide widths (checking no clipped text without a tooltip), verify web bundle
   gzip/brotli delta against the measured baseline before migration, and verify page-list and canvas benchmarks show zero regression.
