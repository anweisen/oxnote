# M2: storage format and store crate

Status: decided and implemented in `crates/oxnote-store` (2026-12-04). Milestone M2 ("Storage format decision").

## Decision: own format

The rule in `CLAUDE.md`: native or hybrid `.one` storage only if write experiments pass on 3 real notebooks without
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
  oxnote.json                       {"format":1,"notebook":"<uuid>"}; written once at creation, never changed
  log/<device>/<segment>.jsonl      operations of one device; segment = 8-digit counter, 00000000.jsonl first
  assets/<h0h1>/<sha256 hex>        immutable asset bytes, named by content hash (first 2 hex digits as subfolder)
  snapshots/<device>.json           optional state cache written by that device only (atomic replace)
```

- `<device>` is a uuid kept outside the notebook (per installation, e.g. the CLI's config directory), so a copied
  notebook folder never makes two devices share a log.
- A device appends only to its newest segment. When a segment exceeds 4 MiB it starts the next one; older segments
  are never touched again, so sync clients upload small files. If its newest segment ends in a torn line (crash
  mid-write), the device starts a new segment instead of appending to it.
- Assets are written to `log/<device>/<hex>.tmp` (the device's own folder) and renamed into `assets/`;
  readers ignore names that are not 64 hex digits. Writing an existing hash is a no-op.
- Snapshots are a cache, never the source of truth; deleting `snapshots/` loses nothing.
- Unknown files and folders are ignored (sync clients add their own).

## Operation log

One JSON object per line:

```json
{"seq":12,"clock":40,"time":1764845000000,"op":{"type":"create_page", ...}}
```

- `seq`: per-device counter starting at 1, contiguous across segments. Op id = (device, seq).
- `clock`: Lamport clock: one more than the largest clock this device had seen (own or remote) when it wrote the op.
- `time`: wall clock in ms, informational only (never used for ordering).
- Total order of all ops: (`clock`, `device`, `seq`). Every device replays all ops it has in this order, so equal op
  sets give equal state. That makes the whole log a deterministic last-writer-wins CRDT: no op needs to commute.
- A line that does not parse is skipped with a warning when it is the last line of a segment (upload in progress);
  anywhere else it is an error for that segment, whose remaining ops are skipped with a warning (the rest of the
  notebook still loads). The last line counts as incomplete whether or not it ends in a newline, and is read again on
  the next refresh.
- A line whose envelope (`seq`, `clock`, `time`) parses but whose `op` does not (an op type from a newer version) is
  skipped with a warning; its `seq` still counts as seen.
- A gap in a device's `seq` (missing segment) is a warning; ops after it are still applied.
- A `(device, seq)` seen twice (two installations sharing a device id) keeps the first copy read and warns.
- An op that would not read back the same (NaN or infinite numbers, which JSON cannot hold) is refused by `apply`.

### Operations

Ordering of siblings uses fractional index strings (`pos`, compared bytewise, ties by id): an insert between two
siblings gets a key between theirs, so concurrent inserts never renumber anything.

| Op | Effect |
|---|---|
| `set_notebook {name?, color?}` | notebook properties |
| `create_group {id, parent?, pos, name}` | section group; `parent` is a group id or none for the top level |
| `create_section {id, parent?, pos, name, color?}` | section |
| `update_entry {id, name?, color?, parent?, pos?}` | rename, recolour or move a group or section; `parent: null` = top level |
| `delete_entry {id}` | tombstone a group or section (its content stays hidden with it) |
| `create_page {id, section, pos, title, level, created_ms?, modified_ms?, author?}` | page |
| `update_page {id, title?, level?, section?, pos?, modified_ms?}` | edit or move a page |
| `delete_page {id}` | tombstone |
| `create_block {page, pos, block}` | full `Block` (z-order = `pos`, later is on top) |
| `update_block {id, position?, size?, anchor?, pos?, content?}` | move, resize, re-anchor, restack, or replace content |
| `delete_block {id}` | tombstone |
| `add_strokes {block, strokes}` / `remove_strokes {block, ids}` | ink: concurrent strokes on one block all survive |
| `add_asset {asset}` | asset metadata (bytes are in `assets/`) |
| `put_document {document}` | create or replace a `PdfDocument` (replace_asset and retain_pages produce a new one) |

Optional fields that can be cleared (`color`, `size`, `anchor`, `update_entry.parent`) use `null` to clear and absence
to keep. A create for an id that exists replaces that item's fields (so re-importing is idempotent); a create for a
deleted id is ignored.

Conflict rules, all following from replay order:

- Same field edited on two devices: the later op in total order wins.
- Delete wins: ops on a tombstoned item are ignored, also if they come later. Undo of a delete is a new create.
- A move that would put a group inside itself or its descendants is ignored.
- An item whose parent is missing or deleted is hidden, not lost: it reappears if the parent appears.
- Text content is replaced as a whole per block in M2. Character-level merging of concurrent text edits needs a
  sequence CRDT and is part of the M6 Automerge/Loro evaluation.

## Loading and applying

- Open: read `oxnote.json`, every segment of every device, sort by total order, replay into an in-memory state
  (maps by id with `pos`, tombstones), materialize a core `Notebook` on demand.
- Snapshot: the state, the last applied order key, the seqs applied per device (as ranges, since a segment may have
  been missing) and the byte offset read per segment, so only bytes after those offsets are parsed. On open, if all
  ops the snapshot does not cover sort after its last key, apply them on top; otherwise replay everything. The own
  device's snapshot is preferred; any device's can be read, an unreadable one is skipped with a warning.
- Local edits: `Store::apply(ops, now_ms)` assigns seq and clock, appends to the own log, applies. Applying stays
  incremental while new ops sort after everything applied; a remote op that sorts earlier triggers a full replay
  (all logs are read again; M2 keeps no op history in memory).
- `Store::refresh()` reads what arrived from other devices since the last read (per segment: byte offset of the last
  complete line).
- Import: `ops_for_notebook(&Notebook)` turns any core notebook (e.g. from the OneNote importer) into create ops,
  keeping order and ids; assets go through `put_asset`. Re-importing the same OneNote file gives the same ids. Ink
  blocks with more than 200 strokes become a `create_block` plus `add_strokes` ops of 200 strokes each, so no log
  line gets huge.

## Crate `oxnote-store`

- `Storage` trait with `list`, `read`, `read_from` (offset), `len`, `append`, `create_new` (fails if present),
  `replace` (atomic, own files only), `rename`, `remove`; `FsStorage` (std, not on wasm32) and `MemoryStorage`
  (tests, web).
- `Store`: `create`, `open`, `notebook()`, `apply`, `refresh`, `put_asset`, `asset_bytes`, `write_snapshot`,
  `warnings()`, plus `pos(id)` (a sibling's key, for `key_between`) and `set_segment_limit` (tests). It implements
  `oxnote_core::AssetSource`, so `oxnote-export` reads assets straight from a folder. `asset_bytes` checks the hash,
  so a partially synced asset counts as missing.
- Dependencies: `oxnote-core`, `serde`, `serde_json`, `uuid`, `thiserror` (all approved). Builds for wasm32.

CLI: `oxnote import <onenote path> <dir.oxnote>`, and `info`, `convert`, `probe` accept a `.oxnote` folder. The device
id lives in `oxnote/device-id` under the platform config directory (`%APPDATA%`, `~/Library/Application Support`,
`$XDG_CONFIG_HOME` or `~/.config`), created on first use, or `--device <uuid>`.

## Tests

- Round trip: every importable fixture under `testdata/` -> store -> reopen gives the same `Notebook` as the import.
- Convergence: 3 simulated devices (separate `MemoryStorage` replicas) make seeded random edits, exchange files in
  random order and partial states (torn tails, missing segments); after full exchange all materialize equal notebooks.
- Conflict rules above, one test each. Snapshot load equals full replay, also with late ops sorting before the
  snapshot.
- Fuzz target `replay_segment`: arbitrary bytes as a segment never panic, and a snapshot reopens to the same notebook.
- CI: wasm32 job builds `oxnote-store`.

## Out of scope for M2

Garbage collection of logs and unreferenced assets, encryption, per-character text merging, file watching (the shells
call `refresh`), and a relay. Those belong to M6.
