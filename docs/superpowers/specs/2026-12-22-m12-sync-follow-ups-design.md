# M12 Sync follow-ups

Items: [M12](../milestones/m12-sync-follow-ups.md). Builds on the [store](2026-12-04-m2-store-design.md) and the
[sync status](2026-12-05-m6-sync-status-design.md) designs. No new dependencies, no change to the folder format.

## Conflict copies are segments (M12-1)

Sync clients name a second version of `00000003.jsonl` in many ways: ` (1)`, `-<host>`, `.sync-conflict-<date>`,
` (conflicted copy <date>)`. All of them keep the first eight digits and the extension. So the rule is not a list of
patterns: **every file in a device's log folder whose name starts with eight digits and ends in `.jsonl` is a segment to
read**, and a folder whose name starts with a device id belongs to that device. Names starting with `.` stay special
(placeholders) or ignored. Only the plain name is ever written.

- An op read twice with equal content counts once.
- Two different ops with the same (device, seq) are a **device id clash**. Both apply. The total order becomes
  (`clock`, `device`, `seq`, hash of the line's content), so every device orders them alike whichever file it reads
  first. The clash is a problem in `SyncStatus` and `oxnote status`, naming the device.
- `seen` names only a seq, so after a clash it can claim more than the writer knew. That affects only which conflicts are
  reported, never the merge.
- A copy that is a shorter version of the segment adds nothing and is no problem line.
- The copy and the new version under the plain name arrive in any order, so a segment that was read can turn into
  another one. What a store remembers of a segment describes the bytes it read, and a segment that does not start with
  them any more leads to a full replay ([store](2026-12-04-m2-store-design.md), "Loading and applying").

## Cloned installations take a new device id (M12-1)

An install id beside the device id, as first planned, does not help: a copied profile, a restored backup or a cloned VM
copies both. What a clone cannot copy is what the other one writes afterwards. So each installation remembers, outside
the notebook and per notebook, **how far its own log goes**: last seq, segment, length and a hash of the last bytes, and
whether a writing session is open.

On open for writing, and on every refresh:

- The own log matches the record: go on.
- The record says a session was open (crash) and the log continues from the recorded place: these are our own ops, go on.
- Otherwise somebody else writes with our id (log longer than the record, or different content), or the profile was
  restored: take a new device id for this installation before the next write. The old log stays as another device's log.
  Nothing is lost and nothing has to be asked.
- No record (first open of this notebook) and the own log is not empty: the same, new id.

A needless new id costs one more entry in the device list, so the rule leans to that side. An own log that is unreadable
or shorter than the record keeps today's rule: edits pause until it reads.

The record is written when a writing session starts and ends, not per op. The device id file is replaced atomically
under a lock, and an id switch in a running app applies to every notebook it opens afterwards; an open notebook switches
at its own next check.

The web viewer keeps its id and record in browser storage and follows the same rules when it opens a folder.

## Deletes report every lost edit (M12-2)

For each item the conflict tracker keeps the newest write **per device**, not only the newest one. A delete is checked
against each other device's entry; every one the deleting device had not seen is reported as `delete_won`, once per
device, in both orders.

A write inside a page, section or section group counts for its containers, as block writes already do for pages. The
containers are found by walking the tree when the delete applies (delete last) or up from the written item (delete
first), so nothing extra is stored for them. An edit below several deleted levels is reported once, on the outermost
item removed by that delete.

Reporting only: the merged notebook does not change.

## Tests

- One store test per naming style with ops only in the copy: they appear exactly once.
- Clash: two op sets with equal (device, seq), read in both orders and through a snapshot: equal state, one problem.
- Clone: copy the installation's files, write on both sides, sync both ways: the second to notice changes its id before
  its first write, all ops survive, both sides converge. Crash and restored backup likewise.
- Deletes: both orders for block, page, section and group, including the case where the deleting device wrote last.
- The replay fuzz target also reads copies.
