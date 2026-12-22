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
takes as long as before (about 185 ms), 531 ms with a full copy of every segment. Open: cloned installations take a new
device id (Task 2).

Problem: a sync client that keeps both versions of a file creates names like `00000003 (1).jsonl`,
`00000003-<host>.jsonl`, `.sync-conflict-...` or `... conflicted copy ...`. The store ignores unknown file names, so
the ops in such a copy are lost without a word. Two installations sharing a device id (copied profile, restored
backup, cloned VM) produce exactly this.

Expected:
- Copies are read, not only reported: every op carries its own device and seq, so an identical op is deduplicated;
  different content for the same (device, seq) is a device id clash: both ops are kept in a deterministic order (so
  every device converges), and it is reported in `SyncStatus` and `oxnote status` with the device named.
- Prevention: each installation remembers outside the synced folder how far its own log goes; one that finds its log
  continued by somebody else takes a new device id before writing (changed 2026-12-22: an install id is copied along with
  the device id, so it cannot tell a clone apart).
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

### M12-5 Deleted formatted text comes back

Status: done (2026-12-22; found in the review of M19-2).

Problem: a text update names characters by their place in the base that every device builds from the block's content.
Where the style changed, Yrs set two attributes in the order of a hash map, so about every second build of such a base had
other places. An update made on one build then deleted other characters on the next: after typing two bold lines and
deleting the last, or after reopening the notebook, deleted text was back in half of the cases, on one device already.

Now the base is the plain text first, then one attribute at a time, always in the same order. Building it is
faster too: 0.16 ms (was 0.50) for 20 paragraphs of three runs, 0.6 s (was 0.93) for 2,000. Notebooks with older text
updates cannot be read reliably, so the folder format is 2 and older folders are refused with a message.

Verified by random edits of formatted text (24 of 300 histories were wrong, now none) and by comparing 40 builds.
