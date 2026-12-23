# M12 Sync follow-ups

Status: in progress. Goal: no edit is ever lost silently, also when sync clients or copied installations misbehave.

Spec: [Sync follow-ups](../specs/2026-12-22-m12-sync-follow-ups-design.md).
Plan: [Sync follow-ups](../plans/2026-12-22-m12-sync-follow-ups.md).

### M12-1 Conflict copies of log segments and cloned device ids

Status: in progress. Reading copies is implemented (2026-12-22, Task 1): any `<8 digits>*.jsonl` and any folder starting
with a device id is read, equal ops count once, different ops with one (device, seq) all apply in one order and show as
a problem naming the device; snapshot format 6. Text typed by two installations with one device id merges like that of
two devices (random Yrs client ids). A segment replaced or cut after it was read is noticed on the next refresh or open
by a hash of the bytes read, and everything is replayed; an idle refresh opens no file. Opening a 100k-op log (24 MB)
takes as long as before (about 185 ms), 531 ms with a full copy of every segment.

Clones are implemented (2026-12-22, Task 2): each installation remembers per notebook how far its own log goes and takes
a new device id before its next write when somebody else continued it, on desktop, CLI and web. A folder that lacks own
operations, or holds an old torn line, leads to a new id for that copy only, instead of a pause; an own log that cannot
be read still pauses. Text typed during a pause stays in the box, merges with what others write and is written when the
pause ends. Opening 100k ops from disk 223 ms (base 227 ms, -1.9 %), idle refresh 15.9 us (base 15.1 us), no file
opened.

The review found lost and doubled text when writes failed or an edit itself triggered the switch; fixed with the first
fix round (2026-12-22): what an edit makes the store read reaches the open text box and the page like a refresh, a new
segment never continues somebody else's file, a failed write is neither lost nor doubled, and after a switch edits build
only on what is in the folder. Extended random clone test (failing writes, torn lines, tiny segments, Taken locks, open
typing): 1.56 M rounds (1.44 M before rebase + 119k after), 0 failures; all review seeds clean. Limits: spec, "What this
cannot see". Open: re-review.

Problem: a sync client that keeps both versions of a file creates names like `00000003 (1).jsonl`,
`00000003-<host>.jsonl`, `.sync-conflict-...` or `... conflicted copy ...`. The store ignores unknown file names, so
the ops in such a copy are lost without a word. Two installations sharing a device id (copied profile, restored
backup, cloned VM) produce exactly this.

Expected:
- Copies are read, not only reported: every op carries its own device and seq, so an identical op is deduplicated;
  different content for the same (device, seq) is a device id clash: both ops are kept in a deterministic order (so
  every device converges), and it is reported in `SyncStatus` and `oxnote status` with the device named.
- Prevention: each installation remembers outside the synced folder how far its own log goes; one that finds its log
  continued by somebody else takes a new device id before writing (changed 2026-12-22: an install id is copied along
  with the device id, so it cannot tell a clone apart).
- Patterns covered: OneDrive host suffix, ` (N)`, Syncthing `sync-conflict`, Nextcloud/Dropbox `conflicted copy`.

Verify: a store test per pattern with ops only in the copy (they appear exactly once); a two-device convergence test
reading the copy in both orders; a cloned-installation test where the clone switches device id before its first
write.

### M12-2 Concurrent deletes: report every lost edit

Status: open (from the M6 final review).

Problem: a delete reports `delete_won` only against the newest write to the deleted item, so a write of the deleting
device itself can hide another device's concurrent edit (edit-first order only; the delete-first order reports it).
Edits under a concurrently deleted section or section group are not reported at all.

Expected: a delete is reported against every concurrent write of another device (newest per device), in both orders,
for blocks, pages, sections and section groups. Reporting only; the merge result does not change.

Verify: store tests for both orders per level, including the case where the deleting device wrote last.

### M12-3 Two text changes in one commit are written as one

Status: open (from the M12-1 review, 2026-12-22; older than M12).

Problem: the editor commits a text box when typing pauses. Changes at its start and its end in one commit are written as
one replacement of everything between them. When two devices do that at the same time, the merged text holds the
unchanged middle twice.

Expected: a commit writes only the characters that changed, as several ranges, so that unchanged text is never deleted
and inserted again.

Verify: a store test with two devices that each change the start and the end of one block: the middle appears once. The
size of a text operation does not grow with the unchanged text.

### M12-4 Two browser tabs saving one folder overwrite each other

Status: open (from the M12-1 review, 2026-12-22; older than M12).

Problem: the web saves its log by replacing the whole file. Two tabs with the same folder, or a tab and a sync client
that delivers a clone's log meanwhile, overwrite each other's operations. The web has no writer lock, and it does not
look at the file before it replaces it.

Expected: one writer per notebook and device through Web Locks (a second tab opens read-only, like a second app window),
and a save compares the file with what this tab last read or wrote before replacing it. If it changed, the tab reads it
first and goes on as a new device where the log is somebody else's.

Verify: browser test with two tabs on one folder, and one where the log grows between open and save: every operation is
in the folder afterwards.

### M12-5 Deleted formatted text comes back

Status: done (2026-12-22; found in the review of M19-2).

Problem: a text update names characters by their place in the base that every device builds from the block's content.
Where the style changed, Yrs set two attributes in the order of a hash map, so about every second build of such a base had
other places. An update made on one build then deleted other characters on the next: after typing two bold lines and
deleting the last, or after reopening the notebook, deleted text was back in half of the cases, on one device already.

Now the base prepends each chunk at offset 0 and sets its single attribute in reverse order (`O(K + B)`, no splits,
always in the same order). Building it is faster across all shapes: 0.068 ms (was 0.50 before M12-5, 0.11 with
split-from-end) for 20 paragraphs of three runs, 0.12 ms (was 5.1) for 50 x 2 KB prose paragraphs, 1.06 ms (was 226)
for 500 x 1 KB prose paragraphs, and 7.8 ms (was 930 before M12-5, 251 with split-from-end) for 2,000 paragraphs.
Notebooks with older text updates cannot be read reliably, so the folder format is 2 and older folders are refused with
a message.

Verified by random edits of formatted text replayed on a second device (24 of 300 histories were wrong, now none),
comparing 40 builds (incl. 4-byte UTF-8 and adjacent same-style runs), and a format-1 refusal test.

### M12-6 Undo draws a stroke on top after another device erased its neighbour

Status: open (from the second re-review of M19-2, 2026-12-23; older than M12).

Problem: an erased stroke comes back behind the stroke it followed. If another device has erased that one meanwhile, it
goes to the end of its ink layer instead, on top of strokes that were drawn over it (`apply_stroke_ops` and its callers
in `oxnote-store/src/state.rs`). It needs a second device and happens with single undo and redo steps as with bursts:
of 400 random histories with two devices 225 changed their stroke order, in 50 of them strokes that cross.

Reproduction, strokes 1 to 4 crossing each other in one ink layer:

1. This device erases stroke 2 (it followed stroke 1).
2. The other device erases stroke 1, and this device refreshes.
3. Undo here gives the order 3, 4, 2: stroke 2 is drawn on top of 3 and 4.

Expected: the order is 2, 3, 4. A stroke whose neighbour is gone goes behind the nearest earlier stroke that is still
there, else to the start of the layer, and every device gets the same order.

Verify: a store test of the reproduction with both orders of the logs, and the chaos test of `undo_perf` compares every
history with its stroke order (its `ordered` exception goes).

### M12-7 Text format without leftover marks and without paragraphs that lose their fields

Status: designed, not implemented (2026-12-23; from M19-8, the first two problems are older). Spec with measurements and
tasks: [text format](../specs/2026-12-23-m12-text-format-design.md).

In a text document a paragraph ends with a `\n` whose Yrs mark `p` holds the paragraph's fields, and a run's style is
the mark `s` on its characters. Three problems come from that:

- Paragraphs lose their fields. Two devices that edit directly next to each other at the same time can leave a `\n`
  without `p` or characters with the wrong `s`: about 15 % of 1,500 random merges of such edits ended with a wrong
  style or paragraph field, no character was lost. A paragraph without `p` has default fields and gets a new random id
  each time it is read, so no two devices, and no two starts, agree on its id.
- The document grows. A removed line leaves about 3 marks, which nothing deletes: 100 lines put in and deleted again
  grow the encoded document of a small box from 0.7 to 6.3 KB, 200 lines to 12 KB.
- Opening without a snapshot takes longer with the square of the removed lines, as Yrs goes through the marks in place
  for each update there: numbers in M19-8.

Deleting leftover marks is no way out: text that another device typed behind a mark at the same time has its style from
it. Yrs' own `cleanup_formatting` does that and makes the text depend on how its updates arrived (off since M19-8).

Expected: a text document is one plain string. Each paragraph starts with a `START` token, independent field marks, and
a `BODY` token; styles are marks between the characters; a `FENCE` ends the paragraph; `U+0006` is reserved for future
inline objects; Yrs formatting is not used. So a deleted line takes its marks along, `START` and `BODY` stay atomic, and
reading is a pure function of the text (two-pass twin disambiguation, never written back). Folder format 3; format 2 is
refused with a message.

Measured with the revised prototype against `main` (corrected merge oracle, 1,500 random merges): 3,000 lines in and out
leave 19 bytes at one place and 26 KB at different ones (Yrs' record of deleted text, no marks) instead of 80 to 200 KB,
and an update from another device then takes 0.10 instead of 0.51 ms. In 1,500 random merges no paragraph loses its
fields or id (before: 286) and no character is doubled (before: 332) or lost; 206 merges / 458 chars have a wrong style
(before: 168 / 343, as `main` keeps marks on deleted tombstones), with unexplained style merges down from 97 to 42;
after six chained rounds, doubled characters drop from 303 to 0. An embedded item per paragraph end, as tried in M19-8,
was compared as well and keeps most of these errors.

Verify: the random store tests of M19-8 (`oxnote-store/src/text/writer/tests.rs`, `text/reading/tests.rs`); a test that
merges random edits next to each other and compares styles, paragraph fields and ids on both devices; the size of a
document after 3,000 removed lines (at most 10 bytes per line stay) and `text_bench` against the commit before.
