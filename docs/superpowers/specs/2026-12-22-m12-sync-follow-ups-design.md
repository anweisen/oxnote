# M12 Sync follow-ups

Items: [M12](../milestones/m12-sync-follow-ups.md). Builds on the [store](2026-12-04-m2-store-design.md) and the
[sync status](2026-12-05-m6-sync-status-design.md) designs. No new dependencies. The folder format went from 1 to 4
with M12, for the text items (M12-5, M12-7, M12-9), and to 6 for blocks that come back (M12-14, rules in the store
design); nothing else here needed it.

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
- `seen` names only seqs, so after a clash it can claim more than the writer knew. That affects only which conflicts
  are reported, never the merge. A gap in what was read is named (below, M12-11).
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
- The record says a session was open (crash) and the log continues from the recorded place: these are our own ops, go
  on.
- Otherwise somebody else writes with our id (log longer than the record, or different content, or a clash under it), or
  the profile was restored: take a new device id for this installation before the next write. The old log stays as
  another device's log. Nothing is lost and nothing has to be asked.
- The own log reads but lacks operations the record knows (an older copy of the folder came back, a segment is gone, or
  this is a second copy of the notebook): a new id **for this copy of the notebook only**, instead of a pause (ruling
  2026-12-22). If the missing ops come back, they are another device's. Where the log is whole the old id goes on.
- No record (first open of this notebook) and the own log is not empty: somebody else's, new id.

- The own log reads but holds a torn line that this session did not just write, before or at the end the record knows: a
  new id as well (ruling 2026-12-22). A line still being delivered costs a needless id; a pause for a line that never
  completes would cost the notebook.

A needless new id costs one more entry in the device list, so the rule leans to that side. Edits pause only while the
own log **cannot be read at all** (no permission, any other read error, cloud placeholder, folder offline), until it
can.

**Record.** Per (device id, notebook id): last seq, head segment, its length and a hash of its bytes, a hash over the
segments before it, session open or not. The key is the notebook id, not the path: a folder can move. Two copies of one
notebook share the key, so an installation can hold records under several ids for it and picks the one whose log in this
folder is exactly what it wrote (its current id first); without one, the current id if it never wrote this notebook and
has no log here, else a fresh id. So copies settle on one id each. The record is written when a writing session starts
and ends, not per op; the end is written after the log is flushed to disk. A store closed without it counts as crashed.
- Desktop and CLI: `own-logs/<device>/<notebook>.json` beside `device-id`. Changes run under `device-id.lock`, files are
  replaced as a whole. Retiring an id removes its records first, then replaces the id file: after a crash between the
  two the old id has a log and no record, which leads to a new id again.
- Web: one JSON document in `localStorage` (`oxnote-installation`), opaque to JavaScript. The record describes the log
  in the folder, not the unsaved one: it is stored as open before a save writes files and as closed after.
- What cannot be stored or read never blocks writing; the next open then takes another new id.

**Switching while running.** An id switch retires the id for every notebook opened afterwards; another open notebook
follows at its own next check (its record is gone, one file lookup per refresh). Before every edit the store compares
the length of its head segment with what it wrote (while that one is still empty, of the segment before it too), so
nothing is written under an id after another writer's bytes are in that file. Moving on to the next segment first makes
sure that no such file exists. If it cannot look (offline, no permission, placeholder), the edit fails and the next one
looks again without waiting for a refresh, so saving once more after the cause is fixed works. Open text box and undo
history stay. Between that look and the append, and for another writer whose file has not synced yet, clashes stay
possible: both ops are kept and reported (above), and the id is given up at the next check.

**An id given up elsewhere is left only once its log reads (M12-12).** Until then edits pause under the old id, also if
this installation already remembers another one: what the store shows, and what a tab has not saved, could not be read
again.

**The folder decides after a switch or a pause.** Before a running store writes under another id, or again after a pause
in which it had to give up its lock, it reads the folder once more. If it goes on under another id and any log is gone
or unreadable, it replays everything: new operations must not build on operations that are in no file, as nobody else
would see them. Own operations that the folder lost are gone from the notebook then, until their log returns. The same
holds when a store opens from a snapshot that covers a file which is gone. As long as the id stays, logs of other
devices that are away leave the state alone, as before.

**Whatever the store reads reaches the editor.** Every read counts as news until somebody takes it
(`Store::take_news`, `Store::refresh`), whether a refresh, an edit or a lock caused it. The editor looks before it works
out an edit (`Store::prepare_edit`, then `Store::apply_prepared`), and takes the news after each of its calls into the
store: the page is rebuilt, the open text box merges, the next `Editor::refresh` tells the host. An edit of something
that the news changed is merged with it (moved here, typed there) or dropped if it is deleted.

**Failed writes.** The bytes of a failed append are kept and compared with the end of the log: only they, or a part of
them, pass for our own afterwards. The operation is not repeated by the store; what of it reached the log is applied. An
open text box keeps the text, and its base includes the failed update, so merging adds it once whether it arrived or
not.

**Text ahead of its log.** An open box can hold written text whose log is gone after a switch. It is written again under
its original character ids (`TextDocs::update_from`), so it is there once when the log returns. If the box itself is
gone from the folder (not deleted), it is written as a new box under a new block id; while a log is unreadable the
editor waits for it, unless the box is being closed.

**One installation, several processes.** The writer lock (per notebook id and device id) is taken by the store when it
settles on an id, and the log is read again once it is held. A second process that would write as the same device opens
read-only (app) or is refused (CLI), so app and CLI one after the other keep one id. Reading (`status`, `info`,
`convert`) stores nothing and never changes the id. `--device <uuid>` other than the installed id keeps no record.

**What this cannot see.**
- While a session is open or after it crashed, operations that continue the log pass for our own when it opens next. So
  a clone of a running machine may be noticed only once both have written, as a clash.
- A machine restored as a whole (profile and folder) matches its own record: noticed when the newer ops sync in.
- A session that crashed is remembered as of its start. If the folder is then replaced by an older one, the numbers used
  in that session can be used again; they clash if its log comes back.
- An edit looks only at the end of the own log. If a folder is swapped and its last segment put back before the earlier
  ones between two refreshes, that shows at a later refresh.
- If the folder of a running editor is replaced by an older one that lacks only logs of other devices, or of former ids
  of this one, the store keeps what it read, and edits can build on it until the notebook is opened again. They stay
  hidden elsewhere until those logs return.
- A box that was lost with an older folder and written as a new one stands beside the old one when that comes back, with
  the text both have. The same if it was closed while the log that created it was unreadable.
- What two writers under one id lose to each other: a delete and an edit then look like the work of one device that knew
  both. The status shows only the clash, if there is one, not what was lost.
- Web: a log that another program changes to the same size and date, or between the last look and the end of the
  save, is overwritten (below).

## Web: one writer (M12-4)

The web keeps its edits in memory and replaces whole files when it saves, so the checks the store makes at an append do
not see the folder. Two things keep writers apart; what follows from them is decided by the store's rules above.

**The lock.** A tab holds the Web Lock `oxnote <notebook id> <device id>` for the notebook it writes. Copies of a
notebook share both ids, as on the desktop: a copy whose log is whole opens read-only while the other is open, one that
lacks operations gets an id of its own and both write. Web Locks answer later, the store asks at once: so the page takes
the locks it may need before it reads the log, and one for a **spare** id nobody has yet, which is the store's next new
id (`MemoryInstallation::set_locks`). A tab without the lock opens read-only and waits. It gets the lock when the writer
closes, crashes or opens another notebook, reads the folder and says that it writes now, without a click.

**One state.** What a tab may do is one value in `web/main.js` (`right`, changed only by `setRight`); the locks it
holds, what it tells the store, the message, Save and the retry follow from it. After an open and after each look at the
folder it is what the store says (`rightFromStore`).

| State | Lock | Store writes | Save | Goes on by itself |
|---|---|---|---|---|
| `none` (no notebook that is written) | no | no | nothing to save | no |
| `reading` (does not wait, as while hidden) | no | no | says why it does not save | when shown |
| `waiting` (another tab writes) | waits for it | no | says why | when the lock is free |
| `taking` (has the lock, reads the folder) | yes | not yet | says why | is at it |
| `failed` (the folder could not be listed) | given back | no | says nobody writes, and why | takes the lock again |
| `writing` | yes | yes | saves | |
| `paused` (this device's log cannot be read) | yes | no | reads the log first | looks again |

**Hidden tabs.** Only a visible tab waits for the lock, so a hidden one, which the browser may freeze, never takes the
notebook from the tab somebody looks at. A hidden or frozen tab that writes keeps its lock: its unsaved edits are in its
memory only, and the other tabs read until it is closed or discarded. Nothing is lost by the wait.

**The look before a save.** The page remembers size and date of each log file as it read or wrote it. A save writes the
new bytes beside the log (`createWritable`), looks at size and date again and lets them take the log's place (`close`).
If they differ, nothing is replaced: the folder's changed files are read and the store follows (`Store::follow_folder`).
The log is still this device's: the id stays. It is somebody else's: the store goes on under the spare id, and the
operations no file holds are written again at the end of the new log, with new numbers, the ids of their texts and what
they had seen, so no clash is reported. Only the file that is replaced is looked at. If just its date is new, the save
reads and compares that one file and goes on. The folder is listed only if the log really changed, and known assets are
not looked at then.

**If the log cannot be read** when the store has to follow (a cloud placeholder, an unreadable file, the folder gone),
nothing changes: edits pause as for any unreadable own log, what is not saved stays and is still to be saved. The page
tries the save again by itself, after 1 s and then twice as long each time up to a minute, only while the tab is
visible, and at once when it is shown again. A tab that opens the notebook or takes it over while the log cannot be read
keeps the lock, says so, and writes by itself once the log is back, under the same id. A file that could not be read is
never known: each look reads it again, also if size and date are the same. A take-over that cannot even list the folder
is tried again the same way; its lock is free meanwhile, and the tab says that nobody else writes. Operations the store
took out of the old log and could not write yet are kept by the store (`Store::owed`) and written with the next refresh
or edit that can. They do not wait for the log of a former id. A log that is gone or shorter is the store's rule above:
a new id, with all this session wrote. So a folder that comes back piece by piece, its `oxnote.json` before the log, can
cost an id, but no operation.

**A log folder that cannot be listed** when a notebook is opened is an error: nothing opens. Only a notebook without a
`log` folder is an empty one.

**A tab that opens while another saves** reads the log and the stored record at two moments. The page reads the record
before and after the log and takes both again if it changed, so the second tab never takes a log from before the save
for one that lacks operations.

**The lock and a running save.** A save holds its lock until it ended, also if the tab opens another notebook or takes
one over meanwhile. The browser asks before it closes a tab that saves.

**What is left.** From the answer to the last look to the end of `close()`, the API has no way to replace a file only if
it is unchanged: what another program writes then is lost. A log changed to the same size and date is not noticed. A tab
that is closed all the same during a save, or killed, loses its lock at once, while the browser may still put the file
in place: a tab that goes on right then can have read the old log, and what it saves before that late replacement is
overwritten until its next save, which finds the change.

**Without Web Locks** (an old browser, a page that is not served securely) every tab opens for writing and saves; only
the look keeps them apart, and the second to save goes on under a new id. That is the id the first one stored, if the
old one was given up for both: two tabs then write as one device, one after the other. What one deletes takes the
other's edits in it along without a report, since nobody can tell the two apart (see "What this cannot see").

## Deletes report every lost edit (M12-2)

For each item the conflict tracker keeps the newest write **per device**, not only the newest one, whatever was
overwritten since. Every write that a delete of another device took without having seen it is reported as `delete_won`,
once per device (its newest), in both orders.

A write to something in a page, section or section group counts for what it is in. What deletes took depends on the tree
at the end: a page can still move out of a deleted section (nothing is lost then), or into one (then it is lost with all
edits). The tracker works it out again only for what an operation hides, shows or writes while it is hidden; everything
is worked out after opening, after a deleted section or group, after one that moves into or out of what is deleted or is
made there, and after an operation with a `seen` whose seq is not after all applied ones of its device (a device id used
twice). The newest writes to the blocks of a page are looked for once after blocks left it, before an operation that is
not about blocks, at the end of a batch and before the page moves out of memory (M19-11); at once if the page is hidden.
The finished list (200) and the counts are kept, so reading the status copies them and does nothing else. Rules:

- An edit is lost to the **first** delete, in the common order, of its item or of anything that is in. It is reported on
  what that delete named, once, however many levels were deleted. What a deleted item was in is remembered as it was
  then. The edits of a block that is deleted from a page that is there are lost to that delete wherever the page goes
  later, and cost nothing after that.
- **A block that is brought back** (M12-14) has all its edits again, so what was lost to its delete is not lost any
  more: the entries and their count go away. For later deletes of its page the restore counts as a write.
- Not lost: an edit that one of the deletes up to that first one had seen (somebody removed it knowingly), and an edit
  of a device that had read that the item is gone. The second kind also does not take the place of an older edit that is
  lost, and it counts only for the deletes that device had read: if the page comes back and somebody else deletes it
  then, the edit is lost to that delete.
- One edit is lost once, to what came first in the common order: typing whose text was replaced is `text_replaced`,
  unless a delete that came before had already taken its page, which makes it `delete_won`. `overwritten` is no part of this: it names
  one field, a lost edit stands for everything its device wrote there, so one operation can be in both. Not on a deleted
  block (M12-14): what its delete took is not listed as overwritten or merged too, and what is overwritten or merged in
  it while it is deleted is not listed. A restore lists both again (`Overlaps`), at their place in the order. Until then
  the list can be shorter than 200 though more are counted: what was once dropped for the limit does not come back.
- The newest edit of a device stands for those before it. Where an operation knew the older ones but not the newest,
  they are all handled like the newest.
- Creates count (a new page in a deleted section). `update_page` with only `modified_ms`, and updates without a field,
  do not, in either order.
- A block that is created again on another page takes its edits along, also to a page that is gone: they are lost there,
  even if their device had read that delete, as with a page that moves into a deleted section. Out of a page that is
  gone, those its writer had not seen stay behind.

**The count** is exact beyond the 200 that are listed and the same in every order of arrival: each item, page or block
holds the pairs of field and devices that are counted, and a deleted block the devices whose edits it took. It counts
conflicts, not edits, and the summary says so ("3 conflicts with lost edits"): moving a page writes its section,
position and level in one operation, and each can be overwritten on its own; an edit can also be overwritten and lost to
the delete of its page. Counting operations would need every losing operation, or a mark on every kept write, and the
number would no longer fit the list.

**Replaced texts** are a kind of their own, `text_replaced` ("typing lost to a replaced text"): the winner is the
operation that replaced the text as a whole, the loser the newest update of each other device for the text before that
the replacement had not seen. Each block remembers the ids of its earlier texts with what replaced them, so an update
that arrives later finds its replacement. `delete_won` would name something that is still there, `overwritten` a field
that was replaced in full; here words are gone from a box that looks fine. Updates that wait or are damaged count like
others.

The snapshot carries the list and the count (since `SNAPSHOT_FORMAT` 11), so a store opened from one reports what a full
replay does. The folder format did not change for it. Reporting only: the merged notebook does not change.

## Edits in files that come late (M12-11)

A sync client can bring a later segment before an earlier one. `seen` names the highest seq that was read, so an edit
in the gap below it counted as known, and what was deleted or overwritten without having read it was lost without a
report. Now the operation also names the gap (`missing`, next to `seen`, only while there is one). An operation in it is
unknown to the writer, everything else up to `seen` is known: a file that never comes makes nothing after it unknown.

- **The newest write of a device does not stand for an unread one before it.** What somebody has not read is a whole
  segment or the end of one: whoever has read an operation has read all before it in that segment. So the tracker keeps
  the newest write of each device in each segment, from the start, and where segments begin
  (`ConflictTracker::note_segment`). Each device still counts once per conflict, with its newest lost edit.
- **Nothing is read again when a gap becomes known.** The first version cut the operations of a device at the gaps that
  were named, and a store that had read the late operations replayed the whole notebook, on the UI thread, for each new
  one. The price now is one more entry for each further segment in which a device wrote to the same item. A snapshot
  names the item once for all its writes, so opening costs the same for a device alone. Where several devices write the
  same pages in many segments (2,000 pages, 3 devices), the snapshot is 2 MB larger, opening it takes 1.5 ms longer on
  the load thread, preparing it 0.08 ms on the UI thread.
- **What the newest write still hides.** Within one segment a device can have read an older write and not the newest. If
  it then moves the block out of a deleted page, both count as left behind. Against an oracle that keeps every write, 7
  of 40,000 conflicts are not listed for such reasons (13 before segments counted), none is listed wrongly.
- **At most 16 ranges per device** are named (`MAX_MISSING`). A gap is a late file, of 4 MB if it is full, so more are
  rare. Beyond that the oldest gaps become one range from the first to the last of them. What was read between them
  then counts as unread: a delete or an overwrite of it is reported although nothing was lost, never the other way
  round.
- **Formats.** An older version ignores the field and reports as before, it loses nothing: the folder format did not change for it.
  Snapshots hold what writers had read and the writes in each segment: `SNAPSHOT_FORMAT` 16.

## A refresh reads only what is new (M12-13)

The desktop looks at the folder every 2 s, on its UI thread. A file has no version for 3 s after a change (coarse file
times), so while somebody wrote, each look read the last segment whole (up to 4 MB) to compare it with what was read
before. Now the two are apart (`Store::set_checks_apart`, set by the desktop after opening):

- **The refresh** reads what follows the bytes that were read, and one byte before it. A file that is shorter, or has
  no line end there, was replaced: everything is read again, as before. A file of the same length is not opened.
- **The check** (`Store::prepare_check`, `CheckJob::run`, `Store::finish_check`) reads and hashes the rest on a
  background thread, once the file has a version, so after about 3 s without a change. A file that never rests is
  compared at every fifth look all the same (`CHECK_RESTLESS`): only equal bytes need a version to be remembered, a
  difference counts at once. It takes up to about one full segment per look, the own log first; the next look goes on.
  If the bytes are others, or cannot be read, the next refresh reads the file whole, and the store is built from the
  logs again or says that the file cannot be read. The next look does not wait for a check that a slow share delays.
- Whatever compares the own log with the installation's record, takes the lock, or follows a failed append reads
  everything first, as before. So do opening, the command line and the tests, which have no second look.
- **Opening** compares the snapshot with the files and then reads only what follows; it read such a file twice.
- **In the browser** the page's own copy of the folder knows its versions, also after an own append
  (`Storage::append_to`): a refresh reads only files that changed, and nothing is left to check.

Limits, on the desktop:

- Another version **of the same length**, or one that is longer and has a line end at the same place, shows about 5 to 7 s
  after the file last changed, not at the next look. While a file changes at least every 3 s: after at most 5 looks and
  the one that reads it, about 12 s, plus the time a slow share takes to deliver the file. A look that falls into a
  stroke follows 0.2 s later, but where the last one took over 1 ms (a slow share, hundreds of segments) only if none
  came for 6 s, so that writing there is not stopped more often: about 30 s then.
- Until then edits are appended to it. If the version is whole they stay, and if it was another installation's, the id
  is given up as after any clash. If it is **damaged** (a line that cannot be read), every reader stops there: the edits
  of these seconds are in the file, but no device shows them, this one neither once it has noticed. Before the check
  was apart that was the time to the next look.
- While somebody writes without a pause the last segment is read every 10 s in the background.
- What such a longer version adds is shown before the check, on top of what was read before.
- Each pause in writing costs one read of the last segment (up to 4 MB) in the background, also on a network share.
- After a file that really was replaced, building from the logs still runs on the UI thread, as before.
- Opening within 3 s of the last edit reads the last segment once, on the thread that loads; before M12 nothing was
  compared.

Numbers (one machine, local disk, three builds in turns, median of three runs; bytes read in brackets):

| | Before M12 | M12 before this | Now |
|---|---|---|---|
| Refresh after an own stroke, last segment 3.7 MB | 8 us (0) | 420 us (3.6 MB) | 9 us (0) |
| The same, 1 MB | 12 us (0) | 124 us (1 MB) | 13 us (0) |
| The same, small | 9 us (0) | 24 us (50 KB) | 14 us (0) |
| 8 files of 1 MB delivered at once | 309 us (7 KB) | 839 us (7.8 MB) | 134 us (7 KB) |
| The look after that | 44 us (0) | 796 us (7.9 MB) | 49 us (0) |
| Idle refresh, small / 25 MB | 7 / 14 us (0) | 8 / 15 us (0) | 8 / 16 us (0) |
| Open from the snapshot, small / 25 MB | 57 / 96 us | 60 / 82 us | 55 / 79 us |
| Open within 3 s of an edit, last segment 3.7 MB | 0.1 ms (2 KB) | 1.6 ms (7.2 MB) | 1.0 ms (3.6 MB) |
| The check in the background, one full segment | | | 1.0 ms (3.8 MB) |
| Browser: refresh after an own stroke, 2 MB of log | | 180 us | 1 us |

## Tests

- Late files: `oxnote-store/tests/late_files.rs` (delete, title and replaced text over an edit that came late, a gap
  that stays, more gaps than are named, a store that learns of a gap from others and reads nothing again, the end of a
  segment that is late). The random histories of
  `lost_edits.rs` leave files out of a delivery, and their oracle keeps every write; `oxnote-editor/tests/m12_mixed.rs`
  runs everything of M12 on two to four machines at random (`MIXED_SECS` for a long run).
- One store test per naming style with ops only in the copy: they appear exactly once.
- Clash: two op sets with equal (device, seq), read in both orders and through a snapshot: equal state, one problem.
- Clone: copy the installation's files, write on both sides, sync both ways: the second to notice changes its id before
  its first write, all ops survive, both sides converge. Crash and restored backup likewise.
- Older folder restored, record not writable, a crash at every step of a switch, two notebooks open during a switch, two
  copies of one notebook, CLI and app one after the other, the web reopening a folder.
- Seeded random histories of two or three clones with crashes, restores and any delivery order (`OXNOTE_CLONE_SECS` for
  a long run): every op survives in every store, all converge, nobody writes under an id after reading a foreign op in
  it.
- The same with an open editor (`oxnote-editor/tests/clones_random.rs`): one to three machines type into an open box and
  add pages while any call can fail, appends land not at all, half or whole, segments are tiny, logs are away, and
  profiles and folders are restored. The oracle reads raw log lines: what was acknowledged appears exactly once in every
  store, all converge, none stays paused with a readable log, one undisturbed machine keeps one id.
- Deletes and replaced texts (`oxnote-store/tests/lost_edits.rs`): both orders for block, page, section and group,
  including the case where the deleting device wrote last; moves in and out of what is deleted, undo, waiting and
  damaged updates. Random histories of three devices are compared with an oracle that keeps every write
  (`OXNOTE_LOST_EDITS` for more rounds); live, fresh, from a snapshot and file by file all give one list.
- Checks apart (`oxnote-store/tests/checks_apart.rs`): the own log is damaged or replaced while the user writes, however
  the file is kept from resting; a file that cannot be read; an older version that comes back with its times. In the
  app (`oxnote-desktop/tests/automation.rs`): changes show while a check takes long, and right after a stroke. In
  `oxnote-store/tests/replaced.rs`: bytes read after an own edit and a delivery, each kind of
  replacement with and without a version, checks that an edit or another version overtook; half of the random histories
  there and in `m12_mixed.rs` run this way and equal a fresh replay after the check.
- The kept list (`oxnote-store/src/conflict.rs`): random operations of up to six devices, some with a device id used
  twice, on a list of 4; after each one the kept list is the one worked out anew and the one from a snapshot, and the
  counts are those of a list without a limit (`OXNOTE_KEPT_LIST` for more rounds).
- One writer on the web: `oxnote-store/tests/clones.rs` (`follow_folder`: unsaved operations, typing and segments move
  on, an unchanged log keeps its id, a host with locks writes only under them), `oxnote-web/src/notebook.rs`, and
  `web/test/tabs.js` in the browser on a real shared folder: two and three tabs, a clone's log before and during a
  save, no Web Locks, a copy, a new date alone, a tab opened during a save, hidden tabs, a take-over that fails, Save
  in a tab without the right to write, the log away in three ways at a save and in two at an open and a take-over, a
  log folder that cannot be listed, a save that throws, a save that runs while the tab opens or takes over another
  notebook or is closed, the files a save looks at with 300 assets. Each counts every operation in the folder.
- The replay fuzz target also reads copies.
