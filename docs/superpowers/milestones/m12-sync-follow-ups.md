# M12 Sync follow-ups

Status: open. Goal: no edit is ever lost silently, also when sync clients or copied installations misbehave.

Spec: none.
Plan: none.

### M12-1 Conflict copies of log segments and cloned device ids

Status: open.

Problem: a sync client that keeps both versions of a file creates names like `00000003 (1).jsonl`,
`00000003-<host>.jsonl`, `.sync-conflict-...` or `... conflicted copy ...`. The store ignores unknown file names, so
the ops in such a copy are lost without a word. Two installations sharing a device id (copied profile, restored
backup, cloned VM) produce exactly this.

Expected:
- Copies are read, not only reported: every op carries its own device and seq, so an identical op is deduplicated;
  different content for the same (device, seq) is a device id clash: both ops are kept in a deterministic order (so
  every device converges), and it is reported in `SyncStatus` and `oxnote status` with the device named.
- Prevention: each installation keeps an install id outside the synced folder and writes it into its segments
  (optional envelope field, format stays 1); an installation that finds its device id used by another install id
  takes a new device id before writing.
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
