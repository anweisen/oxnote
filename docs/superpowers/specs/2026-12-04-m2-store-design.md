# M2: storage format and store crate

Status: decided and implemented in `crates/oxnote-store` (2026-12-04). Milestone M2 ("Storage format decision").

## Decision: own format

The rule in `AGENTS.md`: native or hybrid `.one` storage only if write experiments pass on 3 real notebooks without
repair prompts or data loss, else an own format. They cannot pass today, independent of the notebooks still untested:

- The only open `.one` writer (OfficeIMO.OneNote) crashes OneNote on tables, loses image + ink pages, breaks existing
  notebooks on re-save (OneNote discards its TOC) and refuses to re-save a real notebook because it cannot reproduce
  ink. It also cannot read what current OneNote writes. See `docs/research/onenote-write-experiments.md`.
- An own `.one` writer would mean implementing MS-ONESTORE writing (revision store, transactions, CRCs, object
  spaces) plus the FSSHTTPB packaging OneDrive uses, which is not under the Open Specifications Promise. Out of
  proportion for a storage format, and OneNote has no concept for oxnote's PDF documents or anchors anyway.
- Microsoft Graph cannot create ink, so even an online round trip loses handwriting.

So: oxnote stores notebooks in its own folder format. `.one` stays an import source (`oxnote-import-one`). A way back
to OneNote, if ever wanted, is an export feature with its own writer whose every feature passes the harness against
real OneNote first.

## Requirements

- Safe inside any synced folder (OneDrive, iCloud Drive, Nextcloud, Syncthing, network share): no file is written by
  more than one device, no file is ever modified after another device may have read it except by appending, no lock
  files, so a sync client never has to merge or produce conflict copies.
- Concurrent edits on several devices converge once all files arrived, in any arrival order, without a server.
- Tolerates partially synced folders: a log whose tail is still uploading (torn last line), an asset whose bytes have
  not arrived, a segment that is missing.
- Imports of large real notebooks (1.7 GB, 100k ink objects) work.
- Works on the web target: no direct `std::fs` in the core logic.
- The operation vocabulary is semantic (on the stable uuids the model already has), so M6 can move the merge onto
  Automerge or Loro without changing what the UI emits.

## Folder layout

```
<name>.oxnote/
  oxnote.json                       {"format":9,"notebook":"<uuid>"}; written once at creation, never changed
  log/<device>/<segment>.jsonl      operations of one device; segment = 8-digit counter, 00000000.jsonl first
  assets/<h0h1>/<sha256 hex>        immutable asset bytes, named by content hash (first 2 hex digits as subfolder)
```

- `<device>` is a uuid kept outside the notebook (per installation, e.g. the CLI's config directory), so a copied
  notebook folder never makes two devices share a log. A copied installation takes a new one (M12).
- A device appends only to its newest segment. When a segment exceeds 4 MiB it starts the next one; older segments are
  never touched again, so sync clients upload small files. An edit is one line and so in one segment, however large
  it is. If its newest segment ends in a torn line of an earlier session (crash mid-write), the device starts a new
  segment instead of appending to it; the next segment is never a file that holds something already.
- Conflict copies (M12): a sync client that keeps two versions of a file adds something to its name
  (`00000003 (1).jsonl`, `00000003-<host>.jsonl`, `00000003.sync-conflict-<date>.jsonl`, `... (conflicted copy ...)`).
  Every file in a log folder whose name starts with 8 digits and ends in `.jsonl` is a segment to read, and a folder in
  `log/` whose name starts with a device id belongs to that device. Only the plain names are ever written; a copy of a
  device's own log counts for its next seq and segment number (99999999 does not: nothing can follow it). A copy that
  ends inside a line which another version of the segment holds whole is not reported. When a copy goes away while the
  originals stay, the running store replays the files that are left.
- Replaced segments (M12): a sync client may also put another version under a name that was already read, in any order
  with the copy it makes. See "Loading and applying": the files decide, never what was read before.
- Assets are written to `log/<device>/<hex>.tmp` (the device's own folder) and renamed into `assets/`;
  readers ignore names that are not 64 hex digits. Writing an existing hash is a no-op.
- No snapshots or other caches in the folder: a `snapshots/` folder (written by early M2 builds) is ignored.
- Unknown files and folders are ignored (sync clients add their own).
- Cloud placeholders (M6): iCloud Drive leaves `.<name>.icloud` where a file is not downloaded yet. In `log/<device>/`,
  `.<segment>.icloud` (segment = 8 digits + `.jsonl`, or a copy's name) with no `<segment>` next to it stands for that
  segment; in `assets/<h0h1>/`, `.<64 hex>.icloud` likewise for the asset. They are never read or written, only reported
  (warning and sync status; a placeholder in this device's own log pauses edits); once the real file is there the
  placeholder is ignored. Other dot files stay ignored. A file that exists but cannot be read (any I/O error but not
  found) is skipped the same way and read again on the next refresh; only `oxnote.json` fails the open. Rules:
  `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md`.

## Operation log

One JSON object per line:

```json
{"seq":12,"clock":40,"time":1764845000000,"op":{"type":"create_page", ...}}
```

- `seq`: per-device counter starting at 1, contiguous across segments. Op id = (device, seq).
- `clock`: Lamport clock: one more than the largest clock this device had seen (own or remote) when it wrote the op.
- `text` (M12-9): the id of the text that the op writes as a whole, for `create_block` and `update_block` with text
  content that can merge. A `text_update` names it. It counts for the content hash below.
- `more` (optional, M20-9, folder format 8): the other operations of the same step, `[{"text"?, "turn"?, "op"}, ...]`,
  applied in order right after `op`. See "Steps of several operations".
- `time`: wall clock in ms, informational only (never used for ordering).
- `seen` (optional, M6): `{"<device>": seq, ...}`, the highest seq the writer had applied from each other device.
  Written on the first op of an `apply` batch when it differs from the last `seen` this device wrote (so once after a
  refresh that brought ops, and `{}` on a device's first batch); absent otherwise and in logs written before M6. The
  `seen` for an op is the latest one its device wrote at or before its seq. Readers that do not know it ignore it, so
  the format stays 1. It is only used for the conflict report below, never for ordering or merging.
- `missing` (optional, only with `seen`, M12-11): `{"<device>": [[first, last], ...], ...}`, what the writer had not
  read below the seq that `seen` names, because a file came late. At most 16 ranges for each device; if there are more,
  the oldest are one range that also covers what was read between them. Rules:
  `2026-12-22-m12-sync-follow-ups-design.md`, "Edits in files that come late".
- Total order of all ops: (`clock`, `device`, `seq`, content hash). The hash (SHA-256 of the line as the reader would
  write it: field order, white space and unknown fields do not count) matters only for different ops with one key and is
  computed only for those. Every device replays all ops it has in this order, so equal op
  sets give equal state. That makes the whole log a deterministic last-writer-wins CRDT: no op needs to commute.
- A line whose last byte before its line end is 0x18 (CAN) is void: a write was cut off there, and the next one made it
  so. Every reader counts its bytes as read and takes nothing from it, without a report. JSON never holds this byte raw
  (M20).
- A line that does not parse is skipped with a warning when it is the last line of a segment (upload in progress);
  anywhere else it is an error for that segment, whose remaining ops are skipped with a warning (the rest of the
  notebook still loads). The last line counts as incomplete whether or not it ends in a newline, and is read again on
  the next refresh.
- A line whose envelope (`seq`, `clock`, `time`) parses but whose `op` does not (an op type from a newer version) is
  skipped with a warning; its `seq` still counts as seen. The same if one in `more` does not: none of the step counts.
  A text update that cannot be decoded is such an op too, so that the rest of its step does not count without it; a
  store refuses to write one. What was skipped is remembered with the segment, also in the snapshot: it is a warning at
  every start and one sync problem for its device, until the log is repaired. It does not pause edits, also not in this
  device's own log.
- A gap in a device's `seq` (missing segment) is a warning; ops after it are still applied.
- A `(device, seq)` read twice with equal content counts once. Different content is a device id clash (two
  installations sharing a device id): all of these ops apply, in the total order, and the sync status and warnings name
  the device (M12).
- Conflict report (M6, `crates/oxnote-store/src/conflict.rs`, shown by `Store::sync_status`): during replay, before
  an op applies, the store checks it against the last writer of what it touches. Op B did not know an earlier op A
  of another device if B's `seen` has no entry for A's device or one below A's seq, or its `missing` has A's seq; without
  any `seen` for B, only if
  `B.clock <= A.clock` (otherwise unknown, not reported). Kinds: `overwritten` (an `update_*`, `set_notebook` or
  `set_page_background` field, named as in the op JSON, whose value came from a concurrent op; one per field;
  bookkeeping timestamps such as `update_page.modified_ms` and creates are not tracked),
  `delete_won` (per other device the newest write to an item, or to anything in it, that its delete did not know;
  the winner is the delete), `text_merged` (a `text_update` on a block whose previous
  `text_update` was concurrent), `text_replaced` (a `text_update` for a text that a concurrent op replaced as a whole;
  the winner is the replacement). Item = the id the op names (the notebook id for `set_notebook`); otherwise the winner
  is the later op in total order. Repeats of one kind, item and field between the same two devices are one entry, the
  newest. The newest 200 are kept plus a total count; a full replay starts over. Snapshots carry the last writers, the
  `seen` maps and the list. Rules for deletes: `2026-12-22-m12-sync-follow-ups-design.md`.
- An op that would not read back the same (NaN or infinite numbers outside ink points, which JSON cannot hold) is
  refused by `apply`.

### Compact strokes

Ink dominates real notebooks (an ink-heavy 540 MB OneNote section is 180k strokes), so a stroke's points are not a
JSON object per point but one string per stroke. Everything else in a block or stroke (`id`, `tool`, `color`,
`width`, `fit_to_curve` (M15, set for our own strokes too since M18-8) and `flat_ends` (M18-10, folder format 9), both
written only when true and read as
false when absent) is the core model's JSON;
inline ink in text and table cells uses the same form, in log lines and snapshots.

```json
{"id":"...","tool":"pen","color":{"r":0,"g":0,"b":0,"a":255},"width":1.417323,"points":"AHG0AwAAAB0NHQ..."}
```

Fixed-point grid (`oxnote_core::ink::quant`), one integer step count per value:

| Channel | Step | Range (clamped) | Why |
|---|---|---|---|
| `x`, `y` | 1/256 pt = 0.0014 mm | +-2^23 pt (about 3 km) | OneNote stores 0.01 mm (0.028 pt, 20x coarser); the finest pen digitizers report about 0.005 mm |
| `pressure` | 1/16384 | 0..=1 | pens report at most 8192 levels |
| `width_factor` | 1/32768 | 0..=4 | exactly represents the measured response at every pressure step |
| `tilt` | 1/4096 rad = 0.014 degrees | 0..=pi/2 | digitizers report tilt in whole degrees |
| `azimuth` | 1/4096 rad | -2pi..=2pi | same; both 0..2pi and -pi..pi conventions fit |
| `t_ms` | 1 ms | u32 | already an integer |

Steps are powers of two, so a value on the grid is exact in `f32` and snapping twice changes nothing. NaN becomes 0.
Ink is kept on this grid in the model itself: `InkPoint::canonical` (and `Stroke`/`InkContent::canonicalize`,
`BlockContent::canonicalize_ink`) is applied by the OneNote importer and by `Store::apply` on every op it records
(`Op::canonicalize_ink`), so the store reads back exactly what was applied and `import == store reopen` holds with
plain equality.

String layout, before base64url (RFC 4648 section 5, no padding, so nothing needs escaping in JSON, file names or
URLs):

1. one flags byte: 2 bits per optional channel, from the low bits: pressure, tilt, azimuth, `t_ms`. `0` = on no
   point, `1` = on every point, `2` = on some points, `3` is invalid.
2. point count `n` as varint.
3. `x` of all points, then `y` of all points: each the zigzag varint of the difference to the previous point's step
   count (the first to 0).
4. per optional channel in flag order: for mode `2` a presence bitmap of `ceil(n/8)` bytes (bit `i % 8` of byte
   `i / 8` = point `i`), then the deltas of the points that have it, as in 3.

The optional `width_factor` channel (M15-6) multiplies the nominal diameter. Its first byte is mode 1 or 2,
followed by the same optional bitmap and delta encoding as above. It uses the point count from the base string.
Omit factors equal to the frozen response for the point, and omit the channel when no factors remain.
The maximum rounding error in range is 1/65536.
When factors are present, raw snapshot and tile bytes prefix the base encoding with 0x03 (invalid legacy
flags) and append the channel. This makes truncation just before that channel detectable. In format-1
logs the channel is a separate base64url string on the stroke, alongside `points`, because old readers reject
trailing bytes in `points`. They ignore the new field and draw using their pressure response.
Older versions drop the factor when they rewrite a stroke, for example when splitting it with the eraser.
New readers use the stored factor where present. For unresolved points they use the frozen legacy response `0.25 + 1.5 p`
or nominal width when pressure is absent. A future pen response changes only newly captured ink.

Varints are LEB128 (at most 10 bytes). Decoding is strict, so a decoded string always encodes back to itself: no
overlong varints, no step outside the grid range, no flags for `n = 0`, no mode `2` with all or no bits set, no stray
bitmap or base64 bits, no trailing bytes. A string that fails is a parse error of its op, which is skipped with a
warning like an unknown op (never a panic); fuzz target `stroke_points`.

Effect (release, Linux x86_64 dev machine): the ink-heavy 540 MB section went from a 579 MB log to 127 MB (points
56 MB of it; the rest is per-op and per-stroke JSON, one block per stroke in that notebook); a 1.8 GB notebook from
284 MB to 72 MB.

### Operations

Ordering of siblings uses fractional index strings (`pos`, compared bytewise, ties by id): an insert between two
siblings gets a key between theirs, so concurrent inserts never renumber anything. Blocks that go on top of a page
together get keys made from their old ones (`key_above`, M18-6): they keep their order, two devices that raise the same
blocks agree on it, and what another device put on top of the same page meanwhile stays above them. Such a key
grows each time; above 48 characters the blocks get short new ones. A move writes `position` and `pos` together, so the
later of two moves decides both, and nothing ends up at the place of one and in the order of the other.

| Op | Effect |
|---|---|
| `set_notebook {name?, color?}` | notebook properties |
| `create_group {id, parent?, pos, name}` | section group; `parent` is a group id or none for the top level |
| `create_section {id, parent?, pos, name, color?}` | section |
| `update_entry {id, name?, color?, parent?, pos?}` | rename, recolour or move a group or section; `parent: null` = top level |
| `delete_entry {id}` | tombstone a group or section (its content stays hidden with it) |
| `create_page {id, section, pos, title, level, created_ms?, modified_ms?, author?, background?}` | page |
| `update_page {id, title?, level?, section?, pos?, modified_ms?}` | edit or move a page |
| `delete_page {id}` | tombstone |
| `set_page_background {page, background}` | replace the page background as a whole (`null`: none); M9, see below |
| `create_block {page, pos, block}` | full `Block` (z-order = `pos`, later is on top) |
| `update_block {id, position?, size?, anchor?, pos?, content?}` | move, resize, re-anchor, restack, or replace content |
| `delete_block {id}` / `restore_block {id}` | hide a block, show it again with all that happened to it meanwhile (M12-14, folder format 6), see below |
| `add_strokes {block, strokes, after?, revive?}` / `remove_strokes {block, ids}` | ink: concurrent strokes on one block all survive; see below for known ids and `after` |
| `move_strokes {from, to}` | strokes go from the ink blocks `from` (a list) to others and keep their ids; `to` is a list of `{block, strokes, after?}` (M18-5, folder format 5), see below |
| `text_update {text, update}` | Yrs update of a text block's text (M6), for one text only (M12-9): `text` is base64url of the block id (16 bytes) and the text id (8 bytes, little endian): concurrent typing merges per character |
| `add_asset {asset}` | asset metadata (bytes are in `assets/`) |
| `put_document {document}` | create or replace a `PdfDocument` (replace_asset and retain_pages produce a new one) |

Page background (M9-2, `oxnote_core::PageBackground`, fields after OneNote's `PageSettings` XML): `{color?, lines?}`,
`lines = {horizontal?, vertical?, margin?}`, `horizontal`/`vertical` = `{spacing (pt), color}`, `margin = {color}`.
Absent `color` is OneNote's "automatic", absent `lines` hidden rule lines; horizontal alone is ruled paper, both a
grid. The line origin and the margin line's x are not stored: (36, 17.25) pt from the page top-left, measured on
screen in OneNote 2026-12-08, not stored in `.one`; the canvas uses them as constants. A reader from before M9
ignores `create_page.background` and skips `set_page_background` as an unknown op (see the snapshot format below).
`set_page_background` is last writer wins; the conflict report names its field `background`.

Optional fields that can be cleared (`color`, `size`, `anchor`, `update_entry.parent`) use `null` to clear and absence
to keep. A create for an id that exists replaces that item's fields (so re-importing is idempotent), of a deleted block
too, which stays deleted; a create for any other deleted id is ignored.

Conflict rules, all following from replay order:

- Same field edited on two devices: the later op in total order wins.
- Delete wins: ops on a deleted page, section or group are ignored, also if they come later.
- **A deleted block is hidden and keeps its id and content** (M12-14, 2026-12-24). Every op still applies to it, out of
  sight, and `restore_block`, which is what undo writes, shows what came out: the strokes, moves and typing of all
  devices, once, at its place. Nothing is copied, so two devices that bring the same block back have nothing to merge.
  `turn` in the log envelope counts the changes: a delete writes 1, the restore after it 2, the next delete 3, always
  one more than what the writer sees. The highest one holds, odd is deleted. That is a maximum, so neither the order of
  the logs nor a late file matters: both delete, one or both restore: there; one deletes again after that: gone. Deleted
  blocks are in pages of their own (`PageData::trash`, 256 KB of blocks each, or one larger block), which are in the
  snapshot cache like any page and are loaded only when an op names a block in them, so a page with much deleted ink
  opens no slower. What is in them is never cleaned up: the log holds it anyway. One whose blocks were all restored
  takes the next deleted ones or is dropped. A PDF document is still replaced as a whole (`put_document`): only the
  blocks and layers on its pages follow this rule.
- A move that would put a group inside itself or its descendants is ignored.
- An item whose parent is missing or deleted is hidden, not lost: it reappears if the parent appears.
- `add_strokes` with a stroke id that is already on the block replaces that stroke in place (same list position), so
  undo/redo, moving strokes and re-sent ops never duplicate a stroke (M4, 2026-12-04). New ids go after the stroke
  named by `after`, whether that is erased by then or not (`null`: at the start; absent, or an id the block never had:
  at the end). What is drawn names the last stroke the block ever had, erased ones too, so it is on top of all that may
  come back.
- An erased stroke keeps its place (M12-6, 2026-12-24): one that comes back goes there whatever `after` says, so behind
  the nearest earlier stroke that is still there, else to the start, and neighbours that come back later are in order
  too. The state gives every stroke a block ever had a sortable label (`oxnote-store/src/stroke_index.rs`); erasing sets
  a bit in it, so no other stroke is touched. The page file holds id and place of the erased ones, about 20 bytes each.
  A whole new content counts what it leaves out as erased, and what it has as there again.
- A stroke is in one ink block at a time (M18-5, 2026-12-24): the later of two `move_strokes` decides where, and takes
  it out of wherever it was. An erased stroke stays erased; a move to a block that nobody made does nothing. What
  another device writes for a stroke in the block it knew it in (`add_strokes`, `remove_strokes`, a whole new content)
  holds for the stroke where it is by then: a later change brings it back to that block, an erase erases it. For this a
  page keeps the ids of the strokes a `move_strokes` ever named, erased ones too, with the block each is in (32 bytes
  each); a page without any does no extra work. Deleted blocks count like others (M12-14): ink moved into a layer that
  another device deletes at the same time goes with it (reported) and is back with it, and an erase that names a deleted
  block reaches a stroke that was moved out of it.
- **A deleted block takes no stroke out of another block** (M12-14, 2026-12-25). What `add_strokes`, a revive too, or a
  whole new content (a create that comes after the delete as well) writes to a deleted block for a stroke that was moved
  out of it holds for the stroke in the block it was moved to, at its place there: written to the deleted one, ink that
  somebody sees would vanish. One that was erased when it was moved has no place there yet: it goes above `after`, if
  that is there, else on top. If that block is deleted as well, the stroke is there all the same and comes back with it.
  A stroke that never left the deleted block is written there and seen once the block is restored. The order of the log
  decides between a revive and an erase, as everywhere. Strokes for a block that nobody made, or that is no ink, change
  nothing, and a revive among them lifts no tombstone.
- While the log with the move is missing, or only a part of it is there, a stroke can show in both blocks, or in the one
  it left; with that log it is right again.
- Removed strokes leave a tombstone (2026-12-04): `add_strokes` of a removed id is ignored unless the op carries
  `revive: true`, which only an intentional restore sets (undo of an erase, redo, a new stroke). So a stroke moved
  (replaced) on one device while another device erased it stays erased in every order, and re-importing a file does
  not bring back what the user erased. Test: `a_stroke_moved_while_erased_elsewhere_stays_erased` (a mutation that
  ignores the tombstone fails it).
- Text merges per character since 2026-12-04 (M6, `crates/oxnote-store/src/text.rs`, choice in
  `docs/research/text-crdt.md`): a text block whose items are all paragraphs gets a Yrs document with the first
  `text_update`; its base is built from the block's content by client id 1, so
  every device builds the identical base (M12-5). Updates are written with a random client id per store instance and text
  (M12-9), never one made from the device id: two installations sharing a device id would give the same
  ids to different characters, and Yrs drops what it takes for a repeat (M12, 2026-12-22). An update that
  builds on one that is missing (a segment not synced yet) waits outside of Yrs, and snapshots keep it beside the state
  (`text/waiting.rs`, M12-8). Yrs' `cleanup_formatting` is off (M19-8, 2026-12-23): it deletes marks
  that no log names, depending on how the updates arrived. Updates of
  a block that follow each other in the logs are applied together and its text is read once after them, before anything
  else that reads or replaces it (`text/reading.rs`, M19-8, 2026-12-23); the result is that of applying them one by one,
  also with updates that do not apply or only in part. Styles and
  paragraph fields are marks in the text itself, Yrs' own formatting is not used (M12-7, 2026-12-23, format, reading and
  writing rules: `2026-12-23-m12-text-format-design.md`). Replacing the content as a whole
  (`update_block` with content, re-creating the block) starts a text with a new id, so updates of the old text do
  not apply (whole replacements stay last writer wins).
  Tables, images, ink and files inside text keep whole-content replacement. Malformed updates are skipped with their line
  and told (M20-9; yrs can panic on them: caught on native targets, wasm32 aborts) and can be slow to reject (about 20 ms
  each).
- Before M6: text content was replaced as a whole per block. Character-level merging of concurrent text edits needs a
  sequence CRDT and is part of the M6 Automerge/Loro evaluation.

## Loading and applying

- Open: read `oxnote.json`, every segment of every device, sort by total order, replay into an in-memory state
  (maps by id with `pos`, tombstones), materialize a core `Notebook` on demand.
- Snapshot: the state, the last applied order key, the seqs applied per device (as ranges, since a segment may have
  been missing) and the byte offset read per segment, so only bytes after those offsets are parsed. On open, if all
  ops the snapshot does not cover sort after its last key, apply them on top; otherwise replay everything.
- Snapshots live in a **local cache outside the notebook folder**, never in it: in the folder, every device's copy
  would be synced to every other device (a full notebook-sized file per device, rewritten on every save). The caller
  hands the store a second, optional `Storage` (`Store::open_with_cache`, `with_cache`); it holds `v4/<device>/`
  directories for one notebook. The own device's snapshot is preferred; any device's can be read. One is skipped with a
  warning when unreadable, of another notebook or format, or when a segment it has read is now missing or does not
  start with the bytes that were read (a replaced segment, or a different copy of the same notebook, e.g. a backup next
  to the synced folder or the same `.one` imported again).
  Without a cache the store replays every log and `write_snapshot`
  does nothing.
- Snapshot format (`SNAPSHOT_FORMAT`, separate from the folder format): 2 since M9 (page backgrounds), 3
  for stroke `fit_to_curve`, 4 for the binary cache, 5 for point `width_factor` (M15-6), 6 for device id clashes and the
  hash of what was read per segment (M12-1), 7 for deterministic text bases (M12-5), 8 for text documents that keep all
  their marks (M19-8), 9 for text documents with marks in the text (M12-7), 10 for
  ids of texts (M12-9) and for updates that wait or fail (M12-8), 11 for the newest write of each device and the
  conflict list (M12-2), 12 for entries made in a deleted group (M12-10), 13 for the
  places of erased strokes, 14 for the stroke orders of deleted ink blocks (both M12-6), 15 for strokes that moved to
  another block (M18-5), 16 for what a writer had not read and the newest write in each segment (M12-11), 18 for
  deleted blocks and their turns (M12-14; 17 was given to M18-6), 19 for edits of the tree in one op (M20), 20 for
  steps of several operations (M20-9) and 21 for strokes with flat ends (M18-10). Format 4 snapshots rebuild from logs. The cache directory layout stays `v4/`.
  A reader from before M9 skipped `set_page_background` and dropped `create_page.background` while building its
  snapshot, one from before M15 dropped `fit_to_curve`, so a snapshot of another format is ignored (warning) and the
  state is rebuilt from the logs. Bump it whenever an op or field is added that an older reader would leave out of its snapshot (test
  `snapshot_format_reviewed_for_every_op_and_field` lists `Op`, `Stroke` and `InkPoint`).
  Bump it with every folder format too: a reader that runs while the folder moves on can skip lines of the new format
  before it sees the new header.
- Snapshots stay in M2 (2026-12-04, measured in release on a Linux x86_64 dev machine): with compact strokes a
  snapshot of a freshly imported notebook is barely faster than replay (ink-heavy 540 MB section: 1.27 s vs 1.35 s;
  1.8 GB notebook: 0.67 s vs 0.73 s), because both parse the same amount of JSON. Their value grows with edit
  history, which replay has to redo and a snapshot does not: 100k text edits on 1000 blocks are a 48 MB log replayed
  in 200 ms vs a 0.6 MB snapshot loaded in 5 ms. Out of the synced folder they cost no sync traffic, so they stay, as
  a cache only.
- Local edits: `Store::apply(ops, now_ms)` assigns seq and clock, appends to the own log, applies, each op as an edit
  of its own; `Store::apply_prepared_edits` takes edits of several ops, each of which becomes one line. Applying stays
  incremental while new ops sort after everything applied; a remote op that sorts earlier triggers a full replay
  (all logs are read again; M2 keeps no op history in memory).
- Before each refresh, replay, append and new asset the store checks `oxnote.json` with one `stat`, and reads it if it
  changed or changed less than about 3 seconds ago. If it is missing, unreadable, half-written, of another format or of
  another notebook, reading and writing pause with that reason (`pause_reason`) until it is right again; opening a
  folder without it fails. A sync client can still replace the folder between the check and the append; that window
  cannot be closed (M20).
- A refresh reads the bytes of `oxnote.json` whenever the storage cannot prove from size and times that they are
  unchanged (`Storage::versions_prove`: true for folders on Unix, false on Windows). An append only looks at size and
  times, so a replacement with equal ones is found at the next refresh. If following a folder fails, a refused header
  that came with it still pauses edits until an accepted one is handed in (M20).
- When a pause ends, the logs are read before anything is written. Whether a failed append arrived is decided by its
  bytes in the log, not only by its numbers, and only what is missing is written again; if the file cannot be read,
  nothing is written until it can be (M20).
- **No segment is ever renamed or deleted:** a sync client can put another file in its place between any look and that.
  If a failed append ends within a line, the next append of the session, whatever it writes, begins with the bytes 0x18
  and newline: the cut-off line is **void**, and the new lines follow behind it in the same file. All of it is one
  append, so if that is cut off too, the next one does the same: tries on a full disk add bytes, never files. What the
  failed edit wanted plays no part, and what arrived whole is found by reading again and not written twice. Nobody can
  have read a line without its newline, so the next operation gets its sequence number, also when only the newline was
  missing.
- The void is written only if the file still ends with the very bytes the failed append left there. If anything else is
  there, the next segment is begun, as after a crash, which forgets the bytes: that cut-off line stays and other devices
  show it as incomplete. A segment that ends with a cut-off line can grow over its limit. A sync client that changes the
  file between the look and the append meets the same window as every append (M20).
- What a failed append left behind the last complete line is no operation anywhere: `Store::follow_folder` does not move
  it to the other folder either, whoever made the edit tries it again (M20).
- **Limits after a failed append (M20):**
  - A storage that writes the rest of the failed append much later, at its old offset (a network share), overwrites what
    was written behind the void line: those edits are lost there. Beginning the next segment instead would keep them,
    but one of two false reports stays. If the next operation takes the number of the cut-off line, the late line shows
    as a clash of two installations; if it leaves the number out, every device reports a missing operation until the
    line comes, which is mostly never. It would also add a file for each try that gets its void line written.
  - If an append arrived whole although it failed, the file is cut before that is read, and the whole one returns as a
    conflict copy after the edit was written again, its operation is there twice under one number and reported as a
    clash. The second one changes nothing: a gesture is written again with the ids of the first try, new ink layers and
    marks included.
- `Store::refresh()` reads what arrived from other devices since the last read (per segment: byte offset of the last
  complete line).
- **What was read of a segment is remembered with a hash of those bytes** (M12, 2026-12-22), kept up while reading and
  appending and saved in the snapshot; it is never taken from the file as it is later. On every refresh and open a
  segment that is shorter than the offset or does not start with these bytes leads to a full replay, so the result
  always equals a fresh replay of the same files. To keep the 2 s poll cheap, `Storage::stat` gives a `version` with the
  length: if it is the one the bytes were read from, the file is not opened. For `FsStorage` that is the modification
  time plus the change time (Unix) or creation time (elsewhere), and none while either is younger than 3 s (coarse file
  times); without a version the whole segment (4 MiB) is read and compared. On the desktop's UI thread only the new bytes
  are read and the comparison follows in the background
  ([M12](2026-12-22-m12-sync-follow-ups-design.md), "A refresh reads only what is new"). The hash is a fast 256-bit one
  (`prefix.rs`), as SHA-256 would nearly double the time a large log takes to open (150 ms on top of 185 ms for 24 MB).
  An unreadable or incomplete end is parsed again whenever the file changes.
- A segment that was read and is not in the folder any more (a share that is offline, a sync client between delete and
  create) leaves the state alone, with a warning, until something else needs a full replay, such as going on under
  another id (M12).
- Edits pause while the own log cannot be read or the whole folder is away (no `oxnote.json`). If the own log reads but
  lacks operations written here, or holds others, the store goes on as a new device
  ([M12](2026-12-22-m12-sync-follow-ups-design.md), "Cloned installations take a new device id"). A store opened with a
  fixed id (`Store::open`, `--device`) has no other id to take; it never uses a number twice while it is open.
- Import: `ops_for_notebook(&Notebook)` (or `into_ops(Notebook)`, which moves the content instead of copying it and
  keeps a large import at about one notebook in memory) turns any core notebook (e.g. from the OneNote importer) into
  create ops, keeping order and ids; assets go through `put_asset`. Re-importing the same OneNote file gives the same
  ids. Ink blocks with more than 200 strokes become a `create_block` plus `add_strokes` ops of 200 strokes each, so no
  log line gets huge.

## Crate `oxnote-store`

- `Storage` trait with `list`, `read`, `read_from` (offset), `len`, `stat` (length and version), `append`, `create_new`
  (fails if present), `replace` (atomic, own files only), `rename`, `remove`, `sync` (flushed to disk), `append_to` (an
  append that can tell the version of the file after it); `FsStorage` (std, not on wasm32) and `MemoryStorage` (tests,
  web).
- `Store<S, C = MemoryStorage>` (`C` = snapshot cache): `create`, `open`, `open_with_cache`, `with_cache`,
  `notebook()`, `apply`, `refresh`, `put_asset`, `asset_bytes`, `write_snapshot`, `warnings()`, `sync_status()` and
  `writable()` (M6), `open_as`, `create_as`, `open_read_only_as` and `end_session` for an `Installation` (M12:
  `local::LocalInstallation`, `MemoryInstallation`), plus `pos(id)` (a sibling's key, for `key_between`) and `set_segment_limit` (tests);
  `notebook_id_in(&storage)` reads a folder's id before opening (to find its cache). It implements
  `oxnote_core::AssetSource`, so `oxnote-export` reads assets straight from a folder. `asset_bytes` checks the hash,
  so a partially synced asset counts as missing.
- `points::{encode, decode}`: the compact stroke codec, public for the fuzz target.
- Dependencies: `oxnote-core`, `serde`, `serde_json`, `uuid`, `thiserror` (all approved). Builds for wasm32.

CLI: `oxnote import <onenote path> <dir.oxnote>`, and `info`, `convert`, `probe` accept a `.oxnote` folder. The device
id lives in `oxnote/device-id` under the platform config directory (`%APPDATA%`, `~/Library/Application Support`,
`$XDG_CONFIG_HOME` or `~/.config`), created on first use, or `--device <uuid>`. The snapshot cache is
`oxnote/snapshots/<notebook>/` under the platform cache directory (`%LOCALAPPDATA%`, `~/Library/Caches`,
`$XDG_CACHE_HOME` or `~/.cache`): `import` writes a snapshot there. Reading commands refresh the cache if no writer
holds a lock and they can acquire theirs immediately. They write it as the nil device, so beside the app's snapshot
the cache holds a second full copy. `status` reads as this installation's device and never writes: holding that
device's writer lock would make an app starting meanwhile open read-only. `--no-cache` skips reading and writing
snapshots.

## Tests

- Round trip: every importable fixture under `testdata/` -> store -> reopen gives the same `Notebook` as the import.
- Convergence: 3 simulated devices (separate `MemoryStorage` replicas) make seeded random edits, exchange files in
  random order and partial states (torn tails, missing segments); after full exchange all materialize equal notebooks.
- Conflict rules above, one test each (incl. `add_strokes` replacing a known id and placing new ones after `after`). Snapshot load equals full replay, also with late ops sorting before the
  snapshot; snapshots go to the cache only, a snapshot of another copy and a `snapshots/` folder in the notebook are
  ignored; no cache writes nothing. CLI: `import` writes the snapshot to the cache dir, `--no-cache` writes none.
- Compact strokes: seeded property tests (random strokes with extreme values, empty and single-point strokes, every
  channel combination) for `decode(encode(p)) == canonical(p)` and `encode(decode(s)) == s`; mutated and corrupt
  strings fail cleanly; canonicalization is idempotent and on the grid (`oxnote-core`).
- Conflict copies and device id clashes (`tests/copies.rs`): every naming style, arrival orders, snapshots, the own
  log, copies that go away, and seeded random histories of installations sharing one id.
- Replaced segments (`tests/replaced.rs`): each way a segment can be replaced, with and without a copy, snapshot and
  reopen, for a reader with another or the same device id; an idle refresh reads no file; and seeded random histories
  (devices, copies, splits, truncations, zero-filled files, replacements, restarts) compared with a fresh replay after
  every refresh and open. `OXNOTE_REPLAY_SECS=60` runs it longer.
- Fuzz targets `replay_segment` (arbitrary bytes as a segment and its conflict copies never panic, swapping the names
  of two versions changes nothing, a snapshot reopens to the same notebook and a replaced segment equals a fresh
  replay) and `stroke_points` (arbitrary strings never panic, what decodes is canonical and re-encodes to itself).
- CI: wasm32 job builds `oxnote-store`.

- Steps (M20-9): `tests/whole_steps.rs` of the editor cuts the file at every byte of each kind of step, its undo and its
  redo; `tests/cut_off.rs` does the same with a failing append; random histories of three devices with steps, cuts and
  restarts converge and equal the same operations written one by one (`tests/convergence.rs`, and `replay_segment` for
  arbitrary bytes); the oracle for lost edits gets steps too.

## Out of scope for M2

Garbage collection of logs and unreferenced assets, encryption, per-character text merging, file watching (the shells
call `refresh`), and a relay. Per-character text merging (Yrs, `docs/research/text-crdt.md`), partially synced folders
and the sync status came in M6: `docs/superpowers/specs/2026-12-05-m6-sync-status-design.md`, which also lists what is still out of
scope (garbage collection, encryption, the relay, iOS file coordination).

## Tree commands (M20-7, 2026-12-28)

Two devices that insert at one place write the same `pos`, and the ids decide the order. A later insert between entries
with equal keys gives the entries after it new keys in the same order (`update_page`, `update_entry`). Page, section and
group commands are not undoable.

A tree command that needs several edits (a page with its subpages, new order keys) is one step, see below.

## Steps of several operations (M20-9, 2026-12-29)

What one undo step writes (moving or deleting a selection over several layers, a PDF, the first stroke of a page with its
layer, an undo or redo of any of these) is **one line of the log**: the first operation is in `op`, the others are in
`more`, each with its own `text` and `turn`. A crash, a full disk or a sync client that is not done leaves all of it or
none, for every reader. An undo burst (M19-2) writes a line for each of its steps.

- A line with one operation is byte for byte what it was before.
- The step has one `seq`, one `clock` and so one place in the total order: no operation of another device can come
  between its parts.
- Everything that works on lines holds for steps without a rule of its own: cut-off and void lines, conflict copies,
  prefixes, gaps in the numbers, clashes, offsets of a reader that follows, the content hash.
- Lost edits are found for each operation of a step. They share its key, and operations of one key are never in conflict.
- The alternative was a line for each operation and a mark for those that belong together. Then a step can be cut
  between its lines, and every reader has to hold back what is not complete: at the end of a file, in a copy, across
  segments, in a snapshot.
- Still a line for each operation: an import, the entry of an asset before the step that uses it (nobody sees an asset
  without a block), and each part of an erasing gesture, which is shown and stored while the pen moves. A crash in the
  middle of that leaves what was erased until then; its undo and redo are one line.
- **Limit: while segments are missing, a step can show in part.** What builds on a missing segment waits or does nothing
  (a text update waits for the typing before it), the rest of the step shows at once, and the gap is a sync problem. It
  heals when the segments come, whatever was edited meanwhile
  (`what_shows_in_part_for_want_of_a_segment_heals` in `whole_steps.rs`).
- An older build would take the first operation for all of it, so the folder format is 8 and older builds refuse the
  folder. The `tree_edits` operation of format 7 is gone.
