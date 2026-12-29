# M21 languages

Status: approved (user, 2026-12-29). Milestone: `docs/superpowers/milestones/m21-languages.md`.

## Goal

Show the whole oxnote interface in German and English, starting in the system language, with instant switching and no
restart. Adding a later language takes one file. Notebook content (page titles, notes, section names from users) is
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
  ~4.5 KB gzip (~3.7 KB brotli) for EN + DE. Scaled to all ~350 oxnote messages, EN + DE adds **~26 KB gzip / ~21 KB
  brotli** (0.5% of the 5.09 MB gzipped `oxnote_web_bg.wasm`), with **0 B** added to JS glue and **0** extra wasm
  memory pages.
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
60 messages). Scaled to oxnote's full ~350 messages, each extra language costs **~12 KB gzip (~9 KB brotli)**. With
English and German embedded in `oxnote_web_bg.wasm`, the total i18n payload is **~26 KB gzip (0.5% of 5.09 MB)**; even
at 10 languages it is ~120 KB gzip (2.3%).

Lazy-fetching one language file per startup instead would add:
1. A second network round-trip before the first translated paint (or a flash of untranslated text / extra boot state).
2. Another static asset to keep version-matched with `web/pkg` (`web/index.html` already has to guard against cache
   skew) and an async failure path when switching language offline.
3. Extra runtime code (JSON or binary catalog reader) that by itself costs more than 2-4 embedded languages.

Decision: **embed all shipped languages in `oxnote-i18n`** for M21. Revisit lazy per-language web chunks only if oxnote
exceeds ~15 languages (>180 KB gzip of unused translations); because the `.ftl` files stay standard, adding a lazy JSON
emitter for the web later changes neither the `.ftl` files nor desktop/iPad.

## Architecture and API

### Crate layout

New workspace crate **`crates/oxnote-i18n`**, added to `CORE` in `xtask/src/layers.rs` (no `gpui`, `windows`,
`web-sys`, `winit` or `wgpu`).

```
crates/oxnote-i18n/
  Cargo.toml               # normal deps: oxnote-core, oxnote-store, oxnote-editor, oxnote-pdf
                           # build-deps: fluent-syntax = "0.12.0"
  build.rs                 # parses locales/<tag>/*.ftl, validates against en, emits OUT_DIR/messages.rs
  locales/
    en/main.ftl            # source of truth (English)
    de/main.ftl            # German
  src/
    lib.rs                 # Lang, LanguageChoice, resolve(), plural rules, include!(OUT_DIR/messages.rs)
    format.rs              # shared formatters for SyncStatus, StoreError, EditorError, PdfError, colors, pressure
    pseudo.rs              # M21-4 pseudo-locale (accented + ~35% expanded + [brackets])
    web_bundle.rs          # serializes the active language's static UI dictionary once for web JS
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
3. Infers argument types from selectors and comments (`# $count (u64)`, `# $name (str)`; any variable used in a plural
   selector is automatically `u64`).
4. Validates every non-English locale against `en`:
   - Fails the build on unknown message id, unknown variable, missing non-plural variable, misspelled plural category,
     or a missing CLDR plural category required by that language (for example `de` needs `one` + `*other`; `pl` needs
     `one` + `few` + `many` + `*other`).
   - Missing message in a non-English locale: fails the build by default (`OXNOTE_I18N_ALLOW_PARTIAL=1` lets a
     translator test a half-finished file with automatic fallback to `en` during development; CI always forbids missing
     keys).
5. Emits typed Rust functions:
   - Plain messages return `&'static str` (zero allocation, converts straight to GPUI `SharedString::new_static`).
   - Messages with arguments or plurals take typed parameters (`&str`, `u64`) and return `String`.
   - Emits a compact `cldr_plural(lang: Lang, n: u64) -> Plural` match covering only the shipped languages' CLDR rules.
   - Emits a `STATIC_STRINGS` table of all plain messages + settings search words for the web shell's one-shot
     dictionary export and for M21-4 pseudo-locale wrapping.

### Five real API examples

```rust
use oxnote_i18n::{Lang, format, msg};

// 1. Plain label (zero allocation, returns &'static str; GPUI wraps via SharedString::new_static)
let label: &'static str = msg::cmd_open_folder(lang);
// en: "Open folder"

// 2. Named arguments (compile error on wrong name or wrong type)
let title: String = msg::delete_confirm_title(lang, &item_name);
// en: "Delete \"Lecture 1\"?"

// 3. CLDR plural message (whole sentence, never glued from parts)
let line: String = msg::sync_skipped_ops(lang, &short_id, skipped_count);
// en (1): "Device a1b2c3d4: 1 operation skipped that this version cannot read"

// 4. Structured store/editor data formatted in one shared place for every shell
let summary: String = format::sync_summary(lang, &sync_status);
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

Hot-path measurement in Chromium: 1,000 plain lookups across the JS <-> wasm boundary took **160-200 us**, whereas
1,000 lookups in a JS dictionary took **1.5-2.0 us** (~100x faster). Therefore:

- **Zero wasm calls on hot paths (page list scrolling, filtering, hover, strokes).**
- At startup (after `init()`) and whenever the user switches language, `main.js` calls `viewer.set_language(choice,
  navigator.languages)` and reads ONE JSON payload `const t = JSON.parse(viewer.ui_strings(isMac))`.
- `t` holds all static HTML/DOM labels, tooltips, ARIA labels, key names (`Ctrl`/`Strg`, `Shift`/`Umschalt`,
  `Del`/`Entf`, or Mac glyphs), pen color names, pressure labels, shortcut names and bilingual search words, plus
  `untitled`, `kind_section`, `kind_group` and `new_section` / `new_group` defaults. A small `applyTexts(t)` walks
  `[data-i18n]` / `[data-i18n-title]` / `[data-i18n-aria]` / `[data-i18n-placeholder]` attributes in `web/index.html`
  once on load and once on language change, and sets `<html lang="...">`.
- **Dynamic and plural messages** (delete confirmation body from `tree_facts`, sync panel summary and lines, save/open
  notices, errors, `No setting matches "{q}"`, `Subpages of {name}`) are formatted in Rust (`oxnote-web` calling
  `oxnote-i18n`) or via tiny helpers on `Viewer` (e.g. `viewer.delete_prompt(id)` returning `{title, body, action,
  cancel}`). JS never builds sentences from fragments or implements plural rules.
- The `web/index.html` inline script's dev-only `web/pkg is missing` message runs before wasm loads and stays a plain
  developer fallback (excluded from the shell lint check).

### Desktop shell (`crates/oxnote-desktop`, GPUI)

- `LanguageChoice` (`System`, `En`, `De`, ...) lives in `oxnote_editor::Settings` (persisted in `settings.json` on
  desktop and `localStorage` on web, defaulting to `System`).
- `Viewer` holds `lang: Lang` (1-byte `Copy` enum, resolved from `settings.language` + system locales) and includes
  `lang` in `TitleState`, `TreeState` and `DockState`.
- Switching language updates `self.lang`, saves `settings.json`, refreshes `self.sync_label` and `self.title`, and
  calls `cx.notify()`. Because `lang` is part of the `PartState` structs, GPUI rebuilds the title bar, tree pane,
  dock, sync panel and settings panel on the next frame with no restart. Plain messages return `&'static str`, so
  GPUI's `SharedString::new_static` allocates nothing.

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
- **Linux:** `LANGUAGE` (colon-separated list, ignored if `LC_ALL`/`LANG` is `C` or `POSIX`), then `LC_ALL`,
  `LC_MESSAGES`, `LANG`, converting POSIX tags (`de_AT.UTF-8@euro` -> `de-AT`) and skipping `C`/`POSIX`.
- **Browser:** `navigator.languages` (falling back to `[navigator.language]`).
- Native desktop can call `sys_locale::get_locales()` (**`sys-locale 0.3.2` is already in `oxnote/Cargo.lock`** via
  `cosmic-text`, 0 new crates) or use a 60-line platform module in `oxnote-desktop` for zero direct dependency.

### Fallback chain

`oxnote_i18n::resolve(preferred)` walks the tags in order. For each tag, it normalizes `_` to `-`, lowercases, and
tries exact match then progressively drops trailing subtags (`de-AT` -> `de`, `de-CH` -> `de`, `en-GB` -> `en`,
`zh-Hant-TW` -> `zh-Hant` -> `zh`). The first supported `Lang` wins; if none matches, it returns `Lang::En`.

### Adding a new language

One file: add `crates/oxnote-i18n/locales/<tag>/main.ftl` (starting with `# @name <Native Name>`). If `<tag>` uses a
CLDR cardinal plural rule not yet in `crates/oxnote-i18n/src/plural.rs`, add its 3-6 line rule (verified by a unit
test against CLDR `@integer` samples) and `build.rs` picks up the new language automatically.

### How translators and agents check it

- `cargo xtask ci` builds `oxnote-i18n` (running all `build.rs` validations), runs unit tests (plural samples, fallback
  chains, exhaustive error/sync coverage), and runs the new `cargo xtask i18n` shell check.
- **CI hygiene updates needed in M21-2/M21-3:**
  - `_typos.toml`: exclude non-English locale files (`crates/oxnote-i18n/locales/*/`, keeping `locales/en/` checked) so
    `cargo xtask spell` does not flag German words like `ist` or `oder`.
  - `xtask/src/text.rs`: keep the em-dash, BOM and CR rules on `.ftl` files; either stick to straight ASCII `"` quotes
    in `.ftl` (matching oxnote's current UI) or explicitly allow `U+201E`/`U+201C` in `locales/*.ftl`.
- **Pseudo-locale for M21-4:** `Lang::Pseudo` (behind `#[cfg(any(debug_assertions, test, feature = "pseudo"))]` or
  `?lang=pseudo` / `OXNOTE_LANG=pseudo`) transforms every English message at build/run time into accented characters
  expanded by ~35% and wrapped in `[...]` (preserving `{ $var }` placeholders), so layout tests catch clipping and
  missing tooltips at all widths and also spot any untranslated string visually because it lacks `[...]`.

## Check that finds texts left in the shells (`cargo xtask i18n`)

Added to `xtask/src/i18n.rs` and wired into `cargo xtask ci` (and `pre-commit`). It scans shell files with zero extra
dependencies, reporting `file:line: untranslated UI text: ...` unless marked with an explicit allow comment
(`// i18n-ok:` or `<!-- i18n-ok: -->` for brand name `"oxnote"`, `"MIT"`, technical tokens, etc.):

1. **`web/index.html`:** parses element text nodes and user-facing attributes (`title=`, `aria-label=`, `placeholder=`,
   `data-words=`) outside `<script>` and `<style>`. Fails if any contains ASCII letters (except allowed brand/license
   literals like `oxnote` or `SIL Open Font License 1.1` if not localized, or `data-i18n*` placeholder-free nodes).
2. **`web/*.js`** (excluding `web/test/` and `web/pkg/`): flags string/template literals passed to UI sinks:
   - `notice(...)`, `status(...)`, `ask(...)`, `openMenu(...)`
   - `.textContent =`, `.title =`, `.placeholder =`, `setAttribute("aria-label", ...)`, `.ariaLabel =`
   - object properties `label:`, `why:`, `reason:`, `cancel:`, `other:` in menu/dialog literals
   when the literal contains words (two or more letters, not an icon/CSS token or `t.*` lookup).
3. **`crates/oxnote-desktop/src/**`** (outside `#[cfg(test)]`, `main.rs` `USAGE`, and `eprintln!`/`println!`/`trace::`):
   flags string literals in `.child("...")`, `.aria_label("...")`, `p.button(_, "...")`, `p.toggle(_, "...")`,
   `self.feedback("...")`, `self.fail("...")`, `self.lose("...")`, and `format!(...)` passed to those sinks, unless
   coming from `oxnote_i18n::*` or an explicit `// i18n-ok:` comment (e.g. `"{:.0}%"`, `"{width} mm"` if unit is
   non-translatable, `"oxnote"`).
4. **`crates/oxnote-web/src/**`** (outside tests): flags `js_err("...")`, `Err("...".into())` and `format!(...)`
   returned to JS instead of structured codes or `oxnote_i18n` calls.
5. **Corpus hygiene:** verifies every message in `locales/en/main.ftl` is referenced at least once in Rust/JS (no dead
   keys; Rust's own `dead_code` lint already catches unused generated functions for free!).

## Dependencies

### Recommended (1 build-only crate, 0 runtime crates)

- **`fluent-syntax = "0.12.0"`** (`Apache-2.0 OR MIT`, MSRV 1.64, build-dependency of `oxnote-i18n` only): official
  Mozilla Fluent `.ftl` parser. Never linked into desktop, web wasm, or iPad binaries. Approved by the user 2026-12-29.
- **Optional (already in `Cargo.lock`):** promoting `sys-locale = "0.3.2"` (`MIT OR Apache-2.0`, MSRV 1.56, already
  pulled by `cosmic-text`) to a direct dependency of `oxnote-desktop` adds 0 crates to `Cargo.lock`.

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
   `xtask/src/layers.rs` `CORE`, implement `Lang`, `LanguageChoice`, `resolve()`, CLDR plural rules (with CLDR sample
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
   gzip/brotli delta against the 26 KB budget, and verify page-list and canvas benchmarks show zero regression.
