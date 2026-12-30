# M23 First release

Status: open.
Spec: none. Plan: none.

Goal: what has to be right before strangers find the repository. Starts when the design of the interface is final (M20),
for the screenshots depend on it. The release builds themselves exist (M11-1).

### M23-1 A README people can read

Status: open (user 2026-12-30).

Problem: `README.md` has grown to about 450 lines. It mixes what oxnote is with crate notes, the storage format, command
lines, the test map and the inner workings of the canvas. A visitor cannot tell what the app does or how to get it.

Expected: a short page for people who want to use oxnote: what it is, what it can and cannot do yet, screenshots of the
final design (light and dark), how to get it, how sync works in two sentences, license, and links for everything else.
- First list every section of today's README with a decision and a reason: keep, rewrite, move (where to) or drop. The
  user sees that list and a draft before anything is moved.
- What only contributors need goes to a contributor page; what only agents need stays in `AGENTS.md` and the specs.
- Update what points at the old places: `AGENTS.md` (its Files table names the README for building, crates, CLI usage,
  tests and release builds), code comments, workflows, milestone files.

Verify: a person who does not know the project can say what oxnote is and how to start it after reading one screen; no
broken links; every command in it was run as written.

### M23-2 A docs folder with a structure

Status: open (user 2026-12-30).

Problem: `docs/` holds 62 files that are nearly all working papers of the agents (specs, plans, milestones, research),
and nothing tells a reader what is meant for them.

Expected: a clear split between pages for users, pages for contributors, and working papers, following common practice for
open source projects, with an index. Working papers may stay where the workflow expects them, but no reader ends up there
by accident. Decide together with M23-1, for both share the content.

Verify: as in M23-1, and `AGENTS.md`, the roadmap and the skills' file names still lead to the right files.

### M23-3 Written for humans

Status: open (user 2026-12-30).

Expected: every page a person is meant to read (README, user and contributor pages, release notes) goes through the
`humanizer` skill before it is committed, now and for later changes. Specs, plans, milestones and `AGENTS.md` are exempt.

### M23-4 Protection of `main` and reports of security holes

Status: open (user 2026-12-30).

Since 2026-12-30 GitHub refuses to delete or force-push `main`, blocks pushes that contain a known kind of secret, and
runs only actions pinned to a commit. Agents still push straight to `main`.

Expected: decide again with the user at the first release: pull requests or required checks for `main`, protected release
tags, private vulnerability reporting with a `SECURITY.md` (left out until then: it brings reports to answer and
advisories to coordinate, and there are no users yet).
