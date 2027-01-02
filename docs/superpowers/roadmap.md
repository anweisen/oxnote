# oxnote roadmap

The index of milestones and work items (bugs, feature requests, follow-ups). There is no external issue tracker: each
milestone has its own file in `milestones/` with its goal and items; this file lists them. Change both in the same
commit as the work.

Goal: a GPU-accelerated handwriting and text note app in Rust that replaces OneNote and reads existing OneNote
notebooks; desktop first, then iPad and web (see `AGENTS.md`, Overview).

## How to use this file

- **Milestone** = a goal of 5-10 plan tasks that one fresh supervisor session can finish. Flow per milestone:
  brainstorming -> `specs/YYYY-MM-DD-mN-<slug>-design.md` -> writing-plans -> `plans/YYYY-MM-DD-mN-<slug>.md` ->
  subagent-driven-development (see `AGENTS.md`, Workflow). A milestone whose open items do not fit 10 tasks is split.
- **Naming:** a milestone's file is `milestones/mN-<slug>.md`; its spec and plan use the same `mN-<slug>` with the
  superpowers skills' names: `specs/YYYY-MM-DD-mN-<slug>-design.md`, `plans/YYYY-MM-DD-mN-<slug>.md`, dated the day
  the file was first committed. A milestone file starts with `# MN Title`, its `Status:` line, `Spec:` and `Plan:`
  links (or `none`), then the goal and the items. A new milestone gets a file and a row in the table below; a new
  spec or plan gets linked from its milestone file and the table.
- **Item** = one problem or request, id `MN-K` (milestone N, running number K, never reused), a `### MN-K Title`
  section in the milestone's file. Each item states the problem, the expected behaviour and how it is verified. Items
  are added when found (user feedback, review findings worth tracking, gaps noticed while working), in the file of
  the milestone they belong to.
- **Item status:** `open`, `in progress`, `needs check` (code on `main`, waits for a check only a person or a
  particular machine can do, named in the item), `done (<commit>)`, `dropped (<reason>)`.
- **Commits** that work on an item name it at the end of the subject: `fix(import-one): ... (M9-1)`.
- **Closing a milestone:** every item `done` or `dropped` (or moved to a later milestone, with a note), final
  whole-branch review clean, CI green on the closing commit. Then set its status line to `closed YYYY-MM-DD` in the
  milestone file and in the table below, and write the result in 1-3 lines in the milestone file. Detail stays in
  the spec.
- Keep closed milestones short; the specs and git history hold the rest. Never put machine names, account names or
  the user's notebook names here or in a milestone file (private samples are P1, P2 as in
  `docs/research/onenote-write-experiments.md`).

## Milestones

| Milestone | Title | Status | File | Spec | Plan |
|---|---|---|---|---|---|
| M1 | OneNote importer + CLI | closed 2026-12-03 | [m1](milestones/m1-onenote-importer-cli.md) | none (before the spec workflow) | none |
| M2 | Storage format + store | closed 2026-12-04 | [m2](milestones/m2-store.md) | [spec](specs/2026-12-04-m2-store-design.md) | none |
| M3 | Read-only viewer | closed 2026-12-04 | [m3](milestones/m3-viewer.md) | [spec](specs/2026-12-04-m3-viewer-design.md) | none |
| M4 | Ink + editor | closed 2026-12-05 | [m4](milestones/m4-editor.md) | [spec](specs/2026-12-04-m4-editor-design.md) | none |
| M5 | PDF documents | closed 2026-12-04 | [m5](milestones/m5-pdf.md) | [spec](specs/2026-12-04-m5-pdf-design.md) | none |
| M6 | Sync | closed 2026-12-05 | [m6](milestones/m6-sync-status.md) | [spec](specs/2026-12-05-m6-sync-status-design.md) | [plan](plans/2026-12-05-m6-sync-status.md) |
| M7 | iPad app | blocked: needs a Mac (not started) | [m7](milestones/m7-ipad.md) | none | none |
| M8 | Web viewer | closed 2026-12-05 | [m8](milestones/m8-web.md) | [spec](specs/2026-12-04-m8-web-design.md) | [plan](plans/2026-12-05-m8-web.md) |
| M9 | Import fidelity (page look) | closed 2026-12-16 | [m9](milestones/m9-import-fidelity.md) | [spec](specs/2026-12-07-m9-import-fidelity-design.md) | [plan](plans/2026-12-07-m9-import-fidelity.md) |
| M10 | Canvas UX | in progress | [m10](milestones/m10-canvas-ux.md) | [spec](specs/2026-12-16-m10-canvas-ux-design.md) | [plan](plans/2026-12-16-m10-canvas-ux.md) |
| M11 | Tooling | in progress | [m11](milestones/m11-tooling.md) | [spec](specs/2026-12-06-m11-tooling-design.md) | [plan](plans/2026-12-06-m11-tooling.md) |
| M12 | Sync follow-ups | closed 2026-12-25 | [m12](milestones/m12-sync-follow-ups.md) | [spec](specs/2026-12-22-m12-sync-follow-ups-design.md) | [plan](plans/2026-12-22-m12-sync-follow-ups.md) |
| M13 | Import coverage | in progress | [m13](milestones/m13-import-coverage.md), [parity](../onenote-parity.md) | none | none |
| M14 | Memory and loading | in progress | [m14](milestones/m14-memory-and-loading.md) | [spec](specs/2026-12-17-m14-memory-and-loading-design.md) | [plan](plans/2026-12-17-m14-memory-and-loading.md) |
| M15 | Ink fidelity | in progress | [m15](milestones/m15-ink-fidelity.md) | [spec](specs/2026-12-08-m15-ink-fidelity-design.md) | [plan](plans/2026-12-08-m15-ink-fidelity.md) |
| M16 | Canvas follow-ups | in progress | [m16](milestones/m16-canvas-follow-ups.md) | [spec](specs/2026-12-21-m16-canvas-follow-ups-design.md) | [plan](plans/2026-12-21-m16-canvas-follow-ups.md) |
| M17 | Logo and app icons | in progress | [m17](milestones/m17-logo-and-app-icons.md) | [spec](specs/2026-12-20-m17-logo-and-app-icons-design.md) | [plan](plans/2026-12-20-m17-logo-and-app-icons.md) |
| M18 | Pen UX | in progress | [m18](milestones/m18-pen-ux.md) | [spec](specs/2026-12-22-m18-pen-ux-design.md) | [plan](plans/2026-12-22-m18-pen-ux.md) |
| M19 | Responsiveness | in progress | [m19](milestones/m19-responsiveness.md) | none | none |
| M20 | UI redesign | in progress | [m20](milestones/m20-ui-redesign.md) | [spec](specs/2026-12-28-m20-ui-redesign-design.md) | [plan](plans/2026-12-28-m20-ui-redesign.md) |
| M21 | Languages | in progress (desktop and web in German and English) | [m21](milestones/m21-languages.md) | [spec](specs/2026-12-29-m21-languages-design.md) | in the spec |
| M22 | Dark pages | open | [m22](milestones/m22-dark-pages.md) | [spec](specs/2027-01-02-m22-dark-pages-design.md) | none |
| M23 | First release | on hold, only when the user explicitly asks (after the design is final) | [m23](milestones/m23-first-release.md) | none | none |
| M24 | Always saved | open (before the design is final) | [m24](milestones/m24-always-saved.md) | none | none |
| M25 | One interface for all platforms | in progress | [m25](milestones/m25-one-interface.md) | [spec](specs/2026-12-30-m25-one-interface-design.md) | [plan](plans/2026-12-30-m25-one-interface.md) |
| M26 | Page list and surfaces, once | open (after M25 and the revision of the look) | [m26](milestones/m26-page-list-and-surfaces.md) | [spec](specs/2026-12-30-m25-one-interface-design.md) | none |

Suggested order (2026-12-22): M19 first (user reports), then M15 (ink fidelity, split off M9), M10 (includes the M10-4 frame-time work), M14,
M16, M18 (after M10-6 and M16-2), M12, M13; M7 when a Mac is available.
