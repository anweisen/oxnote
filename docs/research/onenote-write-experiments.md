# OneNote write experiments

First runs of the OneNote test harness (`tools/onenote-harness`), 2026-12-03, with desktop OneNote
16.0.20625.20142 (Microsoft 365, Click-to-Run) and OfficeIMO.OneNote 3.6.2. They test the storage-format rule in
`CLAUDE.md`: native/hybrid only if writing passes on real notebooks without repair or data loss.

## Results

### OfficeIMO writes a new notebook, OneNote opens it

| Case | OneNote shows | OneNote rewrote the section on open |
|---|---|---|
| 01 text (3 paragraphs, umlauts) | all | yes |
| 02 structure (3 sections, section group, sub-page, empty page) | all | yes |
| 06 bullet list, 07 numbered list | all | yes |
| 04 ink (3 strokes, pressure, highlighter) | ink present (stroke count not visible in page XML) | yes |
| 09 image alone, 10 text + ink, 12 text + image | all | yes |
| **08 table** | **OneNote crashes** (`GetPageContent`: RPC `0x800706BE`, then the server is gone), reproducible | n/a |
| **11 image + ink**, 05 text + image + ink | **image and ink missing**, text kept | yes |

### Baseline: OneNote's own files

A notebook created by OneNote itself (COM `CreateNewPage` + `UpdatePageContent`: text, bullet, table), closed and
reopened twice: **no file changed**. But a notebook unpacked from a OneNote `.onepkg` export is also rewritten on its
first open (all sections and the TOC, see below), so "rewritten on open" alone does not prove a repair; it shows
OneNote upgrading or normalizing files it did not last write. No repair dialog was observed through COM (UI not
inspected).

### Reading across tools

| File | oxnote (`onenote_parser`) | OfficeIMO |
|---|---|---|
| written by OneNote 16.0.20625 (baseline) | ok (text, list, table) | **fails**: "A CompactID references a missing global-identification table entry" |
| written by OfficeIMO | **fails**: "outline element has no original author" | ok |
| written by OfficeIMO, then rewritten by OneNote | fails (same error) | **fails**: "A committed transaction has an invalid sentinel checksum" |
| repo samples (`onenote-rs/New Section Group`) | ok | ok |

### OfficeIMO edits an existing notebook (`real` mode)

| Notebook | re-save unchanged | add one paragraph |
|---|---|---|
| OneNote-native baseline | OfficeIMO cannot read it (CompactID error above) | same |
| `onenote-rs/New Section Group` | **OneNote discards OfficeIMO's `Open Notebook.onetoc2`**, creates its own TOC listing **no sections**: the notebook opens empty | same |

Without OneNote as the oracle, OfficeIMO's own read-back reports all of these as passing.

### Real notebooks (private, not in the repo)

Notebook P1, a OneNote `.onepkg` export, 1.75 GB, unpacked with `expand.exe` into the work dir: 6 sections A to F
(A alone 1.49 GB, mostly images), 102 pages, about 900 paragraphs, 585 images, 109,000 ink
objects. OneNote needed several minutes to load it (`--timeout 900`; the oracle waits until no section reports
`areAllPagesAvailable="false"`).

Per section (pages, paragraphs, images, ink objects), OneNote as reference:

| Section | OneNote | OfficeIMO | oxnote |
|---|---|---|---|
| A | 18, 336, 128, 11437 | 0 pages: "An embedded OneNote asset exceeds the configured materialization limits" | matches (fails on `onenote_parser` 2.1.0: "Unexpected end of file") |
| B | 7, 155, 66, 13490 | same | matches (2.1.0: "Unexpected end of file") |
| C | 63, 5, 323, 70290 | same | matches (2.1.0: "Unknown node consumed more bytes than declared size. Node type: 0x2a5") |
| D | 3, 312, 0, 0 | same | same |
| E | 11, 19, 19, 11225 | same | same |
| F | 10, 66, 43, 3102 | same | same |

Remaining page-level differences: pages whose OneNote title is empty get `Untitled` from oxnote and the first line from
OfficeIMO; one page in B orders its paragraphs differently in OfficeIMO. The TOC still lists 4 sections that are
not in the export: OneNote and oxnote hide them, OfficeIMO lists
them empty.

Section P2, a single `.one` exported from OneNote (566 MB): OneNote reads 105 pages,
247 paragraphs, 1 table, 457 images, 18 files, about 179,000 ink objects. **oxnote matches** these counts with
`onenote_parser` at upstream commit `0f4c841` (2026-12-03; 2.1.0 failed with "Unknown node consumed more bytes than
declared size. Node type: 0x2, consumed: 4, declared: 0"), **OfficeIMO fails** ("The object declaration
limit was exceeded"). A good importer test: private, so it stays local.

Writing it back: OfficeIMO **refuses** both the unchanged re-save and the edit. Its own write validator reports "The
generated OneNote section changed validated public-model semantics at .../stroke[0]/point[0]" (ink is not
reproduced). OfficeIMO also needed its 512 MB input limit lifted to read the file at all.

## Conclusions

- **Evidence so far is against native/hybrid storage** (decision pending with the user, after the real-notebook
  runs). Writing `.one` that OneNote accepts is not available today: the only open writer crashes OneNote on
  tables, loses image + ink pages, breaks existing notebooks on re-save, and refuses to re-save a real notebook. It
  also cannot read what the current OneNote writes, so read-edit-write of real notebooks fails already at the read.
  That points to an own format, with `.one` as an import source.
- A way back into OneNote, if wanted, is an export feature with its own writer, and every feature it emits must pass
  `run --onenote` first. OfficeIMO is useful as a reference implementation and as a second reader, not as a
  dependency.
- **Importer** (independent of the format decision): with `onenote_parser` pinned to upstream commit `0f4c841`
  (unreleased fixes from 2026-11-24), oxnote reads every section of both real notebooks and matches OneNote exactly
  in pages, paragraphs, images and ink objects. Release 2.1.0 failed on 4 of 7 (truncated-read "Unexpected end of
  file" on A and B, unknown nodes `0x2a5` in C and `0x2` in P2). Still open: it rejects OfficeIMO's files for lacking
  the original-author property, which OneNote does not require.

## Not tested yet

- More real notebooks (the rule asks for 3; one notebook and one single section done).
- FSSHTTP-packaged output (`OneNoteStorageFormat.FileSynchronizationPackage`), `.onepkg` output, math.
- Whether OneNote shows a repair notice in its UI for the rewritten sections.
