# OneNote write experiments

First runs of the OneNote test harness (`tools/onenote-harness`), 2026-12-03, on Windows 11 with desktop OneNote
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
reopened twice: **no file changed**. So OneNote rewriting OfficeIMO's sections on open is not normal behaviour; it
normalizes or repairs them. No repair dialog was observed through COM (UI not inspected).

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

## Conclusions

- **Evidence so far is against native/hybrid storage** (decision pending with the user, after the real-notebook
  runs). Writing `.one` that OneNote accepts is not available today: the only open writer crashes OneNote on
  tables, loses image + ink pages, gets silently rewritten by OneNote, and breaks existing notebooks on re-save. It
  also cannot read what the current OneNote writes, so read-edit-write of real notebooks fails already at the read.
  That points to an own format, with `.one` as an import source.
- A way back into OneNote, if wanted, is an export feature with its own writer, and every feature it emits must pass
  `run --onenote` first. OfficeIMO is useful as a reference implementation and as a second reader, not as a
  dependency.
- **Importer gap**: `onenote_parser` rejects OfficeIMO's files because they lack the original-author property, which
  OneNote does not require. Real notebooks may hit the same strictness; worth reporting upstream or relaxing.

## Not tested yet

- The user's own notebooks (3 needed by the rule). They live on OneDrive, so there are no local `.one` files; COM
  `Publish` can export a notebook to `.onepkg` without touching it.
- FSSHTTP-packaged output (`OneNoteStorageFormat.FileSynchronizationPackage`), `.onepkg` output, math.
- Whether OneNote shows a repair notice in its UI for the rewritten sections.
