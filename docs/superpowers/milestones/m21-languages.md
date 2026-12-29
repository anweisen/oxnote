# M21 Languages

Status: in progress (user request 2026-12-29).

Spec: `docs/superpowers/specs/2026-12-29-m21-languages-design.md`.
Plan: the seven tasks at the end of the spec.

Goal: the whole interface in German and English, in the system's language at first, with more languages added by adding
a file. Notebook content is never translated.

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
only. English and German add about 26 KB gzip to the web build (estimated from 60 messages).

Task: compare Fluent at runtime, Fluent compiled at build time and MessageFormat 2 with our real messages:
checks at build time, plurals, download size of the web build, time to start, memory, license, upkeep. Whether the web
loads only the language it needs. The page list and canvas must not get slower. The choice and its numbers go into the
spec.

### M21-2 Move every text into the shared files

Status: in progress. Menus, tooltips, settings with their search words, dialogs, notices, sync states, accessible names, key
names (Ctrl or Strg), default names of new sections and groups. A check finds texts left in the shells.

### M21-3 German and the language setting

Status: open. System language on Windows, macOS, Linux and in browsers, with regional forms (de-AT, de-CH) falling back
to German and unknown ones to English. The setting search finds words of the shown language and English ones.

### M21-4 Layout with longer texts

Status: open. German is often a third longer. A made-up language with long, accented texts runs in the layout tests at
all widths, so that later languages fit too. No text is cut off without a tooltip.
