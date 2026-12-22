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

On open for writing, and on every refresh that finds anything about the own log changed:

- The own log matches the record: go on.
- The record says a session was open (crash) and the log continues from the recorded place: these are our own ops, go on.
- Otherwise somebody else writes with our id (log longer than the record, or different content, or a clash under it), or
  the profile was restored: take a new device id for this installation before the next write. The old log stays as
  another device's log. Nothing is lost and nothing has to be asked.
- The own log reads but lacks operations the record knows (an older copy of the folder came back, a segment is gone, or
  this is a second copy of the notebook): a new id **for this copy of the notebook only**, instead of a pause (ruling
  2026-12-22). If the missing ops come back, they are another device's. Where the log is whole the old id goes on.
- No record (first open of this notebook) and the own log is not empty: somebody else's, new id.

A needless new id costs one more entry in the device list, so the rule leans to that side. An own log that is
**unreadable** (no permission, cloud placeholder, folder offline, or torn before the end the record knows) keeps today's
rule: edits pause until it reads.

**Record.** Per (device id, notebook id): last seq, head segment, its length and a hash of its bytes, a hash over the
segments before it, session open or not. The key is the notebook id, not the path: a folder can move. Two copies of one
notebook share the key, so an installation can hold records under several ids for it and picks the one whose log in this
folder is exactly what it wrote (its current id first); without one, the current id if it never wrote this notebook and
has no log here, else a fresh id. So copies settle on one id each. The record is written when a writing session starts
and ends, not per op; the end is written after the log is flushed to disk. A store closed without it counts as crashed.
- Desktop and CLI: `own-logs/<device>/<notebook>.json` beside `device-id`. Changes run under `device-id.lock`, files are
  replaced as a whole. Retiring an id removes its records first, then replaces the id file: after a crash between the two
  the old id has a log and no record, which leads to a new id again.
- Web: one JSON document in `localStorage` (`oxnote-installation`), opaque to JavaScript. The record describes the log in
  the folder, not the unsaved one: it is stored as open before a save writes files and as closed after.
- What cannot be stored or read never blocks writing; the next open then takes another new id.

**Switching while running.** An id switch retires the id for every notebook opened afterwards; another open notebook
follows at its own next check (its record is gone, one file lookup per refresh). Before every edit the store compares the
length of its head segment with what it wrote, so nothing is written under an id after another writer's bytes are in
that file. If it cannot look (offline, no permission, placeholder), the edit fails and the next one looks again without
waiting for a refresh, so saving once more after the cause is fixed works. State, open text box, undo history and the
Yrs client id stay as they are. Between that look and the append, and for another writer whose file has not synced yet,
clashes stay possible: both ops are kept and reported (above), and the id is given up at the next check.

**One installation, several processes.** The writer lock (per notebook id and device id) is taken by the store when it
settles on an id, and the log is read again once it is held. A second process that would write as the same device opens
read-only (app) or is refused (CLI), so app and CLI one after the other keep one id. Reading (`status`, `info`,
`convert`) stores nothing and never changes the id. `--device <uuid>` other than the installed id keeps no record.

**What this cannot see.**
- While a session is open or after it crashed, operations that continue the log pass for our own when it opens next. So a
  clone of a running machine may be noticed only once both have written, as a clash.
- A machine restored as a whole (profile and folder) matches its own record: noticed when the newer ops sync in.
- A session that crashed is remembered as of its start. If the folder is then replaced by an older one, the numbers used
  in that session can be used again; they clash if its log comes back.
- A torn own log that also lacks known ops pauses, and stays paused if its end never arrives.
- Two browser tabs that save the same folder overwrite each other's log file, as before M12: the web has no lock.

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
- Older folder restored, record not writable, a crash at every step of a switch, two notebooks open during a switch, two
  copies of one notebook, CLI and app one after the other, the web reopening a folder.
- Seeded random histories of two or three clones with crashes, restores and any delivery order (`OXNOTE_CLONE_SECS` for a
  long run): every op survives in every store, all converge, nobody writes under an id after reading a foreign op in it.
- Deletes: both orders for block, page, section and group, including the case where the deleting device wrote last.
- The replay fuzz target also reads copies.
