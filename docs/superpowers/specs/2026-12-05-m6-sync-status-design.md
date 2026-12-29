# M6: partially synced folders and sync status

Status: done 2026-12-05 (planned the same day). Milestone M6 ("Sync"). Builds on the folder format and merge rules in
`docs/superpowers/specs/2026-12-04-m2-store-design.md`; per-character text merge (Yrs) is done (`docs/research/text-crdt.md`). Plan:
`docs/superpowers/plans/2026-12-05-m6-sync-status.md`. No new dependencies.

## Goal

A notebook folder that a sync client has only partly delivered still opens, and the user can see what is missing and
what was merged: a structured sync status from `oxnote-store`, shown in the desktop app and the web app.

## What the store handles today

- Torn last line of a segment (upload in progress): skipped, read again on refresh, warning.
- A broken line inside a segment: rest of that segment skipped, warning.
- A missing segment between others: a gap in the device's `seq`, warning; later ops still apply.
- A segment that shrank (an older copy came back): not read again, warning. (Since M12-1: a full replay, see the store
  design.)
- An asset whose bytes are absent or do not match the hash: `asset_bytes` returns `None`; the canvas shows a
  placeholder. No warning, nothing tells the user.
- Zero-byte segments read as empty (nothing to apply); a zero-byte asset is a hash mismatch, so missing.

Gaps:

- Any I/O error other than "not found" (a cloud file that cannot be fetched offline, permission denied, a network
  share that drops) while listing or reading a log fails the whole `open` or `refresh`.
- iCloud Drive placeholders (`.<name>.icloud` next to where `<name>` would be, used by iCloud on older macOS and on
  iOS outside file coordination) are ignored silently. A missing last segment of a device is not visible at all
  (there is no later seq to show the gap).
- OneDrive Files-On-Demand and macOS File Provider (dataless files) read like normal files (the read downloads them);
  when that fails it is the I/O error case above. Nothing else is needed for them.
- No way to tell which devices wrote, how far each log was read, or which edits lost to a concurrent edit.

## Decisions

- **Unreadable files never fail open or refresh.** A segment or log folder that errors is recorded as unreadable,
  skipped and tried again on the next refresh; once it reads, the entry goes away. `oxnote.json` itself still fails
  open (nothing can be done without it).
- **Edits pause while this device's own log cannot be read** (changed during Task 1, replaces "start the next
  segment"). While the `log` folder, this device's log folder or one of its own segments is unreadable or a
  placeholder, its own sequence numbers are unknown: writing would reuse them and the copies would be dropped as
  duplicates once the old segment reads. `Store::apply` then fails with `StoreError::OwnLogUnreadable`
  ("this device's log cannot be read right now, edits are paused until it can") and `Store::writable()` is false;
  the refresh that reads them recomputes the next seq and segment and writing resumes. An own log that reads but lacks
  operations written here, or holds a torn line this session did not write, does not pause: the store goes on as a new
  device (M12-1). An open text box keeps what is
  typed during a pause, shows it merged with what others write, and the refresh that ends the pause writes it.
- **Placeholders:** in `log/<device>/`, a name `.<segment>.icloud` (segment = 8 digits + `.jsonl`) with no
  `<segment>` file is a placeholder for that segment; in `assets/<h0h1>/`, `.<64 hex>.icloud` likewise for the asset.
  They are reported, never read or written. Other dot files stay ignored.
- **Missing assets** are assets in the state whose file is absent, a placeholder, unreadable, or whose length differs
  from `Asset.size` (a cheap check: no hashing in the status; `asset_bytes` keeps checking the hash on use).
- **Conflicts need knowledge of what a writer had seen.** Lamport clocks cannot tell concurrent from sequential
  edits, so the log envelope gets an optional field `seen`: the highest seq this device had applied from each other
  device when it wrote the op (`{"<device>": seq, ...}`). A device writes it on the first op of an `apply` batch
  whenever it differs from the last `seen` it wrote (in practice once after each refresh that brought new ops), so the
  cost is one small map per refresh, not per op. Format stays 1: readers ignore unknown envelope fields, and older
  logs without `seen` fall back to the Lamport rule below.
- **Concurrent:** op B did not know op A (A from another device) if the latest `seen` B's device wrote at or before
  B's seq has no entry for A's device or one below A's seq, or names A's seq as missing (M12-11). Without any `seen` for
  B: concurrent only if
  `B.clock <= A.clock` (certain under Lamport); otherwise unknown and not reported.
- **A conflict** is recorded during replay when an op from one device meets the effect of a concurrent op from
  another device:
  - `overwritten`: an `update_*` or `set_notebook` op sets a field whose current value came from a concurrent
    `update_*`/`set_notebook` op (last writer wins: the earlier one lost). Creates are not tracked (a device can only
    update what it has seen created), nor are bookkeeping timestamps such as `update_page.modified_ms` (changed
    during Task 3: every edit bumps them, so they would flood the list).
  - `delete_won`: an op on a deleted item is ignored and the delete was concurrent to it, or a delete removes an item
    with an edit that was concurrent to the delete. The delete is named the winner in both orders (Task 3). Since M12-2
    the newest edit of every other device is reported, and edits below a deleted section or group on that:
    `2026-12-22-m12-sync-follow-ups-design.md` ("Deletes report every lost edit").
    Stroke ops and block creates count as writes of their block here (they never overwrite each other, strokes
    merge). The content of a page counts as part of the page: a block create, update, stroke or text op on a page
    deleted concurrently is reported on the page, in both orders (fix wave after the final review).
  - `text_merged`: a `text_update` applied to a block whose previous `text_update` came from a concurrent op (both
    kept, merged per character).
  - `text_replaced` (M12-2): a `text_update` for a text that a concurrent op replaced as a whole. It is shown nowhere;
    the replacement is the winner in both orders.
- Conflicts are what this store instance saw while replaying (at open and on refresh), newest first, at most 200 kept
  plus a total count. Repeats of one conflict (same kind, item and field between the same two devices, in either
  role, such as two devices typing in one block by turns) are one entry: the newest replaces the older one and the
  count does not grow (fix wave after the final review). Of `text_replaced` each of the two can have lost one. The
  snapshot carries the list (M12-2). Equal op sets give equal conflict lists on every device, in any order of arrival,
  live, opened again or from a snapshot.
- **Status details** (accepted during Task 2): `problems()` counts missing assets, unreadable files, placeholders,
  seq gaps, torn and broken segments, devices with skipped operations
  (M20-9), device id clashes, plus 1 while edits are paused (`writable` false, Problem line
  `edits paused: this device's log cannot be read` right after the device lines). Summary `in sync (1 device)` /
  `in sync (N devices)`, `1 sync problem`, `N sync problems`. A nil device id (CLI and other read-only openers) is
  not listed as this device unless it has ops. Per device the store keeps the envelope with the highest seq read
  (`seq`, `clock`, `time`) and saves it in the snapshot as an optional `latest` map; snapshots without it still load,
  last clock and time are then unknown until new ops arrive.
- **Device id clash** (M12-1): `DeviceStatus.clashes` lists the seqs that hold more than one operation; it is one
  problem per device, `device <id>: N operations written twice with different content (device id used by two
  installations), text typed in both may be incomplete`. All of them apply, but versions before M12-1 derived the Yrs
  client id from the device id, so of text typed in both installations Yrs can drop characters; the line promises
  nothing. It is saved in the snapshot and stays as long as the logs hold both. Conflict copies themselves are read like
  segments and are no problem.
- **Display text lives in the store** (`SyncStatus::summary`, `SyncStatus::lines`), so desktop, web and CLI show the
  same words. The summary appends what became of concurrent edits, lost ones apart from merged typing
  (`in sync (2 devices), 1 conflict with lost edits, 3 merged`; M12-2). Lost is every conflict but `text_merged`: of the
  others one side is not in the notebook any more. Conflicts are counted, not edits: one edit can lose in several fields.
  `SyncStatus.merged_count` is the part of `conflict_count` that was merged.
- **Edits are refused before they start while paused** (Task 4 and 5): desktop and web check `Store::writable()` at
  pointer-down (pen, eraser, lasso, text tool) and show the paused message and the sync panel instead of letting the
  user draw a stroke that cannot be saved.
- **Out of scope:** the relay (optional, later), iOS file coordination (`NSFileCoordinator`, M7, needs a Mac),
  garbage collection of logs and assets, encryption, file watching beyond the desktop's 2 s poll. The browser
  reads what changed in the folder when a save finds its log changed and when it takes the notebook over (M12-4, "Web:
  one writer" in [M12](2026-12-22-m12-sync-follow-ups-design.md)), not while it only shows it.

## API (`oxnote-store`)

```rust
pub struct SyncStatus {
  pub devices: Vec<DeviceStatus>,          // sorted: this device first, then by device id
  pub missing_assets: Vec<MissingAsset>,   // sorted by path
  pub unreadable: Vec<Unreadable>,         // sorted by path
  pub conflicts: Vec<Conflict>,            // newest first, at most 200
  pub conflict_count: u64,
  pub warnings: Vec<Warning>,              // Store::warnings()
  pub writable: bool,                      // Store::writable(); false adds the edits-paused line
}
pub struct DeviceStatus {
  pub device: Uuid, pub this_device: bool, pub ops: u64,
  pub last_seq: Option<u64>, pub last_clock: Option<u64>, pub last_time_ms: Option<i64>,
  pub missing: Vec<(u64, u64)>,            // seq gaps
  pub placeholders: Vec<String>,           // segment paths that are cloud placeholders
  pub torn: Vec<String>,                   // segment paths
  pub broken: Vec<(String, u64)>,          // segment path, 1-based line it stops being readable at
  pub skipped: Vec<(u64, u64)>,            // seqs of operations this version cannot read (M20-9)
  pub clashes: Vec<(u64, u64)>,            // seqs with more than one operation (M12)
}
pub struct MissingAsset { pub asset: AssetId, pub path: String, pub problem: AssetProblem }
pub enum AssetProblem { Absent, Placeholder, Incomplete { have: u64, want: u64 }, Unreadable(String) }
pub struct Unreadable { pub path: String, pub error: String }
pub struct Conflict { pub kind: ConflictKind, pub item: Uuid, pub field: Option<String>, pub winner: OrderKey, pub loser: OrderKey }
pub enum ConflictKind { Overwritten, DeleteWon, TextMerged, TextReplaced }
pub struct StatusLine { pub level: Level, pub text: String }
pub enum Level { Ok, Info, Problem }

impl<S: Storage, C: Storage> Store<S, C> { pub fn sync_status(&self) -> SyncStatus; }
impl SyncStatus { pub fn problems(&self) -> usize; pub fn summary(&self) -> String; pub fn lines(&self) -> Vec<StatusLine>; }
```

All public types derive `Clone, Debug, PartialEq, Serialize` (the web passes them to JS as JSON).

## UI

- Desktop: a `Sync` button in the header shows `summary()`; it opens a panel beside the canvas (a column, not an
  overlay, so the Windows child window needs no cut-out) listing `lines()`. Status is recomputed on open, after a
  refresh that brought ops or failed, on every poll while the panel is open or the status shows a problem (paused
  edits included, so a late asset clears the label), when `writable()` differs from the shown status, and after a
  refused edit.
- Web: the same button and panel from `Viewer::sync_status()` (JSON). The open panel reads it after a frame if the number
  of operations changed or an asset arrived, and never while a stroke is drawn (M12-2). Files the browser fails to read at open are
  passed in as unreadable instead of aborting the open: the store reads through a `PageStorage` wrapper
  (`crates/oxnote-web/src/notebook.rs`) that answers them with an I/O error, so they are reported like unreadable
  files on disk and pause edits when one is this browser's own log.
- CLI: `oxnote status <dir.oxnote>` prints `summary()` and `lines()`.

## Tests

- Store: unreadable segment and log folder (a failing `Storage` wrapper) leave the rest loaded and heal on refresh;
  placeholders for a middle and a last segment and for an asset; missing, incomplete and placeholder assets;
  per-device numbers; `seen` written once per change and read back; each conflict kind, the Lamport fallback, no
  conflict for sequential edits across devices; the 3-replica convergence test also checks equal conflict lists:
  live, after a fresh open and from a snapshot.
- CLI `status` on a folder with a removed asset and a torn segment.
- Desktop: under Xvfb, the panel lists a missing asset and a torn segment (checked by hand with screenshots during
  Task 4, as all desktop GUI checks; rows and label are unit tests in `crates/oxnote-desktop/src/sync_panel.rs`).
- Web: Playwright opens a folder with a missing asset, a placeholder and an unreadable file; the panel lists them.
