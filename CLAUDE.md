# oxnote: project memory

This file is the project's memory (user 2026-12-03: "for this project document inside the repo"). It replaces `~/memory/projects/anweisen/oxnote/`. Keep it current during every task: Decisions and Gotchas dated, Current overwritten each session. Rules from `~/memory/CLAUDE.md` still apply (budgets: this file under 12 KB, detail goes to `docs/`).

## Overview

GPU-accelerated handwriting + text note app in Rust, replacing OneNote for the user. OneNote-style notebooks -> sections -> infinite free-form pages; handwriting first; reads existing OneNote notebooks. Desktop first (Windows, Linux, macOS), later iPad (native SwiftUI shell), web (WASM), Android optional. One shared Rust core and canvas, thin per-platform shells, maintained largely by AI agents.

- Repo: `github.com/anweisen/oxnote` (private), checkout `~/projects/anweisen/oxnote` on `rdev-nas`.
- Original plan: the handoff of 2026-12-03 (not in the repo); its verified state is in `docs/research/`.
- Roadmap: GitHub milestones M1 to M8 (`gh api repos/anweisen/oxnote/milestones`).

## Files

| File | Read when |
|---|---|
| `README.md` | building, crate layout, CLI usage |
| `docs/research/onenote-format.md` | touching the importer, OneNote packaging, onenote_parser, PDF printouts, storage-format decision |
| `docs/research/onenote-wayback.md` | export back to OneNote, Microsoft Graph, storage-format decision |
| `docs/research/ui-rendering.md` | GPUI, wgpu, winit, pen input, iPad shell, web target |
| `docs/research/tooling-legal-naming.md` | xtool/iOS builds, legal basis, the name, latency figures |
| `docs/superpowers/specs/`, `docs/superpowers/plans/` | starting or executing a milestone (superpowers workflow) |
| `.progress/*.md` | resuming work an agent was cut off in |

## Workflow

- **superpowers** plugin (obra/superpowers 7.0.2) at project scope via `.claude/settings.json`: brainstorming -> spec in `docs/superpowers/specs/` -> writing-plans -> subagent-driven-development, one plan per milestone.
- Implementation subagents run on Opus. **Commit and push at your own discretion** (user 2026-12-03, applies to milestone/superpowers projects): Conventional Commits, subject line only, no Claude trailers.
- Dependencies need the user's OK. Approved 2026-12-03: onenote_parser, serde, serde_json, clap, uuid, thiserror, anyhow. wgpu/GPUI: ask at M3.
- Style: `.editorconfig` + `rustfmt.toml` (2 spaces, 120 columns), no em dashes, minimal comments.

## Decisions

- (2026-12-03) Name `oxnote`. Free on crates.io, npm, PyPI, App Store; GitHub user `oxnote` and oxnote.com are taken (unrelated); trademarks unchecked.
- (2026-12-03) Architecture as in the handoff: Rust core + own wgpu canvas behind a `GpuBackend` trait, GPUI desktop shell, native SwiftUI iPad shell. Verification changed: GPUI renders with Metal (macOS) / D3D11 (Windows) / wgpu (Linux), so embedding our wgpu canvas needs an early prototype (M3); GPUI has no pen tilt, so pen input comes from native hooks or winit 0.31 `TabletTool`; GPUI now has a web target (`gpui_web`); crates.io `gpui` is stale, pin Zed by git commit.
- (2026-12-03) PDFs are one document asset with page references, not stacked images (user requirement: 1000-page lecture PDFs, professor replaces selected pages, delete page ranges). Milestone M5.
- Storage format (own vs native `.one` vs hybrid): **open**, M2, decided by the handoff's rule (write experiments on Windows must pass on 3 real notebooks, else own format). Evidence so far: web importer deprecated (2025-06), Graph cannot create ink per current docs; `.one` writers exist (OfficeIMO.OneNote, MIT, .NET, claims OneNote-tested, unconfirmed; Aspose.Note commercial), so M2 should test their output alongside ours; OneNote has no PDF link or layer concept, so oxnote's PDF features would be flattened on any export back.
- (2026-12-03) Importer builds on `onenote_parser` 2.1.0: it reads both packagings (desktop revision store and OneDrive FSSHTTPB, detected per file by the GUID at offset 48) and `.onepkg`. It does not load external `<file>` attachments (`<section>_onefiles/*.onebin`): oxnote needs its own resolver. MS-FSSHTTPB is not under the Open Specifications Promise (MS-ONE and MS-ONESTORE are).

## Gotchas

- (2026-12-03) This cloud-spawned session could not connect to the user's Windows PC (`list_computer_folders`: environment not supported). The OneNote experiments need a session started on the Windows machine.
- `gh` and `cargo` are not on PATH in non-interactive shells on rdev: `export PATH=$HOME/.cargo/bin:$PATH`, gh via `~/.local/bin/mise which gh`.

## Current

- Verification of the handoff's claims: done (2026-12-03), four reports in `docs/research/`. Still untested: everything that needs OneNote on Windows, multi-page printouts, `.onepkg` contents, trademarks.
- M1 done (2026-12-03): core model, import-one, export (JSON/Markdown/HTML), CLI; 40 tests, clippy and fmt clean; all 65 fixtures convert. Gaps: ink has no pressure/tilt/timing (onenote_parser exposes only x/y), external `.onebin` attachments, inline math as plain text, `.onepkg` (needs parser feature `onepkg`), handwriting-recognition text. Detail: `.progress/impl.md`.
- Open with the user: hand-rolled SHA-256 in `oxnote-core/src/hash.rs` vs adding `sha2`; repo license (workspace has `publish = false`, no license); rustfmt `use_small_heuristics = "Max"`.
- Next: M2 spec via superpowers brainstorming + write experiments on Windows (needs a session on the user's Windows PC); M3 wgpu-in-GPUI embedding prototype.
