# M23 First release

Status: open, on hold. **Work on any item here starts only when the user explicitly asks for it** (user 2026-12-31), also
when it is the last milestone left: no spec, plan, code or preparation in autonomous work.
Spec: none. Plan: none.

Goal: everything about the first stable release in one place: what has to be right before strangers find the repository
(M23-1 to M23-4), how versions, builds and updates reach people (M23-5 to M23-7), the hosted web app (M23-8), and what
follows it (M23-9, M23-10). Not before the design of the interface is final (M20), for the screenshots depend on it. The
release builds themselves exist (M11-1).

M23-5 to M23-10 hold the user's wishes of 2026-12-29 and proposals of an agent. **A paragraph that starts with "Proposed"
is not decided.** When the user starts the milestone: brainstorming from here, then specs. It is more than one plan;
proposed order:

1. versions, tracks, installers and updates (M23-5, M23-6), with the promise about the format (M23-7);
2. the hosted web app with the demo (M23-8);
3. README, docs and protection of `main` (M23-1 to M23-4), last before the release, since they describe the above;
4. after the release, as milestones of their own: sharing (M23-9), direct connections to cloud storage (M23-10).

Open question to the user: may editing one's own notebooks on the web need Chrome or Edge and a synced folder at the first
release, while Firefox, Safari and the iPad get the demo and viewing? If not, M23-10 (OneDrive) moves before the release
and is its largest part.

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

### M23-5 Versions and release tracks without handwork

Status: open (user 2026-12-29).

Problem: the version is `0.1.0` from `Cargo.toml` everywhere, and `release.yml` is started by hand with a typed tag.

Expected (user): nobody types a version, and the scheme is a modern one instead of `0.1.0` or `1.0`. Whether there are one
or two tracks is open.

Proposed:
- Version `YY.M.N`: `27.1.3` is the third stable release of January 2027. N starts at 1 each month, CI computes it from
  the tags. Year and quarter (`YY.Q.N`) was compared: `27.4` reads as April, and N grows large with frequent fixes.
  Changing between the two later breaks the order of versions.
- Two tracks from `main` alone. Nightly: daily if `main` changed and CI is green, as `27.1.4-nightly.812`. Stable: one
  button that releases the commit of a tested nightly. A branch only for an urgent fix while `main` is not ready.
- The commit stays visible where it is today (M11-1).
- Release notes are written for people (M23-3), so a stable release needs its text ready before the button is pressed.

Verify: two releases in a row get the right versions without input, also across a change of month.

### M23-6 Installers, signing and automatic updates

Status: open (user 2026-12-29).

Problem: releases are unsigned zips for Windows, Linux and the web; there is no macOS build and no update.

Expected (user): the desktop app updates itself, for fixes come often; the other platforms follow their best practice.

Proposed:
- Desktop: Velopack, download in the background, install on restart. It has an official Rust crate, covers Windows, macOS
  and Linux (replaces the AppImage in place) and knows channels. It needs three-part SemVer without leading zeros, and its
  packaging tool needs the .NET SDK.
- Web: a note "new version, reload", never forced while something is not saved (M24).
- iOS and Android: updates by the stores, TestFlight and a Play test track for nightly, an APK on GitHub as an extra.

To decide: signing on Windows. Azure Artifact Signing takes individuals only in the US and Canada; SignPath Foundation is
free for open source, but appears as the publisher. macOS needs an Apple developer account. Android's developer
verification goes global from January 2027 and covers sideloaded APKs too.

Verify: on each desktop system an installed older version updates to the next one and keeps notebooks and settings.

### M23-7 The storage format becomes a promise

Status: open (proposed 2026-12-29).

Breaking changes to the format are allowed until real notebooks exist (`AGENTS.md`, 2026-12-22). The first stable release
ends that, and two tracks add a trap: a nightly could write a shared notebook that stable then refuses to open.

Proposed: from the first stable release on, a new format is readable in stable before nightly writes it, and every format
a stable release wrote stays readable. The decision in `AGENTS.md` changes in the same commit.

Verify: CI opens a notebook written by the last stable release with the current build, and the other way round.

### M23-8 The web app, hosted

Status: open (user 2026-12-29).

Expected (user): a demo to try oxnote without installing anything, and the complete app if feasible. The project does not
store anybody's notes and has no accounts. Open: its address and where it is hosted.

Proposed:
- One static site for both: the full app, and `/demo` with a sample notebook in memory.
- The final address is settled before launch: links, browser settings and logins at storage providers are tied to it. The
  nightly gets an address of its own, since browser storage is per origin.
- Cloudflare static hosting, deployed by GitHub Actions from the build of the release. GitHub Pages has a soft limit of
  100 GB a month (about 19,000 first loads at 5.1 MB) and one site per repository; Cloudflare Pages allows 25 MiB per file
  (the wasm is about 14 MB).
- Hosting it oneself stays possible and optional: the web zip runs on any static server.

Known: only Chromium has a folder picker (`showDirectoryPicker`), not Firefox and Safari; see the open question above.

Verify: the demo draws and takes ink in Chrome, Firefox and Safari; a release reaches the site without handwork.

### M23-9 Sharing a page or notebook by link

Status: open (user 2026-12-29), after the first release.

Expected (user): a link that shows a page or notebook read-only, collaboration later. Users bring their own storage
(OneDrive, Google Drive, iCloud, Nextcloud): the main reason for the app. No authentication in oxnote for now; whether
users should run a server for sharing is open.

Proposed:
- oxnote writes a snapshot file into the user's storage, and the link tells the viewer where to load it. Never the
  notebook folder: its logs still hold deleted blocks (M12-14).
- Where that does not work: share the file the usual way, the recipient opens it in the web app.
- Two people with one synced folder already merge; live cursors would need a relay.

Known (2026-12-29, check again): public files on Google Drive load with an API key, from a browser untested. OneDrive seems
to want a signed-in viewer. Nextcloud blocks other origins by default, unless its admin allows them or oxnote is served
from the same origin.

Verify: a shared page opens for a person without an account, and contains nothing that was deleted before.

### M23-10 Direct connections to cloud storage on the web

Status: open (proposed 2026-12-29), after the first release unless the open question above says otherwise.

Problem: without a folder picker (Firefox, Safari, phones) the web app cannot reach a notebook in the user's storage.

Proposed: OneDrive first.

Known (2026-12-29, check again): a OneDrive login from a static page without a server of ours is assumed to work, untested.
Google Drive's simple permission (`drive.file`) covers only files opened or created with the app, so it misses the logs
that the desktop client of Google Drive uploads; full access needs a recurring security assessment. Nextcloud: as in
M23-9. For iCloud Drive no web API is known, not researched.

Verify: a notebook edited in Firefox and on the desktop at the same time merges like in a synced folder.
