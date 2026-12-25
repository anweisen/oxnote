# M12 Sync follow-ups

Status: closed 2026-12-25. Goal: no edit is ever lost silently, also when sync clients or copied installations misbehave.

Result: conflict copies are read and deduplicated, cloned or restored installations switch device id before writing,
deleted blocks keep their id and content for restore, every lost edit (including late files and replaced texts) is
reported accurately, text uses the mark-free plain-string format with multi-range diffs and per-text ids, the web viewer
enforces one writer with Web Locks and saves or asks before dropping unsaved edits, and desktop refreshes stay fast by
moving segment hashes and asset checks off the UI thread (folder format 6, snapshot format 18).

Known limits (details in the specs):
- Clones and restores: a clone continuing an open or crashed session passes for own ops until both write and clash; a
  whole-machine restore (profile and folder together) shows only once newer ops sync in; replacing only other devices'
  logs while open stays unseen until reopen.
- Desktop background checks: a same-length replaced segment is noticed after it rests (5 to 7 s) or every fifth look
  while writing continues (~12 s, or ~30 s on a slow share); missing assets show with the first look (~2 s after
  opening), and an asset deleted while the notebook is open is noticed at the next open.
- Web viewer: external writes to the log between the pre-save look and `close()` (or keeping the same size and date) are
  overwritten; without Web Locks only the pre-save look separates tabs; a hanging save holds the next notebook up while
  the status names the notebook being saved.
- Merges and reporting: PDF documents are replaced as a whole (later wins, page annotations follow the restore rule);
  text typed into deleted styled words loses their style; beyond 16 missing ranges per device, gaps collapse to one
  range (over-reporting, never under-reporting).

Spec: [Sync follow-ups](../specs/2026-12-22-m12-sync-follow-ups-design.md).
Plan: [Sync follow-ups](../plans/2026-12-22-m12-sync-follow-ups.md).

### M12-1 Conflict copies of log segments and cloned device ids

Status: done (2026-12-24). Reading copies is implemented (2026-12-22, Task 1): any `<8 digits>*.jsonl` and any folder starting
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
cannot see". Re-reviewed.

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

Status: done (2026-12-24). Every edit that a concurrent delete took is reported (the newest of each other
device, in both orders, on the first delete that took it), also below deleted sections and groups; a page that moved out
of the deleted section lost nothing. Typing for a text that was replaced as a whole is the new kind `text_replaced`
("typing lost to a replaced text"). The list is in the snapshot (format 11), so it is the same live, opened again and
from a snapshot; folder format stays 4, merges are unchanged. Checked with 30,000 random histories of three devices
against an oracle. Rules: spec, "Deletes report every lost edit".

First fix round (2026-12-24): reading the status copies a finished list instead of working it out: about 1 us with 200
as with 5,000 lost edits, also after deletes and moves (5,000 unchanged took 480 us before). An edit on a page that comes
back and is deleted again is reported, one lost edit is listed once, blocks made again on a deleted page are covered,
and the summary counts lost edits apart from merged ones. The web reads the status after a stroke instead of with every
move of it.

Second fix round (2026-12-24, after a re-review without blockers): the count is exact beyond 200 and in every order (300
blocks edited twice and deleted counted 600 in one order), the live list is worked out anew after a device id used twice
and after a section or group made in a deleted one, and the summary says "N conflicts with lost edits", because it counts
conflicts, not edits. A random test compares the kept list with one worked out anew after every operation. Nothing got
slower.

Problem: a delete reports `delete_won` only against the newest write to the deleted item, so a write of the deleting
device itself can hide another device's concurrent edit (edit-first order only; the delete-first order reports it).
Edits under a concurrently deleted section or section group are not reported at all.

Text typed into a text block that another device replaced as a whole at the same time is not reported either (found with
M12-9). It stays in the log and is shown nowhere: an update applies only to the text it was made for. The editor
replaces a text as a whole only if it holds something other than paragraphs or if its document does not load.

Expected: a delete is reported against every concurrent write of another device (newest per device), in both orders,
for blocks, pages, sections and section groups. A text that was replaced as a whole is reported against every update
that another device made for the text before and that the replacement did not know of, in both orders. Reporting only;
the merge result does not change.

Verify: store tests for both orders per level, including the case where the deleting device wrote last.
For the text: two devices have a text block "hello world". A types "hello brave world", B replaces the content by "quite
another text" (`update_block`) without having A's edit. Both show "quite another text", in both orders of the clocks,
and one conflict is reported that names the block and A. Today none is; the text part is
`typing_in_a_text_does_not_go_into_the_one_that_replaced_it` in `tests/text_merge.rs`.

### M12-3 Two text changes in one commit are written as one

Status: done (2026-12-24; from the M12-1 review, 2026-12-22; older than M12). The store compares the
old and the new text (`text/diff.rs`) and writes several ranges; the format is unchanged. How, and what is still written
again: "What stays between changes" and "What stays imperfect" in `specs/2026-12-23-m12-text-format-design.md`.

- Both ends of a 200 KB paragraph changed: 0.64 -> 0.11 ms, the operation 266,822 -> 147 bytes, reading it 1.22 ->
  0.01 ms. On the web 3.5 -> 2.5 ms. Typing in one place, restyling, refresh and opening take as long as before.
- Fix rounds 1 and 2 (2026-12-24): a commit has a budget for the time that ranges take beside one replacement per
  paragraph (`diff::Budget`). Without it, a word replaced all over a 200 KB paragraph took up to 150 ms instead of 0.8,
  a letter each 270 bytes in 1 MB 24 instead of 8, and opening and typing after it were slower too.
- Slower, once per commit (ms; web = wasm in Node):

  | Commit | Before | After | Web before | Web after |
  |---|---|---|---|---|
  | ten places in 1 KB | 0.006 | 0.022 | | |
  | 10 KB pasted and both ends changed in 1 KB | 0.020 | 0.026 | | |
  | another text of 1, 16, 200 KB | 0.006, 0.029, 0.36 | 0.014, 0.044, 0.52 | | |
  | each e to E in 0.5, 4, 16 KB | 0.013, 0.025, 0.070 | 0.026, 0.080, 0.118 | 0.04, 0.10, 0.31 | 0.09, 0.23, 0.44 |
  | the same in 60, 200 KB | 0.25, 0.80 | 0.29, 0.94 | 1.10, 3.54 | 1.30, 4.08 |
  | the same in 20 and 400 paragraphs of 500 bytes | 0.12, 2.71 | 0.17, 2.93 | 6.2 (400) | 6.7 (400) |
  | a letter each 270 bytes in 75 paragraphs of 2,700 bytes | | | 3.90 | 4.07 |
  | a word or letter each 600 to 1,500 bytes in one paragraph of 200 KB | 0.85 to 0.87 | 1.02 to 1.14 | | |
  | the same in one paragraph of 1 MB | 5.1 to 5.2 | 5.8 to 6.6 | | |

Problem: the editor commits a text box when typing pauses. Changes at its start and its end in one commit are written as
one replacement of everything between them. When two devices do that at the same time, the merged text holds the
unchanged middle twice.

Expected: a commit writes only the characters that changed, as several ranges, so that unchanged text is never deleted
and inserted again.

Verify: a store test with two devices that each change the start and the end of one block: the middle appears once. The
size of a text operation does not grow with the unchanged text.

### M12-4 Two browser tabs saving one folder overwrite each other

Status: done (2026-12-24; from the M12-1 review, older than M12). Rules and limits:
`docs/superpowers/specs/2026-12-22-m12-sync-follow-ups-design.md` (Web: one writer).

- One tab writes a notebook as this browser's device (Web Locks). Another one opens it read-only with the desktop's
  words and goes on by itself, with what the first one saved, once that closes or opens another notebook.
- A save looks at size and date of the log right before it replaces it. A changed log is read first; if it is somebody
  else's, the tab goes on under a new id and takes what it had not saved along (`Store::follow_folder`). A log with only
  a new date is compared and the save goes on.
- If the folder or the log cannot be read then, edits pause, what is not saved stays, and the save is tried again. A tab
  that opens or takes over a notebook whose log cannot be read goes on by itself, with its id, once it can.
- What a tab may do is one state in `web/main.js`; Save in a tab that only reads writes nothing and says why.
- (2026-12-25) An id that another tab gave up stays given up, also one that only this notebook has: it came back with the
  next save, and the tab went on writing as an id that somebody else writes as. What was in the browser's storage when
  this tab last read or stored it, and is gone now, was given up; an id that never was in it is still to be stored.
- (2026-12-25) After a refresh that failed, the unreadable logs of other devices stay listed. A folder picked while
  another one is still read wins: the first is given up with its files and locks.
- Left: what another program writes to the log between that look and the end of `close()` is lost. A tab without Web
  Locks has only the look.
- Measured (Chromium, interleaved with the version before, both orders, medians): save of a 1 MB log 11.9 to 10.2 ms, of
  a 50 MB log 21.2 to 18.6 ms, longest task in it 0.8 and 1.8 to 1.7 ms; opening 29 and 191 to 182 ms; strokes, typing
  and memory unchanged. With 2,000 assets a save of a small log whose date is new takes
  9.0 to 11.9 ms, of a log that somebody else continued 142 ms.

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

Status: done (2026-12-24; from the second re-review of M19-2, older than M12). An erased stroke keeps its place in
its ink block and comes back there, also in a layer that undo made again, and a new stroke is above all that may come
back; rules and storage: [store design](../specs/2026-12-04-m2-store-design.md) (conflict rules). New op
`take_stroke_order` (160 bytes for each layer made again; gone since M12-14), snapshot format 14. Tests, both named
`stroke_order.rs`: in `oxnote-store` the reproduction and random histories of three devices against a plain list of all
strokes (1,500 seeds run), in `oxnote-editor` two editors at random with layers deleted and made again (3,000 seeds
run); the chaos test of `undo_perf` compares the stroke order of every history. Against the version before, at 800 and
20,000 strokes: drawing the same; a single erase and its undo and redo 4 to 48 % less at 800, 21 to 90 % at 20,000 (undo
65 to 85 → 10 to 12 µs); undoing 200 scattered erases at once 16 → 1.0 ms; undoing a lasso over every third stroke of
half the page 434 → 8 ms; snapshots 11 to 56 % less to write, 20 to 32 % to load. More: undo beside a neighbour that
another device erased 6 → 18 µs at 20,000 (it went to the end before, the wrong place); memory 9 % for a page with 2,000
erased strokes beside 20,000, 16 % with 20,000.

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

Status: done (2026-12-23; from M19-8, the first two problems are older); follow-ups in M12-8. Format, rules, comparison
with others, numbers and tests: [text format](../specs/2026-12-23-m12-text-format-design.md).

Before, a paragraph ended with a `\n` whose Yrs mark `p` held its fields, and a run's style was the mark `s` on its
characters. Three problems came from that:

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

Now a text document is one plain string: a paragraph begins with a start (id and fields) and ends with a fence, styles
are marks between the characters, and Yrs formatting is not used. A deleted line takes its marks along, a start is there
as a whole or not at all, and what a document shows depends on its text alone. Folder format 3 and snapshot format 9;
folders of format 2 are refused with a message.

Of 1,500 random merges of two devices, none loses or doubles text (332 characters doubled before) or gives a paragraph
a wrong id or field (286 merges before). A wrong style is in 206 merges, before in 168: text typed into words that the
other device deletes no longer finds their style. Wrong styles that no deletion or restyle beside them explains are in
42 instead of 97.

Nearly every case of `text_bench` is faster than before, none by more than 6 us slower (early commits in a small box,
see the spec): 2,000 formatted paragraphs made bold 1,025 -> 87 ms the
first time and 1,059 -> 9.1 ms later (the first time is not linear, as it cuts every paragraph into runs), a key in a
paragraph of 200 KB 0.94 -> 0.07 ms, the first commit after opening those 2,000 paragraphs 23 -> 4.5 ms in the store, an
update from another device after 3,000 removed lines 0.50 -> 0.09 ms. The full tables are in the spec.

### M12-8 Text updates out of order, half applied, and imports with repeated ids

Status: done (2026-12-23, from the re-review of M12-7).

- **Yrs can stay behind after updates out of order**: done 2026-12-23. Of 20,000 random histories of plain Yrs documents
  8 to 909 miss text, depending on their size, none if each client's updates come in order. Cause: of a chain of blocks
  that wait for each other, Yrs only notes what the last one waits for, so it does not try again when the one that was
  missing comes (0.28.2, the latest release). A notebook with all its segments never showed this, live or reopened, as
  the logs are applied in the order in which they were written. While a segment was missing, an open text box or a log
  with text that a box brought along could show less than is there; nothing was lost. The store now keeps an update back
  until all is there that it builds on. A key next to 1,000 updates that wait takes 0.01 ms (3 to 15 before), opening
  such a page 1.4 to 5 ms (4 to 14), and a damaged update among them costs nothing (up to twice the time before).
- **An update that Yrs applies only in part** (damaged bytes that still decode): done 2026-12-23. It stayed in the
  document half applied, and typing could then double the own paragraph. The document now goes back to what it was
  before it, as for one that panics; sound updates cost nothing for it. One that would fail only once a missing update
  comes is left out at once, so it takes no sound text along.
- **An undo step that does nothing**, in an imported text that repeats a paragraph id, after an edit from another
  device: done 2026-12-23. The first update gave the paragraph another id than the box had, and undo leaves alone what
  is not as it left it. The ids are now made different when a block is written, so the log holds them and all devices
  have the same. Blocks written before keep the old behaviour (the importer has always given each paragraph its own
  id).

Snapshot format 10 (one step with M12-9): replay leaves out updates that a snapshot of before can hold in part.

Expected: once all segments are there, an open notebook shows the same text as a reopened one, whatever the order in
which they came; no update stays half applied. Random store tests with segments out of order show it.

### M12-9 Typed text lands in the text that replaced its own

Status: done (2026-12-23; found while M12-8 was made, older than that). Rules:
[text format](../specs/2026-12-23-m12-text-format-design.md), "Which text an update is for".

- Seed 2616 of `edits_with_a_kept_writer_are_what_the_log_says`: a paragraph got level 1 that nobody typed there. Device
  0 types, replaces the block as a whole and types again. It kept its Yrs client id and began at number 0 again, so an
  update that device 1 had made for the old text, which waited, found its place in the new one.
- Also without any reuse of a client id: the text that replaced one in which nobody had typed was built with the same
  client id and numbers, so concurrent typing for the old one went into it.

Now each text has a random id in the log, updates name it and apply to no other, and a writer never uses a number twice
in a text. Folder format 4 and snapshot format 10: folders of format 3 are refused, test notebooks have to be imported
again.

### M12-10 A section made in a deleted group can land at the top

Status: done (2026-12-24, found while M12-2 was made; older than M12). A missing parent is never a cycle, however
few entries there are; snapshot format 12, as older snapshots can hold the section at the top. Tests in
`oxnote-store/tests/lost_edits.rs`: a section and a group made in the only group while that is deleted, in both orders,
and the random histories (3,000 seeds), in which every entry can be deleted now.

Problem: one device deletes a group, another makes a section in it at the same time. The section is hidden with the group
as long as the notebook has another group or section. If it has none, the section shows at the top: `State::would_cycle`
gives up after one step more than there are entries, which is one step here, and takes the missing group for a cycle. The same
goes for a group made there. All devices agree on it, nothing is lost.

Expected: the section is hidden with its group whatever else the notebook has, and the edit is reported as lost to the
delete.

Verify: a store test with a notebook of one group: A deletes the group, B makes a section in it without knowing that. In
both orders the notebook shows no section and the status lists one `delete_won` on the group. The random test in
`oxnote-store/tests/lost_edits.rs` passes without its section that is never deleted (`kept`).

### M12-11 An edit in a file that came late is lost without a report

Status: done (2026-12-24, from the final M12 check). An operation names what its writer had not read
below `seen` (new optional field `missing`), so only edits in such a gap are reported, also if the file never comes; at
most 16 ranges per device, beyond that too much is reported, never too little. A device that has everything reads
nothing again when another one names a gap. Snapshot format 16, folder format unchanged. Rules: spec, "Edits in files
that come late".

Problem: `seen` names the highest seq that was read. If a sync client brings a later segment first, a delete, an
overwrite or a replaced text made in between counted as made with knowledge of the edits in the missing one: they were
gone on all devices, and all said "in sync". Older than M12.

Verify: `oxnote-store/tests/late_files.rs`; the random histories of `lost_edits.rs` deliver files out of order and
compare with an oracle that keeps every write; `oxnote-editor/tests/m12_mixed.rs` (28 of 232,675 rounds lost a stroke
without a report before, now 0 of 229,127).

### M12-12 Unsaved edits are lost when the id was given up while the log cannot be read

Status: done (2026-12-24, from the final M12 check). A log that cannot be read pauses edits before the
store asks whether its id is still remembered. Rules: spec, "An id given up elsewhere".

Problem: another tab, or another open notebook on the desktop, finds a clone and gives the device id up. A store that
has the log open and cannot read it at that moment took the new id at once, without the operations of the old log: they
left the screen, and what a tab had not saved was gone for good, without a message.

Verify: `oxnote-store/tests/clones.rs` (`an_id_given_up_elsewhere_...`); `oxnote-web/tests/tabs_random.rs`, which fails for
each lost edit, except one that was, without Web Locks, deleted under the id it was made with; `web/test/tabs.js`
(`givenUpWhileAway`).

### M12-13 Each look at the folder reads the whole last segment while somebody writes

Status: done (2026-12-24, from the final M12 check). A refresh on the UI thread reads only what is
new; the comparison of the rest runs in the background once the file rests, and every fifth look if it never does, so
that edits do not go behind a damaged line for longer than about 12 s. In the browser a refresh reads only files
that changed. Rules, limits and numbers: spec, "A refresh reads only what is new".

Problem: since M12 a refresh within 3 s of a change read and hashed the last segment from the start, every 2 s on the
UI thread: 0.4 ms for a nearly full one on a local disk, up to 4 MB over a network share. Before M12 it asked only for
the length.

Verify: `oxnote-store/tests/checks_apart.rs`, `oxnote-store/tests/replaced.rs` (`OXNOTE_REPLAY_SECS`), `m12_mixed.rs`.

### M12-14 A layer or page that two devices delete and both bring back is there twice

Status: done (2026-12-25; found in the random tests of M18-5, older than that). A deleted block keeps its id and
its content out of sight, every operation still reaches it there, and undo shows it again (`restore_block`) instead of
making a copy. So it is there once, with the strokes, moves and typing of all devices. How often a block was deleted and
restored (`turn` in the log) decides whether it is there, in any order of the files. Rules: store design, "A deleted
block is hidden". `take_stroke_order` and the kept stroke orders (M12-6) and two limits of M18-5 (an erase or a move
that names a deleted layer) are gone. What was reported as lost to a delete is not reported any more once the block is
back. Folder format 6 (folders of format 5 are refused, test notebooks have to be imported again), snapshot format 18.
Since the review (2026-12-25): a write to a deleted layer for strokes that were moved out of it, a revive too, reaches
them where they are, one to a block that is no layer changes nothing; an edit that the delete of its block took is
listed once; empty trash pages do not stay in memory. The same holds for a layer that is only made after its delete (the
log of the first create came late), and an erase that names a deleted layer is not listed as lost for a stroke that it
took where that is by now.

Numbers against b3b0097, medians: undo of a layer of 20,000 strokes 56 → 0.2 ms, redo 22 → 0.1 ms, and the undo writes
0.1 KB to the log instead of all strokes (10 times delete, undo, redo, undo: 349 MB → 5 KB, opening from the logs 2.5 →
0.12 s); 2,000 blocks: delete 2.4 → 2.3, undo 3.1 → 2.3, redo 1.8 → 1.7 ms. Drawing, erasing and dropping moved ink
as before.

Limit: PDF documents are replaced as a whole, the later one wins, as before; what is on their pages follows the new
rule.

Problem: undo of a deletion made the block again under a new id, as a deleted id never came back. If two devices deleted
the same ink layer, PDF page or picture without knowing of each other and both undid it, the page had it twice, with
every stroke in both. Nothing was reported.

Expected: it is there once on every device, with the strokes and edits of both, at its place in the order.

Verify: `oxnote-store/tests/restore.rs`, `oxnote-editor/tests/deleted_twice.rs` (layer, PDF page with ink, picture, text
box; two and three devices, every order of the logs, late files, conflict copies, restarts); random: `moved_ink.rs` and
`m12_mixed.rs` with every device deleting layers, `stroke_order.rs`, `lost_edits.rs`, `convergence.rs`.
Times: `--example delete_bench`.

### M12-15 A text box deleted while it is open takes typing that is lost

Status: done (2026-12-24, found in the review of M18-6 by a random test that also deletes boxes; the apps send Delete to
an open box, so no way for a user to get there is known).

`Editor::delete_selection` left the box open: it stayed on the page, and whatever was typed after the last pause was
dropped without a report. Now it writes and closes the box first, and undo brings it back with all of its text.

### M12-16 An installation takes a new device id though nobody else wrote

Status: done (2026-12-25): the test was wrong, the new id is needed. In all failing rounds a machine had its folder
restored without its profile and gave the numbers after it out again. Then later segments from before the restore came
back through the server, without the one that shows the clash: the log had a gap or held half of each version. The test
took that for a log nobody else wrote. It now keeps its own books of the numbers given to two operations; 530,000 random
rounds find no needless id (before: about one in 35,000).

### M12-17 Findings of a second review of storage and sync

Status: done (2026-12-25, review of M12-1 to M12-13 by another provider; none of them seen by a user).

- Done (2026-12-25): an append on disk left the old file version noted, so a replaced file of the right length and that
  very time would be missed. The version is unknown now until the next look. The check of the own segment after a pause in
  writing stays, as file times are too coarse to spare it: 0.25 ms for 0.9 MB on a background thread.
- Done (2026-12-25): an undo or redo that failed counted as done when a clone had written under the same numbers. Once
  the store has moved to another id, only the very lines of the failed write that were actually read (within
  `seg.offset`) count, in its file or in a conflict copy.
- Done (2026-12-25): a replay from the logs missed a lost edit when a second segment of a device began inside what was
  applied already. It reads all segments first then, as for logs out of order. Without such a clash an open costs the
  same (48,000 strokes of 3 devices: 199 and 200 ms).
- Done (2026-12-25): a look at the folder that brings nothing cost the editor time that grew with the page and the PDFs
  of the notebook. The store notes the open page only when it is about to change it (`Store::watch_page`): 0.5 to 0.8 us
  on every page, was 75 us with 2,000 blocks and 0.9 ms with 20,000 blocks and 20 PDFs of 1,000 pages.
- Done (2026-12-25): operations of a tab that had to be written again under a new id were written twice when that write
  reached the log, failed all the same, and the id changed once more. Every id they were tried under is searched now.
- Done (2026-12-25): the sync status asked the folder for the length of every asset, on the desktop on the thread that
  draws and every 2 s while a problem showed. The background job of each look does that now, once for an asset that is
  there (pruned across replays so newly arrived missing assets are still checked); a missing one is looked for again
  every 2 s. What is missing shows with the first look, 2 s after opening.
- Done (2026-12-25): web, an id that another tab gave up was written again when the browser could not store it at the
  open or at the last save. Whether it was given up follows from what the page was given or stored last, in one place.
- No bug (2026-12-25): a pen on a folder that another tab writes says why nothing is drawn, and Insert works after a
  tab has taken over. Such a notebook is `editable`, only OneNote files are not; the browser test checks both now.

### M12-18 The web viewer drops unsaved edits when another notebook opens

Status: done (2026-12-25, found in M18-7, older than that). Before another notebook opens, or the same one again, what
is not saved is written into the folder of the open one, also typed text, a stroke in progress and a save that runs. If
that fails, or the notebook was opened without a folder to save into, the user decides; with "no" it stays open with its
edits. The browser asks before it closes or reloads the tab while something is not saved, and only then. With nothing to
save an open costs what it did (48,000 strokes: 492 ms before, 439 ms after, on a busy machine; the look takes 0.4 us).
Limit: a save that hangs, say on a network drive that does not answer, holds the next notebook up until it ends; the
status names the notebook that is being saved.

Problem: opening another notebook, closing or reloading the tab lost every edit since the last save without a word.
